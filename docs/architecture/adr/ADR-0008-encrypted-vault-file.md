# ADR-0008: Opt-in encrypted vault file (format v1)

Status: **Accepted** · 2026-11-28 · feature VAULT-002 · design review: VAULT-R1 (vault security review, round 1)

> [VAULT-105](ADR-0015-device-credentials.md) starts with an empty device-local index and leaves
> prior stores unread and unchanged. Portable builds keep credentials on the device only.
> The optional vault file is unavailable in portable mode and cannot serve as a VAULT-105 fallback.

## Context
ADR-0003 keeps every secret in the OS store (macOS Keychain, Windows Credential Manager, Linux Secret Service) and
has no file fallback. That leaves two groups without a good answer:
- Linux and headless users with no Secret Service at all. Today secret storage simply fails for them (REG-022).
- Windows and Linux users who want more than a per-user store. Credential Manager and Secret Service release items to
  any process of the same user while the session is logged in; neither is per-app.

The engineering rules said "Never store secrets outside the OS keychain", and REG-032 forbade "reversible app-level
encryption". VAULT-002 already planned an opt-in vault file, so the rules and the plan contradicted each other.

## Decision
1. **A user may opt in to an encrypted vault file instead of the OS store, per profile.** The OS store stays the
   default on every OS. The vault is suggested (never chosen automatically) on Linux when no Secret Service answers,
   and offered in Settings → Security with a one-line trade-off.
2. **The rule now reads** (ENGINEERING_RULES §5, the same meaning in REG-032, VAULT-101 and VAULT-002): *Secrets are
   stored only in the OS keychain or in the user's own encrypted vault file (opt-in, key derived from a master password
   that is never stored). No plaintext, no key stored beside the data, no silent fallback between stores.*
3. **Conditions** (all required):
   - Explicit opt-in. A missing or locked keyring never creates a vault by itself.
   - One active store per profile, recorded in the index. A credential missing from the active store is an error; the
     app never looks in the other store. If the index says "vault" and the file is gone, that is an error state.
   - The master password and anything derived from it are never written anywhere. The only exception is a device key
     for biometric unlock, kept in the OS store, enabled separately by the user, and only on builds where the OS can
     really bind it to biometrics (signed macOS builds; Windows Hello).
   - No recovery: a forgotten master password loses the vault. The opt-in step says so and asks for the password twice.
     Resetting the vault removes secrets only (REG-048).
   - Policy-lockable: an administrator can forbid the vault file or raise the minimum KDF parameters.
4. **Format**: our own small container from standard constructions, specified byte for byte in
   [`docs/security/VAULT_FORMAT.md`](../../security/VAULT_FORMAT.md):
   master password → NFC → Argon2id → KEK, which wraps a random data key (DK) with XChaCha20-Poly1305 (password slot;
   optional device slots wrap the same DK); the DK encrypts **the whole credential table as one AEAD message** with the
   full header as associated data, padded to 4 KiB. A password change creates a new DK and a new salt. No new
   primitive, no new mode; every primitive is pinned by known-answer tests and the whole file by a vector that an
   independent implementation rebuilds byte for byte.
5. **Crates**: RustCrypto `argon2` 0.6 (already in `Cargo.lock` through `ssh-key`; `zeroize` feature) and
   `chacha20poly1305` 0.11 (`zeroize` feature), `crc32fast`, `unicode-normalization`, `getrandom`, `zeroize`. All are
   MIT OR Apache-2.0 (unicode-normalization adds Unicode-3.0, already on the allow-list), so `deny.toml` is unchanged.
   Audit status, stated as it is: an earlier release of `chacha20poly1305` had a security review by NCC Group
   (February 2020, no significant findings); RustCrypto `argon2` has no public audit that we know of. VAULT-002 says
   "widely used, reviewed crates", not "audited crates".
6. **Code layout**: the format is a pure crate, `crates/vault-format` (`myxterm-vault-format`): no file IO, no clock,
   no globals, `#![forbid(unsafe_code)]`, randomness injected. The file store, locking state machine and migration
   (phase 2) live in `crates/vault` on top of it.

## Alternatives considered
- **`age` (passphrase recipient).** Published spec, test vectors and a stock CLI for recovery. Rejected: its
  passphrase mode uses scrypt, not Argon2id; the format forbids mixing a passphrase stanza with any other recipient,
  so a device slot for biometric unlock is impossible in the same file; and it has no authenticated place for a vault
  id or a generation counter (rollback and conflict detection). We compensate for the lost recovery path by
  publishing the format and the test vector, and later a `myxterm vault dump --verify` that prints no secret.
- **KDBX4 (KeePass format).** Interoperable, but an XML payload and a large parser for little gain, and users who want
  a KeePass database can already use one through VAULT-102 (KeePassXC as a credential source). Rejected.
- **OS keychain only (status quo).** Simplest, and on macOS the stronger choice: the Keychain binds items to the app
  and to the login secret. But it leaves Linux users without Secret Service with no secret storage at all, and on
  Windows and Linux it gives no protection from other processes of the same user. Kept as the default, not as the
  only option.
- **Per-entry encryption.** Rejected: someone who can write the file could delete entries, restore an old value of
  one entry or combine entries from two versions, and each piece would still authenticate.
- **Keep the DK on password change (re-wrap only).** Rejected: an old copy of the file plus the old password yields
  the DK, which would open every later file.

## Consequences
- The vault file is **not** a security upgrade over the macOS Keychain and is never described as one. The threat
  model ([`docs/security/VAULT_THREAT_MODEL.md`](../../security/VAULT_THREAT_MODEL.md)) lists what it adds (offline
  guessing after file theft, copies that live forever in backups, sync conflicts, rollback) and the one real gain
  (same-user malware while the vault is locked, on Windows and Linux).
- Old copies of the file (backups, sync history) still open with the password that was current when they were made.
  After a suspected master-password leak the user must rotate the stored passwords, not only the master password.
- One damaged file loses all secrets, so phase 2 needs atomic writes, one backup copy and a clear damaged-versus-
  wrong-password distinction (the format already provides the latter).
- Before the vault file ships: fuzzing of the parser in CI, a crash-during-write test on all three OSes, a plaintext
  scan, a test that the KDF never runs on the UI thread, the app-level unlock surface and the master-password input
  fixes (VAULT-R1 B4, B5).

## Verification status (2026-11-28)
- Format crate (phase 1): known-answer tests (RFC 9106 Argon2id, also through the caller-owned-memory path the format
  uses; XChaCha20-Poly1305 IETF draft; CRC-32; NFC; the normaliser's Unicode version pinned), tamper, truncation and
  rekey tests, every header bit flipped with the checksum recomputed, a property test and three libFuzzer targets: all
  run on macOS (M1 Pro). The KDF floor is proven through the public API by a separate package built without the test
  hooks (`crates/vault-format/floor-check`). Windows and Linux: CI runs the unit tests; not verified locally.
- Second implementation: `verify_vector.py` (argon2-cffi, libsodium via PyNaCl) rebuilds the full-file vector byte
  for byte and reads it back. It runs in CI on every push and pull request (security workflow, `vault-vector` job,
  hash-pinned wheels) and was run by hand on the dev Mac on 2026-11-28.
- Fuzzing: time-boxed in CI (security workflow, `vault-fuzz` job; the corpus is cached between runs). A longer run is
  still required before release.
- KDF timings on the dev Mac: [`docs/performance/VAULT_KDF.md`](../../performance/VAULT_KDF.md). Windows and Linux:
  not measured (CI prints them, non-gating).
- Not done: everything from phase 2 on (file store, locking, UI, biometrics, migration).
