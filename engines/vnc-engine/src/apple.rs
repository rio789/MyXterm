//! Experimental Apple Screen Sharing transcript. All errors terminate the attempt.
use super::{Conn, End, Fail, FailKind, FailPhase, net_code, proto};
use jettyterm_rfb::{AppleKind, apple_record::RecordCipher, update::AppleRekey};
use jettyterm_vnc_engine::{GssClient, MAX_TOKEN_SIZE, apple_rsa as rsa, apple_srp as srp};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use zeroize::Zeroizing;

/// Apple AutoFrameBufferUpdate v1, all displays, origin (0, 0).
pub fn auto_framebuffer_update(width: u16, height: u16) -> [u8; 16] {
    let mut msg = [0; 16];
    msg[0] = 0x09;
    msg[3] = 1;
    msg[4..8].copy_from_slice(&u32::MAX.to_be_bytes());
    msg[12..14].copy_from_slice(&width.to_be_bytes());
    msg[14..].copy_from_slice(&height.to_be_bytes());
    msg
}

pub type Key = Zeroizing<[u8; 16]>;
fn rejected<T>(_: T) -> End {
    Fail::new(FailPhase::Auth, FailKind::AuthFailed, &[]).into()
}
fn network(e: std::io::Error) -> End {
    Fail::new(FailPhase::Auth, FailKind::Network, &[net_code(&e)]).into()
}

async fn frame(c: &mut Conn, max: usize) -> Result<Zeroizing<Vec<u8>>, End> {
    let n = c.read_u32().await.map_err(network)? as usize;
    if n < 4 || n > max {
        return Err(rejected(()));
    }
    let mut bytes = Zeroizing::new(vec![0; n + 4]);
    bytes[..4].copy_from_slice(&(n as u32).to_be_bytes());
    c.read_exact(&mut bytes[4..]).await.map_err(network)?;
    Ok(bytes)
}
fn payload(bytes: &[u8], wrapped: bool) -> Result<&[u8], End> {
    if wrapped {
        return Ok(rsa::parse_server_frame(bytes).map_err(rejected)?.payload);
    }
    let size = u32::from_be_bytes(
        bytes
            .get(4..8)
            .ok_or_else(|| rejected(()))?
            .try_into()
            .map_err(rejected)?,
    );
    if size as usize != bytes.len() - 8 {
        return Err(rejected(()));
    }
    Ok(&bytes[8..])
}
async fn zero(c: &mut Conn) -> Result<(), End> {
    if c.read_u32().await.map_err(network)? != 0 {
        return Err(rejected(()));
    }
    Ok(())
}

pub async fn authenticate(
    c: &mut Conn,
    kind: AppleKind,
    credentials: Option<proto::Command>,
    host: &str,
) -> Result<Key, End> {
    let key = if kind == AppleKind::GssApi {
        return kerberos(c, host).await.map_err(|e| match e {
            End::Fail(f, _) if f.kind == FailKind::AuthFailed => {
                Fail::new(FailPhase::Auth, FailKind::AuthFailed, &[2]).into()
            }
            other => other,
        });
    } else {
        let Some(proto::Command::Credentials {
            user: Some(user),
            password,
            ..
        }) = credentials
        else {
            return Err(Fail::new(FailPhase::Auth, FailKind::CredentialShape, &[]).into());
        };
        let wrapped = kind == AppleKind::RsaSrp;
        // Coalesce the selector and first message. Some servers read both at once.
        let mut first = Zeroizing::new(Vec::with_capacity(2048));
        first.push(kind.number());
        if wrapped {
            first.extend_from_slice(&rsa::key_request());
            c.write_all(&first).await.map_err(network)?;
            let der = frame(c, 4103).await?;
            let public = rsa::parse_public_key_response(&der).map_err(rejected)?;
            let identity = rsa::packet1(&public, user.expose()).map_err(rejected)?;
            c.write_all(&identity).await.map_err(network)?;
        } else {
            first.extend_from_slice(
                &srp::direct_identity_envelope(user.expose()).map_err(rejected)?,
            );
            c.write_all(&first).await.map_err(network)?;
        }
        drop(first);
        let challenge =
            srp::parse_challenge(payload(&frame(c, 4110).await?, wrapped)?).map_err(rejected)?;
        let response = tokio::task::spawn_blocking(move || {
            srp::derive_response(user.expose(), password.expose().as_bytes(), &challenge)
        })
        .await
        .map_err(rejected)?
        .map_err(rejected)?;
        let proof = Zeroizing::new(
            if wrapped {
                rsa::packet2(
                    &response.client_public,
                    &response.client_proof,
                    &response.options,
                    &response.client_random,
                )
            } else {
                rsa::direct_proof(&response)
            }
            .map_err(rejected)?,
        );
        c.write_all(&proof).await.map_err(network)?;
        let peer =
            rsa::parse_final_proof(payload(&frame(c, 4110).await?, wrapped)?).map_err(rejected)?;
        srp::verify_server_proof(
            &response.client_public,
            &response.client_proof,
            &response.session_key,
            &peer.server_proof,
        )
        .map_err(rejected)?;
        Zeroizing::new(response.session_key.wrap_key())
    };
    zero(c).await?; // Standard SecurityResult is mandatory even after a valid proof.
    Ok(key)
}

// Provisional type 35. No password fallback or delegation. Only the configured
// server name may select the principal, never a string supplied by the peer.
async fn kerberos(c: &mut Conn, host: &str) -> Result<Key, End> {
    if host.is_empty()
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
    {
        return Err(rejected(()));
    }
    let mut client = GssClient::new(format!("vnc/{host}")).map_err(rejected)?;
    let (mut client, token) = tokio::task::spawn_blocking(move || {
        let token = client.start()?;
        Ok::<_, jettyterm_vnc_engine::GssError>((client, token))
    })
    .await
    .map_err(rejected)?
    .map_err(rejected)?;
    exchange(c, &token, move |reply| {
        let step = client.step(reply).map_err(rejected)?;
        if !step.complete || step.output_token.is_some() {
            return Err(rejected(()));
        }
        Ok(move |wrapped: &[u8]| client.unwrap(wrapped).map_err(rejected))
    })
    .await
}

// The test peer injects a synthetic context only at this boundary. Production
// always obtains both the initial token and unwrap operation from the OS.
async fn exchange<F, U>(c: &mut Conn, token: &[u8], finish: F) -> Result<Key, End>
where
    F: FnOnce(&[u8]) -> Result<U, End> + std::marker::Send + 'static,
    U: FnOnce(&[u8]) -> Result<Zeroizing<Vec<u8>>, End> + std::marker::Send + 'static,
{
    if token.is_empty() || token.len() > MAX_TOKEN_SIZE {
        return Err(rejected(()));
    }
    c.write_all(&[35, 0, 0, 0, 0]).await.map_err(network)?;
    zero(c).await?;
    c.write_u32(token.len() as u32).await.map_err(network)?;
    c.write_all(token).await.map_err(network)?;
    let reply = frame(c, MAX_TOKEN_SIZE).await?;
    let unwrap = tokio::task::spawn_blocking(move || finish(&reply[4..]))
        .await
        .map_err(rejected)??;
    let n = usize::from(c.read_u16().await.map_err(network)?);
    if !(16..=4096).contains(&n) {
        return Err(rejected(()));
    }
    let mut wrapped = Zeroizing::new(vec![0; n]);
    c.read_exact(&mut wrapped).await.map_err(network)?;
    // RFC 4121 Wrap, sent by acceptor, sealed.
    if wrapped[..2] != [5, 4] || wrapped[2] & 3 != 3 {
        return Err(rejected(()));
    }
    let plain = tokio::task::spawn_blocking(move || unwrap(&wrapped))
        .await
        .map_err(rejected)??;
    let key = Zeroizing::new(plain.as_slice().try_into().map_err(rejected)?);
    zero(c).await?; // branch terminator
    zero(c).await?; // independent SecurityResult
    Ok(key)
}

pub struct Records {
    tx: RecordCipher,
    rx: RecordCipher,
    pending: Vec<u8>,
    consumed: usize,
}
pub fn invalid() -> End {
    Fail::new(FailPhase::Session, FailKind::Protocol, &[1103]).into()
}
impl Records {
    pub async fn start(c: &mut Conn, key: Key, rest: &[u8]) -> Result<Self, End> {
        let bad = || End::from(Fail::new(FailPhase::Init, FailKind::Protocol, &[1103]));
        let io = |e| {
            End::from(Fail::new(
                FailPhase::Init,
                FailKind::Network,
                &[net_code(&e)],
            ))
        };
        // SetEncryption(1), SetMode(control), SetEncryption(2). No user input here.
        c.write_all(&[
            18, 0, 0, 1, 0, 1, 0, 1, 0, 0, 0, 1, 10, 0, 0, 1, 18, 0, 0, 2, 0, 1, 0, 0,
        ])
        .await
        .map_err(io)?;
        let mut update = [0; 52];
        let used = rest.len().min(update.len());
        update[..used].copy_from_slice(&rest[..used]);
        c.read_exact(&mut update[used..]).await.map_err(io)?;
        if update[..16] != [0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 4, 79] {
            return Err(bad());
        }
        let (tx, rx) = RecordCipher::from_rekey(
            *key,
            update[20..36].try_into().map_err(|_| bad())?,
            update[36..].try_into().map_err(|_| bad())?,
        )
        .map_err(|_| bad())?;
        Ok(Self {
            tx,
            rx,
            pending: rest[used..].to_vec(),
            consumed: 0,
        })
    }
    pub fn rotate(&mut self, r: &AppleRekey) -> Result<(), End> {
        for cipher in [&mut self.tx, &mut self.rx] {
            cipher
                .rekey(&r.encrypted_key, &r.encrypted_iv)
                .map_err(|_| invalid())?;
        }
        Ok(())
    }
    pub fn send(&mut self, msg: &[u8], out: &mut Vec<u8>) -> Result<(), End> {
        self.tx.seal(msg, out).map_err(|_| invalid())
    }
    pub fn partial(&self) -> bool {
        self.pending.len() != self.consumed
    }
    pub fn feed(&mut self, data: &[u8]) {
        self.pending.drain(..self.consumed);
        self.consumed = 0;
        self.pending.extend_from_slice(data);
    }
    pub fn next(&mut self) -> Result<Option<Vec<u8>>, End> {
        let remaining = &self.pending[self.consumed..];
        let [hi, lo, ..] = remaining else {
            return Ok(None);
        };
        let n = usize::from(u16::from_be_bytes([*hi, *lo]));
        if n < 32 || n % 16 != 0 {
            return Err(invalid());
        }
        if remaining.len() < n + 2 {
            return Ok(None);
        }
        let mut plain = Vec::new();
        self.rx
            .open(&remaining[..n + 2], &mut plain)
            .map_err(|_| invalid())?;
        self.consumed += n + 2;
        if plain.is_empty() {
            return Err(invalid());
        }
        Ok(Some(plain))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::{TcpListener, TcpStream};

    #[tokio::test]
    async fn provisional_gss_requires_sealed_key_and_both_success_words() {
        for (flags, terminal, status, success) in [
            (3, 0, 0, true),
            (1, 0, 0, false),
            (3, 1, 0, false),
            (3, 0, 1, false),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let mut c = Conn::Plain(
                TcpStream::connect(listener.local_addr().unwrap())
                    .await
                    .unwrap(),
            );
            let (mut peer, _) = listener.accept().await.unwrap();
            let server = async {
                let mut selector = [0; 5];
                peer.read_exact(&mut selector).await.unwrap();
                assert_eq!(selector, [35, 0, 0, 0, 0]);
                peer.write_u32(0).await.unwrap();
                assert_eq!(peer.read_u32().await.unwrap(), 4);
                assert_eq!(peer.read_u32().await.unwrap(), 42);
                let mut transcript = vec![0, 0, 0, 4, 0, 0, 0, 7, 0, 16, 5, 4, flags];
                transcript.resize(26, 0);
                transcript.extend([0, 0, 0, terminal, 0, 0, 0, status]);
                peer.write_all(&transcript).await.unwrap();
                peer.shutdown().await.unwrap();
            };
            let token = 42u32.to_be_bytes();
            let result = exchange(&mut c, &token, |reply| {
                assert_eq!(reply, 7u32.to_be_bytes());
                Ok(|_: &[u8]| Ok(Zeroizing::new(vec![9; 16])))
            });
            let (_, key) = tokio::join!(server, result);
            assert_eq!(key.ok().as_deref(), success.then_some(&[9; 16]));
        }
    }
}
