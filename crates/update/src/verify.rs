//! Signature verification under the two-key model, then freshness.
//!
//! **Order**: the detached minisign signature over the exact `latest.json` bytes is checked before any field is
//! trusted. Which release key may sign is decided first:
//! 1. the newest accepted key: the compiled-in release key, or a rotated key persisted from an earlier check
//!    ([`KeyState`]) when its sequence number is higher;
//! 2. if the file carries key-rotation statements, each must be signed by the **root** key and name a higher sequence
//!    number; the highest such statement's key becomes the only acceptable signer. A statement signed by anything
//!    else (the outgoing release key included) is rejected, and so is metadata that relies on it.
//!
//! A rotation statement is a minisign-signed text:
//! ```text
//! jettyterm-release-key-rotation-v1
//! seq: 2
//! key: RWQ…base64 public key…
//! ```

use crate::keys::{Anchors, Key, SigFailure};
use crate::metadata::{self, MetaError, Release};
use crate::{SIGNATURE_MAX, Secs};
use serde::{Deserialize, Serialize};
use std::fmt;

/// First line of a rotation statement.
pub const ROTATION_HEADER: &str = "jettyterm-release-key-rotation-v1";
/// Allowed clock skew before a signing date counts as "in the future".
pub const CLOCK_SKEW: Secs = 10 * 60;

/// A release key accepted through a root-signed rotation, persisted so the replaced key is never trusted again.
/// It keeps the root-signed statement itself and is re-verified against the compiled-in root key every time it is
/// used, so editing the file can't introduce a key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyState {
    pub seq: u32,
    pub release: String,
    /// The rotation statement and its root signature (minisign text).
    pub statement: String,
    pub signature: String,
}

/// What this client remembers about key rotations (`<data dir>/updates/keys.json`, its own file).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum KeyRecord {
    /// No rotation was ever accepted: the compiled-in release key signs.
    #[default]
    None,
    Known(KeyState),
    /// The record exists but can't be read or doesn't verify. Fail closed: the compiled-in key (possibly the
    /// retired one) is not trusted again; only metadata that carries a root-signed rotation is accepted, and the
    /// record is re-learnt from it.
    Damaged,
}

impl KeyState {
    /// The statement's (seq, key), if the root key signed it and it says what this record says.
    fn check(&self, anchors: &Anchors) -> Option<(u32, Key)> {
        let sig = decode_sig(&self.signature).ok()?;
        anchors.root.verify(self.statement.as_bytes(), &sig).ok()?;
        let (seq, key) = parse_statement(&self.statement).ok()?;
        (seq == self.seq && key.base64() == self.release).then_some((seq, key))
    }
}

/// Who signed, for the verification line ("Signed by the MyXterm release key `…1234`").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signer {
    pub fingerprint: String,
    pub short: String,
    pub seq: u32,
}

/// A verified release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verified {
    pub release: Release,
    pub signer: Signer,
    /// Persist this when `Some`: a root-signed rotation was accepted.
    pub new_key_state: Option<KeyState>,
    /// The signature's trusted comment (signed; shown in Details).
    pub trusted_comment: String,
}

/// Why update data was not accepted. Every variant means "never installable".
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerifyError {
    MissingSignature,
    MalformedSignature,
    /// Signed by a key this build doesn't trust.
    UnknownKey,
    /// Right key, wrong bytes: tampered or damaged.
    BadSignature,
    /// A key rotation was not signed by the root key (for example only by the outgoing release key).
    RotationNotRootSigned,
    /// The remembered signing-key change is damaged and this data doesn't carry a root-signed one to re-learn from.
    KeyRecordDamaged,
    RotationMalformed(String),
    Metadata(MetaError),
}

impl fmt::Display for VerifyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            VerifyError::MissingSignature => write!(f, "the update data has no signature"),
            VerifyError::MalformedSignature => write!(f, "the update signature is malformed"),
            VerifyError::UnknownKey => write!(
                f,
                "the update data is signed by a key this version doesn't trust"
            ),
            VerifyError::BadSignature => write!(f, "the update signature is invalid"),
            VerifyError::RotationNotRootSigned => write!(
                f,
                "a signing-key change in the update data is not signed by the MyXterm root key"
            ),
            VerifyError::KeyRecordDamaged => write!(
                f,
                "this computer's record of the update signing key is damaged; checks resume when the update data carries a key statement signed by the MyXterm root key"
            ),
            VerifyError::RotationMalformed(why) => {
                write!(f, "a signing-key change is malformed: {why}")
            }
            VerifyError::Metadata(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for VerifyError {}

impl VerifyError {
    /// Signature-class failures on well-formed data: the "Update check needs attention" state, never silent.
    pub fn is_signature_failure(&self) -> bool {
        !matches!(self, VerifyError::Metadata(_))
    }
}

/// Text of a rotation statement (what the owner signs with the root key).
pub fn rotation_statement(seq: u32, new_release_b64: &str) -> String {
    format!("{ROTATION_HEADER}\nseq: {seq}\nkey: {new_release_b64}\n")
}

fn parse_statement(text: &str) -> Result<(u32, Key), String> {
    if text.len() > 512 {
        return Err("too long".into());
    }
    let mut lines = text.lines();
    if lines.next() != Some(ROTATION_HEADER) {
        return Err("unknown statement type".into());
    }
    let seq = lines
        .next()
        .and_then(|l| l.strip_prefix("seq: "))
        .and_then(|n| n.parse::<u32>().ok())
        .ok_or("seq")?;
    let key = lines
        .next()
        .and_then(|l| l.strip_prefix("key: "))
        .ok_or("key")?;
    if lines.any(|l| !l.is_empty()) {
        return Err("trailing lines".into());
    }
    Ok((seq, Key::from_base64(key)?))
}

fn decode_sig(text: &str) -> Result<minisign_verify::Signature, VerifyError> {
    if text.len() > SIGNATURE_MAX {
        return Err(VerifyError::MalformedSignature);
    }
    minisign_verify::Signature::decode(text).map_err(|_| VerifyError::MalformedSignature)
}

/// Verifies `metadata` against `signature` (the `.minisig` text) and parses it.
pub fn verify(
    metadata: &[u8],
    signature: Option<&str>,
    anchors: &Anchors,
    record: &KeyRecord,
) -> Result<Verified, VerifyError> {
    let sig_text = signature
        .filter(|s| !s.trim().is_empty())
        .ok_or(VerifyError::MissingSignature)?;
    let sig = decode_sig(sig_text)?;

    // 1. The newest key accepted so far (a remembered rotation counts only if the root key's signature on it holds).
    let mut current = (anchors.release_seq, anchors.release.clone());
    let mut damaged = matches!(record, KeyRecord::Damaged);
    if let KeyRecord::Known(p) = record {
        match p.check(anchors) {
            Some((seq, k)) if seq > anchors.release_seq => current = (seq, k),
            Some(_) => {} // a newer build has this key (or a later one) compiled in
            None => damaged = true,
        }
    }

    // 2. Root-signed rotations to a higher sequence number.
    let rotations = metadata::rotations(metadata).map_err(VerifyError::Metadata)?;
    let mut rejected = false;
    let mut rotated: Option<(u32, Key, &metadata::RawRotation)> = None;
    for r in &rotations {
        let rsig = decode_sig(&r.signature)
            .map_err(|_| VerifyError::RotationMalformed("signature".into()))?;
        if anchors.root.verify(r.statement.as_bytes(), &rsig).is_err() {
            rejected = true;
            continue;
        }
        let (seq, key) = parse_statement(&r.statement).map_err(VerifyError::RotationMalformed)?;
        if key.base64() == anchors.root.base64() {
            return Err(VerifyError::RotationMalformed(
                "the root key can't become the release key".into(),
            ));
        }
        // With a damaged record any root-signed statement may re-teach the key, but never one older than the
        // compiled-in key.
        let floor = if damaged {
            anchors.release_seq
        } else {
            current.0
        };
        if seq > floor && rotated.as_ref().is_none_or(|(s, ..)| seq > *s) {
            rotated = Some((seq, key, r));
        }
    }
    if damaged && rotated.is_none() {
        return Err(VerifyError::KeyRecordDamaged);
    }

    // 3. The metadata signature, by exactly the acceptable key.
    let (seq, key) = rotated
        .as_ref()
        .map(|(s, k, _)| (*s, k.clone()))
        .unwrap_or(current);
    match key.verify(metadata, &sig) {
        Ok(()) => {}
        Err(SigFailure::Invalid) => return Err(VerifyError::BadSignature),
        Err(SigFailure::OtherKey) if rejected => return Err(VerifyError::RotationNotRootSigned),
        Err(SigFailure::OtherKey) => return Err(VerifyError::UnknownKey),
    }
    let release = metadata::parse(metadata).map_err(VerifyError::Metadata)?;
    Ok(Verified {
        release,
        signer: Signer {
            fingerprint: key.fingerprint(),
            short: key.short(),
            seq,
        },
        new_key_state: rotated.map(|(seq, k, r)| KeyState {
            seq,
            release: k.base64().to_string(),
            statement: r.statement.clone(),
            signature: r.signature.clone(),
        }),
        trusted_comment: sig.trusted_comment().to_string(),
    })
}

/// Whether verified metadata is current.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Freshness {
    Fresh,
    /// Past `expires`: "can't confirm this is the newest information". Never installable.
    Expired,
    /// The clock is earlier than the signing date: "system clock looks wrong", not "expired".
    ClockBehind,
}

pub fn freshness(release: &Release, now: Secs) -> Freshness {
    if now + CLOCK_SKEW < release.date {
        Freshness::ClockBehind
    } else if now > release.expires {
        Freshness::Expired
    } else {
        Freshness::Fresh
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::keys::tests::TestKey;
    use crate::metadata::tests::sample;

    pub(crate) struct World {
        pub root: TestKey,
        pub release: TestKey,
        pub anchors: Anchors,
    }

    pub(crate) fn world() -> World {
        let (root, release) = (TestKey::new(), TestKey::new());
        let anchors = Anchors {
            root: root.key(),
            release: release.key(),
            release_seq: 0,
        };
        World {
            root,
            release,
            anchors,
        }
    }

    /// `sample()` with key rotations added.
    fn with_rotations(rot: &[(String, String)]) -> String {
        let list: Vec<String> = rot
            .iter()
            .map(|(st, sig)| {
                format!(
                    "{{\"statement\":{},\"signature\":{}}}",
                    serde_json::to_string(st).expect("s"),
                    serde_json::to_string(sig).expect("s")
                )
            })
            .collect();
        sample("1.3.0", "stable").replacen(
            "\"schema\": 1,",
            &format!("\"schema\": 1, \"key_rotations\": [{}],", list.join(",")),
            1,
        )
    }

    #[test]
    fn a_valid_signature_by_the_release_key_is_accepted() {
        let w = world();
        let meta = sample("1.3.0", "stable");
        let sig = w.release.sign(meta.as_bytes());
        let v = verify(meta.as_bytes(), Some(&sig), &w.anchors, &KeyRecord::None).expect("valid");
        assert_eq!(v.release.version.to_string(), "1.3.0");
        assert_eq!(v.signer.fingerprint, w.release.key().fingerprint());
        assert_eq!(v.new_key_state, None);
        assert!(v.trusted_comment.contains("latest.json"));
    }

    #[test]
    fn invalid_and_missing_signatures_are_rejected() {
        let w = world();
        let meta = sample("1.3.0", "stable");
        let sig = w.release.sign(meta.as_bytes());
        let tampered = meta.replace("1.3.0", "1.3.1");
        assert_eq!(
            verify(
                tampered.as_bytes(),
                Some(&sig),
                &w.anchors,
                &KeyRecord::None
            ),
            Err(VerifyError::BadSignature)
        );
        assert_eq!(
            verify(meta.as_bytes(), None, &w.anchors, &KeyRecord::None),
            Err(VerifyError::MissingSignature)
        );
        assert_eq!(
            verify(meta.as_bytes(), Some("  \n"), &w.anchors, &KeyRecord::None),
            Err(VerifyError::MissingSignature)
        );
        assert_eq!(
            verify(
                meta.as_bytes(),
                Some("untrusted comment: x\ngarbage\n"),
                &w.anchors,
                &KeyRecord::None
            ),
            Err(VerifyError::MalformedSignature)
        );
        // Signed by a stranger, or by the root key (which signs only rotations).
        let stranger = TestKey::new().sign(meta.as_bytes());
        assert_eq!(
            verify(
                meta.as_bytes(),
                Some(&stranger),
                &w.anchors,
                &KeyRecord::None
            ),
            Err(VerifyError::UnknownKey)
        );
        let by_root = w.root.sign(meta.as_bytes());
        assert_eq!(
            verify(
                meta.as_bytes(),
                Some(&by_root),
                &w.anchors,
                &KeyRecord::None
            ),
            Err(VerifyError::UnknownKey)
        );
        // A correctly signed file that isn't valid metadata is still rejected.
        let junk = b"{\"schema\":1}";
        let sig = w.release.sign(junk);
        assert!(matches!(
            verify(junk, Some(&sig), &w.anchors, &KeyRecord::None),
            Err(VerifyError::Metadata(_))
        ));
    }

    #[test]
    fn a_rotation_signed_only_by_the_outgoing_release_key_is_rejected() {
        let w = world();
        let attacker = TestKey::new();
        let st = rotation_statement(1, attacker.key().base64());
        // The stolen release key signs "the release key is now the attacker's" and the metadata.
        let meta = with_rotations(&[(st.clone(), w.release.sign(st.as_bytes()))]);
        let sig = attacker.sign(meta.as_bytes());
        assert_eq!(
            verify(meta.as_bytes(), Some(&sig), &w.anchors, &KeyRecord::None),
            Err(VerifyError::RotationNotRootSigned)
        );
    }

    #[test]
    fn a_root_signed_rotation_is_accepted_and_retires_the_old_key() {
        let w = world();
        let next = TestKey::new();
        let st = rotation_statement(1, next.key().base64());
        let meta = with_rotations(&[(st.clone(), w.root.sign(st.as_bytes()))]);
        let v = verify(
            meta.as_bytes(),
            Some(&next.sign(meta.as_bytes())),
            &w.anchors,
            &KeyRecord::None,
        )
        .expect("rotated");
        let state = v.new_key_state.expect("persist");
        assert_eq!(state.seq, 1);
        assert_eq!(
            state.statement, st,
            "the root-signed statement is kept with the key"
        );
        assert_eq!(v.signer.fingerprint, next.key().fingerprint());
        // With the rotation known, the old release key no longer signs anything acceptable.
        let plain = sample("1.3.1", "stable");
        assert_eq!(
            verify(
                plain.as_bytes(),
                Some(&w.release.sign(plain.as_bytes())),
                &w.anchors,
                &KeyRecord::Known(state.clone())
            ),
            Err(VerifyError::UnknownKey)
        );
        let ok = verify(
            plain.as_bytes(),
            Some(&next.sign(plain.as_bytes())),
            &w.anchors,
            &KeyRecord::Known(state.clone()),
        )
        .expect("new key");
        assert_eq!(ok.signer.seq, 1);
        assert_eq!(ok.new_key_state, None, "already persisted");
        // While a rotation is in the file, the outgoing key can't sign the metadata either.
        assert_eq!(
            verify(
                meta.as_bytes(),
                Some(&w.release.sign(meta.as_bytes())),
                &w.anchors,
                &KeyRecord::None
            ),
            Err(VerifyError::UnknownKey)
        );
    }

    #[test]
    fn stale_rotations_never_roll_the_key_back() {
        let w = world();
        let (k1, k2) = (TestKey::new(), TestKey::new());
        let s1 = rotation_statement(1, k1.key().base64());
        let s2 = rotation_statement(2, k2.key().base64());
        let both = with_rotations(&[
            (s1.clone(), w.root.sign(s1.as_bytes())),
            (s2.clone(), w.root.sign(s2.as_bytes())),
        ]);
        // The highest sequence wins.
        let v = verify(
            both.as_bytes(),
            Some(&k2.sign(both.as_bytes())),
            &w.anchors,
            &KeyRecord::None,
        )
        .expect("k2");
        assert_eq!(v.new_key_state.as_ref().map(|s| s.seq), Some(2));
        // A client already on seq 2 ignores a replayed seq-1 statement.
        let state = v.new_key_state.expect("state");
        let old = with_rotations(&[(s1.clone(), w.root.sign(s1.as_bytes()))]);
        assert_eq!(
            verify(
                old.as_bytes(),
                Some(&k1.sign(old.as_bytes())),
                &w.anchors,
                &KeyRecord::Known(state.clone())
            ),
            Err(VerifyError::UnknownKey)
        );
        // Malformed statements are errors, not silently skipped.
        let bad = "jettyterm-release-key-rotation-v1\nseq: x\n".to_string();
        let m = with_rotations(&[(bad.clone(), w.root.sign(bad.as_bytes()))]);
        assert!(matches!(
            verify(
                m.as_bytes(),
                Some(&w.release.sign(m.as_bytes())),
                &w.anchors,
                &KeyRecord::None
            ),
            Err(VerifyError::RotationMalformed(_))
        ));
    }

    #[test]
    fn freshness_distinguishes_expired_from_a_wrong_clock() {
        let r = metadata::parse(sample("1.3.0", "stable").as_bytes()).expect("r");
        assert_eq!(freshness(&r, r.date), Freshness::Fresh);
        assert_eq!(freshness(&r, r.expires), Freshness::Fresh);
        assert_eq!(freshness(&r, r.expires + 1), Freshness::Expired);
        assert_eq!(
            freshness(&r, r.date - CLOCK_SKEW),
            Freshness::Fresh,
            "small skew is fine"
        );
        assert_eq!(
            freshness(&r, r.date - CLOCK_SKEW - 1),
            Freshness::ClockBehind
        );
        assert_eq!(
            freshness(&r, 0),
            Freshness::ClockBehind,
            "clock reset to 1970"
        );
    }

    /// M2: the remembered rotation is checked against the root key; an edited record can't add a key, and a damaged
    /// one never makes the retired key trusted again.
    #[test]
    fn a_remembered_rotation_is_root_checked_and_a_damaged_record_fails_closed() {
        let w = world();
        let next = TestKey::new();
        let st = rotation_statement(1, next.key().base64());
        let rot = w.root.sign(st.as_bytes());
        let state = KeyState {
            seq: 1,
            release: next.key().base64().to_string(),
            statement: st.clone(),
            signature: rot.clone(),
        };
        let plain = sample("1.3.1", "stable");
        let by_old = w.release.sign(plain.as_bytes());
        let by_next = next.sign(plain.as_bytes());
        assert!(
            verify(
                plain.as_bytes(),
                Some(&by_next),
                &w.anchors,
                &KeyRecord::Known(state.clone())
            )
            .is_ok()
        );
        // Edited record: an attacker's key with the real statement, or a self-signed statement.
        let attacker = TestKey::new();
        let forged = KeyState {
            release: attacker.key().base64().to_string(),
            ..state.clone()
        };
        let by_attacker = attacker.sign(plain.as_bytes());
        for rec in [
            KeyRecord::Known(forged),
            KeyRecord::Known(KeyState {
                release: attacker.key().base64().to_string(),
                statement: rotation_statement(1, attacker.key().base64()),
                signature: attacker.sign(rotation_statement(1, attacker.key().base64()).as_bytes()),
                seq: 1,
            }),
            KeyRecord::Damaged,
        ] {
            assert_eq!(
                verify(plain.as_bytes(), Some(&by_attacker), &w.anchors, &rec),
                Err(VerifyError::KeyRecordDamaged),
                "{rec:?}"
            );
            assert_eq!(
                verify(plain.as_bytes(), Some(&by_old), &w.anchors, &rec),
                Err(VerifyError::KeyRecordDamaged),
                "the retired key is not trusted again: {rec:?}"
            );
        }
        // Damaged, but the data carries the root-signed statement: accepted, and the record is re-learnt.
        let with = with_rotations(&[(st.clone(), rot)]);
        let v = verify(
            with.as_bytes(),
            Some(&next.sign(with.as_bytes())),
            &w.anchors,
            &KeyRecord::Damaged,
        )
        .expect("re-learn");
        assert_eq!(v.new_key_state, Some(state));
    }

    #[test]
    fn the_root_key_can_never_become_the_release_key() {
        let w = world();
        let st = rotation_statement(1, w.root.key().base64());
        let meta = with_rotations(&[(st.clone(), w.root.sign(st.as_bytes()))]);
        assert!(matches!(
            verify(
                meta.as_bytes(),
                Some(&w.root.sign(meta.as_bytes())),
                &w.anchors,
                &KeyRecord::None
            ),
            Err(VerifyError::RotationMalformed(_))
        ));
    }
}
