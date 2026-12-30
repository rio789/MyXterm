# MyXterm UI/UX Specification

Version 1.2 · 2026-11-27 · Status: **agreed in design review (DES-001 R1–R2, DES-002, DES-003, ARCH-001 §4 design-research items)** · not yet user-tested
Sources (design reviews with the reasoning and full element specs):
- R1 UI_REVIEW_R1 — layouts, wireframes, 47 element specs (§2.x), tokens (§3), keyboard (§4), risks (§5)
- R2 UI_REVIEW_R2 — resolutions, 9 new element specs (§2a–2i), step-count gate (§3)
- DES-002 UPDATE_REVIEW_R1 — update system + About screen (§5, §9)
- DES-003 MANDATE_REVIEW_R1 — owner's 2027 UI/UX mandate reconciled (C1–C12; final palette, densities, type, presets, paste-to-connect, identity)
This file holds the **decisions**. Tokens are proposals until the automated contrast check passes.

## 1. Product stance
MobaXterm users stay for its breadth despite the UI. MyXterm wins by fixing what causes real damage or daily friction:
the file browser showing the wrong host, duplicate prompts, frozen sessions, tab chaos at 100 tabs, weak search, no safety
model for production. It also has to be visibly faster at everything. Breadth comes in tiers; the design language is proven on P0 first.

## 2. Layout: one skeleton, a chrome dial (R1 §1.3)
Regions (**one command bar row**, amended by DES-006 / MENUBAR_R1: 36 px (DES-007), menu titles on Windows/Linux, four labelled buttons in two groups, command search, pin; pinned by default on every OS; unpinned it takes no space and shows as an overlay only on an explicit act (☰ in the tab bar, palette, View menu), never on hover; narrow windows drop the search text, then labels group by group, then fold the menus into ☰, then move buttons into »: never wrap or clip. Contextual actions still live at the right end of each identity strip, in tool-tab headers and in sidebar headers; DES-003 C2): **title row** (workspace switcher · the box · indicators: alerts / transfers / tunnels / broadcast / offline / policy) ·
**rail** 40 logical px with icons only, 60 logical px with labels (New session, Connect, Local terminal, Tunnels, Network, Credentials, Settings, About, and a sidebar toggle at the bottom) · **sidebar** (one view, 220–420 px, default 260) ·
**work area** (tab bar → split tree of panes; each pane has an identity strip) · **docks** (right: Files; bottom: Transfers/Diagnostics/Search; closed by default) ·
**status bar** 22 px.

The navigation rail's **Show labels** and **Hide labels** menu items set label visibility for both the rail and the tab-bar commands. The selection is saved in the profile. Tab-bar commands use icons only below 1200 logical pixels.

| Chrome level | When | What changes |
|---|---|---|
| Full | default: width ≥ 1280 **and** height ≥ 800 | everything shown, sidebar pinned |
| Compact | default otherwise; **two separate triggers** (RF-10): height < 800 merges title row and tab bar; width < 1280 folds the rail and makes the sidebar an overlay | a 1366×768 laptop keeps rail + pinned sidebar and gets one merged top row (save height, not navigation) |
| Focus | `Cmd+Shift+M` / `Ctrl+Shift+M` | only panes + identity strips; alerts become toasts |

Hard rules: elements never move between levels. **Overlays never resize a terminal** (no SIGWINCH, no pager corruption on network gear);
pinned docks may resize, and warn once if a pane would drop below 80 columns. Docks never auto-open. Any tab, pane, dock or tool can
be detached into its own window; workspaces remember monitor placement and never restore off-screen.
**Files dock and "Open Files automatically" (the one dock that follows a tab; BUG-075).** A dock is a layout column, so it may
appear or disappear only when the user acts, never when a background event arrives: the SFTP answer comes a moment *after* the
shell started, and a column inserted then narrows the terminal under whatever is running (vim, top, a router's pager). Rules:
(1) **reserved at tab open**: an SSH tab whose saved session had SFTP the last time it answered opens with the Files column
already in place (it says "Waiting for the terminal to sign in", then lists), so the terminal has its final width before the
shell exists; (2) a session that never answered or has no SFTP (switch, router, firewall) opens **without** the column, so a
device never shows an empty one; (3) when SFTP comes up on a tab that opened without the column (a server's first connection),
nothing moves: the status bar's Files hint reads "Files ready", and the dock opens the next time the user comes to that tab
or presses the Files shortcut; (4) a reserved column whose SFTP is missing or failed stays, saying why, until the user comes
to the tab again. "The user acts" = activating the tab, moving the keyboard to another pane of a split, toggling Files or the
setting. Chosen over "reserve for every SSH tab" (an empty column beside every network device until the user acts) and over
"always wait for the next user action" (Files would never be beside a freshly opened server tab, the MobaXterm behaviour the
setting exists for). What is remembered is the session id only (`files_seen` in settings.toml, capped), never a host name.
Right-click the Files list background to refresh, copy the current path, upload or create a folder or file.
Only right-clicking a directory entry (excluding symbolic links) offers **Set as start folder**. It saves that directory.
New file and New folder open the same window-centered modal with the destination, a focused name field, Cancel and Create. Enter submits, Esc cancels.
Right-click an entry to select it and act on that entry. Delete opens a centered confirmation dialog immediately. Standard SFTP deletion counts a folder after confirmation and before deleting it. Quick Delete (rm) uses the remote SSH shell and skips the count. Both are permanent and require a second confirmation on PROD.
Rename edits the name in its original list row. Enter saves, and Esc or a click outside cancels.
Transfer conflicts open a centered dialog comparing both files. Esc skips the current conflict. Batch choices retain PROD overwrite safeguards.
For folder uploads and downloads, ask once before merging each existing destination root. Skip writes nothing. Overwrite includes matching nested files and preserves entries found only at the destination. PROD confirms the root twice. Downloads into new folders need no confirmation. If a conflicting file appears in a new download folder during transfer, leave it untouched and report it as skipped.
Uploads and downloads show cumulative bytes, a size-based progress bar, elapsed time since queuing and an ETA based on transfer progress when available. The average speed uses cumulative transferred bytes and time since the first transfer progress update. It appears after at least one second of progress, even when the total size is unknown. History retains total elapsed time. Transfer history in the Files dock and Commander displays status in the current UI language and preserves file paths and backend diagnostic text.
The active transfer row shows bytes and percentage between the name and the folder file count. Below the progress bar, average speed appears before elapsed time and ETA.
Folder transfers count successfully copied files, including nested and empty files. Uploads count the local source before copying. Downloads start copying from each directory as soon as it is listed. The total is shown once all source directories have been listed successfully.
Download in the toolbar and the context menu works for files and folders. Folder downloads preserve the directory structure, including empty folders, in the local Downloads folder. Symbolic links inside the folder are skipped. Enter and double-click still open folders for browsing.
Folder history summaries and the download history tooltip's file-manager hint follow the interface language. Names, paths and diagnostic text are kept as received.
Each saved SSH session remembers its start folder, Follow terminal folder and Show hidden files. Both switches default to off. When following, a known directory on the bound host takes precedence over the start folder. A missing start folder falls back to the server home.
External editing (SFTP-006) opens a private local copy in a text editor. Saving queues an upload to the original path. Consecutive saves are
combined while the current upload finishes. For each local edit copy, transfer history keeps the initial download
and the latest upload result once a save has been attempted. Files and Commander show the transfer direction
and outcome with separate icons. Ordinary transfers keep separate history entries.
The original remote revision is checked before committing. PROD still requires overwrite confirmation. If a save fails,
keep the local edit copy and show its path. Closing the panel entity removes clean copies.
The Files toolbar replaces the host title row above the path. Narrow docks hide the SFTP badge to keep actions accessible.
Drag the divider at the left edge of Files to change its width. The window keeps the chosen width while it is open
and reduces it when space is limited. The terminal applies its new grid size when the drag ends.
Core implication: all terminal state lives in the Rust core; renderers are stateless views.
Wireframes at 1440×900 and 1280×720: R1 §1.4–1.5.

### 2.21 Built-in SFTP editor (EDIT-001, first release)

In Files, **Edit** opens the built-in editor by default. **Open With** offers the built-in editor, the system
default text editor and detected external editors in a submenu. Hover or click **Open With** to show the
submenu beside the still-visible context menu. Prefer the right side and open to the left when space is limited.
Choosing an editor here leaves the default in Settings unchanged. External saves follow SFTP-006.

Open a native GPUI Component editor tab beside the terminal. Keep Files bound to the source SSH session.
Reuse a tab only for the same session, host, account and full remote path. Show the filename and a dirty dot
in the tab, host and full path above the buffer, and save state, line, column, encoding, line ending and language
in the status bar. Editor status and line/column labels follow the current interface language. Backend diagnostics stay as received. Apply §5 production indicators and confirmations. Switching tabs preserves caret, selection,
scroll position and unsaved text. Editor shortcuts apply only while editing and never send input to the shell.

Provide Save, Reload, Undo, Redo, Find and Replace. Support regex search, go to line, line numbers, current-line
highlighting, automatic indentation, matching brackets, folding where supported, soft wrap, font sizing and
Chinese input. Follow the app's light and dark themes. Use Tree-sitter with filename and extension detection.
Use GPUI Component 0.12.0 (Apache-2.0) with JettyTerm's pinned GPUI runtime. YAML (including Compose), JSON,
shell (including .bashrc and .profile), Dockerfile, Nginx, INI and dotenv have highlight tests in both themes.
Detect dotenv files such as `.env`, `.env.local` and `staging.env`. Detect Nginx by filename or a recognized
configuration path under an `nginx` directory. TOML, Python, JavaScript, TypeScript, PHP, Lua, Rust, Go, Java,
C/C++, SQL and Markdown also have grammar mappings. Logs, Apache, generic `.conf` files, XML and unknown
formats use plain text.

Read through the existing SFTP connection. Preserve encoding, BOM, line endings and final newline state.
For binary data, unsupported encodings or files above the 2 MiB editable size limit, explain the reason and offer
read-only viewing where safe or external opening. Never upload a lossy conversion.

**Save** (Cmd+S on macOS, Ctrl+S elsewhere) checks the original or last confirmed revision, including content.
Stage and verify the upload, recheck the destination before atomic replacement and preserve ownership and mode.
Stop if safe replacement is unavailable or the path has become a symbolic link. Confirm PROD writes with host
and path. Clear the dot only after the server confirms the current buffer revision. A newer edit stays dirty.
SFTP v3 has no conditional rename. Another writer can still change the file between the final check and rename.

On conflict, retain the buffer and offer to inspect both versions, reload with discard confirmation, or explicitly
overwrite the reviewed revision. A further remote change prompts again. On failure or disconnect show the reason,
retain edits and allow retry on the original identity after reconnect. Reload and any close affecting dirty buffers
offer **Save / Discard / Cancel**. Wait for successful saves before continuing. Cancel or failure leaves the buffer open.
Folder search follows the separate EDIT-101 design below. Language-server completion is outside this slice.

#### 2.21.1 Find in Folder (EDIT-101)

In a connected remote Files panel, right-click a directory or the list background and choose **Find in Folder**.
Use the selected directory or the current location, respectively. Show the source connection and search root so
the scope stays clear if Files later changes location. The search accepts a literal query or a regular expression
and an optional filename filter. Matching is case-sensitive and line-based. The filename filter matches a
substring of the basename, or the full basename with `*` and `?` wildcards. An invalid regular expression shows
an inline error without scanning.

Scan the selected tree through the current SFTP connection using read-only operations. Skip binary files and
symbolic links. Bound the scan and the number of results. Keep the UI responsive and offer **Cancel** while
scanning. Distinguish a finished search with no matches from a cancelled, limited or failed search so users can
tell when results are incomplete. Each scan allows up to 128 directories, 8,192 listing entries, 512 candidate
files, 16 descendant levels, 2 MiB per file, 16 MiB of file contents in total, 1,000 matching lines and 20 seconds
of scan time. Each input accepts up to 1,024 UTF-8 bytes. The results contain one preview per matching line.
The scan works on UTF-8 text and does not provide a snapshot of a directory being modified concurrently.

Each result shows the file path, line number and matching text preview. Select a result to open the built-in
editor and move to the reported line. Reuse an existing tab only for the same remote identity and full path.
Jump within the current buffer when reusing a tab, preserving unsaved edits and the dirty state. Editing and
saving continue through the existing editor and its conflict checks.

The Commander tab title, pane identity labels, file counts, and function-bar labels and tooltips follow the
application language. The title retains the remote host identity.

In Commander's **This computer** pane, choose **Find in folder** to search the currently listed local folder.
The local scan shares the query, preview and limits above and runs off the UI thread. It skips symbolic links
and special files and reports an incomplete search when a path cannot be represented or a scan limit is reached.
It does not change files. A filesystem call already blocked by the operating system may delay the worker
after the search is cancelled.

A result opens the local editor at the matching line and uses the absolute local path to reuse a tab.
A local tab keeps its buffer when the Commander or the paired SSH connection closes. macOS can save a
changed buffer back to the local file, with a revision check, a staged replacement, and mode and ownership
verification. If replacement would drop metadata, saving stops and keeps the buffer. If the version changed,
the editor can review the saved file before replacing it. Another writer can still change the file between
the last check and the rename. Windows and Linux open local results read-only pending safe-save support
and desktop acceptance.

The general Find in Files workflow and batch replacement are outside this slice.

### 2.22 SFTP conflict comparison (EDIT-002, first slice)

After a save conflict, **Compare with remote** reads the current remote revision and opens a read-only
comparison. Show unsaved local text on the left and reviewed remote text on the right. Keep both columns
aligned and scrolled together, with independent line numbers, +/− markers and changed-row colors. A marker
identifies a changed last line with no final newline. Group adjacent changed rows and show the current group
and total count. The view selects the first group on opening. **Previous change** and **Next change** scroll
both columns to the selected group, mark it in the left margin and stop at the ends.
**Edit and view full files** restores the editable local buffer
and a read-only remote buffer, including text clipped in the comparison. **Reload remote** asks before
discarding local edits.

Compute the comparison off the UI thread. Automatic alignment is limited to 50,000 lines and 2 MiB
per side. Above the limit, show the full-file view. Use `similar` 2.7.0 (Apache-2.0), with a time limit
that can group unmatched lines into larger changes. Comparison does not save or reload anything.
Overwrite requires confirmation and a revision check against the reviewed snapshot. A subsequent
remote change clears the review, preserves unsaved text and requires a new comparison.
If the remote encoding or line endings changed, require reload before overwrite.
In a connected Files list, select two files with Cmd/Ctrl-click or mark them with Space, then right-click
one of them and choose **Compare files**. The files open side by side in list order in a separate tab.
Read the saved versions over that Files panel's SFTP connection. The comparison has no access to unsaved
editor buffers. Show the host and both paths. Reuse the conflict view's line numbers,
aligned columns, synchronized scrolling, change count and navigation. **View full files** displays the
read-only snapshots, including when alignment exceeds its line limit. **Reload files** explicitly reads both
paths again. Reject symbolic links, special files, binary data, unsupported encodings and files over 2 MiB.
For files in different folders or on different connected hosts in the same workspace, right-click the first file and
use **Select for comparison**. Navigate or switch to the second file and choose **Compare with baseline**.
The baseline opens on the left. Both the diff and full-file views label each column with its originating host
and path. Hover the label to read it in full. Each file is read through its own active SFTP connection. The
comparison never connects or reconnects a host. If either source is unavailable, name it in the comparison error.
The Files footer shows the baseline's host and path. The baseline survives folder and host-tab changes and can
be reused, replaced, or removed with **Clear comparison baseline**. Disconnecting the baseline's source clears it.
The two reads may observe different points in time.

The standalone comparison offers **All lines**, **Differences only**, **Matching lines**, and **Context
(3 lines)**. Context includes up to three aligned rows before and after each changed block. Overlapping
context is displayed once. Original line numbers remain visible when rows are omitted. Previous and
next change work in all modes that show differences. Matching lines hides change navigation and
keeps the selected change for when the user returns to a mode that shows it. A successful reload
keeps the display mode and selects the first change if one exists.

Put **Word wrap** next to **View full files** in the text comparison toolbar. Default it to off
for each tab. When enabled, wrap both panes to their current widths and keep the next pair
of aligned rows level. Keep original line numbers, character highlights, inline editing and
change navigation. The toggle also applies to the full-file panes. It never changes saved bytes
or adds line endings. With wrapping off, each overflowing pane has its own horizontal
scrollbar beside its line and column indicator. Horizontal scrolling moves the text while
line numbers, change markers and merge arrows stay fixed. Use **View full files** to read
past the aligned preview limit.

Drag within either text pane to select a continuous range across lines. Ctrl+A selects
the entire file on the focused side, including lines hidden by a comparison filter.
Command+A also works on macOS. Selection and copying are available on read-only panes.

A narrow strip to the left of the standalone comparison shows the whole aligned document. Its left,
center and right lanes mark left-only lines, replacements and right-only lines. The mark positions
remain fixed across display filters. An outline spans the first through last visible aligned rows,
and an accent highlights the selected change. Clicking the strip jumps both columns to the nearest
change. Matching lines switches to Context before jumping. Drag the strip with the primary mouse
button to scroll both panes together, including when Word wrap is enabled. Dragging keeps the
current filter and selected change. The strip follows scrolling and reflects
new difference positions after merges, undo or reload. Swapping sides exchanges the outer lanes.
The tooltip explains the lanes and outline in English and Simplified Chinese.

**Swap sides** exchanges the sources, aligned columns and full-file snapshots without fetching the
files again. The displayed host and path follow each column. Reload reads the sources in the displayed
order. In the text comparison headers, local files use **Local** before the absolute path.

Each changed block has directional arrows for writable targets. The arrow on the left applies the
left block to the right draft. The arrow on the right applies the right block to the left draft. Tooltips
describe insertion, replacement or deletion and name the target side. Applying an empty block
deletes the corresponding lines in the target draft. The comparison is recalculated without writing
to disk. **View full files** includes the drafts and remains non-editable. **Undo merge** restores
the previous draft, with up to 16 operations retained. Swapping sides also swaps drafts and the
undo targets. Reloading or closing with unsaved drafts requires explicit discard confirmation.
For close, show a themed GPUI dialog with both source paths. Cancel and Escape keep the
comparison open with its drafts. Discard closes it without writing either source.

Click a writable line's text once to place the caret and edit the draft in the aligned
comparison. Alignment, line numbers and difference controls remain visible. The two sides
keep independent text and undo state. An inserted newline or pasted block can change
alignment, which refreshes in the background after typing pauses. Alignment gaps
do not accept input. In **All lines**, writable files have an editable empty end line
when the file is empty or ends with a newline. When a draft grows beyond the alignment
budget, keep the last alignment visible and suspend merge actions until the draft fits.
**Edit files** opens the full editor panes in a local comparison for work on clipped lines.
Comparisons with SFTP sources offer **Edit drafts**.
Keep unsupported destinations read-only. A manual edit supersedes the block undo
history on that side. Saving follows the policy for the selected destination.

Above the comparison status bar, show each side's line and column and two line previews.
Follow the active caret while editing, or use the inspected row and difference navigation
when the user is browsing the aligned view.
In paired changed lines, color just the changed character spans in the aligned view and
line previews. Use the added and removed colors for the respective sides, and the minor
difference color for changes treated as minor by the comparison rules.

The saved-file comparison starts with its toolbar. File names stay in the tab and source
headers. Group the unsaved indicator, save actions, Undo merge and the edit action at
the right end of the toolbar. Keep the PROD indicator on the left when applicable.
Show merge progress and save results in the bottom status bar between the difference count and
load time. Use Local for local paths and show the full message on hover if clipped.
Drag the divider to resize both sides together with their metadata and line-position indicators.
Keep the width ratio when switching between the aligned view and editor panes. Double-click
the divider to restore equal widths.

Save either modified side independently. Ctrl+S and macOS Command+S save the focused
side. When neither editor has focus, save the only dirty side or use the inspected side
when both are dirty. Local saves run without a confirmation dialog. On macOS, use a staged
replacement for ordinary files. A file carrying `com.apple.macl` needs an in-place write
to preserve access metadata. Recheck the revision before writing and verify the original
inode and supported metadata afterward. An interruption during an in-place write can leave
partial contents. Keep unsaved edits and report any failed save in the bottom status bar.

An explicit SFTP save writes directly to the chosen file without a confirmation dialog.
Keep the PROD indicator visible when applicable. SFTP writes require the original
connection and a canonical destination path.
All saves check the destination revision and preserve the target BOM and line endings.
A conflict, disconnect or unconfirmed save preserves the unsaved edits. Disable writes
to mixed-line-ending targets and on platforms without a safe local save.

Saved-file comparison starts in exact mode. The **Rules** toolbar dropdown contains localized
options for ignoring trailing spaces and tabs, changes in whitespace runs, and letter case.
Show a check next to each active rule. Keep **Reset rules** disabled in exact mode. Ignoring whitespace
changes collapses each run of spaces or tabs to one space and removes trailing spaces and tabs.
Whitespace between words remains significant when it is present on only one side. Case
comparison uses Unicode lowercase conversion. Inserted or deleted lines and the presence of
the final newline remain significant.

With any rule active, **Major differences** and **Minor differences** filter and navigate
their own blocks. A minor block contains aligned lines whose original text differs but whose
comparison keys match. The line gutter marks those lines with `≈`. All lines and Context show
both classes. A jump from the overview to a hidden block switches the filter to Context.
Changing rules runs the comparison again on the current drafts without reading or writing files.
Rules stay with the open tab during swaps and reloads. Reset restores exact comparison.
Each merge arrow copies original text. Major and minor blocks merge independently, and that
merge still uses the existing undo and confirmed save workflow.

Keep the saved-file comparison controls together at the top. Each column shows the full source
path on hover and reports the snapshot's modified time, byte size, line endings and encoding.
Select a path to edit it in place. Apply or press Enter to compare the new absolute path on the
same local or SFTP source. Escape cancels. Changing paths requires clean drafts and no pending
operation. Reset the encoding override for the replaced file and preserve the other side's choice.

Check both loaded files for a changed revision about every five seconds while the comparison tab
is active and idle. Use the existing bounded local and SFTP reads. Failed checks keep the current
snapshot. Show the affected sources in one centered, themed in-app dialog with Reload files
and Ignore. Escape acts like Ignore. Ignoring suppresses the same revision only. If there are
unsaved merge drafts, warn in that dialog and require Discard drafts and reload before
replacing them.
Put the change position or text equality, any merge destination restriction, and the initial read
and comparison time in the bottom status bar.
Follow the application theme and keep the difference overview on the left.

Each side has a scrollable encoding menu grouped by language, with a check beside the current
override. No override is the default. Honor UTF-8 and UTF-16 byte order marks, then try UTF-8
followed by strict GB18030 for files without a byte order mark. Explicit choices include UTF-8,
UTF-16LE/BE, GB18030, Big5, Japanese and Korean encodings, and selected ISO, Windows, and DOS
encodings. Keep each choice with its file on swap or reload. Rereading with another encoding
requires clean drafts and no pending operations. Place a directional arrow beside each changed
block for every writable destination. An arrow modifies only the destination draft. UTF-8 and
GB18030 saves preserve the destination encoding and line endings. Reject merges that cannot be
encoded losslessly. Other encodings and mixed line endings remain read-only as merge targets.
Keep the 2 MiB per-file raw byte limit and the 2 MiB decoded text and 50,000 line limits for
alignment. When alignment exceeds its limits, show the full files. Use hex comparison for
unsupported encodings or binary data. An equal text result can still differ at the byte level.

Custom rules, captured output and routing tables remain outside this slice.

### 2.22.1 Folder comparison (EDIT-102)

In Commander, choose **Compare folders** to compare the directories currently displayed in the local
and remote panes. For two SFTP directories, right-click the first directory or the open listing background
and choose **Use as folder baseline**. On the other host, right-click the second directory or its listing
background and choose **Compare with folder**. The selected baseline stays on the left and is shown
in the Files footer until cleared or its connection ends.

The comparison tab labels both roots with the source and absolute path. Enter optional comma-separated
ignore globs and start the comparison. Case-sensitive basename rules apply at any depth. Slash-separated
rules match a relative path, and a matched directory prunes its descendants. Both sides use the same rules.
Scan recursively on workers and report relative paths with left-only, right-only, different contents,
different types, or unverified status. Compare file bytes including binary files. Do not follow links.
Cancel or close to stop scanning. Show an incomplete state when the scan cannot verify an entry or
reaches a limit. An incomplete scan cannot establish that an unobserved path is absent. Compare only on
the original SFTP connection, without reconnecting. Each scan observes a live tree over time.

For a regular file row marked **Contents differ**, click **View differences** or double-click the row. A separate
file comparison tab preserves the directory comparison's left and right order and shows
each source and absolute file path. Closing the file comparison leaves the prior scan results
available. The file comparison reads saved files up to 2 MiB per side using the text comparison encoding rules.
It reports an error for an unsupported or unavailable file and does not reconnect,
write, or replace either file. One-sided, type mismatch, and unverified rows have no file comparison action.

A **Contents differ** row for two existing regular files offers **Copy to left** and **Copy to right**.
A warning names the source, destination, and their absolute paths. Copy starts only after **Overwrite file**.
Use the original SFTP workers and the existing staged replacement path. If a reviewed file changes or
the worker is replaced, the old confirmation cannot authorize an overwrite. After copying, reread the
two files. Remove the row if they match, keep it if they still differ, or mark it unverified if a reread
fails. Keep other results. Copy works on raw bytes up to 2 MiB per file. Copying symbolic links
or directories and bulk operations remain outside this scope.

For a verified regular file present on only one side, show only the copy action
toward the missing side if its parent directory was found there. Confirm the full
source and destination before copying. Recheck the source and publish the bytes
only to an unused name. Do not create missing directories. On an SFTP destination,
safe creation requires the server's hard-link extension.

For verified regular files on content-difference and one-sided rows, offer **Delete left**
or **Delete right** only on the sides that contain a file. A permanent deletion confirmation
shows the selected side and full file location, including the production label when applicable.
Read the selected file before confirmation and check its revision again before deletion. A stale
file or replaced SFTP worker invalidates the confirmation. After verifying that the selected path
is absent, remove a one-sided row or convert a pair to a one-sided row. Keep other rows unchanged.
Deletion supports files up to 2 MiB and does not act on directories, links, type mismatches or
unverified entries.

### 2.22.2 Compare workspace (EDIT-103)

Place **Compare** below **Credentials** on the activity rail. Keep existing tabs open.
Use a compact tree in the sidebar below the tab bar and above the status bar. Under **New**,
show folder, text and hexadecimal comparison. Each entry opens an empty form in the comparison
home and keeps existing results open. Let users drag the sidebar's right divider to resize it
on the home page and in comparison results. Use the session sidebar's drag limits. Save the
comparison width separately in the profile database when the drag ends and restore it on
startup. A narrow window only limits the displayed width. Keep the main pane's comparison cards.
Choose **Local** or an existing SFTP connection independently on each side. Show the choices
in a searchable, scrollable popup under the trigger. Keep the path fields in place while
the popup is open. Accept a single file or folder dropped onto either local side and fill only
that side's path. Keep the selected comparison kind and wait for **Start comparison**. Remote
sides ignore local drops. Empty local path fields invite a file or folder drop according to the
comparison kind. Empty SFTP path fields prompt for an absolute path. Use the application theme
for both path inputs and the folder ignore input, including their focus states. Show both
origins and paths in the result. Open results in
the existing comparison tabs. Preserve context menus, navigation and the confirmation for
overwriting a file from directory results.

Group **Comparison history** by local calendar date, newest first. Use **Today**, **Yesterday**
and calendar dates. List existing records with no timestamp under **Unknown date**. Expand the
newest group by default. Allow the **New** section, **Comparison history** section and individual
date groups to collapse. Show one row per comparison with its type icon and both names. If both
names and source labels match, include the parent directory when available. Show both full paths
and source labels on hover. Use **Local** for local sources.

Keep the last 32 launches from the Compare workspace on the device. Store the comparison kind,
ordered paths, stable saved host references, directory ignore rules and last-opened timestamp.
Existing contextual entry
points keep their current behavior. Unsaved SSH sessions can be compared while connected. Read the latest contents when reopening. Report
missing connections without starting a login. Keep file contents, drafts and credentials
out of history. Localize controls and errors in English and Simplified Chinese.

Keep text alignment, merge calculations, and directory snapshot comparison in a shared Rust
core without GPUI or SSH dependencies. Provide the separately buildable read-only
`jettyterm-compare-engine` for local text and directory comparison. JettyTerm can link the
same core in-process. The macOS bundle includes the CLI without requiring it for desktop
comparisons. Defer a separate desktop application and additional comparison formats.

### 2.22.3 Read-only hexadecimal comparison (EDIT-104)

Add a **Hex comparison** card to Compare and an explicit **Hex** action for changed regular-file
pairs in directory results. The action tooltip reads **Compare as hex**. Reuse the local and connected SFTP
source selectors. Preserve source order and paths in comparison history. A comparison
reads saved bytes from each source, with a maximum of 2 MiB per file.

Align bytes at identical offsets. Show 16 bytes per row with a zero-based hexadecimal
offset and printable ASCII. Highlight changed bytes and mark missing counterparts.
Previous and next difference select contiguous runs of changed offsets. Insertions and
deletions in the middle can shift subsequent bytes. The result has no write controls.
Localize the interface in English and Simplified Chinese.

### 2.22.4 Shared editor UI and standalone editor (EDIT-105)

Put the reusable GPUI editor view, syntax registration, text format and checked local file
operations in `jettyterm-editor-ui`. JettyTerm owns its existing tab, SFTP connection,
remote saves and conflict review. The shared crate has no desktop or SSH dependency.

`jettyterm-editor-engine` opens a standalone window for local text documents on macOS.
Support an optional file path on the command line, a native picker and document-open
events in `JettyEditor.app`. Use the common syntax highlighting and find and replace.
Preserve UTF-8 BOM and consistent line endings. Reject non-text input and files above
2 MiB. Show mixed line endings read-only. A save against a stale disk revision leaves
the draft open. Prompt about unsaved edits before closing the document or quitting.
The bundle advertises an alternate text editor role and leaves the user's defaults intact.

### 2.22.5 Standalone JettyCompare (EDIT-106)

JettyCompare opens a macOS window for local text, folder and hexadecimal comparisons.
Each side has a native picker and a drop target. Folder mode accepts ignore rules and
offers text and hexadecimal views of changed regular-file pairs. Returning from a file
restores the folder result. Comparison does not modify source files.

The standalone app uses the existing comparison core and the local input library
from the compare engine. Share GPUI text and hex rendering with JettyTerm.
Keep CLI commands and exit codes stable. The JettyTerm workspace continues to own
SFTP, history, and merge actions.

### SSH pane after disconnect (SSH-012)

The upper-right pane close button floats above the terminal. The top strip does not repeat the disconnect status.
Keep other applicable indicators, such as the production label and logging status. The reconnect bar and Files
disconnect card use the current interface language. The terminal records the disconnect line in the language selected
when the stream started. Localize recognized SSH and SFTP
disconnect reasons, including the address-assignment error. Keep host identifiers, OS error codes and unrecognized
diagnostic details. Only a closed SFTP channel reports that the terminal still works.

## 3. The decisions everything else follows
1. **Chrome is a dial, not a layout.**
2. **Search first. One box** (Raycast-style; palette and Go-to merged, fixed result groups: open tabs, sessions, actions, tunnels, snippets, settings, tools, then workspaces, which rank last and are never preselected (WORKSPACES_R1 Q8)) covers commands, open tabs, 10k saved sessions, ad-hoc `user@host` and **paste-to-connect** (§15). An already-open session is focused, never duplicated. The tree is for organizing and bulk edits.
3. **Open view** (vertical, filterable tab inventory) is the tab manager above ~20 tabs; no multi-row tab bars.
4. **Identity strip** (20 px) on every remote pane: `user@host`, hop chain, environment tag, confidence **verified / reported / unknown**. Not hideable on remote panes. Local panes: §4.
5. **Files is bound to a connection identity**, never to "the current tab"; after a nested hop it says so and does not follow silently.
6. **One auth broker per connection.** Shell, SFTP, tunnels and monitoring share one authenticated transport. Prompts appear once, in-pane, never as floating modals, never stealing focus. Security-key "touch your key" is an auth-card state. A changed host key has no "accept once".
7. **Tools are tabs.** Only navigation and status are permanent chrome.
8. **Production is treated by form, not only colour** (§5).
9. **Run on N hosts before live broadcast**: live broadcast never ships before Run-on-N. The canary step can't be disabled by a user setting for production or destructive commands.
10. **Almost no motion** (DES-003 C4): overlay/popover/toast fades and overlay slides (transform only), tab reorder while dragging and drag-drop feedback — all ≤ 120 ms. Hover, pinned panels and anything triggered by a background event are instant; a terminal is never resized with animation. Reduced motion or high contrast: 0 ms.

## 4. Local-pane identity strip collapse (R2 §1.2)
Opt-in per pane (profile setting "start collapsed" for local shells only); never a default. Collapsed = 3 px band in a **reserved neutral
"local" colour** no environment may use. It re-expands on: foreground process matching `ssh, telnet, mosh, plink, sudo, su, doas, docker, podman,
kubectl, oc, aws, gcloud, az, nc, ncat, socat, screen, tmux, cu, minicom, picocom, wsl, vagrant, machinectl, nsenter, chroot` (user-extensible),
OSC 7 with a non-local host, euid 0, or a prompt-regex match. Detection is event-driven (Enter, OSC, process-group change), never a timer.
No automatic re-collapse. tmux/screen show "local · tmux (contents not tracked)". WSL panes keep their strip. Expansion is the one sanctioned
terminal resize (one row, single frame). **If detection misses a listed case on a platform, collapse is disabled there** (test in risk R1).

## 5. Production safety (R1 §2.47; cross-cutting, release-gating test suite)
The sidebar tree shows tags in group headers and leaves host rows free of tag badges.

Always on for a PROD pane: `PROD` text tag in strip, tab, status bar, Go-to rows and every confirmation; 3 px solid band
(staging hatch, lab dotted: environments differ without colour). Defaults, each configurable and lockable:
multi-line paste always confirmed · right-click paste off · excluded from broadcast unless ticked · no auto-reconnect · no auto-connect on restore ·
close confirms with host name · save/delete/overwrite/chmod confirms host+path · snippets go through preview · monitoring/AI off unless opted in per folder ·
host-key first use has no default button. Optional **input lock / observe mode** (`Cmd+Shift+R` / `Ctrl+Shift+R`). No pattern-matching "dangerous command"
interceptor by default (false confidence).
**Settings lock state ships in v1.0**: a top "Policy" scope exists and every setting row can render "locked by policy" (padlock, origin, reason).
A loaded policy is always visible (path, hash, load time, locked list); a policy may tighten or disable, never silently enable. Policy *file* = P1.
Until then, docs state that safety defaults are per-user.

## 6. Keyboard model (R1 §4, R2 §1.4)
- Outside a terminal (RF-4): F6 / Shift+F6 cycle regions (amendment 2026-11-28, FTP_COMMANDER_R1 Q4/M8: **in a Commander file list F6 is Move**; Shift+F6 still cycles regions there, and Cmd/Ctrl+F6 cycles forward everywhere; every Commander F-key action also has a non-F chord and a function-bar button, because MacBooks need Fn for F-keys and have no Insert key), F10 opens the menu, Shift+F10 and the Menu key open the context menu, F1 opens help; access-key letters work inside an open menu; bare Alt opens nothing. Inside a terminal no function key is taken; the Menu key alone opens the pane's context menu. On Windows/Linux the menu titles (Session · Edit · View · Pane · Tools · Help, ≤ 12 rows each, no scrolling) sit in the command bar (DES-006); macOS uses the native menu bar, generated from the same command table. The app never captures Alt+letter or bare Alt while a terminal has focus; an Alt-tap setting (off by default, excluding AltGr, Alt+Tab and Alt+Shift) is an open item.
- The box's action panel (RF-8): pressing the box chord again opens an action panel for the selected row, listing each action with its shortcut; Escape closes the panel, then the box. On first open from a macOS terminal the footer shows once: "Clear is ⌘⇧K" (equivalent on Windows/Linux). Not a toast.
- When a terminal has focus it owns the keyboard: on Win/Linux the app never takes `Ctrl+letter`, `Alt+letter`, bare F-keys or `Esc`; on macOS never `Ctrl+key` (or `Opt+key` with Option-as-Meta). Only Shift-qualified chords are taken.
- App modifier: `Cmd` on macOS, `Ctrl+Shift` on Windows/Linux. No `Ctrl+Alt+key` (AltGr). Avoid `Ctrl+Shift+U/E` (IBus). No `Alt+Shift` chord on Windows/Linux, `Ctrl+Shift+Alt` included (amendment 2026-12-05, BUG-048: Alt+Shift is the Windows layout switch and the XKB option `grp:alt_shift_toggle`, so the second of the two sets no modifier); a keymap test enforces it. `Ctrl+Alt` on a named key that types no character (PgUp/PgDn) is not an AltGr key and is allowed: Move tab is `Ctrl+Alt+PgUp/PgDn` there. Split right/down `Ctrl+Shift+D` / `Ctrl+Shift+S`, Send BREAK `Ctrl+Shift+F9`, Send saved password `Ctrl+Shift+F8`, Commander copy/move/new folder aliases `Alt+C` / `Alt+X` / `Alt+N` (a file list types no text). Keyboard split resize (TERM-004) has no chord on Windows/Linux: Alt+Shift+arrows switch the layout, Ctrl+Shift+arrows select words (PSReadLine, nano, micro), Ctrl+Alt+arrows switch workspaces (GNOME, Xfce), Alt+arrows move by word in shells, Super+arrows snap windows, and gating a chord on "2+ panes" would still take those keys from the programs in the split panes. It is palette-only there ("Move divider left/right/up/down") plus dragging the divider; macOS keeps `⌃⌘ arrows`. A leader-layer binding (`Ctrl+Shift+Space`, then arrows) is the intended chord once the leader exists.
- **Leader** `Cmd+;` / `Ctrl+Shift+Space`: tmux-like layer, which-key panel, no timeout, unmapped keys discarded.
- Final core bindings (DES-003 C1, owner-accepted 2026-11-27): **the box `Cmd+K` / `Ctrl+Shift+K`** (never bare `Ctrl+K`: it's readline kill-line / nano cut; `Cmd+O`, `Cmd+P`, `Cmd+Shift+P` / `Ctrl+Shift+O`, `Ctrl+Shift+P` stay as aliases) ·
  clear scrollback `Cmd+Shift+K` / `Ctrl+Shift+Delete` · Find in scrollback `Cmd+F` / `Ctrl+Shift+F` · **Unified search `Cmd+Shift+F` / `Ctrl+Shift+G`** · Files dock `Cmd+Shift+L` / `Ctrl+Shift+L` ·
  rest per R1 §4.2.
- No background event ever moves keyboard focus (automated invariant test). `Esc` never leaves a terminal. Presets: Default, tmux, MobaXterm, PuTTY, iTerm.

## 7. Sessions: storage and sharing (R2 §1.3, §2f)
SQLite is the store for unlinked sessions. A folder can be **linked** to a directory of TOML files (one session per file, `_folder.toml` for defaults):
for linked subtrees the **files are the truth** and SQLite is only cache/index — no two-way merge. Each file carries a UUID (rename/move keeps favorites,
workspaces, tunnels, known-host links). Writes preserve comments, key order and unknown keys; atomic temp+rename. **No secrets in files**
(keychain references only; inline secrets load with a warning and are ignored). **Local override layer**: per-user username/key etc. on shared sessions stays in SQLite,
shown as "local override", never written to the shared file. OS file events, no polling; network shares show "changes detected on refresh only".
OpenSSH config files are outside the linked-folder workflow. MyXterm neither imports nor links `~/.ssh/config`, and
its system OpenSSH launches skip OpenSSH config files (SSH-011). Saved SSH sessions use their explicit connection
settings. v1.0 ships "Export all sessions to a TOML tree" and "Convert folder to linked folder".

## 8. Element inventory and tiers
| Tier | Elements (R1 §2.x / R2 §2x) |
|---|---|
| **P0 — v1.0** | window/menus 2.1 · rail 2.2 · sidebar 2.3 · session tree 2.4 · search/favorites/recent/tags 2.5 · environments 2.6 · Go-to 2.7 · tab bar 2.8 · Open view 2.9 · splits 2.10 · terminal surface 2.11 · scrollback search 2.12 · hyperlinks 2.13 · paste guard 2.14 · bell 2.15 · command marks 2.16 · identity strip 2.17 · reconnect banner 2.18 · Files 2.19 · transfers 2.20 · session dialog 2.23 · auth 2.24 · host keys 2.25 · diagnostics 2.26 · tunnel manager 2.27 · **serial setup 2.31** · palette 2.35 · import wizard 2.39 · settings 2.40 (+ lock state) · workspaces (basic) 2.43 · status/toasts 2.44 · first run 2.45 · empty/error 2.46 · prod safety 2.47 · **session logging 2a** · **keys/agent/known-hosts manager 2b** · **keyword highlighting 2c** (built-in rule sets + text file) · **special keys/emulation 2d** · linked folders 2f · cold tabs 2g · **offline/air-gapped indicator 2h** · **MobaXterm import hero flow 2i** · external-editor open with safe save (incl. remote-change detection) |
| **P0 (added)** | About screen as tool tab with developer credit (DES-002 §9) · first-run update choice · update indicator, What's new tab, Settings → Updates, restart-with-sessions sheet (DES-002) |
| **P1** | built-in remote editor 2.21 · diff 2.22 · **Run-on-N 2e** then broadcast 2.33 · snippets/macros 2.34 · telnet · network toolbox 2.32 · unified search 2.36 · log viewer 2.38 · tunnel topology 2.28 · highlighting rules editor (GUI) · policy file · mosh |
| **P2** | RDP/VNC 2.29 · X11 status 2.30 (system X server, none bundled) · built-in servers 2.41 (TFTP/HTTP; FTP server only if justified) · monitoring 2.42 · incident workspace 2.37 (MVP: bookmarks + auto timeline + export) · session recording · FTP/FTPS/S3 as Files back ends · optional AI (no affordances at all when off) · OS-native policy deployment |

Hard conditions carried with the tiers:
- **External-editor safe save** uses a private temporary directory and OS file events. Compare the remote path, attributes and content with the downloaded or last saved revision before replacing it from a temporary file. If the revision changed, stop the save and keep the local copy. The conflict choices for comparing or saving both versions and crash cleanup remain tracked in SFTP-006.
- **A logging failure is loud** (identity-strip state + toast) with an option to lock input until resolved; never a silent gap. Policy can force logging for PROD.

## 9. Design tokens (R1 §3)
Near-black dark theme (not pure black), light, high-contrast. Okabe–Ito status hues and **every status also has a distinct glyph shape**.
Environment colours only in environment slots; status colours never fill areas; the neutral "local" colour is reserved.
UI font = platform font; terminal font = bundled monospace (**licence check vs Apache-2.0 before freeze**, same for icons); **ligatures off by default** (supported);
procedural box-drawing; tabular numerals for all changing numbers; hosts/ports/IPs/fingerprints always monospace.

**Density and type (DES-003 C5/C6)**: Compact is the default only below 900 px tall; Spacious is never automatic.
| px | Compact | Comfortable | Spacious |
|---|---|---|---|
| Row / control / min pointer target | 24 | 28 | 32 |
| Tab bar | 30 | 36 | 38 |
| Identity strip · status bar | 24 · 24 | 24 · 24 | 26 · 26 |
| Rail · tree indent | 40 · 12 | 44 · 16 | 48 · 16 |
| Body · secondary | 12 · 11 | 13 · 12 | 14 · 12 |
| Section · dialog title · page title | 13 · 16 · 18 | 14 · 18 · 20 | 16 · 20 · 22 |
| Terminal default | 13 | 13 | 14 |
Nothing below 11 px; 11 px only in Compact for tags, badges and the status bar, never in tertiary colour, **and never on Windows, where the floor is 12 px everywhere** (RF-2). Status-bar segment widths come from text metrics, not fixed pixels.
**OS text scaling** (RF-3): token sizes are at OS text scale 1.0; rows and controls grow with the OS factor and never clip (gallery + VR at 150 % and 200 %; nothing clips at 225 %); chrome-level thresholds are evaluated after scaling. The terminal font doesn't follow a *runtime* change of OS text scale (that would resize every remote session); the factor only sets the first-run default terminal size. (The identity strip grew 20 → 24 px for the WCAG 2.2 target size.)

**Final dark palette (DES-003 C7, contrast computed in review)**: terminal `#101319` (deepest plane) · app chrome `#151920` · surface `#191E26` · raised `#202630` · hover `#272E39` ·
separators `#2B333F` / `#3A4452` · **control border `#737F92`** (≥ 3:1, for inputs/checkboxes) · text `#E5E9F0` / `#AAB4C3` / **tertiary `#8A96A8`** · accent `#8DAAFF` (dark text on fills) ·
ok `#5DD3A1` · warn `#F0BC69` · error `#F07878` · info = accent hue with its own glyph · PROD `#E5484D` fill with dark text (`#FF6B70` as plain text) · staging `#E6A700` hatch · lab `#2BB5A0` dotted ·
**broadcast `#F06FC6`** (replaces violet, which merged with the accent under deuteranopia). **No secondary accent** (it collided with lab teal).
Because no pair of reds (error/PROD) or greens (ok/lab) separates reliably under colour-blindness, **the slot rule carries safety**: environment colour only in environment slots, with a text tag and a pattern; status is always a glyph and never fills an area.
Light and high-contrast themes still need the same computed pass (T3.2). **Custom accent** = a curated set of ~8 pre-checked accents, no free picker (a red or pink accent would defeat the PROD/broadcast signals).
Elevation (amended by DES-007 / PREMIUM_R1 §2.2): planes P0 terminal/page · P1 bars and field insets · P2 sidebar, docks, cards · P3 menus, sheets, active tab; three shadow levels, e1 light-theme cards only, e2 menus/popovers/toasts, e3 sheets and the palette, none in high contrast; a scrim under sheets and the palette. Radius 0 panes and strips · 4 plates, keycaps, checkboxes · 6 buttons, fields, rows, tabs, menu items · 8 cards, menus, segmented tracks · 12 sheets, dialogs, palette. Controls are separated by fills; only text inputs and checkboxes keep the 3:1 border; cards and menus use the sub-3:1 `BORDER`. No blur/translucency/vibrancy **on surfaces MyXterm draws** (RF-6); system-drawn menus look as the OS draws them; the Sessions view never uses a system floating sidebar; the box and popovers stay opaque.
**Default appearance = System** (RF-1). Light and high-contrast themes get the same computed contrast + colour-vision pass as dark before they're final. The bundled terminal scheme has dark and light variants that follow the appearance; a scheme the user chose never changes by itself; OS switches apply in one frame.
Contrast: body ≥ 7:1, secondary ≥ 4.5:1, non-text ≥ 3:1, HC ≥ 10:1 (CI-checked).

## 10. Performance rules for UI (with `docs/performance/PERFORMANCE_BUDGET.md`)
- The UI thread's own idle wakeups target is **zero**; the "≤ 2 wakeups/s" allowance is only for keepalives and OS housekeeping. No frames when nothing visible changes. Cursor blink off by default; relative times refresh on events; no status-bar clock; monitoring samples only while visible.
- Every list virtualized; sort/filter off-thread with generation-checked results; Go-to results within one frame of the keystroke for the first screen.
- Workspace restore uses **cold tabs** (layout and titles instantly; amended by WORKSPACES_R1 S9: focusing a cold tab never connects a remote session, only local shells start when shown; a tab connects by its own Connect (one Enter, PROD: Tab then Enter) or through "Connect all eligible" / the opt-in auto-connect, which never include PROD, startup commands, unsaved hosts, missing sessions or remote desktops that open in another app (the system RDP/VNC client), never make a tab they connect the active tab, and run at most four sign-ins at once).
- Keyword highlighting is a renderer decoration with its own budget, off in alternate-screen apps.
- Every element gets a regression budget in the perf suite (risk R9).

## 11. Usability gate (T3.3, R2 §3)
A step = one chord, key, click or continuous text entry; auth input excluded. A **ceiling** is the maximum for the default path; a **floor** is a minimum deliberate-act count that must not be bypassable.

| Flow | Ceiling | Floor / other |
|---|---|---|
| Quick-connect new host | 3 | first-use host key +1 deliberate key; no dialog before connecting |
| Find & open 1 of 10k sessions | 3 | median ≤ 6 chars to rank first; ≤ 3 s; open session focused not duplicated |
| Open Files for current pane | 1 | 0 extra auth prompts; bound host named before listing; first listing ≤ 500 ms LAN |
| Start saved tunnel | 3 (palette) / 4 (view) | cold carrier session connects in the same action |
| Run-on-N, 3 hosts, canary | 6 | **floor 3 advances** (preview, canary, continue); +1 tick per PROD host; plain Enter never executes |
| Changed host key | 1 (Disconnect, default) | **replace path floor 3** incl. typing last 6 fingerprint chars; impossible in < 5 s; unavailable for pinned hosts |
| Import MobaXterm sessions | 2 | ≤ 60 s first launch → connected imported session; importing passwords +1 explicit choice; undo = 1 step |

RC fails if a ceiling is exceeded, a floor can be bypassed (automated test replays Enter/primary chord against each safety flow), or a time target misses by > 25 %.
Risks to test with protocols (R1 §5): R1 wrong-target input · R2 identity confidence · R3 prompt fatigue · R4 broadcast state · R5 100-tab chaos ·
R6 migrant discoverability · R7 shortcut collisions · R8 auth confusion · R9 perf erosion · R10 accessibility & fatigue.

## 12. Accessibility gate (R2 §4)
Pass/fail, not a smoke test: with a real screen reader per platform (VoiceOver, NVDA, Orca), (1) read the last command's output,
(2) answer an in-pane password card, (3) respond to a changed-host-key card. Part of the M02 bake-off gate and of every release gate.
Scope for v1.0 per platform = owner decision O-1.

## 13. Open items
| # | Item | Owner |
|---|---|---|
| O-1 | Screen-reader support scope in v1.0 (both design reviews flag it as the criterion that could flip the stack choice) | Owner |
| T-1 | Two-stack spike results (terminal pane + strip + overlay; 10k tree + filter; session form with inheritance — report build effort too) | M02 |
| T-2 | Font + icon licence verification | T1.4 |

## 14. Workspace presets (DES-003 C3)
Five presets: **Focus · Workstation · Operations · File Management · Investigation**, plus user-saved templates. A preset only decides which docks and views are open
and the default chrome level, on the same skeleton; it **never rearranges existing splits and never changes behaviour**, and switching never drops a connection or terminal state.
Presets are orthogonal to the chrome level (Full/Compact/Focus).

## 15. Paste-to-connect (DES-003 C10)
In the box and the new-session form. Accepts `ssh` command lines (`-p -l -i -J -L/-R/-D -A -X/-Y -4/-6 -o`, user@host, trailing command), `ssh:// sftp:// telnet:// rdp:// vnc://`, `telnet host port`, `mosh user@host`.
An "Interpreted as" card shows protocol, host, port, user, key, jumps and forwards, plus an "Ignored or needs your decision" list; it offers a matching saved session first.
Rules: nothing connects on paste (only the first line is parsed; an explicit Enter is always required) · `ProxyCommand`/`LocalCommand`/`Match exec` are refused · `StrictHostKeyChecking=no`-style options are ignored and the card says so ·
the trailing command and `-A` are shown unticked · embedded passwords are dropped and never stored · no DNS or network activity while typing · the clipboard is read only when the user pastes.
Counterpart: "Copy as ssh command" on any session. Steps: ceiling 3, floor 1 explicit Enter.

## 16. Command blocks (DES-003 C9)
**Classic stream + command marks is the default everywhere.** Blocks are an optional view (offered once for integrated local shells, off by default), drawn as thin separators and hover actions
without changing the grid, scrollback or copy. Only with verified shell integration; never on appliances, serial, telnet or full-screen programs. No input editor between the keyboard and the shell.

## 17. Signature identity (DES-003 C11)
1. **The band**: identity strip with solid/hatched/dotted environment bands, at the top of every pane (it can carry into the icon and the website).
2. **Hop chains** `laptop › bastion01 › fw-edge-01` in the terminal font, drawn identically everywhere.
3. **Label-plate tags** (amended by DES-007 §2.3): uppercase 4 px-radius plates (`PROD`, `LOG`, `LOCKED`, `BROADCAST`) like rack labels, **filled** where a keystroke can hurt (identity strips, palette rows, confirmations) and **tinted** elsewhere (sidebar, cards, tabs; outlined in high contrast); one environment mark per object; square panes; facts always in monospace: an instrument-panel character.
4. **Timing bars**: static proportional bars from the diagnostics timeline, reused for transfers and Run-on-N.
5. **Stillness**: the terminal is the deepest plane, and nothing moves unless the user moved it.
Never as identity: gradients, glow, translucency, a mascot, a second brand colour.

## 18. Accessibility additions from WCAG 2.2 (DES-003)
24 px minimum targets in every density · every drag has a non-drag route (tab reorder, split, resize, file drag-drop) · overlays and toasts never cover the focused element ·
the fingerprint-confirmation field accepts paste · terminal content contrast is covered by the minimum-contrast setting.

## 19. Usability task set (mandate §31 + DES-003)
The owner's 15 tasks (clean-install SSH · MobaXterm import · find 1 of 10k · two cluster members side by side · upload + verify · download + edit · tunnel via jump host · diagnose a failed connection ·
recover from a network drop · switch customer workspaces · search a multi-GB log · compare two devices' output · serial console · RDP (P2) · broadcast to selected sessions)
**plus 8 safety tasks**: name a pane's host and environment at a glance · recover a dropped session · find which tab printed a string · upload to the host behind a nested hop ·
paste multi-line config into a PROD device · lock a pane and confirm it · restore a workspace connecting only non-PROD sessions · install an update with sessions open.
Concepts A/B/C are compared on these with 6–8 engineers in rotated order; safety measures are pass/fail gates and preference only breaks ties.

## 20. Budgets
The mandate's numbers (palette < 100 ms, tab switch < 100 ms, 10k search < 100 ms) are published as **never-exceed ceilings on the slowest supported machine**;
the engineering budgets in PERFORMANCE_BUDGET.md (stricter) remain the targets. "Input < 50 ms p95" is never used as a target.

## 21. Platform and notification rules from design research (ARCH-001 §4)
- **Title bars (RF-5):** on GNOME Wayland "native title bar" = toolkit-drawn decorations honouring the desktop's button placement. On Windows the 34–38 px title row is a recorded deviation; the snap-layout flyout on the maximise button and inactive-window dimming are gating checks in M04 (and in bake-off gate 8).
- **Toasts (RF-7):** same-cause events within 2 s form one toast with a live count ("12 sessions disconnected, 3 PROD"); its action applies to non-PROD only and goes through the single sign-in queue. An error toast is withdrawn when its condition clears (history keeps it). **Never auto-withdrawn:** failed transfers, logging failures, host-key events, update-signature failures, anything implying lost data or a security decision. Max three toasts; OS notifications respect Do Not Disturb.
- **Orientation cue (RF-9):** keep the 120 ms motion cap. A static cue only where focus doesn't follow a moved item (tab/pane sent to another window): a highlighted state on its tab and identity strip (not a pane outline), cleared on the next input or focus change, no timer.
- **Window placement (RF-11):** windows already open when monitors change are left to the OS. Workspace restore at launch places windows by a monitor-layout fingerprint, clamped to the work area, never off-screen, falling back to one window on the primary display.
- **Screen readers (O-1, reopened):** decided after bake-off gate 3; Windows first if only one platform passes. Design: accessible buffer view + coalesced polite announcements of new output.
