//! Whole-file open with the master password. Limits keep the KDF at ≤ 1 MiB and 2 passes per input, so a mutated
//! header can reach the KDF and the AEAD without exhausting memory or time. Must never panic; only the unmodified
//! seed may open.

#![no_main]

use libfuzzer_sys::fuzz_target;
use jettyterm_vault_format::{Limits, open_with_limits};

/// The password of the seed `seeds/small_params.bin`.
const PASSWORD: &str = "fuzz";

fuzz_target!(|data: &[u8]| {
    let limits = Limits {
        max_m_kib: 1024,
        max_t: 2,
        max_p: 2,
        max_file_len: 1 << 20,
    };
    let _ = open_with_limits(data, PASSWORD, &limits);
});
