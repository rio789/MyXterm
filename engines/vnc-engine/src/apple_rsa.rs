//! Bounded RSA1 framing for the experimental Apple type-33 profile.
//!
//! The wire profile is reverse engineered and has not been verified against a live Apple server.

use rsa::pkcs8::DecodePublicKey;
use rsa::rand_core::{OsRng, RngCore};
use rsa::traits::PublicKeyParts;
use rsa::{Pkcs1v15Encrypt, RsaPublicKey};
use zeroize::Zeroizing;

const RSA_BYTES: usize = 256;
const PACKET1_BODY_BYTES: usize = 640;
const PACKET2_TAIL_BYTES: usize = 384;
const PUBLIC_KEY_MAX: usize = 4096;
const IDENTITY_MAX: usize = 1024;
const OPTIONS_MAX: usize = 512;
const SERVER_PAYLOAD_MAX: usize = 4096;

const VERSION: u16 = 0x0100;
const AUTH_TYPE: u16 = 2;
const RSA1_KEY_REQUEST: [u8; 14] = [
    0, 0, 0, 10, // envelope length after the u32 length prefix
    1, 0, b'R', b'S', b'A', b'1', // version 1, RSA1
    0, 0, // authtype 0 requests the server key
    0, 0, // empty request payload
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Malformed,
    OutOfBounds,
    UnsupportedKey,
    EncryptionFailed,
    RandomUnavailable,
}

/// The type-33 RSA1 key-request envelope, sent immediately after the 0x21 selector.
pub fn key_request() -> [u8; 14] {
    RSA1_KEY_REQUEST
}

#[derive(Debug, PartialEq, Eq)]
pub struct ServerFrame<'a> {
    pub payload: &'a [u8],
}

#[derive(Debug, PartialEq, Eq)]
pub struct FinalProof {
    pub server_proof: [u8; 64],
    pub server_random: [u8; 16],
}

/// Check and return the exact DER SubjectPublicKeyInfo RSA key response.
pub fn parse_public_key_response(input: &[u8]) -> Result<RsaPublicKey, Error> {
    if input.len() < 11 {
        return Err(Error::Malformed);
    }
    let frame_len =
        u32::from_be_bytes(input[0..4].try_into().map_err(|_| Error::Malformed)?) as usize;
    let kind = u32::from_le_bytes(input[4..8].try_into().map_err(|_| Error::Malformed)?);
    let key_len =
        u16::from_be_bytes(input[8..10].try_into().map_err(|_| Error::Malformed)?) as usize;
    if key_len > PUBLIC_KEY_MAX {
        return Err(Error::OutOfBounds);
    }
    let expected_len = 11usize.checked_add(key_len).ok_or(Error::OutOfBounds)?;
    if frame_len != key_len.checked_add(7).ok_or(Error::OutOfBounds)?
        || input.len() != expected_len
        || kind != 0x100
        || input[expected_len - 1] != 0
    {
        return Err(Error::Malformed);
    }
    let der = &input[10..expected_len - 1];
    let key = RsaPublicKey::from_public_key_der(der).map_err(|_| Error::Malformed)?;
    if key.n().bits() != 2048 || key.size() != RSA_BYTES {
        return Err(Error::UnsupportedKey);
    }
    Ok(key)
}

/// Build the RSA1 packet-1 identity envelope, including its 384-byte zero tail.
pub fn packet1(public_key: &RsaPublicKey, username: &str) -> Result<Vec<u8>, Error> {
    if public_key.n().bits() != 2048 || public_key.size() != RSA_BYTES {
        return Err(Error::UnsupportedKey);
    }
    if username.is_empty() || username.len() > IDENTITY_MAX || username.contains('\0') {
        return Err(Error::OutOfBounds);
    }
    let mut plaintext = Zeroizing::new(Vec::with_capacity(username.len() + 11));
    let payload_len = username.len().checked_add(7).ok_or(Error::OutOfBounds)?;
    plaintext.extend_from_slice(
        &u32::try_from(payload_len)
            .map_err(|_| Error::OutOfBounds)?
            .to_be_bytes(),
    );
    plaintext.extend_from_slice(
        &u32::try_from(username.len())
            .map_err(|_| Error::OutOfBounds)?
            .to_be_bytes(),
    );
    plaintext.extend_from_slice(username.as_bytes());
    plaintext.extend_from_slice(&0u16.to_be_bytes());
    plaintext.push(0);
    if plaintext.len() > 245 {
        return Err(Error::OutOfBounds);
    }
    let ciphertext = public_key
        .encrypt(&mut OsRng, Pkcs1v15Encrypt, &plaintext)
        .map_err(|_| Error::EncryptionFailed)?;
    if ciphertext.len() != RSA_BYTES {
        return Err(Error::EncryptionFailed);
    }

    let mut body = vec![0; PACKET1_BODY_BYTES];
    body[..RSA_BYTES].copy_from_slice(&ciphertext);
    Ok(encode_envelope(RSA_BYTES as u16, &body))
}

/// Build packet-2 from the corresponding public fields of `apple_srp::ClientResponse`.
fn proof_buffer(
    client_public: &[u8],
    client_proof: &[u8; 64],
    options: &str,
    client_random: &[u8; 16],
) -> Result<Vec<u8>, Error> {
    if client_public.len() != 512
        || options.is_empty()
        || options.len() > OPTIONS_MAX
        || !options.is_ascii()
    {
        return Err(Error::OutOfBounds);
    }
    let inner_len = 2usize
        .checked_add(client_public.len())
        .and_then(|n| n.checked_add(1 + client_proof.len()))
        .and_then(|n| n.checked_add(2 + options.len()))
        .and_then(|n| n.checked_add(1 + client_random.len()))
        .ok_or(Error::OutOfBounds)?;
    let aux_len = inner_len.checked_add(4).ok_or(Error::OutOfBounds)?;
    let mut body = Vec::with_capacity(aux_len + PACKET2_TAIL_BYTES);
    body.extend_from_slice(&0u16.to_be_bytes());
    body.extend_from_slice(
        &u16::try_from(inner_len)
            .map_err(|_| Error::OutOfBounds)?
            .to_be_bytes(),
    );
    body.extend_from_slice(&512u16.to_be_bytes());
    body.extend_from_slice(client_public);
    body.push(64);
    body.extend_from_slice(client_proof);
    body.extend_from_slice(
        &u16::try_from(options.len())
            .map_err(|_| Error::OutOfBounds)?
            .to_be_bytes(),
    );
    body.extend_from_slice(options.as_bytes());
    body.push(16);
    body.extend_from_slice(client_random);
    Ok(body)
}

pub fn direct_proof(response: &crate::apple_srp::ClientResponse) -> Result<Vec<u8>, Error> {
    let inner = proof_buffer(
        &response.client_public,
        &response.client_proof,
        &response.options,
        &response.client_random,
    )?;
    let mut frame = (inner.len() as u32).to_be_bytes().to_vec();
    frame.extend_from_slice(&inner);
    Ok(frame)
}

pub fn packet2(
    client_public: &[u8],
    client_proof: &[u8; 64],
    options: &str,
    client_random: &[u8; 16],
) -> Result<Vec<u8>, Error> {
    let mut body = proof_buffer(client_public, client_proof, options, client_random)?;
    let aux_len = body.len();
    let mut tail = [0u8; PACKET2_TAIL_BYTES];
    let mut rng = OsRng;
    rng.try_fill_bytes(&mut tail)
        .map_err(|_| Error::RandomUnavailable)?;
    body.extend_from_slice(&tail);
    Ok(encode_envelope(
        u16::try_from(aux_len).map_err(|_| Error::OutOfBounds)?,
        &body,
    ))
}

/// Parse one bounded challenge or final-proof outer frame.
pub fn parse_server_frame(input: &[u8]) -> Result<ServerFrame<'_>, Error> {
    if input.len() < 14 {
        return Err(Error::Malformed);
    }
    let total_len =
        u32::from_be_bytes(input[0..4].try_into().map_err(|_| Error::Malformed)?) as usize;
    if input[4..8] != [0, 0, 0, 2] {
        return Err(Error::Malformed);
    }
    let field_len =
        u16::from_be_bytes(input[8..10].try_into().map_err(|_| Error::Malformed)?) as usize;
    if field_len > SERVER_PAYLOAD_MAX {
        return Err(Error::OutOfBounds);
    }
    let payload_len =
        u32::from_be_bytes(input[10..14].try_into().map_err(|_| Error::Malformed)?) as usize;
    if payload_len > SERVER_PAYLOAD_MAX {
        return Err(Error::OutOfBounds);
    }
    let expected = 14usize.checked_add(payload_len).ok_or(Error::OutOfBounds)?;
    if total_len != expected - 4
        || field_len != payload_len.checked_add(4).ok_or(Error::OutOfBounds)?
        || input.len() != expected
    {
        return Err(Error::Malformed);
    }
    Ok(ServerFrame {
        payload: &input[14..],
    })
}

/// Parse the final `%o M2 || %o random || %s empty || %u zero` payload.
pub fn parse_final_proof(input: &[u8]) -> Result<FinalProof, Error> {
    if input.len() > 128 {
        return Err(Error::OutOfBounds);
    }
    let mut cursor = Cursor { input, pos: 0 };
    let proof = cursor.u8_bytes(64)?;
    let random = cursor.u8_bytes(16)?;
    let empty = cursor.u16_bytes(0)?;
    let zero = cursor.u32()?;
    if cursor.pos != input.len()
        || proof.len() != 64
        || random.len() != 16
        || !empty.is_empty()
        || zero != 0
    {
        return Err(Error::Malformed);
    }
    Ok(FinalProof {
        server_proof: proof.try_into().map_err(|_| Error::Malformed)?,
        server_random: random.try_into().map_err(|_| Error::Malformed)?,
    })
}

fn encode_envelope(aux: u16, body: &[u8]) -> Vec<u8> {
    let total_len = 10 + body.len();
    let mut output = Vec::with_capacity(total_len + 4);
    output.extend_from_slice(&(total_len as u32).to_be_bytes());
    output.extend_from_slice(&VERSION.to_be_bytes());
    output.extend_from_slice(b"RSA1");
    output.extend_from_slice(&AUTH_TYPE.to_be_bytes());
    output.extend_from_slice(&aux.to_be_bytes());
    output.extend_from_slice(body);
    output
}

struct Cursor<'a> {
    input: &'a [u8],
    pos: usize,
}

impl Cursor<'_> {
    fn take(&mut self, len: usize) -> Result<&[u8], Error> {
        let end = self.pos.checked_add(len).ok_or(Error::Malformed)?;
        let bytes = self.input.get(self.pos..end).ok_or(Error::Malformed)?;
        self.pos = end;
        Ok(bytes)
    }

    fn u8(&mut self) -> Result<u8, Error> {
        Ok(self.take(1)?[0])
    }

    fn u32(&mut self) -> Result<u32, Error> {
        Ok(u32::from_be_bytes(
            self.take(4)?.try_into().map_err(|_| Error::Malformed)?,
        ))
    }

    fn u8_bytes(&mut self, cap: usize) -> Result<Vec<u8>, Error> {
        let len = self.u8()? as usize;
        if len > cap {
            return Err(Error::OutOfBounds);
        }
        Ok(self.take(len)?.to_vec())
    }

    fn u16_bytes(&mut self, cap: usize) -> Result<Vec<u8>, Error> {
        let len =
            u16::from_be_bytes(self.take(2)?.try_into().map_err(|_| Error::Malformed)?) as usize;
        if len > cap {
            return Err(Error::OutOfBounds);
        }
        Ok(self.take(len)?.to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsa::pkcs8::EncodePublicKey;
    use rsa::rand_core::OsRng;
    use rsa::{RsaPrivateKey, traits::PublicKeyParts};

    fn private_key() -> RsaPrivateKey {
        RsaPrivateKey::new(&mut OsRng, 2048).expect("RSA-2048 key")
    }

    fn key_response(key: &RsaPrivateKey) -> Vec<u8> {
        let der = key.to_public_key().to_public_key_der().expect("SPKI");
        let bytes = der.as_bytes();
        let mut response = Vec::new();
        response.extend_from_slice(&((bytes.len() + 7) as u32).to_be_bytes());
        response.extend_from_slice(&0x100u32.to_le_bytes());
        response.extend_from_slice(&(bytes.len() as u16).to_be_bytes());
        response.extend_from_slice(bytes);
        response.push(0);
        response
    }

    #[test]
    fn public_key_response_is_exact_and_packet1_uses_pkcs1_v15() {
        assert_eq!(
            key_request(),
            [0, 0, 0, 10, 1, 0, b'R', b'S', b'A', b'1', 0, 0, 0, 0]
        );
        let private = private_key();
        let response = key_response(&private);
        let public = parse_public_key_response(&response).expect("valid SPKI frame");
        assert_eq!(public.n().bits(), 2048);

        let packet = packet1(&public, "alice").expect("packet-1");
        assert_eq!(u32::from_be_bytes(packet[0..4].try_into().unwrap()), 650);
        assert_eq!(u16::from_be_bytes(packet[10..12].try_into().unwrap()), 2);
        assert_eq!(u16::from_be_bytes(packet[12..14].try_into().unwrap()), 256);
        assert!(packet[14 + RSA_BYTES..].iter().all(|byte| *byte == 0));
        let plaintext = private
            .decrypt(Pkcs1v15Encrypt, &packet[14..14 + RSA_BYTES])
            .expect("PKCS#1 v1.5 ciphertext");
        assert_eq!(&plaintext[..4], &12u32.to_be_bytes());
        assert_eq!(&plaintext[4..8], &5u32.to_be_bytes());
        assert_eq!(&plaintext[8..13], b"alice");
        assert_eq!(&plaintext[13..], &[0, 0, 0]);
    }

    #[test]
    fn key_response_rejects_truncation_bad_tail_and_oversize() {
        let response = key_response(&private_key());
        for end in 0..response.len() {
            assert!(parse_public_key_response(&response[..end]).is_err());
        }
        let mut bad_tail = response.clone();
        *bad_tail.last_mut().unwrap() = 1;
        assert_eq!(parse_public_key_response(&bad_tail), Err(Error::Malformed));
        let mut oversized = response;
        oversized[8..10].copy_from_slice(&u16::MAX.to_be_bytes());
        assert_eq!(
            parse_public_key_response(&oversized),
            Err(Error::OutOfBounds)
        );
    }

    #[test]
    fn packet2_lengths_and_server_frames_are_bounded() {
        let packet = packet2(&[7; 512], &[8; 64], "mda=SHA-512", &[9; 16]).expect("packet-2");
        assert_eq!(&packet[4..10], &[1, 0, b'R', b'S', b'A', b'1']);
        assert_eq!(u16::from_be_bytes(packet[10..12].try_into().unwrap()), 2);
        let aux = u16::from_be_bytes(packet[12..14].try_into().unwrap()) as usize;
        let inner = u16::from_be_bytes(packet[16..18].try_into().unwrap()) as usize;
        assert_eq!(aux, inner + 4);
        assert_eq!(packet.len(), 4 + 10 + aux + PACKET2_TAIL_BYTES);
        assert!(packet2(&[0; 511], &[0; 64], "x", &[0; 16]).is_err());
        assert!(packet2(&[0; 512], &[0; 64], &"x".repeat(OPTIONS_MAX + 1), &[0; 16]).is_err());

        let captured_options =
            "mda=SHA-512,replay_detection,conf+int=ChaCha20-Poly1305,kdf=SALTED-SHA512-PBKDF2";
        let captured_shape = packet2(&[7; 512], &[8; 64], captured_options, &[9; 16])
            .expect("captured packet-2 shape");
        assert_eq!(
            u32::from_be_bytes(captured_shape[0..4].try_into().unwrap()),
            1076
        );

        let mut payload = Vec::new();
        payload.extend_from_slice(&[64]);
        payload.extend_from_slice(&[3; 64]);
        payload.extend_from_slice(&[16]);
        payload.extend_from_slice(&[4; 16]);
        payload.extend_from_slice(&0u16.to_be_bytes());
        payload.extend_from_slice(&0u32.to_be_bytes());
        let mut frame = Vec::new();
        frame.extend_from_slice(&((payload.len() + 10) as u32).to_be_bytes());
        frame.extend_from_slice(&2u32.to_be_bytes());
        frame.extend_from_slice(&((payload.len() + 4) as u16).to_be_bytes());
        frame.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        frame.extend_from_slice(&payload);
        let parsed = parse_server_frame(&frame).expect("bounded proof frame");

        let proof = parse_final_proof(parsed.payload).expect("proof");
        assert_eq!(proof.server_proof, [3; 64]);
        assert_eq!(proof.server_random, [4; 16]);
        assert_eq!(
            parse_server_frame(&frame[..frame.len() - 1]),
            Err(Error::Malformed)
        );
        let mut too_large = frame;
        too_large[10..14].copy_from_slice(&u32::MAX.to_be_bytes());
        assert_eq!(parse_server_frame(&too_large), Err(Error::OutOfBounds));
    }

    #[test]
    fn final_proof_rejects_truncation_and_unexpected_bytes() {
        let mut proof = vec![64];
        proof.extend_from_slice(&[1; 64]);
        proof.push(16);
        proof.extend_from_slice(&[2; 16]);
        proof.extend_from_slice(&0u16.to_be_bytes());
        proof.extend_from_slice(&0u32.to_be_bytes());
        for end in 0..proof.len() {
            assert!(parse_final_proof(&proof[..end]).is_err());
        }
        proof.push(0);
        assert_eq!(parse_final_proof(&proof), Err(Error::Malformed));
    }
}
