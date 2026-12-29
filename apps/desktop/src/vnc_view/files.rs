use super::*;
use crate::vnc_files::{self, Companion, Desktop, Operation, Transfer, TransferEvent};
use crate::workspace::toasts::ToastLevel;
use futures::StreamExt;
use jettyterm_vnc::input::Mods;

#[derive(Default)]
pub(super) struct Files {
    companion: Option<Companion>,
    running: Option<Transfer>,
    generation: u64,
    input_revision: u64,
}

impl Files {
    pub(super) fn set_endpoint(&mut self, endpoint: &str) {
        self.cancel();
        self.companion = vnc_files::companion(endpoint);
    }

    pub(super) fn enabled(&self) -> bool {
        self.companion.is_some()
    }

    pub(super) fn input(&mut self) {
        self.input_revision = self.input_revision.wrapping_add(1);
    }

    pub(super) fn cancel(&mut self) {
        self.running = None;
        self.generation = self.generation.wrapping_add(1);
    }
}

fn clipboard_paths(item: &gpui::ClipboardItem) -> Option<Vec<PathBuf>> {
    item.entries().iter().find_map(|entry| match entry {
        gpui::ClipboardEntry::ExternalPaths(paths) if !paths.paths().is_empty() => {
            Some(paths.paths().to_vec())
        }
        _ => None,
    })
}

fn file_transfer_chord(key: &Keystroke) -> Option<&str> {
    let m = mods(&key.modifiers);
    (!m.shift && m.alt && (m.platform ^ m.control) && matches!(key.key.as_str(), "c" | "v"))
        .then_some(key.key.as_str())
}

impl VncView {
    pub(super) fn file_chord(
        &mut self,
        key: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.files.enabled() {
            return false;
        }
        match file_transfer_chord(key) {
            Some("c") => {
                if self.files.running.is_none() {
                    self.files.input();
                    let clipboard = cx.read_from_clipboard();
                    self.transfer_files(Operation::Copy, clipboard, window, cx);
                }
                true
            }
            Some("v") => {
                let clipboard = cx.read_from_clipboard();
                let Some(paths) = clipboard.as_ref().and_then(clipboard_paths) else {
                    self.files.input();
                    return false;
                };
                if self.files.running.is_none() {
                    self.files.input();
                    self.transfer_files(Operation::Upload { paths, paste: true }, None, window, cx);
                }
                true
            }
            _ => {
                self.files.input();
                false
            }
        }
    }

    fn remote_file_clipboard_key(&mut self, key: &str, desktop: Desktop) {
        let modifiers = Mods {
            platform: desktop == Desktop::Macos,
            control: desktop == Desktop::Linux,
            ..Mods::default()
        };
        let mut commands = self.keyboard.key_down(key, None, modifiers);
        commands.extend(self.keyboard.modifiers_changed(Mods::default()));
        self.send(&commands);
    }

    pub(super) fn drop_files(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.input_on() {
            return;
        }
        if !self.files.enabled() {
            self.file_notice(
                ToastLevel::Warning,
                "vnc-files-setup",
                "Configure a VNC file companion to send files.",
                cx,
            );
            return;
        }
        self.transfer_files(
            Operation::Upload {
                paths,
                paste: false,
            },
            None,
            window,
            cx,
        );
    }

    pub(super) fn choose_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let endpoint = self.address();
        let generation = self.files.generation;
        let prompt = tr(cx, "remote-toolbar-send-files", "Send files…");
        let picked = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(prompt.into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = picked.await {
                let _ = this.update_in(cx, |view, window, cx| {
                    if view.address() == endpoint && view.files.generation == generation {
                        view.drop_files(paths, window, cx);
                    }
                });
            }
        })
        .detach();
    }

    pub(super) fn cancel_files(&mut self, cx: &mut Context<Self>) {
        self.files.cancel();
        cx.emit(VncEvent::FileProgress(None));
    }

    fn file_notice(&self, level: ToastLevel, key: &str, fallback: &str, cx: &mut Context<Self>) {
        cx.emit(VncEvent::Notice(level, tr(cx, key, fallback)));
    }

    fn transfer_files(
        &mut self,
        operation: Operation,
        clipboard: Option<gpui::ClipboardItem>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(destination) = self.files.companion.clone() else {
            return;
        };
        let desktop = destination.desktop();
        if self.files.running.is_some() {
            self.file_notice(
                ToastLevel::Info,
                "vnc-files-busy",
                "A VNC file transfer is already in progress.",
                cx,
            );
            return;
        }
        let copy = matches!(operation, Operation::Copy);
        let Ok((transfer, mut events)) = vnc_files::start(destination, operation) else {
            self.file_notice(ToastLevel::Error, "vnc-files-failed", "VNC file transfer failed. Check the companion, SSH connection and file permissions.", cx);
            return;
        };
        self.files.running = Some(transfer);
        self.files.generation = self.files.generation.wrapping_add(1);
        let generation = self.files.generation;
        let input_revision = self.files.input_revision;
        if !copy {
            cx.emit(VncEvent::FileProgress(Some(tr(
                cx,
                "vnc-files-uploading",
                "Sending VNC files…",
            ))));
        }
        cx.spawn_in(window, async move |this, cx| {
            while let Some(event) = events.next().await {
                let continued = this.update_in(cx, |view, window, cx| {
                    if view.files.generation != generation {
                        return false;
                    }
                    let can_send_key = view.input_on()
                        && view.captured
                        && view.focus.is_focused(window)
                        && window.is_window_active()
                        && view.files.input_revision == input_revision;
                    match event {
                        TransferEvent::CopyReady(ready) => {
                            if can_send_key && !ready.is_canceled() {
                                view.remote_file_clipboard_key("c", desktop);
                                let _ = ready.send(());
                            }
                            return true;
                        }
                        TransferEvent::Progress { completed, total } => {
                            let text = if copy {
                                tr(cx, "vnc-files-downloading", "Receiving VNC files…")
                            } else {
                                tr(cx, "vnc-files-uploading", "Sending VNC files…")
                            };
                            let percent = if total == 0 { 100 } else { completed * 100 / total };
                            cx.emit(VncEvent::FileProgress(Some(format!("{text} {percent}%"))));
                            return true;
                        }
                        TransferEvent::Uploaded { paste: true } if can_send_key => {
                            view.remote_file_clipboard_key("v", desktop);
                            view.file_notice(ToastLevel::Success, "vnc-files-pasted", "Files sent. The paste shortcut was sent to the remote desktop.", cx);
                        }
                        TransferEvent::Uploaded { paste: true } => view.file_notice(
                            ToastLevel::Info, "vnc-files-paste-ready", "Files are on the remote clipboard. Paste them in the remote file manager.", cx,
                        ),
                        TransferEvent::Uploaded { paste: false } => view.file_notice(
                            ToastLevel::Success, "vnc-files-sent", "Files saved to Downloads on the remote desktop.", cx,
                        ),
                        TransferEvent::Copied(mut staged) => {
                            if cx.read_from_clipboard() != clipboard {
                                view.file_notice(ToastLevel::Warning, "vnc-files-clipboard-changed", "The local clipboard changed. Copy the remote files again to paste them locally.", cx);
                            } else if crate::rdp_files::put_files_on_clipboard(&staged.files).is_ok() {
                                staged.keep();
                                view.file_notice(ToastLevel::Success, "vnc-files-copied", "Files copied. Paste them in the local Finder.", cx);
                            } else {
                                view.file_notice(ToastLevel::Error, "vnc-files-clipboard-error", "Could not put the received files on the local clipboard.", cx);
                            }
                        }
                        TransferEvent::Failed => {
                            view.file_notice(ToastLevel::Error, "vnc-files-failed", "VNC file transfer failed. Check the companion, SSH connection and file permissions.", cx);
                        }
                        TransferEvent::Empty | TransferEvent::CopyOutsideFileManager => {
                            if desktop == Desktop::Linux {
                                view.file_notice(ToastLevel::Warning, "vnc-files-no-thunar-selection", "Select regular files in the active Thunar window and try again.", cx);
                            }
                        }
                    }
                    view.cancel_files(cx);
                    false
                });
                if !matches!(continued, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_transfer_chords_leave_remote_copy_paste_and_text_sync_available() {
        for (chord, expected) in [
            ("ctrl-alt-c", Some("c")),
            ("cmd-alt-c", Some("c")),
            ("ctrl-alt-v", Some("v")),
            ("cmd-alt-v", Some("v")),
            ("ctrl-c", None),
            ("cmd-c", None),
            ("ctrl-v", None),
            ("cmd-v", None),
            ("ctrl-shift-c", None),
            ("cmd-shift-v", None),
            ("cmd-alt-shift-v", None),
            ("cmd-ctrl-v", None),
            ("c", None),
        ] {
            let key = Keystroke::parse(chord).unwrap();
            assert_eq!(file_transfer_chord(&key), expected, "{chord}");
        }
    }
}
