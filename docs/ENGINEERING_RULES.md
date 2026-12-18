# Engineering rules

The binding project rules (§1–§11 below; code and docs cite them as "ENGINEERING_RULES §N"), then coding standards and
day-to-day mechanics.

## §1 Mission
Build MyXterm: the best **free, open-source, cross-platform** (macOS · Windows · Linux) remote-infrastructure workstation,
a replacement for MobaXterm Professional that is faster, safer and nicer to use. Users are network, security, sysadmin, SRE and
NOC/SOC engineers who live in terminals 8 h/day with 10–100 tabs and up to 10k saved sessions. Identity values (About screen,
installers, metadata) come only from `docs/PROJECT_INFO.md`.

## §2 Priorities (in this order, when they conflict)
1. **Security & data integrity**: never corrupt files, leak secrets, or act on the wrong host.
2. **Speed**: latency, throughput, startup, idle cost. Performance is a feature with a budget, not a later phase.
3. **Correctness & compatibility**: VT/xterm, SSH interop, legacy network gear.
4. **UX**: dense, keyboard-first, calm, consistent across OSes.
5. **Feature breadth**: P0 → P1 → P2 (see `ROADMAP.md`).

## §3 Free forever (non-negotiable)
No payments, editions, premium features, license keys, accounts, mandatory cloud, ads, or mandatory telemetry. Every user gets
everything, enterprise features included. License: **Apache-2.0**; contributions under DCO sign-off. Optional third-party
integrations stay optional. Never add a paid dependency to the core.

**Updates**: the app checks for new versions on GitHub/mirror (signed metadata, no tracking, off in offline mode, policy-lockable,
never restarts over live sessions). Design: `docs/architecture/UPDATE_SYSTEM.md`.

## §4 Performance
Budget numbers: `docs/performance/PERFORMANCE_BUDGET.md`. Rules:
- **Measure first.** No optimization claim without a benchmark in `benchmarks/`. No feature merges if it breaks a budget.
- **Hot path = PTY/SSH bytes → VT parser → grid → renderer.** Zero allocations per byte, batch per frame, damage-tracked
  rendering, frame-paced to the display; never block on the UI thread; never JSON-encode terminal bytes.
- **Idle means 0 %**: no polling timers, no idle animations, render only on damage, cursor blink via a timer that stops when unfocused.
- **Lazy everything**: first frame + local shell before loading SFTP, monitoring, plugins, fonts beyond the first, DB indexes.
- **Bounded everything**: scrollback, queues, channels, caches have hard caps and backpressure.
- **Virtualize every list** (session tree, file lists, transfer history, logs). Never load a whole large file into RAM.
- **Release profile**: LTO=fat, codegen-units=1, **`panic=unwind`** (catch at task boundaries: one bad task costs one tab,
  not 100), mimalloc if measured better, PGO before releases; binary size tracked per PR.
- **Zero heap allocations** per steady-state frame and per parsed byte, enforced by a counting-allocator test.
- Background tabs parse but never render; occluded windows present nothing; cursor blink off by default.
- Perf regressions above the noise threshold fail CI.

## §5 Architecture
UI ⟂ protocols ⟂ session management ⟂ credentials ⟂ transfers ⟂ monitoring: separate crates, typed interfaces.
Explicit state machines; cancellable async; deterministic cleanup; no orphan processes/sockets; one session's crash never affects
another; SFTP failure never blocks its SSH terminal; the file browser is bound to an explicit host+identity, never inferred from
prompt text. Typed, validated IPC; remote data is untrusted; structured process args only (never shell-interpolate). Listeners
bind loopback by default. Never silently accept changed host keys or invalid certs. The opt-in vault design
(ADR-0008) is separate and excluded from portable builds. Under
[VAULT-105](architecture/adr/ADR-0015-device-credentials.md), encrypt credentials independently in
device-local SQLite with one OS-protected master key per user and device. Start with a fresh index,
leave old data unread and unchanged, and keep the entire store outside portable folders. No plaintext, no
key stored beside the data, no silent fallback between stores (ADR-0008). Never reinvent crypto.

**UI rules** (full spec `docs/design/UI_SPEC.md`): every remote pane shows a non-hideable identity strip; one auth broker per
connection (prompt once, in-pane, never steal focus); no background event ever moves keyboard focus; overlays never resize
terminals; production safety (UI_SPEC §5) is cross-cutting: every feature implements it, and its test suite is a release gate.
**UI definition of done**: it really works · dark + light + HC · keyboard + focus correct · a11y checks pass ·
empty/loading/error/long-content states · small screen + high-DPI · platform differences handled · visual-regression +
functional tests green · perf within budget · docs updated. A happy-path screenshot is not done.

## §6 Design review
Review gates: requirements, architecture/stack, terminal engine, SSH, SFTP/transfer, vault, UI design, threat model, plugin
system, perf strategy, release readiness, and any critical bug or security finding. A review request states the problem, the
constraints, the proposal, at least one alternative, the relevant files and specific questions; it asks for criticism, not
approval. Disagreement is settled with a prototype, benchmark or test (max two rounds), then decided, with the reason recorded
in an ADR (`docs/architecture/adr/`). Never put secrets, real hostnames, customer data or private keys into a review.

## §7 How a change is made
1. Read `docs/PROJECT_STATUS.md` and the maintainer's task list.
2. `git status`, recent log, CI state. Re-run the baseline tests for the area you touch.
3. One increment at a time: the smallest complete production-quality change; tests first where practical.
4. Gate: build + tests + clippy/fmt + perf benchmarks for touched hot paths + security self-review (`scripts/gate.sh`).
5. Update status files, `features.toml`/`bugs.toml`, changelog; commit on a feature branch; push; check CI.
6. Write the next action in the maintainer's task list.

If a test fails: stop, find the root cause, fix, re-run the affected regression tests. Never disable or skip tests to go green.

## §8 Owner decisions
Only the owner decides: repo name/visibility or making anything public · license · installing system-level software · anything
costing money (CI minutes beyond the free tier, certificates, developer accounts) · touching real production hosts ·
deleting/rewriting history · signing keys. Everything else is decided by the maintainer and documented (the maintainer's decision log,
ADRs in `docs/architecture/adr/`).

## §9 Git
Branches `feature/…`, `fix/…`, `perf/…`, `security/…`. Conventional commits with IDs: `feat(ssh): host-key store [SSH-004]`.
PRs into `main`; never push failing code to `main`; no force-push; pin Actions by SHA; never commit secrets.

## §10 Honesty
Never fabricate test results, benchmarks, CI runs, reviews, platform verification, screenshots or download links.
Untested platform = "not verified". Unmeasured target = "proposed". Progress % only computed from `features.toml`.

## §11 Environment
Dev host, toolchain and verification setup: the maintainer's notes. Windows/Linux verification runs on
GitHub Actions and Docker/VMs.

# Coding standards and mechanics

## Commands (cross-platform, no shell scripts)
| Command | What it does |
|---|---|
| `cargo xtask status` | validate `docs/features.toml` + `docs/bugs.toml`, regenerate numbers in `docs/PROJECT_STATUS.md` |
| `cargo xtask status --check` | same, but fail if the page is stale (CI) |
| `cargo test --workspace` / `cargo nextest run` | tests |
| `cargo clippy --workspace --all-targets -- -D warnings` | lints (must be clean) |
| `cargo fmt --all --check` | formatting |
| `gitleaks git . && gitleaks dir .` | secret scan |

**Commit gate:** chain checks with `&&`, never `;`: `cargo xtask status --check && cargo clippy … && cargo nextest run && gitleaks dir . && git commit …`.
A failing check must stop the commit. (Lesson from `174c603`, where build output got committed because a scan warning didn't block.)
More `xtask` commands (bootstrap, build, run, test-*, bench, lint, package) arrive in T4.1.

## Toolchain
Pinned in `rust-toolchain.toml` (Rust 1.100.0). Bump it deliberately, in its own PR, after running the full test and benchmark suite.
Workspace edition 2024, resolver 3. Release profile per PERFORMANCE_BUDGET rule 10 (`panic = "unwind"`).

## Rust standards
- `#![forbid(unsafe_code)]` in every crate except the few that need FFI (PTY, GPU, platform). Each `unsafe` block gets a `// SAFETY:` comment and a test.
- No `unwrap()`/`expect()` on untrusted or remote data; `expect` only for true invariants, with a message saying why it holds.
- Errors are typed (`thiserror`-style) in libraries; human-readable, actionable messages at the UI edge (UI_SPEC error copy rules).
- No blocking calls on UI or runtime threads (PERFORMANCE_BUDGET rule 7); no allocation in hot loops (counting-allocator tests).
- Remote data is untrusted: bounded parsing, explicit limits, no shell interpolation, structured process arguments only.
- Secrets never reach logs, `Debug` output, panics, crash dumps or files: wrap them in a redacting type.
- Public items documented; modules small and independently testable; dependencies injected through traits at crate boundaries.

## Data files
- `docs/features.toml`: every feature, ID `AREA-NNN`. Status moves `planned → in_progress → partial/implemented → verified`; `implemented` and beyond need acceptance criteria; `verified` needs passing tests on every applicable platform.
- `docs/bugs.toml`: regression requirements `REG-NNN`, competitor defects `MOBA-NNN`, our bugs `BUG-NNN`.
- `docs/PROJECT_INFO.md`: product identity (name, author, license, URLs). Code and installers generate from it; never hand-copy.

## Commits and branches
Conventional commits with IDs, DCO sign-off (`git commit -s`). Branch names `feature/`, `fix/`, `perf/`, `security/`, `docs/`, `chore/`.
During M00 (no CI yet) documentation and tooling commits go to `main`; from T4.2 everything goes through PRs with green CI.
