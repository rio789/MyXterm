//! Real TLS handshakes (in memory, no sockets) through `TlsTrust`: the three RDP_EMBED_R1 P-2 cases plus the
//! accepted ones. A refused handshake never reaches application data, so nothing (no CredSSP, no FTP PASS) can be
//! sent after it.

use jettyterm_tlstrust::{CertFailure, CertPin, TlsTrust, Trust, sha256_fingerprint};
use rcgen::{BasicConstraints, CertificateParams, IsCa, KeyPair};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::{ClientConnection, ServerConfig, ServerConnection};
use std::sync::Arc;

struct Leaf {
    der: CertificateDer<'static>,
    key: PrivateKeyDer<'static>,
}

fn self_signed(name: &str) -> Leaf {
    let key = KeyPair::generate().unwrap();
    let cert = CertificateParams::new(vec![name.to_string()])
        .unwrap()
        .self_signed(&key)
        .unwrap();
    Leaf {
        der: cert.der().clone(),
        key: PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der())),
    }
}

/// A CA and a leaf for `name` issued by it.
fn ca_and_leaf(name: &str) -> (CertificateDer<'static>, Leaf) {
    let ca_key = KeyPair::generate().unwrap();
    let mut ca_params = CertificateParams::new(Vec::<String>::new()).unwrap();
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let ca = ca_params.self_signed(&ca_key).unwrap();
    let issuer = rcgen::Issuer::new(ca_params, ca_key);
    let key = KeyPair::generate().unwrap();
    let leaf = CertificateParams::new(vec![name.to_string()])
        .unwrap()
        .signed_by(&key, &issuer)
        .unwrap();
    (
        ca.der().clone(),
        Leaf {
            der: leaf.der().clone(),
            key: PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der())),
        },
    )
}

/// Runs the handshake to the end; `Ok` when both sides finished.
fn handshake(trust: &TlsTrust, leaf: &Leaf) -> Result<(), rustls::Error> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let server_cfg = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![leaf.der.clone()], leaf.key.clone_key())
        .unwrap();
    let mut server = ServerConnection::new(Arc::new(server_cfg)).unwrap();
    let mut client = ClientConnection::new(trust.config.clone(), trust.name.clone()).unwrap();
    for _ in 0..20 {
        let mut buf = Vec::new();
        while client.wants_write() {
            client.write_tls(&mut buf).unwrap();
        }
        let mut rd = &buf[..];
        while !rd.is_empty() {
            server.read_tls(&mut rd).unwrap();
        }
        server.process_new_packets()?;
        let mut buf = Vec::new();
        while server.wants_write() {
            server.write_tls(&mut buf).unwrap();
        }
        let mut rd = &buf[..];
        while !rd.is_empty() {
            client.read_tls(&mut rd).unwrap();
        }
        client.process_new_packets()?;
        if !client.is_handshaking() && !server.is_handshaking() {
            return Ok(());
        }
    }
    panic!("handshake did not finish");
}

#[test]
fn unknown_self_signed_certificate_is_untrusted_with_its_fingerprint() {
    let leaf = self_signed("rdp.example.test");
    let trust =
        TlsTrust::new("rdp.example.test", &Trust::Roots(vec![]), None).unwrap_or_else(|_| {
            // An empty root store is refused by webpki; use an unrelated CA instead.
            let (ca, _) = ca_and_leaf("unrelated.example.test");
            TlsTrust::new("rdp.example.test", &Trust::Roots(vec![ca]), None).unwrap()
        });
    assert!(handshake(&trust, &leaf).is_err());
    match trust.take_failure() {
        Some(CertFailure::Untrusted(info)) => {
            assert_eq!(info.sha256, sha256_fingerprint(&leaf.der));
            assert!(info.sans.iter().any(|s| s == "rdp.example.test"));
        }
        other => panic!("expected Untrusted, got {other:?}"),
    }
    assert!(trust.accepted_certificate().is_none());
}

#[test]
fn pinned_self_signed_certificate_is_accepted_and_exposed() {
    let leaf = self_signed("rdp.example.test");
    let pin = CertPin(sha256_fingerprint(&leaf.der));
    let (ca, _) = ca_and_leaf("unrelated.example.test");
    let trust = TlsTrust::new("rdp.example.test", &Trust::Roots(vec![ca]), Some(pin)).unwrap();
    handshake(&trust, &leaf).unwrap();
    assert!(trust.take_failure().is_none());
    assert_eq!(trust.accepted_certificate().as_deref(), Some(&leaf.der[..]));
}

#[test]
fn changed_self_signed_certificate_is_a_hard_stop() {
    let old = self_signed("rdp.example.test");
    let new = self_signed("rdp.example.test");
    let pin = CertPin(sha256_fingerprint(&old.der));
    let (ca, _) = ca_and_leaf("unrelated.example.test");
    let trust = TlsTrust::new("rdp.example.test", &Trust::Roots(vec![ca]), Some(pin)).unwrap();
    assert!(handshake(&trust, &new).is_err());
    match trust.take_failure() {
        Some(CertFailure::Changed { pinned, presented }) => {
            assert_eq!(pinned, pin.0);
            assert_eq!(presented.sha256, sha256_fingerprint(&new.der));
        }
        other => panic!("expected Changed, got {other:?}"),
    }
}

#[test]
fn changed_certificate_that_is_ca_valid_is_still_a_hard_stop() {
    // RDP_EMBED_R1 B2: the replacement validates against the configured roots, but the host is pinned.
    let (ca, leaf) = ca_and_leaf("rdp.example.test");
    // Without a pin the CA-issued certificate is accepted.
    let open = TlsTrust::new("rdp.example.test", &Trust::Roots(vec![ca.clone()]), None).unwrap();
    handshake(&open, &leaf).unwrap();
    // With a pin of a different certificate it is refused.
    let pin = CertPin([0x42; 32]);
    let pinned = TlsTrust::new("rdp.example.test", &Trust::Roots(vec![ca]), Some(pin)).unwrap();
    assert!(handshake(&pinned, &leaf).is_err());
    assert!(matches!(
        pinned.take_failure(),
        Some(CertFailure::Changed { pinned, .. }) if pinned == [0x42; 32]
    ));
}
