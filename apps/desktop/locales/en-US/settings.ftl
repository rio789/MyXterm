## Settings page

# Keep the %query%, %error%, %count%, %origin% and %reason% markers for runtime values.

settings-title = Settings
settings-description = Settings are saved locally on this computer.
settings-search-placeholder = Search settings
settings-search-empty = No setting matches “%query%”.
settings-language-change-error = Couldn't change the display language: %error%
settings-language-reload-error = Couldn't reload locale overrides: %error%
settings-log-folder-placeholder = Full path of the log folder
settings-recent-count = %count% saved
settings-environment-none = None of your own
settings-environment-one = 1 label
settings-environment-count = %count% labels
settings-marker-reconnect = applies to new sessions
settings-marker-restart = needs a restart
settings-policy-lock = Locked by %origin%: %reason%
settings-action-reset = Reset
settings-action-clear = Clear

settings-section-appearance = Appearance
settings-section-terminal = Terminal
settings-section-logging = Logging
settings-section-files = Files
settings-section-hosts = Hosts
settings-section-workspaces = Workspaces
settings-section-remote-desktop = Remote desktop
settings-section-security = Security
settings-section-updates = Updates

settings-language-english = English
settings-language-simplified-chinese = 简体中文

## Session editor
session-title-new = New session
session-title-edit = Edit session · $name
session-type-ssh = SSH
session-type-ssh-description = Terminal and files over SSH.
session-type-mosh = Mosh
session-type-mosh-description = SSH that survives roaming and sleep (needs mosh on both ends).
session-type-telnet = Telnet
session-type-telnet-description = Plain-text terminal for legacy devices. Unencrypted.
session-type-serial = Serial
session-type-serial-description = A console port on this computer (USB or built-in).
session-type-rdp = RDP
session-type-rdp-description = Remote desktop (Windows, xrdp, GNOME): in a JettyTerm tab or the system RDP client, as set in “Open in” below.
session-type-vnc = VNC
session-type-vnc-description = Remote screen, opened in the system VNC viewer.
session-type-local = Local
session-type-local-description = A shell on this computer.
session-key-binding-hint = The built-in SSH engine uses only this credential. The private key file in Advanced SSH is ignored.
session-tab-advanced = Advanced SSH
session-tab-network = Network
session-tab-serial = Serial
session-label-remote-host = Remote host
session-label-sign-in-with = Sign in with
session-label-username = Username
session-label-password = Password
session-label-port = Port
session-label-session-name = Session name
session-label-tags = Tag
session-label-private-key = Private key
session-label-remote-command = Remote command
session-label-keepalive = Keepalive (s)
session-hint-keepalive = sends a probe when idle
session-signin-ssh-keys = SSH keys / agent
session-signin-type-password = Type the password
session-signin-none-type-it = None (type it)
session-signin-add-credential-hint = Add named logins in Shell > Credentials. Secrets stay in the system store.
session-tag-search = Search or create a tag
session-tag-select = Select a tag
session-tag-create = Create
session-tag-hint = Choosing a tag replaces the current one. Edit colors in Settings.
session-option-compression = Compression
session-option-x11 = X11 forwarding
session-option-agent = Agent forwarding
session-hint-agent = the remote host can use your keys while connected
session-option-trusted-x11 = Trusted X11
session-hint-trusted-x11 = remote X programs get full access to your display: other windows, keystrokes, screen
session-option-engine = Use JettyTerm's SSH engine (instead of system ssh)
session-engine-hint-builtin = Sign-in in the tab, stored passwords, and Files over the same connection.
session-engine-hint-windows = Off: the system ssh in the terminal. Windows OpenSSH can't share the connection, so Files signs in again.
session-engine-hint-system = Off: your system ssh uses the settings of this session and asks for passwords in the terminal.
session-mosh-description = Mosh signs in with ssh (keys, agent, or a password typed in the tab), then switches to UDP 60000–61000. The host needs mosh-server; jump hosts aren't supported.
session-x11-hint = Untrusted (the default) limits what remote X programs can see and needs the xauth program; some programs only work trusted. Needs a local X server: XQuartz on macOS, VcXsrv or X410 on Windows.
session-placeholder-host = server.example or 192.0.2.10
session-ssh-username-required = Enter a username
session-placeholder-username = login (optional)
session-placeholder-password = Enter your login password
session-placeholder-key-pass = Enter the key passphrase (if set)
session-placeholder-port = 22
session-placeholder-name = defaults to user@host
session-placeholder-key = Drop a private key or enter its path
session-placeholder-remote-command = Enter a command or drop a shell script
session-placeholder-keepalive = off
session-required = required
session-close = Close
session-cancel = Cancel
session-choose = Choose…
session-save = Save
session-save-connect = Save & connect
session-confirm-save = Confirm save
session-confirm-connect = Confirm & connect
session-key-save = save
session-key-connect = connect
session-key-next = next
settings-choice-system = System
settings-choice-dark = Dark
settings-choice-light = Light
settings-choice-high-contrast = High contrast
settings-choice-off = Off
settings-choice-on = On
settings-choice-right-click = Right click
settings-choice-middle-click = Middle click
settings-choice-both = Both
settings-choice-left = Left
settings-choice-right = Right
settings-choice-built-in = Built-in
settings-choice-system-app = System app
settings-choice-vnc-built-in = Built-in tab (experimental)
settings-choice-vnc-unavailable = Built-in tab: not included in this build
settings-choice-plain = Plain
settings-choice-raw = Raw
settings-choice-local-time = Local
settings-choice-new-file = New file
settings-choice-append = Append
settings-choice-never = Never
settings-install-installed = Installed
settings-install-portable = Portable
settings-install-read-only = Portable (read-only)
settings-portable-passwords = Saved passwords stay on this computer: they are kept in its system keychain, never in the portable folder. The encrypted vault file (coming) will make them portable.
settings-updates-undecided = Not chosen
settings-updates-launch-and-daily = At launch and daily
settings-updates-daily = Daily
settings-updates-weekly = Weekly
settings-updates-manual = Only when I ask
settings-updates-open = Open Updates
updates-consent-message = Check for updates daily? Fetches a small signed file from github.com. No identifiers, no version, no system details. GitHub sees your IP address, as with any download.
updates-consent-enable = Turn on
updates-consent-keep-off = Keep off
updates-consent-details = Details
updates-consent-dismiss = Not now (asked once more on a later launch)

settings-row-theme-label = Theme
settings-row-theme-help = Follow the system, or always dark, light or high contrast.

settings-row-language-label = Language
settings-row-language-help = Choose the display language. Changes apply immediately.

settings-row-command-bar-pinned-label = Pin the command bar
settings-row-command-bar-pinned-help = Unpinned, it takes no space; ☰ in the tab bar shows it.

settings-row-command-bar-labels-label = Labels on command bar buttons
settings-row-command-bar-labels-help = Words beside the icons. Narrow windows drop them by themselves.

settings-row-ui-font-label = Interface font
settings-row-ui-font-help = The system font of this computer.

settings-row-terminal-font-label = Terminal font
settings-row-terminal-font-help = JetBrains Mono, bundled, ligatures off. Zoom with ⌘+ / ⌘− (Ctrl+Shift on Windows and Linux).

settings-row-log-sessions-label = Log sessions
settings-row-log-sessions-help = Write what every new terminal pane receives to a file. Pane → Start or stop logging works any time.

settings-row-log-folder-label = Log folder
settings-row-log-folder-help = A full path, or ~/ for your home folder. Empty: the JettyTerm data folder.

settings-row-log-template-label = Log file name
settings-row-log-template-help = {"{folder} {session} {host} {user} {port} {date} {time} {year} {month} {day} {pid}"}; / makes sub-folders. Characters the OS can't use become _; names always end in .log or .txt. Each saved session can override this in its Logging tab.

settings-row-log-format-label = Log format
settings-row-log-format-help = Plain: the text as shown, colours and control codes removed. Raw: every byte as received (replay with cat).

settings-row-log-timestamps-label = Timestamp each line
settings-row-log-timestamps-help = ISO 8601 with milliseconds, local time or UTC. Plain logs only.

settings-row-log-if-exists-label = If the log file exists
settings-row-log-if-exists-help = New file: a number is added (name-1.log). Append: continue your own private file, with a header line per connection; appended logs are never split by size.

settings-row-log-header-label = Header and footer lines
settings-row-log-header-help = Plain logs: a line with the session, host and start time, and one with the end time, in new and appended logs. On by default; always on when appending. The remote host can print look-alike lines, so a log is a record, not evidence.

settings-row-log-rotate-label = New file after
settings-row-log-rotate-help = Rotation never splits a line: a file ends at the first line end after the size.

settings-row-log-lock-input-label = Lock input if logging fails
settings-row-log-lock-input-help = When a log can't be written (disk full, folder removed), nothing you type reaches the session until you retry or stop logging.

settings-row-highlight-output-label = Highlight output
settings-row-highlight-output-help = Colours errors, warnings and state changes (a link going down or up), and dims timestamps. Only text the server left uncoloured; off in full-screen apps; copied text and logs are unchanged.

settings-row-highlight-rich-label = Rich colouring
settings-row-highlight-rich-help = Also colours IP and MAC addresses, interface names, URLs and words like ok or running, as MobaXterm does. Busier: every line of network output gets several colours.

settings-row-copy-on-select-label = Copy on select
settings-row-copy-on-select-help = Text you select with the mouse in a terminal goes to the clipboard as soon as you release the button, as in PuTTY. It replaces what the clipboard held. Off: copy with ⌘C (Ctrl+Shift+C on Windows and Linux).

settings-row-mouse-paste-label = Paste with the mouse
settings-row-mouse-paste-help = A right click, a middle click or either pastes the clipboard into the terminal, as in PuTTY. Several lines or hidden characters still wait for Enter. Never in PROD sessions: paste there with ⌘V (Ctrl+Shift+V on Windows and Linux).

settings-row-option-as-meta-label = Option as Meta
settings-row-option-as-meta-help = Option+key sends ESC and the key (Option+B: ESC b, word back in a shell), as the remote program expects, instead of the character the layout gives (∫). Choose one side to keep the other for characters like @ or €. Off by default.

settings-row-option-as-meta-label-alt = Alt as Meta
settings-row-option-as-meta-help-alt = Alt+key sends ESC and the key (Alt+B: ESC b, word back in a shell) instead of the character the input system gives. Off by default.

settings-row-files-auto-open-label = Open Files automatically
settings-row-files-auto-open-help = When an SSH session's server offers SFTP, the Files panel connects and opens by itself.

settings-row-environment-labels-label = Environment labels
settings-row-environment-labels-help = Manage session tags, including PROD, DEV and TEST. Production tags get every PROD safeguard. Edit them below.
tags-prod-help-title = Production safeguards
tags-prod-help-paste = Multi-line or hidden-character pastes need confirmation. Mouse paste is disabled.
tags-prod-help-reconnect = Reconnect needs a second confirmation. Reconnect All skips production sessions.
tags-prod-help-files = File changes involving production sessions need confirmation.
tags-prod-help-limits = Typed terminal commands are not blocked. Closing a live session warns that remote tasks may stop.

settings-row-recent-label = Recent hosts
settings-row-recent-help = The last sessions you opened, shown at the top of Hosts. Ids only, kept on this computer.

settings-row-lock-arrangement-label = Lock the session tree
settings-row-lock-arrangement-help = No dragging, cut and paste, renaming or deleting in the Sessions sidebar. For shared consoles.

settings-row-rdp-client-label = RDP client
settings-row-rdp-client-help = Built-in: RDP sessions open in a JettyTerm tab, with the identity strip and in-pane sign-in; no other app is needed. System app: they open in the RDP app of this computer (Windows App, Remote Desktop Connection, Remmina, FreeRDP). If the chosen one isn't available, the other opens and a note says so. A session's own “Open in” choice wins. A session that uses an SSH tunnel always opens in the system app. The built-in client has no drives or sound yet.

settings-row-vnc-client-label = VNC client
settings-row-vnc-client-help = System app (default): VNC sessions open in the VNC app of this computer (Screen Sharing, TigerVNC, Remmina). Built-in: they open in a JettyTerm tab with the identity strip; available where JettyTerm's VNC engine is installed. The built-in tab is new: it has no clipboard, no file transfer and no SSH tunnel yet, and a session that uses an SSH tunnel always opens in the system app. With Built-in, a session's own Open in choice can still send it to the system app.

settings-row-rdp-clipboard-label = Clipboard in RDP tabs
settings-row-rdp-clipboard-help = Copy and paste text between this computer and the remote session. Your text goes to the remote only when it asks while you are working in that tab; text the remote copies reaches your clipboard only right after you used the tab (otherwise “Copy remote text” appears). PROD hosts get your text only when you paste, and multi-line text needs a second paste press. On macOS, ⌘C, ⌘X and ⌘V are sent as Ctrl. Files (not for PROD hosts): files the remote copies appear as “Save N remote files…” and download only when you choose a folder, never replacing a file; your files go over with “Send files…”, by dropping them on the desktop, or by pasting files copied in Finder or Explorer, and are taken off the remote clipboard when you leave the tab. Folders: not yet.

settings-row-restore-last-session-label = Restore last session on start
settings-row-restore-last-session-help = Reopens the tabs you had open, without connecting: each waits for Connect. Remembers open tabs, including unsaved hosts and folders, in last-session.toml; turning this off deletes it.

settings-row-connect-restored-label = Connect restored tabs automatically
settings-row-connect-restored-help = Restored and opened-in-bulk tabs connect by themselves, four at a time. Never PROD, sessions with a startup command or unsaved hosts: those wait for Connect.

settings-row-open-many-cold-label = Open folders and selections without connecting
settings-row-open-many-cold-help = “Open all” and “Open selected” add the tabs and wait for Connect in each. Off: they connect four at a time (PROD always waits).

settings-row-data-location-label = Where JettyTerm keeps its files
settings-row-data-location-help = Settings, saved sessions, tunnels, logs and known hosts. Never passwords.
settings-open-data-directory = Open folder

settings-row-saved-passwords-label = Saved passwords
settings-row-saved-passwords-help = Kept only in this computer's system keychain, never in a file of JettyTerm's.

settings-row-updates-label = Check for updates
settings-row-updates-help = Off until you choose. One small signed file from github.com, no identifiers. Settings, previews, skipped versions and revert are on the Updates page.

credentials-ssh-key = SSH private key
credentials-key-optional = Leave blank to enter at connection time
credentials-key-single = Choose one private key file.
credentials-key-invalid = Cannot read this key. Choose a supported SSH private key up to 64 KiB.
credentials-key-bad-fingerprint = Enter a complete SHA256 fingerprint from ssh-add -l.
credentials-key-missing-pass = Enter the passphrase to remember it.
credentials-key-bad-pass = Incorrect passphrase or invalid private key.
credentials-key-saved = Saved SSH credential “%label%”.
credentials-key-fingerprint = Agent fingerprint
credentials-key-agent = Enable the manager’s SSH Agent and paste the SHA256 fingerprint from ssh-add -l. Only the reference is saved.
credentials-key-drop = Drop a private key here or click to choose a file
credentials-key-locked = Encrypted
credentials-key-open = Unencrypted
credentials-key-remember = Remember passphrase separately in the system store

settings-row-toast-seconds-label = Notification timeout
settings-row-toast-seconds-help = Choose how long new notifications stay on screen.
settings-toast-timeout-manual = Manual
settings-toast-timeout-seconds = %seconds% s
toast-level-info = Information
toast-level-success = Success
toast-level-warning = Warning
toast-level-error = Error
toast-close = Dismiss notification
settings-row-show-more-session-types-label = Show more session types
settings-row-show-more-session-types-help = Show Local, Mosh, Telnet and Serial in New Session. Saved sessions remain available when hidden.
session-label-key-pass = Key passphrase
session-store-key = Store in Credentials
session-key-pending = Store the key in Credentials first, or clear its passphrase.
session-drop-one = Drop exactly one file.
session-bad-path = Choose a valid key file.
session-bad-script = Drop a UTF-8 shell script. File and command must each fit in 1024 bytes.
session-key-required = Choose an encrypted private key and enter its passphrase.
session-store-failed = Could not store key. Check the key, passphrase and credential store.
session-login-search = Search login methods…
session-login-empty = No matching login methods
session-login-default = Default
session-login-saved = Saved credential
session-login-missing = This credential no longer exists. Choose another login method.
session-login-rdp = In an RDP tab, the password is sent during Network Level Authentication after certificate verification. The system client asks for the password separately.
session-login-plain = Never sent by itself. The tab shows Send saved password (one key press, one send) when the credential is marked “May be sent unencrypted” in Credentials and lists this host (for serial: serial: plus the port name, e.g. serial:ttyUSB0 or serial:COM3). Never on PROD sessions.
session-login-builtin = Built-in SSH uses the username from the selected credential. It sends the password once at the destination’s password prompt. Jump hosts use their own saved credentials. Without a credential, you can choose “Remember this password” when signing in.
session-login-openssh = System OpenSSH uses the username from the selected credential. With OpenSSH 8.4 or later, if the host key is already in known_hosts, the saved password is sent once at this host’s SSH password prompt. You can also choose “Remember this password” there. Jump host and keyboard-interactive prompts stay in the terminal and their answers are never saved.
session-login-windows = Windows OpenSSH uses the username from the selected credential. Enter the password in the terminal. To use saved passwords, enable the built-in SSH engine under Advanced SSH.
session-login-windows-action = On Windows, enable the built-in SSH engine under Advanced SSH to use saved passwords.
session-auth-password = Password
session-auth-password-hint = Enter a password
session-auth-key = Key
session-auth-key-hint = Use a private key or agent
session-auth-credential = Credentials
session-auth-credential-hint = Use a saved login
session-auth-choose-credential = Choose a credential
session-authentication = Authentication
