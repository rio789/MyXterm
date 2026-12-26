# EDIT-103 Compare workspace and standalone engine

## Desktop workflow

Open **Compare** below **Credentials**. Choose **Text comparison** or **Folder comparison**.
For each side, select **This computer** or a ready SFTP source. Use **Browse** for local paths
or enter an absolute path. When a side is local, drop one file or folder onto its card or
path input to fill that side. The other path and comparison kind stay unchanged. To make
a remote source available, connect to the host and open
**Files**. Optional folder ignore rules apply to both sides. **Start comparison** opens the
existing result tab, where any file writes still require the existing confirmation.

The left sidebar remembers up to 32 launches from this workspace, including the chosen order and
ignore rules. Context-menu and Commander comparisons retain their existing workflow. History
reopens current contents. A remote entry requires its saved session to be connected over SFTP and
still match the recorded target. One-off SSH connections work for the current comparison while
connected. They do not generate persistent entries. A failed comparison can be retried from history.

## Standalone binary

```sh
cargo build --locked --profile fast -p jettyterm-compare-engine
target/fast/jettyterm-compare-engine text LEFT.txt RIGHT.txt
target/fast/jettyterm-compare-engine directory --ignore '.git,*.log' LEFT_DIR RIGHT_DIR
```

The CLI reads local paths and prints results. Exit codes are 0 for equal, 1 for different,
and 2 for invalid input, an I/O error or an incomplete scan. Text must be UTF-8 with optional
BOM, up to 2 MiB and 50,000 lines per file. The CLI and desktop use the same line alignment,
difference blocks, and directory snapshot comparison in `jettyterm-compare-core`. The desktop
also uses the core to calculate merge drafts. The CLI has no write or SSH commands. Directory roots must use paths without symbolic link
components. On macOS, use the canonical path for trees under aliases such as `/var`.

## Acceptance

The macOS arm64 GPUI regression covers navigation, comparison results for local and same-host
SFTP text files, and the local/local, local/SFTP and SFTP/SFTP directory combinations.
It uses the system SFTP server process with temporary fixtures. History coverage checks replay
after reloading the profile data, reading modified content, preserving the side order and ignore
rules, and reporting unavailable remote sources without creating a new terminal tab.

The desktop model and CLI regression use the same mixed-line-ending fixture and assert the same
aligned blocks, including the missing final newline. The CLI also checks unchanged input bytes,
directory ignore and type differences, scan limits, and invalid input.

| Check | Result |
| --- | --- |
| `cargo test --locked -p jettyterm-desktop --bin jettyterm -- --test-threads=1` | 861 passed, 47 ignored in the default run. |
| `cargo test --locked -p jettyterm-compare-core -p jettyterm-compare-engine -p jettyterm-files` | 5 core, 5 CLI and 143 Files tests passed. One Files test was ignored by default. |
| `cargo build --locked --profile fast -p jettyterm-compare-engine` | Built independently. The normal dependency tree contains neither GPUI nor SSH. |
| `cargo xtask bundle-macos --fast` | Built the macOS arm64 Fast App. The app and the nested engines passed strict recursive signature verification. The app and CLI reported version 0.1.0. The bundled CLI reported differences in both smoke tests and left the inputs unchanged. |
| Packaging warning | This toolchain's `rust-objcopy` could not load `libLLVM.dylib`. The Fast binaries retained their debug information. The bundle uses an ad hoc signature and was not notarized. |

A macOS layout regression verifies that history in the Compare workspace and its results
stays below the tab bar and above the full-width status bar, with or without the session
sidebar preference enabled. The desktop suite passed 864 tests, with 48 ignored by default.

Manual testing against external SSH hosts and Windows/Linux desktop acceptance are pending.
This baseline deferred standalone packaging and hexadecimal comparison. Those are covered by EDIT-106 and EDIT-104, respectively. Media, tables and directory synchronization remain deferred.

## Local drops and form theme

- With both path inputs empty, switch between text, hex, and folder comparison. The local inputs
  should offer to drop a file in text and hex modes or a folder in folder mode. Select a connected
  SFTP source on one side and confirm only that side asks for an absolute path. Repeat in English
  and Simplified Chinese.
- Drag a file from Finder onto each local side in text or hex comparison. In folder comparison,
  drag a folder onto each local side. A drop fills the target path without starting a comparison.
- Drop two items together and confirm the app reports the one-item limit. Try a local drop
  onto a connected SFTP side and confirm its path stays unchanged.
- In light, dark, and high-contrast themes, check both path inputs and the ignore rules input.
  Confirm the text and caret are readable and that the focus indicator follows the active field.

The macOS arm64 GPUI regression verified the placeholder text on both sides, all three comparison
kinds, switching languages, and changing the left source between local and SFTP.

The macOS arm64 GPUI regression simulated external drops onto both sides and directly onto path
inputs. It verified file and directory paths, rejection of multiple items, and preservation of
the remote path. The desktop suite passed with 857 tests passed and 48 ignored. The Fast app
built and passed strict recursive signature verification. Native Finder drag and visual theme
checks remain unverified. Windows and Linux acceptance remain deferred.

## History cards

Compare two local files with the same name in different folders. The history card should
show the comparison type, both names, their parent folders and a **Local** badge on each
side. In Simplified Chinese the badge reads **本地**. Hover over the card to see both
complete paths. Resize the window and confirm that long names stay within the sidebar.
Click a card to reopen the comparison with the current file contents.

The macOS GPUI regression checks localized source labels, name and parent extraction,
card and badge bounds at normal and narrow window sizes, and replay from disk.
Native light and dark theme visual checks remain pending.
