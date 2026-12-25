# EDIT-101 remote folder search

December 25, 2026 · macOS arm64 · Rust 1.100.0

## Scope

The Files context menu starts a read-only search from the selected remote folder or the current listing.
Search can use literal text or regex, plus an optional basename substring or `*` / `?` glob filter.
Results show the relative path, one-based line number and preview. The editor reuses a tab for the same
connection and full path, keeping its unsaved buffer. Local folder search and batch replacement are outside
this round. Windows and Linux desktop acceptance is deferred.

## Results

| Coverage | Result |
| --- | --- |
| Files menu and search pane | Passed on macOS GPUI. Opened from both the list background and a directory row, verified the search root, submitted a regex and filename filter, saw only the matching YAML line, clicked the result, and verified path and line routing. An invalid regex produced an error and no matches. Both UI languages resolve the search strings. |
| Editor tab and cursor | Passed on macOS GPUI. Reused the existing connection and path without replacing unsaved text or the dirty state. Verified that line 120 is visible after loading, that out-of-range lines clamp, and that read-only text remains read-only. |
| Search behavior and limits | Seven Files tests passed. These cover literal and regex matching, substring and glob filtering, binary and invalid UTF-8 rejection, symlink skipping, invalid input, Unicode previews, cancellation during a stalled subsystem open, and scan caps for depth, directories, files, bytes, results and time. |
| Isolated OpenSSH | Both explicit loopback tests passed. The built-in SSH engine returned the matching line from a synthetic CRLF YAML file. System OpenSSH searched through the authenticated control socket with no separate login and left the source bytes unchanged. |
| Native macOS workflow | In a temporary portable Fast App, used **Find in Folder** on the Files background, searched for `target`, and clicked the one YAML result. The editor displayed line 82 at column 1. After typing into the buffer and clicking the result again, the single editor tab retained the edit and showed **Unsaved** at line 82, column 1. The fixture file remained byte-for-byte unchanged. Before opening the editor, the search inputs already followed the dark theme. |
| Regression | Desktop suite passed 826 tests (43 ignored by default). Files passed 100 unit tests and 24 integration tests in the default run. The two explicit loopback cases passed separately. |
| Fast App | Rebuilt and verified with `codesign --verify --deep --strict`. The app is ad-hoc signed and has not been notarized. The build retained debug information where `rust-objcopy` could not load `libLLVM.dylib`. |

## Repeatable checks

```sh
cargo fmt --all --check
git diff --check
cargo test --offline --locked -p jettyterm-desktop -p jettyterm-files
cargo test --offline --locked -p jettyterm-desktop builtin_ssh_cjk_conflict_after_transport_interrupt -- --ignored --nocapture
cargo test --offline --locked -p jettyterm-files --test editor_loopback -- --ignored --nocapture
cargo xtask status --check
cargo xtask bundle-macos --fast
codesign --verify --deep --strict target/fast/JettyTerm.app
```

The explicit loopback tests require macOS OpenSSH and an unprivileged account. The tests use synthetic
files and ephemeral servers on loopback. The automated GPUI tests exercise the context menu, inputs,
results and editor state. SFTP cannot provide an atomic snapshot of paths being concurrently changed.
