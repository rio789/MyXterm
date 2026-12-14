//! Shared test helpers: a deterministic RNG, small KDF parameters and header surgery.

#![allow(dead_code)]

use jettyterm_vault_format::{Error, KdfParams, Rng};

/// SplitMix64: deterministic, for test vectors only.
pub struct SeqRng(pub u64);

impl Rng for SeqRng {
    fn fill(&mut self, buf: &mut [u8]) -> Result<(), Error> {
        for chunk in buf.chunks_mut(8) {
            self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            z ^= z >> 31;
            chunk.copy_from_slice(&z.to_le_bytes()[..chunk.len()]);
        }
        Ok(())
    }
}

/// 64 KiB, one pass: fast, far below the floor. Tests only.
pub fn small() -> KdfParams {
    KdfParams::insecure_for_tests(64, 1, 1)
}

pub const PASSWORD: &str = "correct horse battery staple";

/// Header length field (offset of the CRC).
pub fn header_len(bytes: &[u8]) -> usize {
    usize::from(u16::from_le_bytes([bytes[10], bytes[11]]))
}

/// Recompute the header CRC after editing header bytes.
pub fn fix_crc(bytes: &mut [u8]) {
    let n = header_len(bytes);
    let crc = crc32fast::hash(&bytes[..n]);
    bytes[n..n + 4].copy_from_slice(&crc.to_le_bytes());
}

/// Field offsets of a v1 file (VAULT_FORMAT.md §3–4).
pub mod off {
    pub const FORMAT: usize = 8;
    pub const HEADER_LEN: usize = 10;
    pub const SUITE: usize = 12;
    pub const SLOT_COUNT: usize = 13;
    pub const VAULT_ID: usize = 14;
    pub const KEY_ID: usize = 30;
    pub const GENERATION: usize = 46;
    pub const SLOT0: usize = 54;
    pub const M_KIB: usize = 55;
    pub const T: usize = 59;
    pub const P: usize = 63;
    pub const SALT: usize = 64;
    pub const PW_NONCE: usize = 96;
    pub const PW_WRAPPED: usize = 120;
    /// First device slot.
    pub const DEV0: usize = 168;
    pub const DEV_LEN: usize = 89;
}
