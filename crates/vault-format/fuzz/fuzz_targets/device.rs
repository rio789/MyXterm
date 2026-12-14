//! The paths without a KDF, so every input that passes the header checks reaches payload decryption cheaply:
//! `open_with_device_key` with the seed's device key, and `Unlocked::read` with the seed vault's data key. Must never
//! panic; only the unmodified seed may open.

#![no_main]

use libfuzzer_sys::fuzz_target;
use jettyterm_vault_format::{DeviceKey, Unlocked, open, open_with_device_key};
use std::sync::OnceLock;

/// `seeds/small_params.bin`: password "fuzz", one device slot with the key below.
const SEED: &[u8] = include_bytes!("../seeds/small_params.bin");

fn device_key() -> DeviceKey {
    let id: [u8; 16] = std::array::from_fn(|i| i as u8);
    let key: [u8; 32] = std::array::from_fn(|i| 0x20 + i as u8);
    DeviceKey::from_bytes(id, &key)
}

fn unlocked() -> &'static Unlocked {
    static VAULT: OnceLock<Unlocked> = OnceLock::new();
    VAULT.get_or_init(|| open(SEED, "fuzz").expect("seed opens").0)
}

fuzz_target!(|data: &[u8]| {
    let _ = open_with_device_key(data, &device_key());
    let _ = unlocked().read(data);
});
