//! Loopback only. Independent SRP server calculation with fixed test exponent and salt.
use super::*;
use jettyterm_rfb::apple_record::RecordCipher;
use rsa::{BigUint, Pkcs1v15Encrypt, RsaPrivateKey, pkcs8::EncodePublicKey};
use sha2::{Digest, Sha256, Sha512};

fn offer(s: &mut TcpStream, t: u8) {
    s.write_all(b"RFB 003.889\n").unwrap();
    assert_eq!(read_n(s, 12), b"RFB 003.889\n");
    s.write_all(&[1, t]).unwrap();
}
fn login(port: u16, t: u8, password: &str) -> App {
    let mut app = App::start(request(port, allowed::ALL, None));
    assert_eq!(app.go(), (8, t));
    let nonce = app.password_nonce(CredentialKind::UserPassword);
    app.send(Command::Credentials {
        nonce,
        user: Some(secret("alice")),
        password: secret(password),
    });
    app
}
fn word(n: usize) -> [u8; 4] {
    (n as u32).to_be_bytes()
}
fn read_packet(s: &mut TcpStream) -> Vec<u8> {
    let n = u32::from_be_bytes(read_n(s, 4).try_into().unwrap());
    assert!(n < 5000);
    read_n(s, n as usize)
}
fn send_packet(s: &mut TcpStream, t: u8, body: &[u8]) {
    let inner = [word(body.len()).as_slice(), body].concat();
    let mut frame = Vec::new();
    if t == 33 {
        frame.extend_from_slice(&[0, 0, 0, 2]);
        frame.extend_from_slice(&(inner.len() as u16).to_be_bytes());
    }
    frame.extend(inner);
    s.write_all(&word(frame.len())).unwrap();
    s.write_all(&frame).unwrap();
}
fn identity(s: &mut TcpStream, t: u8) {
    offer(s, t);
    assert_eq!(read_n(s, 1), [t]);
    let id = if t == 33 {
        assert_eq!(read_packet(s), b"\x01\0RSA1\0\0\0\0");
        let key = RsaPrivateKey::new(&mut rsa::rand_core::OsRng, 2048).unwrap();
        let der = key.to_public_key().to_public_key_der().unwrap();
        let bytes = der.as_bytes();
        s.write_all(&word(bytes.len() + 7)).unwrap();
        s.write_all(&[0, 1, 0, 0]).unwrap();
        s.write_all(&(bytes.len() as u16).to_be_bytes()).unwrap();
        s.write_all(bytes).unwrap();
        s.write_all(&[0]).unwrap();
        let packet = read_packet(s);
        assert_eq!(packet.len(), 650);
        key.decrypt(Pkcs1v15Encrypt, &packet[10..266]).unwrap()
    } else {
        read_packet(s)
    };
    assert_eq!(id, b"\0\0\0\x0c\0\0\0\x05alice\0\0\0");
}
fn hash(data: &[&[u8]]) -> Vec<u8> {
    Sha512::digest(data.concat()).to_vec()
}
fn pad(x: &BigUint) -> Vec<u8> {
    let b = x.to_bytes_be();
    [vec![0; 512 - b.len()], b].concat()
}
fn proof(s: &mut TcpStream, t: u8, wrong: bool) -> [u8; 16] {
    identity(s, t);
    let n=BigUint::parse_bytes(b"FFFFFFFFFFFFFFFFC90FDAA22168C234C4C6628B80DC1CD129024E088A67CC74020BBEA63B139B22514A08798E3404DDEF9519B3CD3A431B302B0A6DF25F14374FE1356D6D51C245E485B576625E7EC6F44C42E9A637ED6B0BFF5CB6F406B7EDEE386BFB5A899FA5AE9F24117C4B1FE649286651ECE45B3DC2007CB8A163BF0598DA48361C55D39A69163FA8FD24CF5F83655D23DCA3AD961C62F356208552BB9ED529077096966D670C354E4ABC9804F1746C08CA18217C32905E462E36CE3BE39E772C180E86039B2783A2EC07A28FB5C55DF06F4C52C9DE2BCBF6955817183995497CEA956AE515D2261898FA051015728E5A8AAAC42DAD33170D04507A33A85521ABDF1CBA64ECFB850458DBEF0A8AEA71575D060C7DB3970F85A6E1E4C7ABF5AE8CDB0933D71E8C94E04A25619DCEE3D2261AD2EE6BF12FFA06D98A0864D87602733EC86A64521F2B18177B200CBBE117577A615D6C770988C0BAD946E208E24FA074E5AB3143DB5BFCE0FD108E4B82D120A92108011A723C12A787E6D788719A10BDBA5B2699C327186AF4E23C1A946834B6150BDA2583E9CA2AD44CE8DBBBC2DB04DE8EF92E8EFC141FBECAA6287C59474E6BC05D99B2964FA090C3A2233BA186515BE7ED1F612970CEE2D7AFB81BDD762170481CD0069127D5B05AA993B4EA988D8FDDC186FFB7DC90A6C08F4DF435C934063199FFFFFFFFFFFFFFFF",16).unwrap();
    let g = BigUint::from(5u32);
    let salt = [7; 32];
    let mut p = [0; 128];
    pbkdf2::pbkdf2_hmac::<Sha512>(b"test-password", &salt, 2, &mut p);
    let x = BigUint::from_bytes_be(&hash(&[&salt, &hash(&[b":", &p])]));
    let v = g.modpow(&x, &n);
    let k = BigUint::from_bytes_be(&hash(&[&pad(&n), &pad(&g)]));
    let b = BigUint::from(13u32);
    let public = pad(&((k * &v + g.modpow(&b, &n)) % &n));
    let challenge = [
        &[0, 2, 0][..],
        &pad(&n),
        &[0, 1, 5, 32],
        &salt,
        &[2, 0],
        &public,
        &2u64.to_be_bytes(),
        b"\0\x0bmda=SHA-512",
    ]
    .concat();
    send_packet(s, t, &challenge);
    let packet = read_packet(s);
    let body = if t == 33 { &packet[14..] } else { &packet[4..] };
    assert_eq!(body[..2], [2, 0]);
    let a = &body[2..514];
    let u = BigUint::from_bytes_be(&hash(&[a, &public]));
    let shared = (BigUint::from_bytes_be(a) * v.modpow(&u, &n)).modpow(&b, &n);
    let key = hash(&[&pad(&shared)]);
    let xor: Vec<_> = hash(&[&pad(&n)])
        .iter()
        .zip(hash(&[&pad(&g)]))
        .map(|(l, r)| l ^ r)
        .collect();
    let m = hash(&[&xor, &hash(&[]), &salt, a, &public, &key]);
    assert_eq!(body[515..579] != m, wrong);
    let m2 = hash(&[a, &m, &key]);
    send_packet(s, t, &[&[64][..], &m2, &[16], &[0; 22]].concat());
    s.write_all(&[0; 4]).unwrap();
    Sha256::digest(key)[..16].try_into().unwrap()
}
fn record(s: &mut TcpStream, rx: &mut RecordCipher) -> Vec<u8> {
    let mut bytes = read_n(s, 2);
    let n = u16::from_be_bytes([bytes[0], bytes[1]]);
    bytes.extend(read_n(s, usize::from(n)));
    let mut plain = Vec::new();
    rx.open(&bytes, &mut plain).unwrap();
    plain
}
fn first_rekey(s: &mut TcpStream) -> Vec<u8> {
    assert_eq!(
        read_n(s, 24),
        [
            18, 0, 0, 1, 0, 1, 0, 1, 0, 0, 0, 1, 10, 0, 0, 1, 18, 0, 0, 2, 0, 1, 0, 0
        ]
    );
    let mut update = vec![0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 4, 79, 0, 0, 0, 1];
    update.extend([7; 32]);
    s.write_all(&update).unwrap();
    update
}
fn protected(s: &mut TcpStream, t: u8) {
    let wrap = proof(s, t, false);
    assert_eq!(read_n(s, 1), [193]);
    s.write_all(&server_init(32, 32, b"apple")).unwrap();
    let mut update = first_rekey(s);
    let (mut tx, mut rx) = RecordCipher::from_rekey(wrap, &[7; 16], &[7; 16]).unwrap();
    assert_eq!(
        [record(s, &mut rx), record(s, &mut rx)].concat(),
        after_init()
    );
    assert_eq!(
        record(s, &mut rx),
        messages::update_request(false, 0, 0, 32, 32)
    );
    let auto = [9, 0, 0, 1, 255, 255, 255, 255, 0, 0, 0, 0, 0, 32, 0, 32];
    assert_eq!(record(s, &mut rx), auto);
    let mut wire = Vec::new();
    update[19] = 2;
    tx.seal(&update, &mut wire).unwrap();
    tx.rekey(&[7; 16], &[7; 16]).unwrap();
    rx.rekey(&[7; 16], &[7; 16]).unwrap();
    tx.seal(&raw_update(0, 0, 1, 1, [1, 2, 3, 0]), &mut wire)
        .unwrap();
    s.write_all(&wire[..1]).unwrap();
    s.write_all(&wire[1..]).unwrap();
    let pair = [record(s, &mut rx), record(s, &mut rx)];
    assert!(pair.contains(&messages::update_request(true, 0, 0, 32, 32).to_vec()));
    assert!(pair.contains(&messages::key_event(true, 65).to_vec()));
    // Acknowledge both messages before the app requests a manual refresh.
    let mut bell = Vec::new();
    tx.seal(&[2], &mut bell).unwrap();
    s.write_all(&bell).unwrap();
    assert_eq!(
        record(s, &mut rx),
        messages::update_request(false, 0, 0, 32, 32)
    );
    assert_eq!(record(s, &mut rx), auto);
    // One full response can satisfy the pending incremental and the refresh.
    let mut full = Vec::new();
    tx.seal(&raw_update(0, 0, 32, 32, [4, 5, 6, 0]), &mut full)
        .unwrap();
    s.write_all(&full).unwrap();
    assert_eq!(
        record(s, &mut rx),
        messages::update_request(true, 0, 0, 32, 32)
    );
    let mut corrupt = Vec::new();
    tx.seal(&[2], &mut corrupt).unwrap();
    corrupt[5] ^= 1;
    s.write_all(&corrupt).unwrap();
    assert!(closed_silently(s, 3000));
}
#[test]
fn protected_frame_input_rotation_and_corruption() {
    for t in [33, 36] {
        let (port, srv) = server(move |mut s| protected(&mut s, t));
        let mut app = login(port, t, "test-password");
        app.event("protected", |e| {
            matches!(
                e,
                Event::Connected {
                    tls: false,
                    auth: Auth::AppleRsaSrp | Auth::AppleSrp,
                    ..
                }
            )
        });
        app.picture("protected frame", |fb| pixel(fb, 0, 0) == [1, 2, 3, 255]);
        app.send(Command::Key {
            keysym: 65,
            down: true,
        });
        app.event("ready for refresh", |e| matches!(e, Event::Bell));
        app.send(Command::Refresh);
        assert_eq!(app.failure().1, FailKind::Protocol);
        app.next("exit", |u| matches!(u, Update::Exited(_)));
        srv.join().unwrap();
    }
}
#[test]
fn selects_the_apple_session_before_starting_encryption() {
    for separate in [false, true] {
        let (port, srv) = server(move |mut s| {
            let wrap = proof(&mut s, 33, false);
            assert_eq!(read_n(&mut s, 1), [0xc1]);
            let name = [&[0, 0, 0, 0, 0, 4][..], &[0; 16], b"apple"].concat();
            let mut init = server_init(32, 32, &name);
            // A version-1 SessionInfo offering console sharing and a separate session.
            let mut info = [0; 76];
            info[..12].copy_from_slice(&[0, 74, 0, 1, 0, 0, 0, 6, 0, 0, 0, 0]);
            info[12..17].copy_from_slice(b"owner");
            init.extend_from_slice(&info);
            s.write_all(&init).unwrap();
            let mut expected = [0; 74];
            expected[..10].copy_from_slice(&[
                0,
                72,
                0,
                1,
                0,
                0,
                0,
                0,
                if separate { 2 } else { 1 },
                0,
            ]);
            expected[10..15].copy_from_slice(b"owner");
            assert_eq!(read_n(&mut s, 74), expected);
            if !separate {
                s.write_all(&[0, 6, 0, 1, 0, 0, 0, 2]).unwrap();
            }
            let granted = if separate { 0 } else { 4 };
            s.write_all(&[0, 6, 0, 1, 0, 0, 0, granted]).unwrap();
            first_rekey(&mut s);
            let (_, mut rx) = RecordCipher::from_rekey(wrap, &[7; 16], &[7; 16]).unwrap();
            assert_eq!(
                [record(&mut s, &mut rx), record(&mut s, &mut rx)].concat(),
                after_init()
            );
        });
        let mut app = login(port, 33, "test-password");
        let Event::AppleSessionChoice {
            nonce,
            share: true,
            separate: true,
        } = app.event("Apple session choice", |e| {
            matches!(e, Event::AppleSessionChoice { .. })
        })
        else {
            panic!("both Apple session choices should be available");
        };
        let nonce = *nonce;
        app.send(Command::AppleSession { nonce, separate });
        if !separate {
            app.event("waiting for console approval", |e| {
                matches!(e, Event::AppleSessionWaiting)
            });
        }
        app.event("connected after session selection", |e| {
            matches!(e, Event::Connected { .. })
        });
        srv.join().unwrap();
    }
}

#[test]
fn wrong_password_cannot_pass_m2_even_with_success_status() {
    let (port, srv) = server(|mut s| {
        proof(&mut s, 36, true);
        assert!(closed_silently(&mut s, 3000));
    });
    let mut app = login(port, 36, "wrong");
    assert_eq!(app.failure().1, FailKind::AuthFailed);
    srv.join().unwrap();
}
#[test]
fn malformed_or_truncated_challenge_and_cancel() {
    for bytes in [
        vec![255; 4],
        vec![0, 0, 0, 6, 0],
        vec![0, 0, 0, 4, 255, 255, 255, 255],
    ] {
        let (port, srv) = server(move |mut s| {
            identity(&mut s, 36);
            s.write_all(&bytes).unwrap();
            s.shutdown(std::net::Shutdown::Write).unwrap();
            assert!(closed_silently(&mut s, 3000));
        });
        let mut app = login(port, 36, "test-password");
        assert_eq!(app.failure().0, FailPhase::Auth);
        srv.join().unwrap();
    }
    let (port, srv) = server(|mut s| {
        offer(&mut s, 33);
        assert!(closed_silently(&mut s, 3000));
    });
    let mut app = App::start(request(port, allowed::ALL, None));
    app.go();
    app.password_nonce(CredentialKind::UserPassword);
    app.send(Command::Disconnect);
    app.quiet_exit();
    srv.join().unwrap();
}

#[test]
fn invalid_kerberos_target_fails_before_selector_and_never_asks_for_password() {
    let (port, srv) = server(|mut s| {
        offer(&mut s, 35);
        assert!(closed_silently(&mut s, 3000));
    });
    let mut req = request(port, allowed::ALL, None);
    req.tls_name = "invalid/target".into();
    let mut app = App::start(req);
    assert_eq!(app.go(), (8, 35));
    let (phase, kind, n, _) = app.failure();
    assert_eq!(
        (phase, kind, n[0]),
        (FailPhase::Auth, FailKind::AuthFailed, 2)
    );
    assert!(!app.seen.iter().any(|e| matches!(
        e,
        Update::Event(Event::NeedPassword { .. } | Event::Connected { .. })
    )));
    srv.join().unwrap();
}

#[test]
fn invalid_initial_rekey_stops_before_connected() {
    let (port, srv) = server(|mut s| {
        proof(&mut s, 36, false);
        assert_eq!(read_n(&mut s, 1), [193]);
        s.write_all(&server_init(32, 32, b"apple")).unwrap();
        read_n(&mut s, 24);
        s.write_all(&[0; 52]).unwrap();
        assert!(closed_silently(&mut s, 3000));
    });
    let mut app = login(port, 36, "test-password");
    assert_eq!(app.failure().0, FailPhase::Init);
    assert!(
        !app.seen
            .iter()
            .any(|e| matches!(e, Update::Event(Event::Connected { .. })))
    );
    srv.join().unwrap();
}

#[test]
fn apple_text_clipboard_uses_packed_upload_and_explicit_fetch() {
    use jettyterm_rfb::apple_clipboard;

    let (port, srv) = server(|mut s| {
        let wrap = proof(&mut s, 33, false);
        assert_eq!(read_n(&mut s, 1), [0xc1]);
        let mut name = [0; 22];
        name[7] = 0x10; // Accepts 0x0b.
        name[9] = 0x01; // Accepts 0x1f.
        s.write_all(&server_init(32, 32, &name)).unwrap();
        first_rekey(&mut s);
        let (mut tx, mut rx) = RecordCipher::from_rekey(wrap, &[7; 16], &[7; 16]).unwrap();
        for _ in 0..4 {
            record(&mut s, &mut rx);
        }
        let mut wire = Vec::new();
        tx.seal(&raw_update(0, 0, 1, 1, [1, 2, 3, 0]), &mut wire)
            .unwrap();
        s.write_all(&wire).unwrap();
        let mut next_control = || {
            let frame = record(&mut s, &mut rx);
            if frame[0] == 3 {
                record(&mut s, &mut rx)
            } else {
                frame
            }
        };
        assert_eq!(
            next_control(),
            apple_clipboard::text_frame("本地 🌉").unwrap()
        );
        let request = next_control();
        assert_eq!(request, [11, 0, 0, 0, 0, 0, 0, 1]);
        let mut reply = apple_clipboard::text_frame("远端 🌉").unwrap();
        reply[4..8].copy_from_slice(&request[4..8]);
        wire.clear();
        tx.seal(&reply[..9], &mut wire).unwrap();
        tx.seal(&reply[9..], &mut wire).unwrap();
        s.write_all(&wire).unwrap();
    });
    let mut app = login(port, 33, "test-password");
    app.event("Apple send capability", |e| {
        matches!(e, Event::ClipboardUtf8 { send: true })
    });
    app.event("Apple fetch capability", |e| {
        matches!(e, Event::AppleClipboardFetch)
    });
    app.picture("first picture", |fb| pixel(fb, 0, 0) == [1, 2, 3, 255]);
    app.send(Command::CutUtf8("本地 🌉".into()));
    app.send(Command::FetchClipboard);
    app.event(
        "explicit Apple clipboard reply",
        |e| matches!(e, Event::AppleClipboardText(Some(text)) if text == "远端 🌉"),
    );
    srv.join().unwrap();
}
