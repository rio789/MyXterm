# ADR-0014: VNC in a tab: own RFB client, helper per tab, route and TLS policy

Status: **Accepted** · 2026-12-11 · feature PROTO-004 · builds on ADR-0009 (RDP in a tab) · reviews VNC_TAB_R1
(2026-11-28) and VNC-ARCH-R2 (2026-12-11)

## Context
VNC sessions open today in the operating system's viewer (macOS Screen Sharing, or whatever handles `vnc://`). The
owner wants them in a MyXterm tab, like RDP (PROTO-003), with the same safety rules. The servers this project's users
meet first are QEMU/libvirt consoles on lab KVM hosts (usually on the host's loopback, security None or a DES
password) and Linux desktops (TigerVNC, x11vnc, wayvnc). macOS Screen Sharing needs Apple's own Diffie-Hellman
security type (30) to sign in as an account.

Rust VNC client crates were surveyed on 2026-11-28. The closest one picks the security type itself (it takes None
whenever offered and falls back silently), has no VeNCrypt or TLS, hand-writes DES, has no Hextile or RRE, and
allocates a `Vec` per rectangle. Patching it would touch most of the crate.

Wire details below were checked against the community RFB specification (`rfbproto.rst`, read 2026-12-11) unless
marked otherwise; every test that depends on one cites it.

Apple private types 30-36 are only registered to Apple in the [IANA RFB registry](https://www.iana.org/assignments/rfb/).
Their behavior is not defined there. Phase 1c uses the explicitly experimental, non-Apple [iShareScreen reverse-engineered
profile](https://github.com/renegadelink/iShareScreen/blob/main/docs/apple_vnc_rfc.md) as a research lead, not as a
normative standard. Captures and tests against supported macOS Screen Sharing versions are required before claiming
interoperability. The profile describes AES-128-CBC records with a plain SHA-1 digest trailer, not a keyed MAC, so its
legacy cryptography needs a security review and must never be described as TLS or authenticated encryption.

## Decision

1. **Scope of phase 1.** Lab VMs (QEMU/libvirt) and Linux desktops (TigerVNC, x11vnc, wayvnc).
   - Security types: None (1), VNC authentication (2), VeNCrypt 0.2 (19) with the X.509 subtypes X509None (260),
     X509Vnc (261), X509Plain (262).
   - Encodings: Raw, CopyRect, RRE, Hextile, ZRLE. Pseudo-encodings: Cursor, DesktopSize, LastRect,
     ExtendedDesktopSize, QEMU Extended Key Event. Bell.
   - **Apple Screen Sharing (Apple DH, type 30) is phase 1b**, after phase 1, with its own caps (prime and key
     ≤ 512 bytes, 2 ≤ g < p−1, 1 < y < p−1). It is not TLS and never satisfies Require TLS or direct PROD.
   - **Apple private security types 33, 35 and 36 are phase 1c**, after phase 1b. Community reverse engineering
     describes 33 as RSA1-wrapped SRP, 35 as Kerberos/GSS-API and 36 as direct SRP. Types 33 and 36 derive
     password proofs and session keys. The password is not sent as a cleartext field; type 33 additionally sends an
     RSA-wrapped username envelope, while type 36 sends its username envelope in cleartext. These types are not
     specified by RFC 6143 or an Apple protocol document, so the mapping and transcripts remain provisional until
     verified against Apple Screen Sharing. Support means completing version negotiation, authentication, the
     Apple protected-record layer and the first framebuffer update, not merely accepting the type byte. Type 35
     requires an existing OS GSS-API Kerberos credential. Its experimental profile assumes a Kerberos GSS token
     exchange followed by a GSS-protected 16-byte AES key. The proposed selector, length prefixes, short-token
     prefix, terminator, SecurityResult order and target SPN are unconfirmed. Implement that profile behind strict
     size limits and fail closed on every unexpected token or ordering; fake-server tests do not establish Apple
     interoperability. Credentials stay in memory for the attempt, are not used before the app's `Go` decision and
     are not persisted by VNC.
   - Apple post-authentication protection is a distinct legacy record profile, not TLS: the reverse-engineered
     profile uses AES-128-CBC records and a plain SHA-1 trailer over sequence number and plaintext, not a keyed MAC.
     It provides no X.509 identity verdict, does not satisfy Require TLS or direct PROD, and must fail closed on
     framing or trailer mismatch. Its cryptographic limits must be disclosed in the UI and ADR; do not claim modern
     AEAD or cryptographic message authentication.
   - Recognize Apple's `RFB 003.889` banner without echoing arbitrary server versions. Keep standard RFB 3.3, 3.7
     and 3.8 negotiation unchanged. The current experimental profile replies with the exact `003.889` banner and
     uses Apple ClientInit flags `0xC1` after Apple authentication. Treat `0xC1` as a provisional profile assumption,
     covered by transcript fixtures but not confirmed against Apple. Other versions keep standard ClientInit `0x01`.
     Apple security types do not satisfy Require TLS or direct PROD, even when their record layer encrypts pixels,
     because they have no X.509 identity verdict.
   - Phase 2: Tight + JPEG, clipboard, other Apple security variants, ContinuousUpdates/Fence.
   - Phase 1 clipboard: ServerCutText is drained (≤ 1 MiB) and dropped; ClientCutText is never sent.
2. **Own client in three crates, the protocol in a helper process per tab.**
   - `crates/rfb` (`myxterm-rfb`): the sans-IO RFB core. Bytes in, actions out; no socket, no clock, no thread.
     Handshake and security-policy state machine, VNC authentication (RustCrypto `des`), VeNCrypt negotiation,
     decoders writing into a caller-owned framebuffer, client message encoders. `#![forbid(unsafe_code)]` and
     `#![deny(clippy::arithmetic_side_effects)]` (checked arithmetic in the source, because `overflow-checks` is a
     per-workspace profile key that silently disappears in another root, VNC-ARCH-R2 M10); the profile override
     stays as a second line. Inflate through `miniz_oxide` directly (safe Rust), chosen explicitly rather than by
     feature unification of `flate2`; `zlib-rs` only if the ZRLE benchmark misses its budget.
   - `crates/vnc` (`myxterm-vnc`): the app side, mirroring `myxterm-rdp`: the VNC pipe message set, `Sequence`,
     keysym table, card text. It never parses server bytes. **The app must not link `myxterm-rfb`** (CI:
     `cargo tree -p myxterm-desktop` has no `myxterm-rfb`).
   - `engines/vnc-engine` (`myxterm-vnc-engine`): one helper process per VNC tab: tokio TCP, the TLS upgrade through
     `myxterm-tlstrust` (scope `"vnc"`), the pipe loop. It is the only process that runs `myxterm-rfb` on server
     bytes. A process boundary is the only isolation that also covers abort, stack overflow and spins
     (RDP_EMBED_R1 B1). Built in the **main workspace and lockfile** (the crypto and TLS crate versions it needs are
     the same in both lockfiles today), with `-p myxterm-vnc-engine` so the app's feature set is not unified into
     it, and a `cargo tree -e features` check pinning what it links.
   - Crypto only from reviewed dependencies: `des` (VNC auth), rustls via tlstrust (VeNCrypt X.509), and the phase-1c
     Apple record profile's `aes 0.9.4`, `cbc 0.2.1` and `sha1 0.11.0` from crates.io under MIT OR Apache-2.0, plus
     `subtle 2.6.1` under BSD-3-Clause. They provide AES-128-CBC, SHA-1 trailer calculation and constant-time
     trailer comparison. The trailer is unkeyed and is not a MAC. Type 35's GSS adapter uses `cross-krb5 0.5.0`
     under MIT from crates.io, with default features disabled, backed by `libgssapi 0.11.0` and
     `libgssapi-sys 0.3.4` under MIT. It requires the platform GSS implementation and uses the current OS credential;
     the helper has been compiled on macOS. Linux native build prerequisites and Windows SSPI behavior
     remain to be verified. No cryptographic primitive is written in this project.
3. **Shared remote-display crate first.** The protocol-neutral app-side parts of `crates/rdp` move to
   `crates/remote-display` (`myxterm-remote-display`) before any VNC code, as its own PR: pipe framing primitives,
   the helper supervisor (generic over a `Protocol` trait), the bounded `Framebuffer` with `Damage`, and `Fit`.
   Dependencies stay `zeroize` and the Windows job crate (it is also compiled under the RDP helper's own lockfile).
   Each protocol keeps its message set, `Sequence`, cards, keyboard tables and security records. Follow-ups, each
   before the step that needs it:
   - before the VNC engine (step 3): the **helper-side** lifetime code (unbuffered stdin, the command thread that
     never blocks on a full queue, exit on EOF, PDEATHSIG, the allocation ceiling) moves out of the RDP engine into
     a shared helper module (the capped allocator in its own tiny crate, so `remote-display` stays
     `forbid(unsafe_code)`), plus a panic hook that aborts (VNC-ARCH-R2 M3);
   - with the VNC pipe (step 3): server text decoded as an escaped, capped `ServerText` newtype with no public
     constructor (sanitizing can't fail open), `escape` moved from tlstrust into `remote-display`, and a
     latest-wins slot in the reader for the cursor plus coalesced Bell (M4);
   - before the VNC view (step 5): the view split (`rdp_view.rs` → a protocol-neutral pane), after view-level tests
     for the RDP pane exist (VNC_TAB_R1 M6).
4. **Pipe protocol.** Same framing as RDP, its own message set and version. VNC's `Hello`/`HelloAck` have a different
   payload shape (version u16 + magic u32), so either helper fails to decode the other's hello; RDP's wire is not
   touched (byte fixtures in both crates). The parent checks the order of everything the helper says (`Sequence`):
   Start → Security (offered list, capped and numeric, and the choice) → **the app answers `Go`** → Tls (VeNCrypt
   X.509 only, certificate decision here) → NeedPassword (once, only if the chosen auth needs one, with the helper's
   nonce) → Connected (its route and auth must equal what this connection's policy allowed) → size, rects, cursor,
   and "refreshing" after a re-show. Anything else kills the helper and shows an error card.
5. **Two per-session settings, not one** (VNC-ARCH-R2 M1): **Route** (*Direct* or *Through SSH session X*) and
   **Require TLS** (tick: VeNCrypt X.509 required). The strip label, the allowed set and the PROD rule derive from
   both.
   - **Default for a new non-PROD session:** Route *Through SSH session* when a saved SSH session has exactly the
     same canonical host (no DNS lookup), pre-selected and shown by name; when several match, none is pre-selected
     and the user picks; never across environments. Otherwise Route *Direct*, Require TLS off. The choice is made in
     the editor, never at connect time; quick connects have no tunnel.
   - **Unencrypted** (direct, no TLS) shows a non-hideable red `UNENCRYPTED` in the identity strip, in text, from
     the moment the parent accepts `Security`, plus a first-connect card per identity (with a "don't show again for
     this host" tick, off by default).
   - **PROD never runs unencrypted.** PROD requires TLS, or a tunnel that is end to end, which for PROD means only a
     loopback literal target (`127.0.0.0/8`, `::1`, `localhost`) as seen from the SSH server.
   - **The VNC tab stays behind the experimental gate, off by default, until tab-side tunnels (step 6) exist**
     (VNC-ARCH-R2 M11), so the tunnel default never strands users. Until then a session whose Route is an SSH
     session opens in the system client, never by a direct dial. The `ssh -W` prototype (Windows handle
     inheritance, Win32-OpenSSH) moves to the front of the plan.
6. **The client's policy picks the security type, never the server's order, at two levels** (M5).
   - Outer list, within what the policy allows: VeNCrypt (19) > (1c: Apple 33/35/36, then 1b: Apple DH 30) > VNC
     auth (2) > None (1). Type 35 is selectable only with a usable GSS-API credential. The server's order never
     picks the method. Apple types leave the allowed set whenever Require TLS applies or the path is direct PROD.
     Inside VeNCrypt: X509Plain > X509Vnc > X509None, only subtypes both offered and allowed.
   - **Versions** (spec: 3.3, 3.7, 3.8; "3.5 … should be interpreted as 3.3"): major 3 with minor 3-6 → 3.3; minor
     7 → 3.7; minor 8 and above → 3.8. Apple's exact `003.889` banner is a separate, explicitly recognized
     profile for phase 1b/1c; reply with the exact `003.889` banner only for that exact input. Other supported server
     versions receive one of the three standard version lines, never an arbitrary echoed banner. Below 3.3, major ≠ 3 (RealVNC 4.x/5.x) and `000.000` (repeater) are named refusals;
     anything that is not exactly `RFB ddd.ddd\n` is "not a VNC server". **When the version can't carry anything the
     policy allows (3.3 with TLS required, or 3.3 with neither None nor VNC auth allowed), refuse before sending our
     version line**, with one exception (review VNC-TUNNEL-R2, F2): for 3.3 the version line is sent and the 4-byte
     type word read, because a server locking a client out after failed attempts (TigerVNC) answers 3.3 and type 0
     whatever it speaks otherwise. Type 0 and its bounded reason are a refusal below the policy; any other word, a
     close, a read error or a timeout there is still the policy failure. Nothing else is ever sent.
   - **VeNCrypt only with RFB 3.8.** Version 0.2 only (a higher server version is answered with 0.2, 0.1 refused);
     version ack 0 = OK, subtype ack 1 = OK (spec); subtype count 0 is an error. Choosing 19 commits before the
     subtypes are known: if they hold no allowed X.509 subtype, the result is `VeNCryptNoX509`, zero bytes sent
     after it, and the card offers (only when the policy allows no-TLS and 2 or 1 was in the outer list) a
     non-default "Connect without TLS" that starts a new attempt whose allowed set excludes 19. Never automatic,
     never recorded as TLS-seen.
   - Refused outright with a typed error: VeNCrypt `Plain` (256), anonymous TLS (257-259, type 18), client
     certificates. A count-zero list with a reason (for example a lockout after failed passwords) is its own error
     kind: no automatic retry, and a remembered credential is not blamed.
   - The pixel format is set once with SetPixelFormat (32 bpp, depth 24, little-endian, true colour, shifts
     16/8/0); the server's native format (colour map included) does not matter. A FramebufferUpdate before our first
     FramebufferUpdateRequest was written is a protocol error.
7. **Downgrade memory** (VNC_TAB_R1 M3). Recorded only after a completed X.509 handshake whose certificate was
   accepted (OS trust or pin) **and** whose SecurityResult was OK; a failed record write is reported, not
   swallowed. A pin or a `tls-seen` record for the identity means TLS is required from then on, and the session's
   **Require TLS** tick is set so the state is visible (the Route is not touched). The app computes the allowed set
   (policy ∩ record) and sends it in the connect request; the core enforces it; the parent re-checks the choice at
   `Security`, before `Go`. Cleared only by a named action with a no-default confirmation; never for PROD. First
   contact is unprotected (stated in the docs).
   *Amended 2026-12-12 (VNC-UI-R4 M2):* the record is `vnc_security.txt`, one line `<via> <host>:<port> plain-ok|tls`
   (`-` for a direct route), monotone and failing closed; Require TLS is derived from it and shown locked in the
   editor, never written to sessions.toml at connect.
   With Require TLS off, ordinary connections proceed with the negotiated security type. The tab asks for
   confirmation on an explicit retry without TLS after VeNCrypt negotiation fails, or before using OS Kerberos.
   Existing `plain-ok` records remain readable. Connections now write only verified TLS records.
8. **Identity** = (the tunnel SSH session's host:port value read at connect time, or none; target host; port),
   with host strings canonicalised exactly as tlstrust's pin key does. It is used for the pin key, the downgrade
   record, the remembered-credential scope, the strip and the PROD close confirmation. Editing the tunnel's host
   is a new identity: nothing carries over.
9. **Credentials.** Two-phase as RDP: NeedPassword only after `Go` and, with TLS, after the certificate verdict.
   Each answer carries the helper's nonce and the app's generation; zeroizing buffers; never argv or environment;
   the core computes the DES response and wipes at once, storing nothing, and writes into a fixed-capacity
   zeroizing outbound buffer. VNC auth uses the first 8 **bytes** of the UTF-8 password (spec: truncated, padded
   with zeroes; bit order reversed per byte); the card says so when the password is longer. X509Plain credentials
   are refused, never cut, above the cap. The VNC session editor can explicitly store a password, with an optional
   username, in the OS credential store. It scopes the credential to the exact host and saves the credential ID
   in the session. The built-in tab uses a matching saved credential automatically when the server requests it.
   It opens the sign-in form when the credential is unavailable, requires user confirmation or the server rejects it.
   A typed password takes precedence when the form is open.
   Without verified TLS, the vault requires explicit permission for unencrypted use and exact host scope, and
   refuses PROD. The VNC session editor offers an explicit action that adds the current host to the selected stored
   password credential's scope and enables its unencrypted-use permission. The permission applies to every exact host
   listed on that credential; wildcard-only matches do not authorize release. Automatic saving after successful sign-in is a separate planned feature. Apple 33/36 credentials use the
   same in-pane, attempt-scoped zeroizing flow. Their
   password is consumed only by the SRP proof and never serialized as plaintext; type 33's username envelope is
   RSA-wrapped, while type 36's username envelope is cleartext. Type 35 uses an OS GSS-API context and the current
   user's explicit Kerberos credential; it never prompts for or stores a Kerberos password in VNC. Apple private
   transcripts and the AES-CBC/SHA-1 record profile are experimental reverse-engineered behavior, not an Apple
   specification. Exact version, authentication and record fixtures are required per supported profile before
   release. No failed or incomplete Apple handshake may reach `Connected` or be reported as TLS.
10. **Untrusted server data and limits.** The VNC_TAB_R1 M4 table is adopted as written (framebuffer default cap
    3840x2160, hard 8192x4320 pixels; per-update decoded area ≤ 4 × framebuffer and a cap on rects per update,
    zero-area ones included, for LastRect streams; rect maths checked; RRE/Hextile/ZRLE limits; cursor ≤ 256x256;
    strings ≤ 4 KiB read, 300 shown; cut text drained up to 1 MiB; one deadline per handshake stage, not counting
    time spent on cards; a helper memory ceiling). A size change inside an update is validated against the cap and
    rate-limited, the remaining rects are checked against the new size. Each row is a test. **Nothing from the
    server** reaches the strip, tab title, window title, notifications, recent lists, accessibility labels or logs;
    the desktop name appears only under Details. Sizes are the only server values in the strip.
11. **Behaviour that touches other people's screens.** `shared = 1` always (cannot be turned off for PROD; the UI
    can't know whether others are watching). Remote resize (SetDesktopSize) is a per-session option, off by default,
    never in observe mode; the default is scale-to-fit (VNC_TAB_R1 M5). No pointer or key event before the pane is
    focused (and, for PROD, armed). Pressed keys are tracked as physical key → keysym sent and released with the same
    keysym on focus loss, capture release, hide, card and disconnect (M8). **Ctrl+Alt+Del is in a "Send keys" menu,
    not a strip button**: it reboots a Linux console; PROD confirms with the host name; disabled in observe mode and
    while unfocused (VNC-ARCH-R2 M7).
12. **Idle, hidden and dead connections.** VNC is pull-based: a visible tab keeps one incremental update request
    outstanding; a hidden tab sends none; showing it again sends one full request with a deadline, and until its
    first rect the pane is marked "refreshing" and sends no input; expiry is an Ended card. The helper's socket has
    `SO_KEEPALIVE` with short intervals (kernel timers, so idle stays 0 %); a tunnel's ssh gets
    `ServerAliveInterval` (VNC-ARCH-R2 M8).
13. **Tunnels** (step 6, both protocols, VNC_TAB_R1 B1/M1). The app spawns `ssh -W host:port` through the saved SSH
    session (keys and agent only, `BatchMode`) and hands its stdio to the helper; there is no loopback listener, the
    helper never gets `SSH_AUTH_SOCK` and never knows the real address, and nothing ever falls back to a direct dial.
    The app relays ssh's stdio to the helper as counted frames with a credit window both ways; the request carries
    no address (`Transport::Relay`). Identity and PROD follow the path (point 8; a pin or record taken through a
    tunnel is keyed by the via, `vnc@<via host>:<port>`, and never applies to a direct tab).
    - *What `ssh -W` does* (probe on ubuntu-24.04 and 22.04, macOS and two Windows runners, 2026-12-12): binary
      stdio is clean both ways on every OS; normal close exits 0 with empty stderr. Status 0 does **not** prove a
      clean forward: on Windows a refused or unreachable target exits 0 (after ~2 s and ~21 s), and on Unix SIGTERM
      exits 0. On Linux and macOS an unreachable target never exits. "Forwarding prohibited" and "target refused"
      print the same line (`stdio forwarding failed`). The `-J` child gets none of our `-o` options and not `-i`; it
      reads the user's config, known_hosts and default keys, and on Windows it can add host keys to the user's
      known_hosts. Killing only the parent leaves the `-J` child behind on Windows. Not run: an OpenSSH 8.1 client
      (Windows 10). Windows throughput ~10 MiB/s, enough for VNC.
    - *So the app decides tunnel endings* from two facts, whether a server byte has arrived and whether the tab is
      already ending, never from ssh's status alone: status 0 with no server byte is "the tunnel reached no VNC
      server", not the helper's "closed before connected"; the status after our own kill is never read. A 30 s
      first-byte timer is mandatory (TERM, then KILL). ssh's stderr is classified by whole fixed lines and shown only
      under Details; status 255 with empty stderr is "SSH server unreachable".
    - *Jump chains*: refused in the tab on Windows and in the portable layout under the design above (the `-J` child
      would use the user's known_hosts). SSH-011 also requires any supported jump chain to use explicit settings and
      skip OpenSSH config files at every hop. The probe above describes the behavior of the original invocation.
    - *Kill*: ssh runs in its own process group (Unix) or a job object with kill-on-close (Windows); a test per OS
      proves no grandchild survives.
14. **Identity strip and cards** (VNC-ARCH-R2 §5): the security plate shows the negotiated route and security from
    `Security` on (`UNENCRYPTED`, `SSH tunnel`, `SSH to <via>, then UNENCRYPTED`, `TLS · X.509 (checking)`, `TLS ·
    X.509`), text and icon, never colour alone; in a narrow pane the buttons, then the size, then the auth plate go
    first, never PROD, host or the security plate. "No password" is a warning only on a direct route. Observe mode
    is a text plate. The local cursor overlay is clipped to the remote image and hidden while a card shows. Cards are
    drawn in place of the image: connecting, explicit retry without TLS or Kerberos consent, password (states the transport), certificate
    first use (says what is sent; for X509Plain that the server receives the password itself; Cancel, Trust once,
    Always trust for this host and port), certificate changed, downgrade stop (Disconnect first, then a TLS-only
    Reconnect), a refusal below the policy (an RFB 3.3 server that only refuses, as a lockout does; the session
    stays TLS-only, point 6), policy refusal (incl. VeNCrypt without X.509, Apple-only, RealVNC versions), tunnel
    not yet built ("Edit session"), failure/ended (lockout, not a VNC server, desktop over the cap, refresh
    deadline, tunnel died). Every card has a defined initial focus and tab order.

15. **The helper process** (step-3 gate VNC-ENGINE-R3, 2026-12-12).
    - *Lifetime code is shared, not copied*: `crates/helper` (`myxterm-helper`, safe Rust, no tokio, never in the
      app's tree) holds the stdin command thread and its exit sequence (Disconnect flag before queueing, a full
      queue retried for 2 s then the session given up, EOF → channel closed, 500 ms, abandon, 2 s, exit), the exit
      codes, core dumps off before stdin is read (Unix `RLIMIT_CORE = 0`, Linux `PR_SET_DUMPABLE = 0`), Linux
      `PR_SET_PDEATHSIG`, a panic hook that prints only the location and ends the process, the frame-strip writer and
      the nonce helper. The memory ceiling is `crates/alloc-cap` (`myxterm-alloc-cap`, the helpers' only `unsafe`),
      whose limit is a constructor argument, so it holds from the first allocation. The RDP engine uses both.
    - *Certificates as RDP*: an untrusted or changed certificate ends the attempt (`CertUntrusted`, `CertChanged`
      are terminal; tlstrust is unchanged and never fails open). After "Trust" the app starts a new helper whose
      allowed set is the old one ∩ TLS-only, with the pin; only `crates/vnc` builds that request. A successful TLS
      handshake reports the certificate's SHA-256 (for Details and the `tls-seen` record of point 7). Two
      connections on first use; whether servers that exit after one client (x11vnc without `-forever`) or count
      aborted handshakes need a same-connection decision is checked in step-7 interop and would get its own review.
    - *One tokio current-thread runtime and one `select!` loop* over the socket (`tokio-rustls` after StartTLS), the
      command queue and timers, with cancel-safe arms only. The socket is read during the Go and password waits
      (a byte is the core's `UnexpectedData`; a close is reported at once). Every socket write has a deadline.
      Strips are written to stdout from the loop: a slow app slows the server down.
    - *Pull pacing*: at most one request outstanding while visible, none while hidden; empty updates back off; a
      re-show sends one full request, marks the pane refreshing under an epoch and ends with `Refreshed`; resizes
      are rate-limited in the helper (the core has no clock). Bell and dropped clipboard text are coalesced in the
      helper and in the app's reader.
    - *Input*: dropped before `Connected`, while hidden and while refreshing; pointer clamped to the current canvas
      and moves coalesced; held keys (at most 64) and pointer buttons are released on hide, Disconnect, stdin EOF and
      failure. Residual: after an abort or a kill nothing is released. `TCP_NODELAY` and `SO_KEEPALIVE` are set.
    - *Canvas*: kept in the helper (CopyRect needs it); its size is capped by area as well as by side; a resize
      inside an update resets the damage collected so far.

## Consequences
- **Apple phase 1c (2026-12-18, experimental).** The helper and desktop accept the three choices under
  the policy above. The pipe still reports the RFB 3.8 family as minor 8. Only the helper sees and verifies the
  exact private banner. It waits for Go before using credentials and sends the selector and first frame together.
  Desktop confirmation is mandatory for each Kerberos attempt, even with an earlier plain VNC consent.
- **Protocol evidence.** [DeskVNC SRP](https://github.com/psmux/DeskVNC/blob/ba7cf22a85fc66917563c3c429e8b6a916518f20/crates/vnc-core/src/security/apple_srp.rs)
  and its [session layer](https://github.com/psmux/DeskVNC/tree/ba7cf22a85fc66917563c3c429e8b6a916518f20/crates/vnc-core/src/apple)
  informed the framing, padded generator hash, and rekey order. [electerm](https://github.com/electerm/electerm/blob/ff55b9f15dc320d56504cdb3e2eb295bfd8beb72/src/client/components/vnc/vnc-session.jsx)
  delegates to noVNC and supplies no independent evidence for the Kerberos transcript. Neither project is a dependency.
- **SRP.** Type 33 sends a 14-byte RSA1 key request after 0x21, checks a 2048-bit SPKI and encrypts the
  identity with PKCS#1 v1.5. The RSA key is unauthenticated, so this cannot guarantee identity privacy against
  substitution. Type 36 uses nested big-endian lengths. Both restrict SRP to the 4096-bit group with g=5,
  PBKDF2-HMAC-SHA512 (1 to 1,000,000 iterations), SHA-512 proofs with padded g and empty proof identity,
  constant-time M2 verification and a separate zero SecurityResult. The initial wrapping key is SHA-256(K)[0..16].
  The helper uses crates.io packages rsa 0.9.10 for public-key encryption, crypto-bigint 0.7.11 for group
  arithmetic, pbkdf2 0.13.0 and sha2 0.11.2 for derivation, and rand_core 0.9.5 for OS randomness.
  All five are MIT OR Apache-2.0.
- **Provisional GSS.** Use the configured name in `vnc/host` with the platform realm. Acquire the OS token
  before writing 0x23. Exchange a zero u32 in each direction, then one pair of u32-length tokens (1 MiB cap).
  Require completion without another output token, a u16-length sealed acceptor Wrap token (16–4096 bytes),
  a 16-byte unwrapped key, a zero terminator and a separate zero SecurityResult. No password fallback.
- **Records.** After 0xC1 and ServerInit, send SetEncryption(1), SetMode(1), SetEncryption(2). Require one
  0x44f rekey rectangle before Connected. Each direction maintains its own CBC chain and sequence across
  messages. Each client message occupies one record. Rekey rotates both directions without resetting counters.
  A framing or integrity error closes the socket without sending further input or release messages.
- **Verification.** The loopback helper tests in `engines/vnc-engine/tests/apple` use an independent SRP server
  calculation and exercise both password branches through protected pixels, a second key and keyboard input.
  They also check bad proofs, truncated and oversized frames, malformed initial rekey headers, cancellation and corrupted records.
  The type 35 transcript test substitutes a synthetic GSS context. Real Kerberos, Apple Screen Sharing and
  Linux VNC interoperability remain unverified. Multi-user session selection, virtual display setup and other
  Apple metadata extensions are outside this profile. An unsupported prelude ends the attempt.
  For live acceptance use an isolated, authorized Mac with each type, verify the first image and keyboard
  response, then repeat with a bad login and with Require TLS enabled and check that no desktop opens.
- **Local checks (Apple Silicon, 2026-12-18).** 171 tests across jettyterm-rfb, jettyterm-vnc and
  jettyterm-vnc-engine passed. The desktop VNC filter passed 40 tests. Workspace formatting, diff checks,
  strict Clippy for the three protocol/helper crates and the desktop dependency isolation check passed.
  Desktop strict Clippy still reports unrelated dead code and style diagnostics in session_tree.rs,
  sidebar_tree.rs and toasts.rs. The fast build and `cargo xtask bundle-macos --fast` produced an arm64
  ad-hoc signed bundle. Strict deep signature verification passed. The local debug-strip tool reported
  SIGABRT. The app is not notarized. The packaged helper links the system GSS framework.
- More code of our own (the handshake, five decoders, VeNCrypt and their tests: re-estimated after the handshake
  PR) in exchange for caller-side policy, in-place decoding, VeNCrypt and fuzzable parsing.
- A second helper binary to package and sign next to `myxterm-rdp-engine` (zip, tar.gz and .app today; deb, rpm,
  AppImage and MSI are open for both).
- Residuals: on the TLS path the certificate verdict comes from the helper, which has parsed the server's version
  and security list before it; rustls keeps plaintext (X509Plain credentials) in its own buffers until encrypted.
- The system client remains available for unsupported Screen Sharing profiles, including Apple DH type 30.
- Users see the VNC tab only once tunnels in a tab exist (step 6); until then VNC opens in the system client as today.

## Delivery order
1. Extract `crates/remote-display` (RDP behaviour and tests unchanged). 1b. `ssh -W` prototype on all three OSes.
2. `crates/rfb` core: handshake and policy state machine first (with the `Go` gate, consumed-byte hand-off,
   `start_tls(pending)`, poison-on-error, stages), then VNC auth vectors, VeNCrypt, decoders, each with
   split-invariance and hostile-input tests and a fuzz target.
3. Shared helper lifetime crates (`crates/helper`, `crates/alloc-cap`, RDP switched to them), then `crates/vnc`
   (after a second review of its message set), then `engines/vnc-engine` (point 15). 4. keysyms and pointer.
5. View split, `vnc_view.rs` and the session editor. 6. Tunnels. 7. CI interop (TigerVNC, x11vnc, QEMU on
   `ubuntu-24.04`), fuzz in CI, UI gate; then the experimental gate can be lifted.

## Reviews
- Design review VNC_TAB_R1 (2026-11-28): plan review; its blocker and majors are folded into points 5-13.
- Design review VNC-ARCH-R2 (2026-12-11): architecture gate before protocol code; B1-B2 (handshake API) and M1-M11
  adopted in points 2-14 and the delivery order.
- Design review VNC-ENGINE-R3 (2026-12-12): gate before the helper process; B1 (certificate decision on the same
  connection did not exist in tlstrust) and B2 (a blocking network thread cannot send input while it waits) and
  majors M1-M9 adopted in point 15 and the delivery order.
- Design reviews VNC-TUNNEL-R1 and R2 (2026-12-12): the relay, path-aware identity and PROD rule, the ssh argv and
  lifetime rules; round 2 after the `ssh -W` probe changed the ending rules, the timer, jump chains and the kill
  rule (point 13), and decided that a lockout below the policy is read as a refusal (point 14). Review notes are
  kept outside the repository.
