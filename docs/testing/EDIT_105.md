# EDIT-105 Shared editor UI and standalone macOS editor

The shared `jettyterm-editor-ui` crate is linked into JettyTerm and the standalone
`jettyterm-editor-engine` binary. The editor executable has no JettyTerm session, SFTP,
or credential dependencies. The desktop retains its regular Files panel workflow.

## Build and open on macOS

```sh
cargo build --locked --profile fast -p jettyterm-editor-engine
target/fast/jettyterm-editor-engine /absolute/path/to/file.txt
cargo xtask bundle-editor-macos --fast
open -a "$PWD/target/fast/JettyEditor.app" /absolute/path/to/file.txt
```

In Finder, use **Open With** and choose **JettyEditor**. The app is an alternate text
editor and does not change system defaults. The standalone editor works with local
UTF-8 files up to 2 MiB. Files with mixed line endings are read-only. Stale disk revisions
and paths that cannot be safely replaced fail without discarding the editable draft.

## Acceptance

Verified on macOS 27.3.1 (26C91), Apple silicon.

| Check | Result |
| --- | --- |
| JettyEditor and JettyTerm Fast bundles | Built and passed strict local signature verification. Both bundles are ad-hoc signed and lack notarization. |
| macOS document-open event | LaunchServices opened a YAML fixture in JettyEditor. Syntax highlighting and find and replace were visible in the editor. |
| Local save from the GUI | Command-S wrote the edited fixture to disk. The macOS last-used extended attribute retained the same value. Unknown extended attributes and ACLs are still rejected. |
| Command-line launch | The standalone binary opened a Rust fixture with syntax highlighting. |
| Unsaved close and quit | Command-W and Command-Q showed Save, Discard, and Cancel. Cancel kept the draft. Discard exited without changing the on-disk fixture. |
| Shared editor and standalone unit tests | 8 and 7 passed, respectively. Cases include stale revisions, permission and metadata preservation, UTF-8 BOM and CRLF, and unsaved operations. |
| JettyTerm desktop regression suite | 857 passed, 48 ignored. No live SSH/SFTP round trip was performed for this change. |
| Editor bundle unit test | Passed. The full xtask suite had 21 passes and two failures in unchanged update metadata tests for the legacy `myxterm_0.5.0_amd64.deb` name. |

Windows and Linux desktop verification are deferred. The standalone editor opens
local files. Remote editing continues to use JettyTerm's SFTP workflow.
