//! Fixed text editor targets only. Never dispatch remote files through their file associations.
use crate::app_settings::FileEditor;
use crate::i18n::text;
use gpui::App;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::LazyLock;

impl FileEditor {
    pub(crate) fn available() -> &'static [Self] {
        static EDITORS: LazyLock<Vec<FileEditor>> = LazyLock::new(|| {
            use FileEditor::*;
            [Builtin, System, VsCode, Cursor, Zed]
                .into_iter()
                .filter(|e| *e == Builtin || e.program().is_some())
                .collect()
        });
        &EDITORS
    }

    pub(super) fn details(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Builtin => ("settings-choice-built-in", "Built-in", "file"),
            Self::System => ("sftp-system-editor", "System text editor", "file"),
            Self::VsCode => ("sftp-vscode", "Visual Studio Code", "file"),
            Self::Cursor => ("sftp-cursor", "Cursor", "file"),
            Self::Zed => ("sftp-zed", "Zed", "file"),
        }
    }

    pub(crate) fn label(self, cx: &App) -> String {
        let (key, label, _) = self.details();
        text(cx, key, label)
    }

    pub(super) fn preferred(cx: &App) -> Self {
        let editor = cx.try_global::<Self>().copied().unwrap_or_default();
        if Self::available().contains(&editor) {
            editor
        } else {
            Self::Builtin
        }
    }

    #[cfg(target_os = "macos")]
    fn program(self) -> Option<PathBuf> {
        let bundle = match self {
            Self::Builtin => return None,
            Self::System => return Some("/System/Applications/TextEdit.app".into()),
            Self::VsCode => "Visual Studio Code.app",
            Self::Cursor => "Cursor.app",
            Self::Zed => "Zed.app",
        };
        [
            Some(PathBuf::from("/Applications")),
            crate::platform::home_dir().map(|p| p.join("Applications")),
        ]
        .into_iter()
        .flatten()
        .map(|p| p.join(bundle))
        .find(|p| p.join("Contents/Info.plist").is_file())
    }

    #[cfg(windows)]
    fn program(self) -> Option<PathBuf> {
        let exe = match self {
            Self::Builtin => return None,
            Self::System => {
                return std::env::var_os("SystemRoot")
                    .map(|p| PathBuf::from(p).join("System32/notepad.exe"))
                    .filter(|p| p.is_file());
            }
            Self::VsCode => "Microsoft VS Code/Code.exe",
            Self::Cursor => "cursor/Cursor.exe",
            Self::Zed => "Zed/Zed.exe",
        };
        [
            std::env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("Programs")),
            std::env::var_os("ProgramFiles").map(PathBuf::from),
        ]
        .into_iter()
        .flatten()
        .map(|p| p.join(exe))
        .find(|p| p.is_file())
    }

    #[cfg(not(any(target_os = "macos", windows)))]
    fn program(self) -> Option<PathBuf> {
        use std::os::unix::fs::PermissionsExt;
        let names: &[&str] = match self {
            Self::Builtin => return None,
            Self::System => &[
                "gnome-text-editor",
                "gedit",
                "kate",
                "mousepad",
                "xed",
                "kwrite",
            ],
            Self::VsCode => &["code"],
            Self::Cursor => &["cursor"],
            Self::Zed => &["zed", "zeditor"],
        };
        std::env::split_paths(&std::env::var_os("PATH")?)
            .filter(|p| p.is_absolute())
            .find_map(|dir| {
                names.iter().map(|n| dir.join(n)).find(|p| {
                    p.metadata()
                        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
                })
            })
    }

    pub(super) fn launch(self, path: &Path) -> std::io::Result<()> {
        let program = self.program();
        #[cfg(all(test, target_os = "macos"))]
        let program = launch_tests::fixture_bundle(self).or(program);
        let program = program.ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::NotFound, "Text editor unavailable")
        })?;
        #[cfg(target_os = "macos")]
        let mut child = Command::new("/usr/bin/open")
            .arg("-a")
            .arg(program)
            .arg(path)
            .spawn()?;
        #[cfg(not(target_os = "macos"))]
        let mut child = Command::new(program).arg(path).spawn()?;
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        Ok(())
    }
}

#[cfg(all(test, target_os = "macos"))]
mod launch_tests;
