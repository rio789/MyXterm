use super::*;
use crate::vnc_files::{self, Operation, Transfer, TransferEvent};
use crate::workspace::toasts::ToastLevel;
use futures::StreamExt;
use jettyterm_vnc::input::Mods;

#[derive(Default)]
pub(super) struct Files {
    companion: Option<String>,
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

fn clipboard_chord(key: &Keystroke) -> Option<&str> {
    let m = mods(&key.modifiers);
    (!m.shift && !m.alt && (m.platform ^ m.control) && matches!(key.key.as_str(), "c" | "v"))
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
        match clipboard_chord(key) {
            Some("c") => {
                if self.files.running.is_none() {
                    self.files.input();
                    let clipboard = cx.read_from_clipboard();
                    self.transfer_files(
                        Operation::Copy,
                        clipboard,
                        Some(mods(&key.modifiers)),
                        window,
                        cx,
                    );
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
                    self.transfer_files(
                        Operation::Upload { paths, paste: true },
                        None,
                        None,
                        window,
                        cx,
                    );
                }
                true
            }
            _ => {
                self.files.input();
                false
            }
        }
    }

    /// Sends a complete Command chord even when the local user used Control.
    fn mac_clipboard_key(&mut self, key: &str) {
        self.clipboard_key(
            key,
            Mods {
                platform: true,
                ..Mods::default()
            },
        );
    }

    fn clipboard_key(&mut self, key: &str, modifiers: Mods) {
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
        cx.emit(VncEvent::FileNotice(level, tr(cx, key, fallback)));
    }

    fn transfer_files(
        &mut self,
        operation: Operation,
        clipboard: Option<gpui::ClipboardItem>,
        original_copy: Option<Mods>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(destination) = self.files.companion.clone() else {
            return;
        };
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
            if let Some(modifiers) = original_copy {
                self.clipboard_key("c", modifiers);
            }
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
            let mut copy_sent = false;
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
                                view.mac_clipboard_key("c");
                                copy_sent = ready.send(()).is_ok();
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
                            view.mac_clipboard_key("v");
                            view.file_notice(ToastLevel::Success, "vnc-files-pasted", "Files sent. The paste shortcut was sent to the remote Mac.", cx);
                        }
                        TransferEvent::Uploaded { paste: true } => view.file_notice(
                            ToastLevel::Info, "vnc-files-paste-ready", "Files are on the remote clipboard. Paste them in Finder.", cx,
                        ),
                        TransferEvent::Uploaded { paste: false } => view.file_notice(
                            ToastLevel::Success, "vnc-files-sent", "Files saved to Downloads on the remote Mac.", cx,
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
                            if !copy_sent && can_send_key && let Some(modifiers) = original_copy {
                                view.clipboard_key("c", modifiers);
                            }
                            view.file_notice(ToastLevel::Error, "vnc-files-failed", "VNC file transfer failed. Check the companion, SSH connection and file permissions.", cx);
                        }
                        TransferEvent::CopyOutsideFinder if can_send_key => {
                            if let Some(modifiers) = original_copy {
                                view.clipboard_key("c", modifiers);
                            }
                        }
                        TransferEvent::Empty | TransferEvent::CopyOutsideFinder => {}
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
    fn copy_and_paste_match_both_shortcuts_without_other_modifiers() {
        for (chord, expected) in [
            ("ctrl-c", Some("c")),
            ("cmd-c", Some("c")),
            ("ctrl-v", Some("v")),
            ("cmd-v", Some("v")),
            ("ctrl-shift-c", None),
            ("cmd-alt-v", None),
            ("cmd-ctrl-v", None),
            ("c", None),
        ] {
            let key = Keystroke::parse(chord).unwrap();
            assert_eq!(clipboard_chord(&key), expected, "{chord}");
        }
    }
}
