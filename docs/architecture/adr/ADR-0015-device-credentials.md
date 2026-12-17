# ADR-0015 — JettyTerm device credentials

**VAULT-105 · 2026-12-17 · Planned · Implementation and platform verification pending**

## Decision

For each OS user on a device, JettyTerm will keep one random 256-bit master key in the existing
OS credential service, labelled `JettyTerm Master Key`. All local sessions share this key through
the credential store. Keep existing service identifiers and data paths. No new password prompt
is required by JettyTerm. The OS may still request access.

Today VAULT-101 creates a keychain account per credential. VAULT-104 can also store key material
and a passphrase separately. Sharing a named credential already avoids duplication across sessions.
A single JSON item would require reading and rewriting unrelated secrets and exceed the current
2,560-byte record budget even for one large SSH key. Independent SQLite rows allow targeted reads,
transactional updates and one keychain item regardless of credential count.

## Storage and access

- Use the existing profile SQLite database. Sessions keep stable credential IDs. Keep only display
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

## Upgrade and failure handling

1. Coordinate first use and migration across processes. Create a key only for a confirmed new store
   or a legacy-only upgrade. Never replace a missing key when encrypted records exist. On denied,
   locked or unavailable storage, stop and offer retry. Never switch stores silently.
2. Migrate under exclusive write coordination. Preserve IDs, session references, scopes, SSH components
   and provider trust decisions. Stage ciphertext only. Validate each record against its source, commit
   the active format and migration state atomically, then reopen and verify before deleting legacy items.
   Other profiles may still reference a legacy item. Delete only confirmed unreferenced JettyTerm items.
3. Before cutover, failure leaves legacy records authoritative. After cutover, retry pending cleanup
   without reimporting stale values. Resume safely after interruption at either boundary. Block incompatible
   writers during migration and document downgrade limits. Never release a record after authentication
   failure, substitute another credential or overwrite unreadable data.

## Acceptance evidence required

Run VAULT-105 on macOS, Windows and Linux with real OS stores. Record OS and backend versions,
item counts before and after cleanup, test results and remaining gaps. Include shared credentials,
a 64 KiB SSH key, concurrent edits, repeated migration, interruption before and after commit, locked
and missing keys, swapped rows, modified scope and tag corruption. Scan the database, WAL, journals,
logs, backups and exports for known plaintext markers and raw master key bytes.

Before enabling the new default, reconcile ADR-0003, ENGINEERING_RULES §5, REG-032, VAULT-001,
VAULT-101, VAULT-104, portable mode and user-facing storage and recovery documentation. Until then
the existing storage rules apply. ADR-0008's optional password-protected vault remains separate.
