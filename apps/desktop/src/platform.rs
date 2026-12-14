//! Platform conventions for macOS, Windows and Linux, in one place, so no other module hard-codes a Mac-ism.
//!
//! Shortcuts: macOS uses ⌘. On Windows and Linux plain Ctrl+letter belongs to the shell inside a terminal (Ctrl+C,
//! Ctrl+W, Ctrl+K …), so app shortcuts use Ctrl+Shift like Windows Terminal and GNOME Terminal. Text fields and
//! dialogs (no shell behind them) use GPUI's `secondary` modifier: ⌘ on macOS, Ctrl elsewhere.

pub const IS_MAC: bool = cfg!(target_os = "macos");
pub const IS_WINDOWS: bool = cfg!(target_os = "windows");

/// AltGr (BUG-067). Windows reports the AltGr key as Ctrl+Alt (left Ctrl + right Alt); GPUI's keystroke has no
/// left/right flag. GPUI's Windows backend sets `key_char` from `ToUnicode` with the whole keyboard state, so an AltGr
/// chord carries the layout's character (German AltGr+Q "@", AltGr+7 "{", Polish programmer AltGr+A "ą"), and a
/// Ctrl+Alt chord the layout has no character for carries none (US Ctrl+Alt+Q; control codes are dropped).
///
/// The rule, like Windows Terminal's: a Ctrl+Alt key-down with a printable `key_char` is text.
/// - Terminal panes ([`crate::keys::route`]) leave it to the OS text input (WM_CHAR, the same path as any typed
///   character, dead keys included) instead of sending ESC + a control byte. Without a character, Ctrl+Alt+key stays
///   the xterm chord (US Ctrl+Alt+Q: ESC ^Q). Left Ctrl + left Alt counts as AltGr too (GPUI can't tell the sides).
/// - App key bindings: GPUI marks such a key-down `prefer_character_input` and skips key bindings for it while the
///   focused element accepts text (a live terminal pane, a text field, the find bar), so AltGr text wins over any
///   `ctrl-alt-…` binding there. Outside text (a list, the session tree) the binding may still fire. Off-mac
///   `ctrl-alt-<digit or punctuation>` bindings are not allowed at all (keymap test in `main.rs`): those are the
///   AltGr keys of most European layouts.
/// - Ctrl+Shift app shortcuts carry no Alt and are unaffected.
///
/// macOS: Option is separate (Option-as-Meta) and Ctrl+Option is unchanged. Linux: AltGr arrives as the level-3
/// shift, neither Ctrl nor Alt, so its text already takes the plain-text path; Ctrl+Alt stays a chord there. The RDP
/// pane sends scancodes and doesn't use this.
pub const CTRL_ALT_IS_ALTGR: bool = IS_WINDOWS;

/// Picks the macOS or the Windows/Linux variant of a key binding.
pub const fn key(mac: &'static str, other: &'static str) -> &'static str {
    if IS_MAC { mac } else { other }
}

/// The character Shift gives on a US key, for the punctuation and digit keys that have one.
///
/// Windows and Linux report Shift+punctuation as the shifted character with Shift dropped: Ctrl+Shift+, arrives as
/// `ctrl-<`, Alt+Shift+= as `alt-+` (GPUI `keystroke_from_xkb` on X11/Wayland, `get_keystroke_key` on Windows). A
/// binding written `ctrl-shift-,` therefore never matches there and the key falls through to the terminal as text
/// (RC4 S14.01). macOS reports the unshifted key with Shift, so its bindings keep the `shift-` form. The keymap test
/// uses this table to require the reported form next to every off-mac Shift+punctuation binding.
#[cfg(test)]
pub const fn us_shifted(c: char) -> Option<char> {
    Some(match c {
        '`' => '~',
        '1' => '!',
        '2' => '@',
        '3' => '#',
        '4' => '$',
        '5' => '%',
        '6' => '^',
        '7' => '&',
        '8' => '*',
        '9' => '(',
        '0' => ')',
        '-' => '_',
        '=' => '+',
        '[' => '{',
        ']' => '}',
        '\\' => '|',
        ';' => ':',
        '\'' => '"',
        ',' => '<',
        '.' => '>',
        '/' => '?',
        _ => return None,
    })
}

/// Keycap labels for a shortcut hint: `mac` on macOS, `other` on Windows/Linux.
pub const fn keys(
    mac: &'static [&'static str],
    other: &'static [&'static str],
) -> &'static [&'static str] {
    if IS_MAC { mac } else { other }
}

/// Keycap label of the `secondary` modifier (dialogs and text fields).
pub const SECONDARY: &str = if IS_MAC { "⌘" } else { "Ctrl" };

/// How the local machine is named in labels ("zsh · this Mac").
pub const fn local_label() -> &'static str {
    if IS_MAC {
        "this Mac"
    } else if IS_WINDOWS {
        "this PC"
    } else {
        "this computer"
    }
}

/// The platform file manager, for "use Finder for local files"-style hints.
pub const fn file_manager() -> &'static str {
    if IS_MAC {
        "Finder"
    } else if IS_WINDOWS {
        "File Explorer"
    } else {
        "your file manager"
    }
}

/// The user's local shell: program, arguments, short display name.
/// Unix: `$SHELL` as a login shell (`-l`, like Terminal.app), so profile and PATH load.
/// Windows: PowerShell 7 (`pwsh.exe`) when installed, else Windows PowerShell, else `%COMSPEC%`.
pub fn local_shell() -> (String, Vec<String>, String) {
    #[cfg(windows)]
    {
        let on_path = |exe: &str| {
            std::env::var_os("PATH")
                .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(exe).is_file()))
        };
        if on_path("pwsh.exe") {
            return ("pwsh.exe".into(), vec!["-NoLogo".into()], "pwsh".into());
        }
        if on_path("powershell.exe") {
            return (
                "powershell.exe".into(),
                vec!["-NoLogo".into()],
                "powershell".into(),
            );
        }
        let cmd = std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".into());
        (cmd, Vec::new(), "cmd".into())
    }
    #[cfg(not(windows))]
    {
        let default = if IS_MAC { "/bin/zsh" } else { "/bin/bash" };
        let shell = std::env::var("SHELL")
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| default.into());
        let name = std::path::Path::new(&shell)
            .file_name()
            .map_or_else(|| shell.clone(), |s| s.to_string_lossy().into_owned());
        (shell, vec!["-l".into()], name)
    }
}

/// Raises the process's open-file limit at startup (BUG-045): a macOS app started from Finder or the Dock gets a soft
/// limit of 256, and every terminal tab holds ~4 descriptors (see `jettyterm_terminal::fd_limit`). macOS and Linux
/// raise the soft limit to min(hard, 10 240); Windows has no such limit. Never fails startup. `MYXTERM_DEBUG_FDS=1`
/// prints the before/after values (opt-in diagnostics, like `MYXTERM_DEBUG_KEYS`).
pub fn raise_open_file_limit() {
    let limits = jettyterm_terminal::fd_limit::raise();
    if std::env::var_os("MYXTERM_DEBUG_FDS").is_some() {
        let show = |v: Option<u64>| v.map_or_else(|| "unlimited".to_string(), |n| n.to_string());
        eprintln!(
            "myxterm: open-file limit: soft {} -> {} (hard {})",
            show(limits.soft_before),
            show(limits.soft_after),
            show(limits.hard)
        );
    }
}

/// The banner for a session that couldn't start. Running out of file descriptors is explained (the system's limit,
/// how many terminals are open, what to do) instead of a bare "Too many open files (os error 24)" (BUG-045).
pub fn start_failed_message(e: &std::io::Error, open_terminals: usize) -> String {
    if !jettyterm_terminal::fd_limit::is_exhausted(e) {
        return format!("Couldn't start the session: {e}");
    }
    let limit = jettyterm_terminal::fd_limit::soft_limit()
        .map_or_else(String::new, |n| format!(" ({n} open files)"));
    let open = match open_terminals {
        1 => "1 terminal".to_string(),
        n => format!("{n} terminals"),
    };
    format!(
        "Couldn't start the session: the system's open-file limit{limit} was reached with {open} open. \
         Close some tabs and try again."
    )
}

/// Windows: draws the window's native title bar dark or light to match the app's theme (BUG-058). Windows alone
/// would follow its own app mode (GPUI sets that when the window opens and when the mode changes), so the bar stayed
/// light over a dark app and the other way round. macOS and Linux: nothing to do (macOS draws the bar from the window
/// appearance, Linux window managers draw their own).
pub fn match_title_bar(window: &gpui::Window, dark: bool) {
    #[cfg(windows)]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        // Spelled out: `Window` also has an inherent `window_handle()` (GPUI's own handle type).
        if let Ok(handle) = HasWindowHandle::window_handle(window)
            && let RawWindowHandle::Win32(h) = handle.as_raw()
        {
            jettyterm_title_bar::set_dark(h.hwnd.get(), dark);
        }
    }
    #[cfg(not(windows))]
    let _ = (window, dark);
}

/// The user's home directory (`HOME`, or `USERPROFILE` on Windows).
pub fn home_dir() -> Option<std::path::PathBuf> {
    jettyterm_paths::home_dir()
}

/// macOS: starts XQuartz in the background (`/usr/bin/open -g …`, a fixed argv; the app by its install path when it is
/// there, else by name). Right after XQuartz is installed it starts on
/// first use only after the next login; started by hand it serves `/tmp/.X11-unix/X0` at once (SSH-018). Blocks for
/// as long as `open` runs (it only asks LaunchServices): call it off the UI thread.
pub fn start_xquartz() -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        use std::process::{Command, Stdio};
        const APP: &str = "/Applications/Utilities/XQuartz.app";
        let mut cmd = Command::new("/usr/bin/open");
        if std::path::Path::new(APP).is_dir() {
            cmd.args(["-g", APP]);
        } else {
            cmd.args(["-g", "-a", "XQuartz"]);
        }
        let st = cmd
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?;
        if st.success() {
            Ok(())
        } else {
            Err(std::io::Error::other(
                "“open” couldn't start XQuartz: is it installed in Applications › Utilities?",
            ))
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "XQuartz runs on macOS only",
        ))
    }
}

/// The system OpenSSH client. Windows ships it in System32\OpenSSH (Windows 10 1809+).
pub fn ssh_program() -> String {
    #[cfg(windows)]
    {
        if let Some(root) = std::env::var_os("SystemRoot") {
            let p = std::path::PathBuf::from(root).join("System32\\OpenSSH\\ssh.exe");
            if p.is_file() {
                return p.to_string_lossy().into_owned();
            }
        }
        "ssh.exe".into()
    }
    #[cfg(not(windows))]
    {
        "/usr/bin/ssh".into()
    }
}

/// Directories searched for external programs after `PATH`. Apps started from Finder or a desktop launcher get a
/// minimal `PATH` (no Homebrew, MacPorts or Snap), so the usual install locations are added explicitly.
pub fn program_dirs() -> Vec<std::path::PathBuf> {
    let mut dirs: Vec<std::path::PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    let extra: &[&str] = if IS_MAC {
        &[
            "/opt/homebrew/bin",
            "/usr/local/bin",
            "/opt/local/bin",
            "/usr/bin",
            "/bin",
        ]
    } else if IS_WINDOWS {
        &[]
    } else {
        &["/usr/local/bin", "/usr/bin", "/bin", "/snap/bin"]
    };
    for d in extra {
        let d = std::path::PathBuf::from(d);
        if !dirs.contains(&d) {
            dirs.push(d);
        }
    }
    dirs.retain(|d| d.is_absolute());
    dirs
}

/// First `name` (with `.exe` on Windows) found in `dirs` for which `is_program` holds. Pure, so the lookup order is
/// unit-tested on every OS.
pub fn find_in(
    dirs: &[std::path::PathBuf],
    name: &str,
    windows: bool,
    is_program: &dyn Fn(&std::path::Path) -> bool,
) -> Option<std::path::PathBuf> {
    let file = if windows && !name.to_ascii_lowercase().ends_with(".exe") {
        format!("{name}.exe")
    } else {
        name.to_string()
    };
    dirs.iter().map(|d| d.join(&file)).find(|p| is_program(p))
}

/// Whether `p` is an existing regular file this user may execute (on Windows: an existing `.exe`).
pub fn is_executable(p: &std::path::Path) -> bool {
    let Ok(m) = std::fs::metadata(p) else {
        return false;
    };
    if !m.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        m.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        p.extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("exe") || e.eq_ignore_ascii_case("com"))
    }
}

/// An external program on `PATH` or in the usual install locations ([`program_dirs`]).
pub fn find_program(name: &str) -> Option<std::path::PathBuf> {
    find_in(&program_dirs(), name, IS_WINDOWS, &is_executable)
}

/// `%ProgramFiles%` and `%ProgramFiles(x86)%` (Windows; empty elsewhere).
pub fn program_files() -> Vec<std::path::PathBuf> {
    ["ProgramFiles", "ProgramW6432", "ProgramFiles(x86)"]
        .iter()
        .filter_map(std::env::var_os)
        .map(std::path::PathBuf::from)
        .fold(Vec::new(), |mut v, p| {
            if !v.contains(&p) {
                v.push(p);
            }
            v
        })
}

/// The folders Scoop installs into (Windows): `%SCOOP%` or `%USERPROFILE%\scoop` per user, `%SCOOP_GLOBAL%` or
/// `%ProgramData%\scoop` for `scoop install -g`. Apps are under `<root>\apps\<app>\<version>\`.
pub fn scoop_roots() -> Vec<std::path::PathBuf> {
    let var = |name: &str| {
        std::env::var_os(name)
            .filter(|v| !v.is_empty())
            .map(std::path::PathBuf::from)
    };
    [
        var("SCOOP"),
        jettyterm_paths::home_dir().map(|p| p.join("scoop")),
        var("SCOOP_GLOBAL"),
        var("ProgramData").map(|p| p.join("scoop")),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// `%SystemRoot%\System32` (Windows), for programs Windows ships (mstsc, wsl, cmd).
pub fn system32() -> Option<std::path::PathBuf> {
    std::env::var_os("SystemRoot").map(|r| std::path::PathBuf::from(r).join("System32"))
}

/// Per-user cache directory: macOS `~/Library/Caches/MyXterm`, Windows `%LOCALAPPDATA%\MyXterm`, Linux
/// `$XDG_CACHE_HOME/myxterm` (default `~/.cache/myxterm`); `<exe dir>/data/cache` in portable mode (APP-101).
pub fn cache_dir() -> Option<std::path::PathBuf> {
    jettyterm_paths::cache_dir()
}

/// A private sub-directory of [`cache_dir`] (mode 0700 on Unix, owned by this user), created on demand. `None` if
/// it can't be made private, or the portable data folder is read-only: callers then refuse to write, never fall
/// back to a shared location or the profile.
pub fn private_cache_dir(name: &str) -> Option<std::path::PathBuf> {
    jettyterm_paths::ensure_writable().ok()?;
    let dir = cache_dir()?.join(name);
    std::fs::create_dir_all(&dir).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).ok()?;
        let m = std::fs::symlink_metadata(&dir).ok()?;
        let uid = std::fs::metadata(home_dir()?).ok()?.uid();
        (m.is_dir() && m.uid() == uid && m.mode() & 0o077 == 0).then_some(dir)
    }
    #[cfg(not(unix))]
    {
        // %LOCALAPPDATA% is readable by this user and administrators only (default profile ACL).
        Some(dir)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn program_lookup_follows_dir_order_and_adds_exe_on_windows() {
        let dirs = vec![
            std::path::PathBuf::from("/a"),
            std::path::PathBuf::from("/b"),
        ];
        let only_b = |p: &std::path::Path| p.starts_with("/b");
        assert_eq!(
            find_in(&dirs, "mosh", false, &only_b),
            Some(std::path::PathBuf::from("/b/mosh"))
        );
        let exe = |p: &std::path::Path| p.extension().is_some_and(|e| e == "exe");
        assert_eq!(
            find_in(&dirs, "vncviewer", true, &exe),
            Some(std::path::PathBuf::from("/a/vncviewer.exe"))
        );
        assert_eq!(find_in(&dirs, "mosh", false, &|_| false), None);
        // Relative PATH entries (".") are never searched.
        assert!(program_dirs().iter().all(|d| d.is_absolute()));
    }

    #[test]
    fn running_out_of_descriptors_is_explained() {
        let other = std::io::Error::other("No such file or directory (os error 2)");
        assert_eq!(
            start_failed_message(&other, 3),
            "Couldn't start the session: No such file or directory (os error 2)"
        );
        #[cfg(unix)]
        {
            // EMFILE is 24 on macOS and Linux.
            let emfile = std::io::Error::from_raw_os_error(24);
            let text = start_failed_message(&emfile, 47);
            assert!(
                text.starts_with("Couldn't start the session: the system's open-file limit"),
                "{text}"
            );
            assert!(
                text.contains("was reached with 47 terminals open."),
                "{text}"
            );
            assert!(text.ends_with("Close some tabs and try again."), "{text}");
            assert!(!text.contains("os error"), "{text}");
            assert!(start_failed_message(&emfile, 1).contains("with 1 terminal open."));
        }
    }

    #[test]
    fn this_platform_has_a_shell_and_an_ssh_client_path() {
        let (program, _, name) = local_shell();
        assert!(!program.is_empty() && !name.is_empty());
        assert!(!ssh_program().is_empty());
        assert!(home_dir().is_some());
        // Shortcut hints never show ⌘ off macOS.
        let hint = keys(&["⌘", "K"], &["Ctrl", "⇧", "K"]);
        assert_eq!(hint.contains(&"⌘"), IS_MAC);
    }
}
