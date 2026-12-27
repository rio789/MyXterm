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

## Comparison tree

- Expand **New** and select each of the three types. The home should show an empty form for that
  type while keeping previously opened result tabs.
- Run a comparison and find it under **Today**. Collapse and expand the date group and the
  **Comparison history** section. Reopen the comparison and confirm it reads the current files.
- Check a profile with records from earlier days and from a version without timestamps. Verify
  that dated groups sort newest first and undated entries remain usable under **Unknown date**.
- Compare two local files of the same name in different folders. The row should show the type
  icon, both names and their parent directories. Hover to see full paths and localized source
  names, including **本地** in Simplified Chinese. At narrow widths the row should remain
  within the sidebar.

The macOS arm64 GPUI regression covered all three New entries, empty path inputs, preservation of
open results, section and date-group toggles, row bounds at normal and narrow widths, and replay
from disk. The persistence test covered undated legacy records, date ordering and refreshing an
existing record without duplicating it. The desktop suite passed 872 tests and ignored 48.
Native light and dark theme visual checks remain pending.

## Comparison sidebar width

- Drag the right divider left and right on the comparison home and on a result tab.
- Verify that resizing the comparison sidebar leaves the session sidebar unchanged.
- Narrow the window to temporarily limit the chosen width, then widen it again to restore it.
- Quit after resizing and reopen Compare. Verify that the last width is restored. If the new
  window opens narrower, widen it again and verify that the saved width returns.

The macOS arm64 GPUI tests verified dragging on the home and result tabs, the width limits,
restoration after widening the window, and independence from the session sidebar. The desktop
suite passed 872 tests and ignored 48. The Fast App passed strict recursive signature
verification. Native pointer testing remains pending.

The persistence follow-up verified a SQLite round trip with a profile that initially stored
only the session sidebar width. The GPUI regression dragged the comparison divider and
reopened a workspace from the same profile, checking the restored width at two window sizes.
The macOS arm64 desktop suite passed 873 tests and ignored 48. A manual app restart was not tested.

On 2026-12-27, three focused macOS arm64 Compare regression tests and the separate sidebar
settings round-trip test passed. The GPUI tests drove multi-event divider drags and simulated
file drops on both sides of the form. The macOS UI automation drag did not change the width
in the Fast app on the Compare home or hexadecimal result tab. A physical pointer check is
still needed to distinguish an automation limitation from an application issue. Native width
restoration after a drag and Finder-to-app drops remain unverified.

A macOS 27.3.1 arm64 Fast bundle follow-up used a separate portable profile. The native
directory result showed left-only, right-only, and changed files while excluding `exclude.log`
with `*.log`. The changed file opened in both text and hexadecimal comparison, and the text
view's Differences Only filter hid the unchanged line. The directory history entry reopened
after relaunch and kept its ignore rule. The comparison pages were checked in Simplified
Chinese with light and high-contrast themes and in English with the dark theme.

On launch, the native app read a 365-point comparison width from the portable test database and
used the independent 225-point session width. The widths were set in the fixture database before
launch. This verifies startup restoration of stored values. Saving a width by native drag and
reopening with that width still need a physical pointer check.

The current worktree passed 873 macOS arm64 desktop tests with 48 ignored. The comparison core,
CLI, shared UI and standalone app passed 22 tests combined, with no failures.

The owner subsequently confirmed that both native macOS checks passed in JettyTerm: dragging
the comparison sidebar and retaining its width after restart, and dropping items from Finder
into the comparison form. This closes the two manual checks left open by the automation above.

## Compare source picker

The macOS GPUI regression checks that the source popup aligns under the trigger
without moving either path field. It tests switching sides, outside click and Escape
dismissal, a search with no matches, reopening with an empty query, and selecting a
matching connected SFTP source with Enter. The local label is Local in English and
本地 in Simplified Chinese. The macOS Fast app also showed the Chinese source popup
in a portable profile. Typing an unmatched query showed the empty state, and Escape
restored focus to the source button without moving the path fields. The owner
subsequently accepted the source picker and direct remote save changes.

## Follow-up verification

The shared comparison core and CLI suites passed, including the slow-link scale cases. The
standalone comparison core and CLI also pass `cargo check --target x86_64-pc-windows-gnu` and
`cargo check --target x86_64-unknown-linux-gnu`. These checks do not establish desktop runtime
acceptance on Windows or Linux.

A live connected SFTP source was exercised from Compare against a local file. Read-only
hexadecimal comparison displayed the remote `/root/.bashrc` and local fixture
`/tmp/jettyterm-compare-check/left.txt` with differences. No save or merge operation ran.
External SSH host coverage beyond that connected SFTP case, Windows/Linux desktop runtime,
and Developer ID signing and notarization remain pending.

An attempted Windows desktop `cargo check --target x86_64-pc-windows-gnu` could not reach
the desktop crate because the host has no `x86_64-w64-mingw32-gcc`; `aws-lc-sys` stopped
while building jitterentropy. This is an environment blocker, not Windows desktop runtime
evidence. A Windows build host or MinGW toolchain is required for that check.

The corresponding Linux desktop check is also blocked by the missing `x86_64-linux-gnu-gcc`
cross compiler while building `aws-lc-sys`. The existing Linux guest binary is evidence of a
previous build, not a fresh runtime verification of the current worktree.

The available Windows VM contains a previous JettyTerm executable, but launching it fails
during GPUI DirectX initialization because the VM reports no DXGI adapter (`0x887A0002`). This
does not verify the current worktree and does not establish Windows UI acceptance.

Owner-provided screenshots from the actual application run verify the Chinese text comparison
view and folder comparison view. They show side-by-side sources, difference navigation,
comparison rules and display options, comparison history grouped under Today, and folder rows
for content and one-sided differences. These screenshots count as manual acceptance evidence
for the text and folder result views, comparison history, and the shown Chinese layout. They do
not cover Finder drag-and-drop, sidebar restoration after an app restart, Windows/Linux desktop
runtime, external SSH hosts, or signing and notarization.
