# ADR-0015 — JettyTerm device credentials

**VAULT-105 · 2026-12-17 · Implemented · Partial platform verification**

## Decision

For each OS user on a device, JettyTerm keeps one random 256-bit master key in the existing
OS credential service, account `jettyterm.master.v1` (labelled `JettyTerm Master Key` on macOS and Linux). All local sessions share this key through
the credential store. Use a dedicated master-key account and a new credential index. No new password prompt
is required by JettyTerm. The OS may still request access.

Previously VAULT-101 created a keychain account per credential. VAULT-104 could also store key material
and a passphrase separately. Sharing a named credential already avoids duplication across sessions.
A single JSON item would require reading and rewriting unrelated secrets and exceed the current
2,560-byte record budget even for one large SSH key. Independent SQLite rows allow targeted reads,
transactional updates and one keychain item regardless of credential count.

## Storage and access

- Use device-local SQLite storage scoped to the OS user and profile. Installed builds may use the
  local profile database. Portable builds must keep the new index, encrypted records, provider trust,
  journals and temporary files outside the portable folder, in local per-user storage. Only the OS
  credential service holds the master key. Moving the portable folder carries sessions and settings
  without their credentials. Never offer a portable vault or fall back to one.
- New credentials have stable IDs that sessions can share. Keep only display
  hints in the searchable index. Opening a list or rendering the first frame must never unlock the store.
- Use a reviewed authenticated encryption implementation for each record. Store the format version,
  nonce, ciphertext and authentication tag. Never reuse a nonce under a key, including across profiles,
  concurrent writers and retries. Authenticate the profile ID, credential ID, record type and version
  as associated data. Encrypt the username, host scope, provider binding, consent policy and secret.
  Keep SSH key material and its optional passphrase independently addressable. Preserve imported key encryption.
- On demand, retrieve the key off the UI thread and decrypt only the requested credential's records.
  Check authenticated scope, destination security, consent, rejection state and index consistency before
  release. Retain explicit password reveal restrictions. Store external provider references and trust
  bindings encrypted. Never persist fetched external secrets. Changes to a shared credential apply to
  every referencing session. Serialize conflicting writes and reject stale edits.
- Keep the master key out of SQLite, logs, exports, backups and portable data. Clear transient secrets
  after use and any process-local key cache on lock or exit. Exclude device-bound records from portable
  transfers and configuration exports. A copied database alone must never unlock credentials elsewhere.
- Losing the key makes all linked credentials unrecoverable from SQLite alone. Compromise of the key
  and database exposes all local records. Authentication detects row substitution but cannot by itself
  detect restoration of an older valid database. Document these limits before rollout.

## Fresh start and failure handling

1. Start with an empty new index on first use, even on a device with saved credentials. Use a separate
   namespace. Never probe, enumerate, read, import, rewrite or delete the old index, keychain accounts,
   SSH chunks, passphrases or provider trust. There is no compatibility reader, migration or cleanup.
2. Keep saved sessions intact. Treat an old credential reference as unavailable. Ask the user to
   re-enter credentials, import keys again, confirm providers again and explicitly select the new
   credentials. Never match by name, reuse an old binding or silently change a session.
3. Coordinate initialization across processes. Create the key only for a confirmed new device store.
   Reopening must retain new credentials. Never reset an unreadable store or replace a missing key
   when encrypted records exist. On locked, denied or unavailable storage, stop and allow retry.
   Never release a record after authentication failure or substitute another credential.

## Implementation and evidence

The desktop opens `jettyterm_vault::open_device_store`. Release builds use the installed profile's
`jettyterm.sqlite3`. Debug and development keychain builds isolate data in
`jettyterm-dev-credentials.sqlite3`. Portable copies use the same per-user device store as installed
copies. The display index is `device_credential_index`. Each `device_secrets` row contains version 1,
a random 24-byte nonce, a 16-byte tag and XChaCha20-Poly1305 ciphertext. The authenticated
`@check` record holds a random profile identifier. The version, OS service, profile identifier,
account class and account ID bind each record. The key is read on demand and never cached.
SQLite immediate transactions serialize first use and row writes. A changed nonce rejects stale
writes after a read. The index uses a separate three-way merge. A crash between record and index
commits can leave an orphaned record. A database snapshot omits both tables.

On 2026-12-17, macOS 27.2.1 arm64, the device suite exercised a temporary profile with in-memory
backends and a separate real macOS Keychain account in the development service. The real test
allowed only one 32-byte OS write for 100 passwords and a 64 KiB SSH key with a passphrase.
Reopen, scope rejection, rotation, snapshot exclusion, restore, deletion and test account cleanup
passed. Additional tests cover denied access, missing and incorrect keys, tampering, concurrent
first use, stale writes and a simulated portable layout. No user credential is required.

Run `cargo test -p jettyterm-vault --lib device::tests::` for fixtures. To include the OS backend
run `cargo test -p jettyterm-vault --lib device::tests::real_device_store -- --ignored --exact`
in a debug build. This uses a random temporary account and removes it afterwards.

## Remaining platform verification

Repeat on Windows and Linux with real OS stores and test installed packages on all three systems. Record OS and backend versions.
Seed old records and session references. Trace access to prove zero legacy reads and writes, including
when old records are malformed or inaccessible. Check the empty list, manual re-entry, explicit
selection, shared credentials and persistence across restart. Repeat with a portable copy on another
device and verify that no credential store travels with it.

Test a 64 KiB SSH key, concurrent first use and edits, locked and missing keys, swapped rows, modified
scope and tag corruption. Scan SQLite, WAL, journals, logs, backups and exports for known plaintext
markers and raw master key bytes. Check portable data for new index entries and ciphertext too.

This decision supersedes the storage layout in ADR-0003, APP-101, VAULT-001, VAULT-101 and VAULT-104
for the new store. ADR-0008 is a separate design and provides no fallback for VAULT-105.
