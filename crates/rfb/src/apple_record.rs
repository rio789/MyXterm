//! Experimental Apple Screen Sharing record protection for security types 33 and 36.
//!
//! This is legacy AES-128-CBC with a plaintext SHA-1 trailer. It is neither TLS nor a keyed MAC. Each direction owns
//! its own sequence and CBC state. Any malformed or unauthenticated record terminates the connection.

use aes::Aes128;
use aes::cipher::{BlockCipherDecrypt, KeyInit};
use cbc::cipher::{BlockModeDecrypt, BlockModeEncrypt, KeyIvInit, block_padding::NoPadding};
use sha1::{Digest, Sha1};
use subtle::ConstantTimeEq;
use zeroize::{Zeroize, Zeroizing};

const BLOCK: usize = 16;
const TRAILER: usize = 20;
const BODY_PREFIX: usize = 2;
const OVERHEAD: usize = BODY_PREFIX + TRAILER;
const MAX_CIPHERTEXT: usize = (u16::MAX as usize / BLOCK) * BLOCK;
pub const MAX_BODY: usize = MAX_CIPHERTEXT - OVERHEAD;

type CbcEncryptor = cbc::Encryptor<Aes128>;
type CbcDecryptor = cbc::Decryptor<Aes128>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordError {
    BodyTooLarge,
    OutputTooSmall,
    InvalidLength,
    InvalidBodyLength,
    Integrity,
    SequenceExhausted,
}

/// One half of the bidirectional record stream. Construct separate instances for send and receive.
pub struct RecordCipher {
    key: Zeroizing<[u8; 16]>,
    iv: [u8; 16],
    sequence: u32,
}

impl RecordCipher {
    pub fn new(key: [u8; 16], iv: [u8; 16]) -> RecordCipher {
        RecordCipher {
            key: Zeroizing::new(key),
            iv,
            sequence: 0,
        }
    }

    /// Opens the profile's AES-ECB wrapped record key and IV, then creates independent directions.
    pub fn from_rekey(
        wrapping_key: [u8; 16],
        encrypted_key: &[u8; 16],
        encrypted_iv: &[u8; 16],
    ) -> Result<(RecordCipher, RecordCipher), RecordError> {
        let wrapping_key = Zeroizing::new(wrapping_key);
        let key = Zeroizing::new(aes_ecb_decrypt(&wrapping_key, encrypted_key)?);
        let iv = Zeroizing::new(aes_ecb_decrypt(&wrapping_key, encrypted_iv)?);
        Ok((RecordCipher::new(*key, *iv), RecordCipher::new(*key, *iv)))
    }

    /// Applies a subsequent rekey using the current content key as the next wrapping key.
    /// The direction's record sequence remains monotonic across key changes.
    pub fn rekey(
        &mut self,
        encrypted_key: &[u8; 16],
        encrypted_iv: &[u8; 16],
    ) -> Result<(), RecordError> {
        let next_key = Zeroizing::new(aes_ecb_decrypt(&self.key, encrypted_key)?);
        let next_iv = Zeroizing::new(aes_ecb_decrypt(&self.key, encrypted_iv)?);
        self.key.copy_from_slice(&next_key[..]);
        self.iv.copy_from_slice(&next_iv[..]);
        Ok(())
    }

    /// Writes one `u16 ciphertext_len || ciphertext` record. `out` is unchanged on error.
    pub fn seal(&mut self, body: &[u8], out: &mut Vec<u8>) -> Result<(), RecordError> {
        if body.len() > MAX_BODY {
            return Err(RecordError::BodyTooLarge);
        }
        let next_sequence = self
            .sequence
            .checked_add(1)
            .ok_or(RecordError::SequenceExhausted)?;
        let base_len = OVERHEAD
            .checked_add(body.len())
            .ok_or(RecordError::BodyTooLarge)?;
        let remainder = base_len
            .checked_rem(BLOCK)
            .ok_or(RecordError::InvalidLength)?;
        let filler_len = BLOCK
            .checked_sub(remainder)
            .and_then(|n| n.checked_rem(BLOCK))
            .ok_or(RecordError::InvalidLength)?;
        let plain_len = base_len
            .checked_add(filler_len)
            .ok_or(RecordError::BodyTooLarge)?;
        let record_len = 2usize
            .checked_add(plain_len)
            .ok_or(RecordError::BodyTooLarge)?;
        let wire_len = u16::try_from(plain_len).map_err(|_| RecordError::BodyTooLarge)?;

        let mut plaintext = Zeroizing::new(vec![0u8; plain_len]);
        plaintext[..2].copy_from_slice(
            &u16::try_from(body.len())
                .map_err(|_| RecordError::BodyTooLarge)?
                .to_be_bytes(),
        );
        let body_end = BODY_PREFIX
            .checked_add(body.len())
            .ok_or(RecordError::BodyTooLarge)?;
        plaintext[BODY_PREFIX..body_end].copy_from_slice(body);
        let digest_at = plain_len
            .checked_sub(TRAILER)
            .ok_or(RecordError::BodyTooLarge)?;
        let digest = trailer(self.sequence, &plaintext[..digest_at]);
        plaintext[digest_at..].copy_from_slice(&digest);

        let cipher = CbcEncryptor::new_from_slices(self.key.as_ref(), &self.iv)
            .map_err(|_| RecordError::InvalidLength)?;
        cipher
            .encrypt_padded::<NoPadding>(&mut plaintext, plain_len)
            .map_err(|_| RecordError::InvalidLength)?;

        let next_iv_at = plain_len
            .checked_sub(BLOCK)
            .ok_or(RecordError::InvalidLength)?;
        let next_iv: [u8; 16] = plaintext[next_iv_at..]
            .try_into()
            .map_err(|_| RecordError::InvalidLength)?;
        out.try_reserve(record_len)
            .map_err(|_| RecordError::OutputTooSmall)?;
        out.extend_from_slice(&wire_len.to_be_bytes());
        out.extend_from_slice(&plaintext);
        self.iv = next_iv;
        self.sequence = next_sequence;
        Ok(())
    }

    /// Opens exactly one framed record and writes its body to `out`.
    pub fn open(&mut self, record: &[u8], out: &mut Vec<u8>) -> Result<(), RecordError> {
        let ciphertext_len = usize::from(u16::from_be_bytes([
            *record.first().ok_or(RecordError::InvalidLength)?,
            *record.get(1).ok_or(RecordError::InvalidLength)?,
        ]));
        let ciphertext = record.get(2..).ok_or(RecordError::InvalidLength)?;
        if ciphertext_len == 0
            || ciphertext_len > MAX_CIPHERTEXT
            || ciphertext_len % BLOCK != 0
            || ciphertext.len() != ciphertext_len
            || ciphertext_len < BLOCK * 2
        {
            return Err(RecordError::InvalidLength);
        }
        let next_sequence = self
            .sequence
            .checked_add(1)
            .ok_or(RecordError::SequenceExhausted)?;
        let iv_at = ciphertext_len
            .checked_sub(BLOCK)
            .ok_or(RecordError::InvalidLength)?;
        let next_iv: [u8; 16] = ciphertext
            .get(iv_at..)
            .ok_or(RecordError::InvalidLength)?
            .try_into()
            .map_err(|_| RecordError::InvalidLength)?;

        let mut plaintext = Zeroizing::new(ciphertext.to_vec());
        let cipher = CbcDecryptor::new_from_slices(self.key.as_ref(), &self.iv)
            .map_err(|_| RecordError::InvalidLength)?;
        cipher
            .decrypt_padded::<NoPadding>(&mut plaintext)
            .map_err(|_| RecordError::InvalidLength)?;

        let body_len = usize::from(u16::from_be_bytes([
            *plaintext.first().ok_or(RecordError::InvalidBodyLength)?,
            *plaintext.get(1).ok_or(RecordError::InvalidBodyLength)?,
        ]));
        if body_len > MAX_BODY {
            return Err(RecordError::InvalidBodyLength);
        }
        let body_end = BODY_PREFIX
            .checked_add(body_len)
            .ok_or(RecordError::InvalidBodyLength)?;
        let digest_at = plaintext
            .len()
            .checked_sub(TRAILER)
            .ok_or(RecordError::InvalidBodyLength)?;
        let base_len = OVERHEAD
            .checked_add(body_len)
            .ok_or(RecordError::InvalidBodyLength)?;
        let remainder = base_len
            .checked_rem(BLOCK)
            .ok_or(RecordError::InvalidBodyLength)?;
        let filler_len = BLOCK
            .checked_sub(remainder)
            .and_then(|n| n.checked_rem(BLOCK))
            .ok_or(RecordError::InvalidBodyLength)?;
        if body_end.checked_add(filler_len) != Some(digest_at) {
            return Err(RecordError::InvalidBodyLength);
        }
        let expected = trailer(self.sequence, &plaintext[..digest_at]);
        if expected
            .as_slice()
            .ct_eq(&plaintext[digest_at..])
            .unwrap_u8()
            != 1
        {
            return Err(RecordError::Integrity);
        }

        out.try_reserve(body_len)
            .map_err(|_| RecordError::OutputTooSmall)?;
        out.extend_from_slice(&plaintext[BODY_PREFIX..body_end]);
        self.iv = next_iv;
        self.sequence = next_sequence;
        Ok(())
    }
}

impl Drop for RecordCipher {
    fn drop(&mut self) {
        self.iv.zeroize();
        self.sequence.zeroize();
    }
}

fn trailer(sequence: u32, data: &[u8]) -> [u8; TRAILER] {
    let mut hash = Sha1::new();
    hash.update(sequence.to_be_bytes());
    hash.update(data);
    hash.finalize().into()
}

fn aes_ecb_decrypt(key: &[u8; 16], input: &[u8; 16]) -> Result<[u8; 16], RecordError> {
    let cipher = Aes128::new_from_slice(key).map_err(|_| RecordError::InvalidLength)?;
    let mut block = aes::Block::default();
    block.copy_from_slice(input);
    cipher.decrypt_block(&mut block);
    Ok(block.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair() -> (RecordCipher, RecordCipher) {
        (
            RecordCipher::new([0x31; 16], [0x72; 16]),
            RecordCipher::new([0x31; 16], [0x72; 16]),
        )
    }

    #[test]
    fn records_keep_direction_state_across_messages() {
        let (mut send, mut receive) = pair();
        let mut first = Vec::new();
        let mut second = Vec::new();
        send.seal(b"first", &mut first).unwrap();
        send.seal(b"second", &mut second).unwrap();
        let mut opened = Vec::new();
        receive.open(&first, &mut opened).unwrap();
        assert_eq!(opened, b"first");
        opened.clear();
        receive.open(&second, &mut opened).unwrap();
        assert_eq!(opened, b"second");
    }

    #[test]
    fn lengths_and_integrity_fail_closed_without_advancing_state() {
        let (mut send, mut receive) = pair();
        let mut record = Vec::new();
        send.seal(b"payload", &mut record).unwrap();

        for malformed in [&[][..], &[0, 0][..], &[0, 15][..]] {
            assert_eq!(
                receive.open(malformed, &mut Vec::new()),
                Err(RecordError::InvalidLength)
            );
        }

        let mut corrupt = record.clone();
        let last = corrupt.len() - 1;
        corrupt[last] ^= 1;
        assert_eq!(
            receive.open(&corrupt, &mut Vec::new()),
            Err(RecordError::Integrity)
        );

        let mut opened = Vec::new();
        receive.open(&record, &mut opened).unwrap();
        assert_eq!(opened, b"payload");
    }

    #[test]
    fn rejects_oversized_bodies_without_modifying_output() {
        let (mut cipher, _) = pair();
        let mut output = vec![7, 8];
        assert_eq!(
            cipher.seal(&vec![0; MAX_BODY + 1], &mut output),
            Err(RecordError::BodyTooLarge)
        );
        assert_eq!(output, [7, 8]);
    }

    #[test]
    fn rekey_uses_aes_ecb_known_answer_and_independent_directions() {
        let wrapping_key = [
            0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d,
            0x0e, 0x0f,
        ];
        let encrypted = [
            0x69, 0xc4, 0xe0, 0xd8, 0x6a, 0x7b, 0x04, 0x30, 0xd8, 0xcd, 0xb7, 0x80, 0x70, 0xb4,
            0xc5, 0x5a,
        ];
        let (mut send, mut receive) =
            RecordCipher::from_rekey(wrapping_key, &encrypted, &encrypted).unwrap();
        let mut record = Vec::new();
        send.seal(b"rekeyed", &mut record).unwrap();
        let mut body = Vec::new();
        receive.open(&record, &mut body).unwrap();
        assert_eq!(body, b"rekeyed");
    }

    #[test]
    fn subsequent_rekey_rotates_key_and_iv_without_resetting_sequence() {
        let wrapping_key = [
            0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d,
            0x0e, 0x0f,
        ];
        let encrypted = [
            0x69, 0xc4, 0xe0, 0xd8, 0x6a, 0x7b, 0x04, 0x30, 0xd8, 0xcd, 0xb7, 0x80, 0x70, 0xb4,
            0xc5, 0x5a,
        ];
        let (mut send, mut receive) =
            RecordCipher::from_rekey(wrapping_key, &encrypted, &encrypted).unwrap();
        let mut first = Vec::new();
        send.seal(b"before", &mut first).unwrap();
        receive.open(&first, &mut Vec::new()).unwrap();

        send.rekey(&encrypted, &encrypted).unwrap();
        receive.rekey(&encrypted, &encrypted).unwrap();
        assert_eq!(send.sequence, 1);
        assert_eq!(receive.sequence, 1);

        let mut next = Vec::new();
        send.seal(b"after", &mut next).unwrap();
        let mut opened = Vec::new();
        receive.open(&next, &mut opened).unwrap();
        assert_eq!(opened, b"after");
    }
}
