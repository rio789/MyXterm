# EDIT-106 JettyCompare macOS app

## Build and use

```sh
cargo xtask bundle-compare-macos --fast
open target/fast/JettyCompare.app
```

Choose **Text**, **Folders**, or **Hexadecimal**. Browse or drop one local item
onto each side, then choose **Compare**. Folder mode supports optional ignore globs.
A changed regular-file pair offers **Compare text** and **Compare hex**.
**Back to folder results** restores the scan. **Reload** reads the current files again.
The text and hexadecimal views offer previous and next difference navigation.

The existing `jettyterm-compare-engine` CLI retains its commands and exit codes.
JettyTerm continues to provide the remote SFTP and merge workflows. JettyCompare
compares local files read-only and ships with its own macOS bundle identity.
Text and hex views use a 2 MiB per-file limit. Text additionally requires UTF-8
and is limited to 50,000 lines. Directory scans report when results are incomplete.

## Acceptance

Verified on macOS 27.3.1 (26C91), Apple silicon.

| Check | Result |
| --- | --- |
| JettyCompare Fast bundle | Built and passed plist validation and strict local signature verification. Version 0.1.0. Ad-hoc signature without notarization. |
| Native GUI | Launched through LaunchServices. Used the native pickers for both sides, navigated text differences, compared directories, opened text and hex results from a changed file pair, and returned to the folder result. Verified the fixtures stayed unchanged. |
| GPUI and local inputs | 3 app tests passed. Simulated external drops cover both target sides and multi-item rejection. Tests also cover drill-down, restoring results, unchanged inputs, and refusal of a substituted symlink parent. Native Finder dragging was not manually exercised. |
| Shared comparison and CLI | 9 core tests, 1 shared UI test and 5 CLI integration tests passed. |
| JettyTerm regression | 856 passed, 48 ignored. Includes a local SFTP fixture for the existing comparison workspace. External SSH hosts were not exercised. |
| Packaging regression | All 5 bundle tests passed. JettyTerm.app and JettyEditor.app also rebuilt in Fast and passed the bundle signature checks. |

Windows and Linux desktop acceptance, Developer ID signing, the full release build,
and standalone SFTP or merge operations are outside this macOS Fast verification.
The build retains debug information on this toolchain because `rust-objcopy`
could not load `libLLVM.dylib`.
