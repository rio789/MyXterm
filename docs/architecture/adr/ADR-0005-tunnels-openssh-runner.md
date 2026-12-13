# ADR-0005: Tunnels run on the system OpenSSH client, one supervised `ssh -N` per tunnel

Status: **Accepted for P0 (engine)** · 2026-11-27 · design review: pending (tunnel UI and the russh transport go through the SSH gate)

**SSH-011 amendment.** The tunnel runner uses explicit tunnel and session settings. Its OpenSSH processes, including
any jump-hop processes, must skip OpenSSH config files. The original decision below predates this change.

## Context
TUN-001 needs local, remote and dynamic tunnels now. The terminal already uses the system OpenSSH client (`apps/desktop/src/connect.rs`);
the built-in russh transport arrives in M06. Engineering rules that apply: loopback by default, structured process args, no orphan
processes, bounded everything, idle means 0 %, never store secrets.

## Decision
- New crate `crates/tunnels` (`myxterm-tunnels`, `#![forbid(unsafe_code)]`), independent of the desktop app. It has the model, the
  `tunnels.toml` store (atomic write + `.bak`, `deny_unknown_fields`, no secret), validation, conflict detection and the runner.
- **Transport:** `ssh -N -o ExitOnForwardFailure=yes -o ServerAliveInterval=30 -o ServerAliveCountMax=3 -o ConnectTimeout=15
  -o BatchMode=yes [-p] [-J] [-i] -L|-R|-D <spec> -- <destination>`, spawned directly (no shell), stdin/stdout null, stderr read
  line by line (bounded). `BatchMode` means key or agent authentication only, and an unknown or changed host key fails the start with
  a clear reason. Password/MFA tunnels wait for the askpass broker (VAULT-101) or russh.
- **One supervisor thread per running tunnel** (std threads, no async runtime). It blocks on a channel while the tunnel is up (no polling);
  it polls only while starting (readiness probe every 100 ms, bounded by `start_timeout`).
- **Readiness:** Local/Dynamic are up when the local port accepts a TCP connection (side effect: for Local, that probe makes the server
  open one empty connection to the target). Remote is up when ssh is still alive `remote_grace` (2 s) after its control socket
  appears: OpenSSH sends the forward requests before it opens the socket, and `ExitOnForwardFailure` ends ssh when one is refused.
  Without a control socket (Windows) Remote counts as up after 8 s alive.
- **Cleanup:** ssh runs in its own process group (Unix); stop sends SIGTERM to the group (ssh and its ProxyJump child), SIGKILL after
  2 s, then reaps. A guard does the same on drop and on a supervisor panic; dropping `Tunnels` waits for all of it.
- **Per-tunnel control socket** `<private 0700 dir>/<fnv64(id)>` with `ControlMaster=yes`, `ControlPersist=no`: the master stays in the
  foreground (stop() reaches it), and the socket lets the next run find and close a master orphaned by a crash (`reap_orphans()` at
  app start, and before each start of that tunnel). Not on Windows (no ControlMaster there).
- **Reconnect:** consecutive failures back off `initial · 2^(n-1)`, capped at 60 s, give up after `max_attempts` (default 8). Failures
  that can't heal by themselves (auth, host key, local port taken, bad settings, missing ssh) are not retried.

## Alternatives considered
- **russh in-process forwards.** One transport for terminal, files and tunnels, and password/MFA via the auth broker. Rejected for now:
  the russh transport is M06 work; the `Tunnel` model and the `State`/`Event` API are transport-neutral, so the runner can be swapped.
- **Share the terminal's ControlMaster (`-O forward`).** Saves a login, but ties the tunnel to the terminal tab's lifetime and the
  user's `ControlPersist` master, and can't work on Windows. Rejected; may return as an option ("carry over the open session").
- **tokio runtime** as in `crates/files`. Not needed for one blocking child per tunnel; std threads keep idle cost at zero and the crate small.

## Consequences
- Each tunnel is a separate SSH login (a separate MFA prompt once password tunnels exist).
- Windows: compiles; runs `ssh.exe -N` without a control socket, terminates only `ssh.exe` (a ProxyJump child should exit when its
  pipes close) and cannot reap orphans after a crash. Not verified on a Windows machine.
- Historical behavior, superseded by the SSH-011 amendment above: the user's `~/.ssh/config` applied to tunnel processes.
