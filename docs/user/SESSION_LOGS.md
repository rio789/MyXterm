# Session logs and saved output

MyXterm can write what a terminal session receives to a file while the session runs (a **session log**). It can
also save the scrollback or the screen to a file whenever you want (**Save output**). Both work for SSH, Telnet,
Serial, Mosh and local shells. Local shells on Windows can't be logged yet.

## Logging every session: Settings › Logging

| Setting | What it does |
|---|---|
| Log sessions | Every new terminal pane starts a log. Off by default. |
| Log folder | A full path, or `~/…`. Empty: the `logs` folder in MyXterm's data folder. |
| Log file name | A template, see below. `/` makes sub-folders. Default `{folder}/{session}_{date}_{time}.log`. |
| Log format | **Plain**: the text as the screen shows it, without colours or control codes: a line longer than the pane, which wraps onto the next row, is one line in the log, and a shell redrawing your command line leaves the command as you typed it. **Raw**: every byte as received (replay it with `cat`). |
| Timestamp each line | ISO 8601 with milliseconds, local time or UTC. Plain logs only. |
| If the log file exists | **New file**: a number is added (`name-1.log`). **Append**: continue the existing file. |
| Header and footer lines | Plain logs only. On by default. Adds a line with the session, host and start time, and one with the end time, whether the log is a new file or appended. Always on when appending. |
| New file after | Starts a new file after 10 MB, 100 MB or 1 GB, never in the middle of a line. Appended logs are never split. |
| Lock input if logging fails | While a log can't be written, nothing you type reaches the session until you retry or stop logging. |

Plain logs follow line-by-line output: shells, `show` commands, listings, progress lines. Full-screen programs (vim,
top, menus) and progress displays that redraw lines above the current one don't come out as a picture of their
screen. Use **Raw** for those and replay the file.

Pane › **Start or stop logging** starts or stops the log of the pane you are in at any time. While a pane logs, its
identity strip shows **LOG**. If writing fails, it shows **LOG FAILED** with Retry and Stop, and a warning stays on
screen until you dismiss it.

## Saved sessions

The session editor uses **Settings › Logging** for new sessions. Saving an existing session there also makes it
follow the app settings on the next connection. Existing session files keep their log overrides until saved in
the editor. A pane that is already logging keeps the settings it started with.

When you import sessions from a file, a log folder outside the app's log folder and "Append" are dropped from the
imported sessions. The rest of their log settings are kept.

## File name placeholders

| Placeholder | Becomes | PuTTY |
|---|---|---|
| `{host}` | the host name or address | `&H` |
| `{port}` | the port (22 or 23 when none is set; empty for local and serial) | `&P` |
| `{user}` | the login name | |
| `{session}` | the saved session's name, or the tab title | |
| `{folder}` | the saved session's folder path (makes sub-folders) | |
| `{date}` | `2026-11-30` | |
| `{time}` | `140307` (hours, minutes, seconds) | `&T` |
| `{year}` `{month}` `{day}` | `2026` `11` `30` | `&Y` `&M` `&D` |
| `{pid}` | MyXterm's process id | |

Use the placeholder column for app templates. For example, the PuTTY name `&H-&Y&M&D-&T.log` becomes
`{host}-{year}{month}{day}-{time}.log`.

Characters the operating system can't use in a file name become `_`. Non-ASCII text is kept. Nothing in a template or
a session name can point outside the log folder. A log's name always ends in `.log` or `.txt`, and `.log` is added
otherwise. So a log can never become a key file, a shell start-up file or a launch agent.

## Appending

With **Append**, a new connection continues at the end of the existing file. A header line separates the runs. A
reconnect of the same pane continues the same file. Retry after a failure continues the same file too, with a line
that says how many bytes are missing.

MyXterm appends only to a regular file that you own, with one link, that other users can't write. It never follows a
link. If another pane is already writing that file, the new pane gets a numbered file instead, so two sessions never
mix in one file. If other users can read the file, MyXterm says so once and leaves its permissions as they are. New
log files are created readable by you only (0600).

## Saving output on demand

- Edit › **Save output to file…** saves the scrollback and the screen as plain text: what you would get by selecting
  everything and copying, with soft-wrapped lines joined and trailing spaces removed.
- Edit › **Save output as HTML…** saves them as a web page that keeps the colours, bold, italic and underline. The page
  has no scripts, no links and loads nothing from the network.
- **Save visible screen to file…** (in the command palette) saves only the rows the pane shows now.

The copy is taken when you choose the command, so output that arrives while the save dialog is open doesn't push lines
out. The file is written to a temporary file in the same folder and then renamed, so you never get half a file. A
message names the number of lines, the host and the path.

If a full-screen program such as vim, less or htop is showing, only its screen is saved, and the message says so.
Text that a program hid (SGR 8) is in the text file, and is hidden but present in the HTML file. Check before you
share a saved file.

## What isn't logged, and what isn't offered

- Only output the session **received** is logged, never what you type. A password typed at a prompt that doesn't echo
  it is never in a log, and there is no "omit passwords" option because none is needed. What the remote end echoes is
  output and is logged.
- Writes are flushed continuously. There is no "flush log frequently" option because there is no other mode.
- There is no **Overwrite** option. A setting that destroys the previous log on the next connection isn't offered.
  PuTTY's "Ask the user every time" isn't offered either, because a question when a pane opens would steal focus.
- SSH packet logs (PuTTY's "SSH packets") aren't available.
- Header lines can be imitated by the remote host. A log is a record of what was received, not evidence. With per-line
  timestamps on, real output lines carry a timestamp and header lines don't. A missing footer is normal after a crash
  or a lost connection.
