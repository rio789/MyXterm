//! Full-file test vector (format v1, real floor parameters: 64 MiB, t = 3, p = 1).
//!
//! The vector is built with a fixed RNG and pinned in `tests/vectors/v1.bin`; its inputs (including every random
//! value the writer drew) are in `tests/vectors/v1.json`. `tests/vectors/verify_vector.py` rebuilds the file from
//! the JSON with independent implementations (argon2-cffi, libsodium via PyNaCl, zlib) and decrypts it, so the format
//! is checked by a second implementation.
//!
//! Regenerate (only when the format changes on purpose): `MYXTERM_WRITE_VAULT_VECTORS=1 cargo nextest run -p
//! jettyterm-vault-format --test vector`.

mod common;

use common::{SeqRng, header_len, off};
use jettyterm_vault_format::{self as vf, DeviceKey, KdfParams};
use std::path::PathBuf;

/// Decomposed "é" on purpose: the KDF input is the NFC form.
const PASSWORD: &str = "correct horse battery staple, cafe\u{301}";
const PAYLOAD: &[u8] =
    b"MyXterm vault format v1 test vector: this payload stands in for the credential table.\n";
const SEED: u64 = 0x4d59_5856_4155_4c54;

fn device_key() -> DeviceKey {
    let id: [u8; 16] = std::array::from_fn(|i| i as u8);
    let key: [u8; 32] = std::array::from_fn(|i| 0x20 + i as u8);
    DeviceKey::from_bytes(id, &key)
}

fn build() -> Vec<u8> {
    let mut rng = SeqRng(SEED);
    let (_, mut v) = vf::create(PASSWORD, KdfParams::LOW_MEMORY, &mut rng).expect("create");
    v.add_device_slot(&device_key(), PAYLOAD, &mut rng)
        .expect("device slot");
    v.seal(PAYLOAD, &mut rng).expect("seal")
}

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/vectors")
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// JSON string body with every non-ASCII character as a `\uXXXX` escape (the vector password is BMP-only).
fn json_escape(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii() {
                c.to_string()
            } else {
                format!("\\u{:04x}", c as u32)
            }
        })
        .collect()
}

fn json(bytes: &[u8]) -> String {
    let n = header_len(bytes);
    let body = n + 4;
    let dev = off::DEV0;
    let u32_at = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().expect("u32"));
    let field = |a: usize, len: usize| hex(&bytes[a..a + len]);
    let key = device_key();
    format!(
        r#"{{
  "description": "MyXterm vault format v1 full-file vector. Every value the writer drew from its RNG is listed, so a second implementation can rebuild the file byte for byte.",
  "password": "{password}",
  "kdf": {{ "algorithm": "argon2id", "version": 19, "m_kib": {m}, "t": {t}, "p": {p} }},
  "vault_id": "{vault_id}",
  "key_id": "{key_id}",
  "generation": {generation},
  "password_slot": {{ "salt": "{salt}", "wrap_nonce": "{pw_nonce}" }},
  "device_slot": {{ "id": "{dev_id}", "key": "{dev_key}", "wrap_nonce": "{dev_nonce}" }},
  "data_key": "{dk}",
  "payload": "{payload}",
  "payload_nonce": "{payload_nonce}",
  "file_len": {file_len}
}}
"#,
        password = json_escape(PASSWORD),
        m = u32_at(off::M_KIB),
        t = u32_at(off::T),
        p = bytes[off::P],
        vault_id = field(off::VAULT_ID, 16),
        key_id = field(off::KEY_ID, 16),
        generation = u64::from_le_bytes(
            bytes[off::GENERATION..off::GENERATION + 8]
                .try_into()
                .expect("u64")
        ),
        salt = field(off::SALT, 32),
        pw_nonce = field(off::PW_NONCE, 24),
        dev_id = field(dev + 1, 16),
        dev_key = hex(key.key_bytes()),
        dev_nonce = field(dev + 17, 24),
        dk = hex(&vf::open(bytes, PASSWORD)
            .expect("open")
            .0
            .data_key_for_tests()),
        payload = hex(PAYLOAD),
        payload_nonce = field(body, 24),
        file_len = bytes.len(),
    )
}

#[test]
fn full_file_vector() {
    let bytes = build();
    if std::env::var_os("MYXTERM_WRITE_VAULT_VECTORS").is_some() {
        std::fs::write(dir().join("v1.bin"), &bytes).expect("write bin");
        std::fs::write(dir().join("v1.json"), json(&bytes)).expect("write json");
    }
    let pinned = std::fs::read(dir().join("v1.bin")).expect("tests/vectors/v1.bin");
    assert_eq!(
        bytes, pinned,
        "the writer no longer produces the pinned vector"
    );
    assert_eq!(
        std::fs::read_to_string(dir().join("v1.json")).expect("json"),
        json(&pinned)
    );

    let info = vf::peek(&pinned).expect("peek");
    assert_eq!(info.generation, 3);
    assert_eq!(info.kdf, KdfParams::LOW_MEMORY);
    assert_eq!(info.device_slots, vec![*device_key().id()]);
    assert_eq!(&*vf::open(&pinned, PASSWORD).expect("password").1, PAYLOAD);
    assert_eq!(
        &*vf::open(&pinned, "correct horse battery staple, caf\u{e9}")
            .expect("NFC")
            .1,
        PAYLOAD
    );
    assert_eq!(
        &*vf::open_with_device_key(&pinned, &device_key())
            .expect("device")
            .1,
        PAYLOAD
    );
}

/// Fuzz seeds (`fuzz/seeds/`): a valid file with small parameters and password "fuzz" (within the fuzz targets'
/// limits, so mutations reach the KDF and the AEAD), and the v1 vector.
#[test]
fn fuzz_seeds() {
    let seeds = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fuzz/seeds");
    let mut rng = SeqRng(0x6675_7a7a);
    let (_, mut v) =
        vf::create("fuzz", KdfParams::insecure_for_tests(64, 1, 1), &mut rng).expect("create");
    v.add_device_slot(&device_key(), PAYLOAD, &mut rng)
        .expect("device slot");
    let small = v.seal(PAYLOAD, &mut rng).expect("seal");
    if std::env::var_os("MYXTERM_WRITE_VAULT_VECTORS").is_some() {
        std::fs::write(seeds.join("small_params.bin"), &small).expect("write seed");
        std::fs::copy(dir().join("v1.bin"), seeds.join("v1.bin")).expect("copy vector");
    }
    assert_eq!(
        std::fs::read(seeds.join("small_params.bin")).expect("seed"),
        small
    );
    assert_eq!(
        std::fs::read(seeds.join("v1.bin")).expect("seed"),
        std::fs::read(dir().join("v1.bin")).expect("v1")
    );
    let limits = vf::Limits {
        max_m_kib: 1024,
        max_t: 2,
        max_p: 2,
        max_file_len: 1 << 20,
    };
    let (_, payload) = vf::open_with_limits(&small, "fuzz", &limits).expect("seed opens");
    assert_eq!(&*payload, PAYLOAD);
}
