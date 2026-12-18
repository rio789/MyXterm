use super::*;

// Check before proxy argv is encoded for the helper. Never resolve credential IDs
// or read the editor's password, passphrase or pasted-key buffers here.
fn preview_command(entry: &Entry) -> Option<String> {
    let ssh = &entry.ssh;
    if entry
        .identity_file
        .iter()
        .chain(&ssh.remote_command)
        .any(|value| contains_key(value))
        || contains_key(&ssh.proxy_command.join(" "))
    {
        return None;
    }
    let command = match entry.kind {
        Kind::Ssh => connect::display_command(&connect::from_entry(entry).ok()?),
        Kind::Mosh => connect::display_mosh(
            &connect::mosh_command(
                entry,
                std::path::Path::new("mosh"),
                "ssh",
                None,
                &[("LANG", Some("C.UTF-8"))],
            )
            .ok()?,
        ),
        _ => return None,
    };
    (!contains_key(&command)).then_some(command)
}

fn contains_key(value: &str) -> bool {
    value.contains("PRIVATE KEY-----")
        || value.contains("PuTTY-User-Key-File-")
        || value.contains("b3BlbnNzaC1rZXktdjE")
}

impl SessionEditor {
    pub(super) fn preview(&self, cx: &App) -> Option<String> {
        if self.error.is_some()
            || self.confirm.is_some()
            || !(self.kind == Kind::Mosh || (self.kind == Kind::Ssh && self.preview_open))
        {
            return None;
        }
        preview_command(&self.build(cx).ok()?)
    }

    pub(super) fn toggle_preview(&mut self, cx: &mut Context<Self>) {
        if self.kind == Kind::Ssh && self.error.is_none() && self.confirm.is_none() {
            self.preview_open = !self.preview_open;
            self.copied = None;
            cx.notify();
        }
    }

    pub(super) fn copy_preview(&mut self, cx: &mut Context<Self>) {
        self.copied = self.preview(cx).map(|command| {
            cx.write_to_clipboard(ClipboardItem::new_string(command.clone()));
            let verified = cx
                .read_from_clipboard()
                .and_then(|item| item.text())
                .as_ref()
                == Some(&command);
            (command, verified)
        });
        cx.notify();
    }

    pub(super) fn render_preview(&self, cx: &mut Context<Self>) -> gpui::Div {
        let mut row = div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap_2()
            .text_size(px(size::UI_SECONDARY))
            .text_color(c(color::TEXT_SECONDARY));
        if self.kind == Kind::Ssh {
            let arrow = if self.preview_open {
                "chevron-down"
            } else {
                "chevron-right"
            };
            row = row.child(
                self.stop(Button::TogglePreview.into(), div().id("toggle-preview"), cx)
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_1()
                    .h(px(22.0))
                    .rounded(px(size::R_SM))
                    .cursor_pointer()
                    .hover(|s| s.bg(c(color::HOVER)))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_preview(cx)))
                    .child(icon(arrow, 12., color::TEXT_SECONDARY))
                    .child(i18n_text(cx, "session-preview-title", "SSH command")),
            );
        }
        let Some(command) = self.preview(cx) else {
            return if self.kind == Kind::Ssh && self.preview_open {
                row.child(i18n_text(
                    cx,
                    "session-preview-unavailable",
                    "Preview unavailable",
                ))
            } else {
                row
            };
        };
        let label = match self.copied.as_ref().filter(|(text, _)| text == &command) {
            Some((_, true)) => i18n_text(cx, "session-preview-copied", "Copied"),
            Some((_, false)) => i18n_text(cx, "session-preview-unverified", "Copy unverified"),
            None => i18n_text(cx, "session-preview-copy", "Copy"),
        };
        row.child(
            div()
                .id("preview-command")
                .flex_1()
                .min_w_0()
                .overflow_x_scroll()
                .whitespace_nowrap()
                .font_family(theme::MONO_FONT)
                .child(command),
        )
        .child(
            self.stop(Button::CopyCmd.into(), div().id("copy-cmd"), cx)
                .flex_none()
                .flex()
                .items_center()
                .gap_1()
                .px_1()
                .h(px(22.0))
                .rounded(px(size::R_SM))
                .cursor_pointer()
                .hover(|s| s.bg(c(color::HOVER)))
                .on_click(cx.listener(|this, _, _, cx| this.copy_preview(cx)))
                .child(icon("copy", 12., color::TEXT_SECONDARY))
                .child(label),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    #[test]
    fn rejects_key_material_before_proxy_encoding_and_preserves_key_paths() {
        let mut entry = jettyterm_sessions::entry("fw", "192.0.2.1", Some("admin"), None);
        entry.identity_file = Some("/keys/id_ed25519".into());
        assert!(
            preview_command(&entry)
                .unwrap()
                .contains("/keys/id_ed25519")
        );
        entry.ssh.proxy_command = vec![
            "helper".into(),
            "-----BEGIN".into(),
            "PRIVATE".into(),
            "KEY-----".into(),
        ];
        assert!(preview_command(&entry).is_none());
        entry.ssh.proxy_command.clear();
        entry.ssh.remote_command = Some("echo -----BEGIN OPENSSH PRIVATE KEY-----".into());
        assert!(preview_command(&entry).is_none());
        entry.ssh.remote_command = None;
        entry.identity_file = Some("PuTTY-User-Key-File-3: ssh-ed25519".into());
        assert!(preview_command(&entry).is_none());
    }

    #[test]
    fn mosh_keeps_its_own_command_and_other_protocols_have_none() {
        let mut entry = jettyterm_sessions::entry("fw", "192.0.2.1", Some("admin"), None);
        entry.kind = Kind::Mosh;
        assert!(preview_command(&entry).unwrap().starts_with("mosh "));
        entry.kind = Kind::Local;
        assert!(preview_command(&entry).is_none());
    }

    #[gpui::test]
    fn copy_requires_visible_preview_and_excludes_credentials(cx: &mut TestAppContext) {
        let entry = jettyterm_sessions::entry("fw", "192.0.2.1", Some("admin"), None);
        let (editor, cx) = cx.add_window_view(|window, cx| {
            SessionEditor::new(Some(&entry), Vec::new(), Vec::new(), Vec::new(), window, cx)
        });
        editor.update(cx, |e, cx| {
            e.ssh_auth_mode = SshAuthMode::Vault;
            e.credential = Some("credential-reference".into());
            e.pasted_key = Some(jettyterm_vault::Secret::from_slice(b"private-key-body"));
            cx.write_to_clipboard(ClipboardItem::new_string("unchanged".into()));
            assert!(!e.preview_open);
            e.copy_preview(cx);
            assert_eq!(
                cx.read_from_clipboard().unwrap().text().as_deref(),
                Some("unchanged")
            );
            e.toggle_preview(cx);
            let command = e.preview(cx).unwrap();
            assert!(command.contains("192.0.2.1"));
            assert!(!command.contains("credential-reference"));
            assert!(!command.contains("private-key-body"));
            e.copy_preview(cx);
            assert_eq!(
                cx.read_from_clipboard().unwrap().text(),
                Some(command.clone())
            );
            assert_eq!(e.copied, Some((command.clone(), true)));
            e.toggle_preview(cx);
            assert!(e.copied.is_none());
            e.toggle_preview(cx);
            e.error = Some("invalid".into());
            e.copy_preview(cx);
            assert!(e.copied.is_none());
            assert_eq!(cx.read_from_clipboard().unwrap().text(), Some(command));
        });
    }
}
