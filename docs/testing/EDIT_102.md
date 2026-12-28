# EDIT-102 folder comparison

macOS arm64. Directory comparison, confirmed single-file copying and deletion.

## Using the comparison

- In Commander, navigate to the folders on the left and right, then choose **Compare folders**.
- To compare two SFTP sources, right-click the first folder or the open listing background and choose **Use as folder baseline**. On the second source, right-click the other folder or listing background and choose **Compare with folder**. The baseline appears on the left.
- The comparison tab shows both hosts or the local computer and their absolute roots. Enter optional ignore globs such as `.git, *.log` and start the scan. Relative paths identify the differing entries. Hover a clipped path to see it in full.
- On a **Contents differ** row, click **View differences** or double-click the row. The new read-only tab shows both sources and absolute paths in the original order. Return to the directory tab to continue reviewing the previous scan.
- The file comparison reads the current contents when opened or reloaded. Saved-file text comparison accepts UTF-8 and GB18030 files up to 2 MiB per side. Binary files and unavailable sources display a reason for the affected side.

- On a regular file difference, choose **Copy to left** or **Copy to right**. Check the source and destination in the warning and choose **Overwrite file**. Cancel leaves both files untouched. Only this comparison row is updated after the copy.
- On a verified regular file listed on one side only, choose the copy action toward
  the missing side. Review both paths, then choose **Copy file**. The action requires
  the destination parent directory to exist and never replaces an entry at the destination.
- Choose **Delete left** or **Delete right** for a verified regular file on a content
  difference or one-sided row. Check the side and full file location, then choose
  **Delete file** to permanently remove it. Cancel keeps the file. After removal,
  the row disappears if the file was unique or shows the remaining side if both existed.

## Verification

| Area | Evidence |
| --- | --- |
| Commander and comparison tab | The macOS GPUI test opened the current local and remote folders through Commander and rendered both roots and the result rows. It verified content differences in a nested file, entries unique to each side, a file versus directory, an ignored log and unchanged source bytes. It then repeated the scan on two independent SFTP connections and got the same results. |
| File differences from directory results | The macOS GPUI test clicked **查看差异** for a Commander local/SFTP result and double-clicked the same nested result in a comparison between independent SFTP connections. Both routes showed one changed block with the expected left and right contents, source labels, and absolute paths. The directory results persisted and both source files were unchanged. One-sided and type mismatch rows cannot open a text comparison. Reload identified a binary file, a removed file, and a disconnected SFTP source on the right. |
| Copy from directory results | The macOS GPUI test covered both Commander directions and an overwrite between two independent SFTP connections. It checked the source and destination labels and full paths in the warning, cancellation, exact binary bytes, the removal of the matching row and retention of unrelated rows. It also rejected independent changes to either reviewed file and a replacement SFTP worker during confirmation. |
| Copy a file missing from one side | The macOS GPUI regression copied files in both directions between local storage and SFTP. It also copied a file between two independent SFTP connections. It checked cancellation, rejection after the source changed, rejection when the destination appeared, and retention of unrelated rows. |
| Native copy to a missing destination | On macOS 27.3.1 arm64, the Fast app in a fresh portable profile showed the complete source and target paths for both directions. Cancel kept the result visible. Each successful copy removed only its own row. The two destination files matched their sources byte for byte and had mode `0600`. The pre-existing content difference remained and neither directory contained a staging file. |
| Delete from directory results | The macOS GPUI test checked the side and full path for a local and an SFTP file. It verified cancellation, refusal after the SFTP worker was replaced, and refusal after the selected file changed. Deleting one file of a pair kept the counterpart and converted the row to one-sided. Deleting a file unique to one side removed only that row. |
| Native delete confirmation | The Simplified Chinese macOS Fast app showed both delete actions on a regular file pair and only the applicable action for a left-only file. The left-only confirmation showed the side and complete path. Cancel closed the dialog and left both result rows and all fixture files intact. Successful deletion was exercised in the automated GPUI and OpenSSH tests and in the native non-loopback SFTP run below. |
| Copy path and size checks | The Files test replaced a destination directory with a symlink after review and verified that neither copy read nor overwrite used it. It also verified an over-limit file is refused. Directory scan tests distinguish changed links from copyable regular file pairs. |
| Files context menu | The GPUI test selected a folder on one host and opened comparison from another host with the same displayed path. It checked both host identities, blocked comparison with the same root on the same connection and cleared the folder baseline when its source disconnected. |
| Language | Bundled strings resolve in English and Simplified Chinese with the same interpolation markers. The open comparison tab and local source label update when switching languages. |
| Scan limits and cancellation | The Files tests cover byte comparison, ignored subtrees, non-followed links, depth and entry limits, over-limit content, and cancellation while the remote subsystem is stalled. An incomplete inventory yields an unverified result for a path whose absence could not be established. |
| System SSH | An isolated macOS OpenSSH test exercised directory scans on the established control socket and confirmed a local versus remote difference. It tested replacement with the original mode, upload to a missing path with mode `0600`, and downloading the exact bytes to a local fixture. An independent same-name creation before upload returned a conflict and kept the destination contents. Deletion refused a stale snapshot, then removed only the selected file after a fresh review. The other remote files were unchanged and no staging file remained. |
| Regression | On macOS arm64, 873 desktop tests passed and 48 were ignored. Files passed 120 unit tests and 24 integration tests in the default run. The comparison core passed 12 tests and the comparison engine CLI passed 5. The isolated OpenSSH test passed separately. |
| Packaging | The macOS Fast app rebuilt and passed strict ad-hoc signature verification. The packager retained debug information because `rust-objcopy` could not load `libLLVM.dylib`. This bundle was not notarized. Native non-loopback SFTP verification is recorded below. |

## Native non-loopback SFTP acceptance

On 2026-12-27, JettyTerm Fast ran in an isolated portable profile on macOS
27.3.1 (26C91), arm64. Its executable matched `target/fast/JettyTerm.app` byte for
byte. The SFTP server was a dedicated Debian 13 arm64 Docker container with
OpenSSH 10.0p2, reached through the host-only address `10.37.129.2:51235`.
The test compared a macOS temporary directory on the left with
`/home/jtverify/compare` on the right. All files and credentials were disposable
test fixtures. No production host or data was used.

| Scenario | Observed result |
| --- | --- |
| Local to SFTP | The confirmation identified both full paths for `upload.bin`. After confirmation only its row disappeared, reducing the count from five to four. `cmp` matched all 17 bytes. |
| SFTP to local | The confirmation identified both full paths for `download.bin`. After confirmation only its row disappeared, reducing the count from four to three. `cmp` matched all 19 bytes. |
| Destination created during confirmation | A separate process created the remote `race.txt` while the copy dialog was open. After confirmation the app reported that a file changed during review and asked to compare again. The row remained in the displayed scan. The remote file still matched the independent writer's bytes. |
| Cancel single-file deletion | The dialog identified the right side, `jtverify@10.37.129.2:51235`, and `/home/jtverify/compare/delete.txt`. After cancellation the three rows remained and the remote file's SHA-256 matched its value before cancellation. |
| Confirm single-file deletion | The app reported success. Only the `delete.txt` row changed, from a content difference to left-only. The remote path was absent. The local manifest and all other remote file hashes matched their pre-delete values, and the remote directory listing contained no staging files. |

This run covered one local directory and one OpenSSH SFTP endpoint. It did not
test a production host, other SFTP server implementations, or remote-to-remote
operations in the packaged UI. Batch synchronization and Windows and Linux
desktop acceptance were deferred.

## Scope and limits

Each side can scan up to 128 directories, 8,192 entries, 16 levels below the root, 16 MiB per file,
128 MiB of content and 30 seconds of worker time. A directory scan reads live files in sequence.
It does not provide a snapshot, and SFTP has no atomic no-follow open. Paths and attributes are
checked around reads. An in-progress OS call can delay local cancellation.

Copy supports regular files, including binary files, up to 2 MiB each. Copying to
a missing destination uses a staged file with private permissions and a no-overwrite
commit. SFTP creation requires `hardlink@openssh.com`. The operation does not copy
permissions from the source or create parent directories. For existing files, the destination must support the existing editor's staged
replacement, including OpenSSH POSIX rename for SFTP. Local replacement is supported on macOS.
Paths with symbolic-link components are rejected by the preflight and rechecks. SFTP v3 and macOS
do not provide a compare-and-swap rename. Another process can still change a path or file between the
last check and the rename. If the write or readback could not be confirmed, inspect both files
before retrying. Deletion checks the reviewed file again before removing it and checks that the
selected path is absent afterward. The other side of the result still reflects the last
comparison. The revision check and path-based removal are separate operations, so another
process can replace the path between them. Deletion is limited to one verified regular file
up to 2 MiB. Directory deletion and bulk operations remain outside this slice.
Windows and Linux desktop acceptance is deferred.

```sh
cargo fmt --all --check
git diff --check
cargo test --offline --locked -p jettyterm-compare-core -p jettyterm-compare-engine -p jettyterm-desktop -p jettyterm-files -- --test-threads=1
cargo test --offline --locked -p jettyterm-files --test editor_loopback -- --ignored --nocapture
cargo xtask bundle-macos --fast
codesign --verify --deep --strict target/fast/JettyTerm.app
```
