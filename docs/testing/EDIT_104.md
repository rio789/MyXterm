# EDIT-104 Read-only hexadecimal comparison

## Usage

Open **Compare → Hex comparison** and choose the two files. Each side can use **This computer**
or an already connected SFTP source. In directory results, choose **Hex** beside
a changed pair of regular files. The existing text comparison action remains available.

Offsets start at zero. Each row shows 16 bytes, with hexadecimal and ASCII side by side for
both files. A period represents a non-printable ASCII byte. A dash marks a missing counterpart.
Changed bytes are highlighted in both columns. **Previous difference** and **Next difference**
move between contiguous runs of changed offsets. Use the horizontal scrollbar if both sides
cannot fit on screen.

The view compares bytes at the same offset. An insertion or deletion that shifts the remaining
bytes can make them appear different. Each file is limited to 2 MiB. Reload reads current saved
bytes. There are no edit, merge or write actions in this view.

The existing history records the kind, ordered paths and saved host references. It includes
hex comparisons opened from directory results. Remote history entries still require a connected
SFTP source. Unsaved SSH sessions can participate in a comparison while connected.

## Acceptance

The core tests cover empty and identical inputs, non-text bytes, changes crossing a 16-byte
row boundary, a file ending before the other, and the maximum number of changed ranges under
the file size limit.

The macOS GPUI test uses one local file and one file on a test SFTP connection. It starts
from the Compare card and opens the same pair through directory results. It verifies that the
navigation reaches offsets `0x13`, `0x384` and `0x640`, including a byte beyond the shorter
file's end. It also checks horizontal scrolling in a narrow window, Simplified Chinese title
text, unchanged input bytes, and the remote 2 MiB limit when reopening a history entry.
The locale test checks every new label in English and Simplified Chinese.

The standalone CLI retains its text and directory commands. Binary editing, insertion-aware
alignment and Windows/Linux desktop acceptance are outside this slice.

| Check | Result |
| --- | --- |
| macOS arm64 desktop suite | 864 passed, 0 failed, 48 ignored by default. Includes the hex workflow and the existing Commander directory comparison regression. |
| Shared compare core and standalone CLI suites | 9 core and 5 CLI tests passed. |
| `cargo xtask bundle-macos --fast` | Built JettyTerm 0.1.0. Strict recursive signature verification and the app's `--version` check passed. The bundle is ad hoc signed and was not notarized. |
| Packaging warning | `rust-objcopy` could not load `libLLVM.dylib`. The bundle was produced with debug information retained. |

The SFTP regression uses a local test server. External SSH hosts and Windows/Linux desktop
environments were not tested.

On 2026-12-27, the macOS 27.3.1 arm64 Fast bundle was exercised with a separate portable
profile and two local binary fixtures. The native GUI highlighted the byte substitution at
`0x00000001` and the missing left-side byte at `0x00000004`. Next Difference selected the
second offset. After quitting and relaunching the app, the history entry reopened the comparison.
