use super::*;

fn message(cx: &App, key: &str) -> String {
    i18n_text(cx, key, key)
}

fn proxy_port(kind: ProxyKind, value: &str) -> Option<u16> {
    let value = value.trim();
    if value.is_empty() {
        return Some(match kind {
            ProxyKind::Socks5 => 1080,
            ProxyKind::Http => 3128,
        });
    }
    value
        .bytes()
        .all(|b| b.is_ascii_digit())
        .then(|| value.parse().ok())
        .flatten()
        .filter(|p| *p != 0)
}

fn command_args(line: &str) -> Option<Vec<String>> {
    let args = connect::split_args(line).ok()?;
    jettyterm_sessions::validate_proxy_command(&args).ok()?;
    Some(args)
}

// Only non-secret metadata is available to the editor. The broker rechecks the
// authoritative record, exact scope and presence before releasing a password.
fn check_password(
    proxy: &Proxy,
    details: &jettyterm_vault::Credential,
) -> Result<(), &'static str> {
    if details.kind != jettyterm_vault::Kind::Password || details.source.is_some() {
        return Err("session-px-missing");
    }
    if !details.allow_unencrypted
        || !details
            .hosts
            .iter()
            .any(|host| host.eq_ignore_ascii_case(&proxy.host))
    {
        return Err("session-px-scope");
    }
    match (proxy.username.as_deref(), details.username.as_deref()) {
        (Some(user), Some(login)) if user != login => Err("session-px-mismatch"),
        (None, None) => Err("session-px-required"),
        _ => Ok(()),
    }
}

fn row(label: String, control: impl IntoElement) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .gap_3()
        .min_h(px(32.0))
        .child(
            div()
                .w(px(150.0))
                .flex_none()
                .text_size(px(size::UI_TEXT))
                .text_color(c(color::TEXT_SECONDARY))
                .child(label),
        )
        .child(div().flex_1().min_w_0().py_1().child(control))
}

fn note(text: String, warn: bool) -> gpui::Div {
    div()
        .pl(px(162.0))
        .text_size(px(size::UI_SECONDARY))
        .text_color(c(if warn {
            color::WARN
        } else {
            color::TEXT_TERTIARY
        }))
        .child(text)
}

// Keep help local to the rendered proxy section. F1 works from each of its stops.
#[derive(IntoElement)]
struct ProxyHelp {
    form: gpui::Div,
    mode: ProxyMode,
}

impl RenderOnce for ProxyHelp {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let open = window.use_keyed_state("session-proxy-help", cx, |_, _| false);
        let visible = *open.read(cx);
        let toggle = move |cx: &mut App| {
            open.update(cx, |value, cx| {
                *value = !*value;
                cx.notify();
            })
        };
        let click = toggle.clone();
        self.form
            .id("proxy-section")
            .on_key_down(move |event, _, cx| {
                if event.keystroke.key == "f1" && !event.keystroke.modifiers.modified() {
                    toggle(cx);
                    cx.stop_propagation();
                }
            })
            .child(
                div().pl(px(162.0)).child(
                    div()
                        .id("proxy-help-toggle")
                        .cursor_pointer()
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::ACCENT))
                        .child(message(cx, "session-px-help"))
                        .on_click(move |_, _, cx| click(cx)),
                ),
            )
            .when(visible, |mut form| {
                if self.mode == ProxyMode::Command {
                    form = form.child(note(message(cx, "session-px-syntax"), false));
                } else {
                    form = form.child(note(message(cx, "session-px-login"), false));
                    if self.mode == ProxyMode::Socks5 {
                        form = form.child(note(message(cx, "session-px-dns"), false));
                    }
                }
                form.child(note(message(cx, "session-px-route"), false))
            })
    }
}

impl SessionEditor {
    pub(super) fn build_proxy(&self, e: &mut Entry, cx: &App) -> Result<(), &'static str> {
        e.ssh.proxy = None;
        e.ssh.proxy_command.clear();
        if self.proxy_mode != ProxyMode::None && self.engine == Engine::System && e.jump.is_some() {
            return Err("session-px-jump-error");
        }
        let kind = match self.proxy_mode {
            ProxyMode::None => return Ok(()),
            ProxyMode::Command => {
                if cfg!(windows) && self.engine == Engine::System {
                    return Err("session-px-windows-error");
                }
                e.ssh.proxy_command = command_args(&self.text(&self.proxy_cmd, cx))
                    .ok_or("session-px-command-error")?;
                return Ok(());
            }
            ProxyMode::Socks5 => ProxyKind::Socks5,
            ProxyMode::Http => ProxyKind::Http,
        };
        let host = self.text(&self.proxy_host, cx).trim().to_string();
        if !jettyterm_sessions::valid_proxy_host(&host) {
            return Err("session-px-host-error");
        }
        let port =
            proxy_port(kind, &self.text(&self.proxy_port, cx)).ok_or("session-px-port-error")?;
        let proxy = Proxy {
            kind,
            host,
            port,
            username: none_if_empty(self.text(&self.proxy_user, cx).trim().to_string()),
            credential: self.proxy_credential.clone(),
        };
        proxy.validate().map_err(|_| "session-px-user-error")?;
        if self.engine == Engine::System && (proxy.username.is_some() || proxy.credential.is_some())
        {
            return Err("session-px-system");
        }
        if let Some(id) = &proxy.credential {
            if e.is_prod() {
                return Err("session-px-prod");
            }
            if jettyterm_vault::is_ssh_key_id(id) || !self.credentials.iter().any(|(i, _)| i == id)
            {
                return Err("session-px-missing");
            }
            if let Some(details) = crate::vault_io::cached(id) {
                check_password(&proxy, &details)?;
            }
        } else if proxy.username.is_some() {
            return Err("session-px-password-error");
        }
        e.ssh.proxy = Some(proxy);
        Ok(())
    }

    pub(super) fn proxy_group(&self, cx: &mut Context<Self>) -> gpui::Div {
        let modes = [
            (ProxyMode::None, message(cx, "session-px-direct")),
            (ProxyMode::Socks5, "SOCKS5".to_string()),
            (ProxyMode::Http, "HTTP CONNECT".to_string()),
            (ProxyMode::Command, message(cx, "session-px-custom")),
        ];
        let items = modes
            .into_iter()
            .enumerate()
            .map(|(i, (mode, label))| {
                let on = self.proxy_mode == mode;
                (
                    Self::chip(
                        SharedString::from(format!("g-proxy-mode-{i}")),
                        label,
                        on,
                        cx,
                    ),
                    on,
                    pick(move |this, _, _| {
                        this.proxy_mode = mode;
                        this.error = None;
                        this.confirm = None;
                    }),
                )
            })
            .collect();
        let choices = self.choices(
            Group::ProxyMode,
            div().flex().flex_wrap().gap_1(),
            items,
            cx,
        );
        let mut form = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(row(message(cx, "session-px-mode"), choices));
        match self.proxy_mode {
            ProxyMode::None => return form,
            ProxyMode::Command => {
                form = form.child(row(
                    message(cx, "session-px-command"),
                    self.input(Field::ProxyCmd),
                ));
                if cfg!(windows) && self.engine == Engine::System {
                    form = form.child(note(message(cx, "session-px-windows-error"), true));
                }
            }
            ProxyMode::Socks5 | ProxyMode::Http => {
                form = form
                    .child(row(
                        message(cx, "session-px-host"),
                        self.input(Field::ProxyHost),
                    ))
                    .child(row(
                        message(cx, "session-px-port"),
                        div().w(px(112.0)).child(self.input(Field::ProxyPort)),
                    ))
                    .child(row(
                        message(cx, "session-px-user"),
                        self.input(Field::ProxyUser),
                    ));
                if self.engine == Engine::Builtin {
                    form = form
                        .child(self.proxy_credential_picker(cx))
                        .child(note(message(cx, "session-px-warning"), true));
                } else {
                    let auth = self.proxy_credential.is_some()
                        || !self.text(&self.proxy_user, cx).trim().is_empty();
                    form = form.child(note(message(cx, "session-px-system"), auth));
                }
            }
        }
        div().child(ProxyHelp {
            form,
            mode: self.proxy_mode,
        })
    }

    pub(super) fn proxy_credential_picker(&self, cx: &mut Context<Self>) -> gpui::Div {
        let choices = std::iter::once((None, message(cx, "session-px-none"))).chain(
            self.credentials
                .iter()
                .filter(|(id, _)| !jettyterm_vault::is_ssh_key_id(id))
                .map(|(id, label)| (Some(id.clone()), label.clone())),
        );
        let mut items = Vec::new();
        for (i, (id, label)) in choices.enumerate() {
            let on = self.proxy_credential == id;
            items.push((
                Self::chip(SharedString::from(format!("proxy-cred-{i}")), label, on, cx),
                on,
                pick(move |this, _, _| {
                    this.proxy_credential = id.clone();
                    this.error = None;
                    this.confirm = None;
                }),
            ));
        }
        let missing = !items.iter().any(|(_, on, _)| *on);
        let chips = self.choices(
            Group::ProxyCred,
            div().flex().flex_wrap().gap_2(),
            items,
            cx,
        );
        div()
            .child(row(message(cx, "session-px-credential"), chips))
            .when(missing, |d| {
                d.child(note(message(cx, "session-px-missing"), true))
            })
            .when(self.editor_prod() && self.proxy_credential.is_some(), |d| {
                d.child(note(message(cx, "session-px-prod"), true))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    #[test]
    fn defaults_only_apply_to_blank_ports() {
        assert_eq!(proxy_port(ProxyKind::Socks5, ""), Some(1080));
        assert_eq!(proxy_port(ProxyKind::Http, " "), Some(3128));
        for kind in [ProxyKind::Socks5, ProxyKind::Http] {
            assert_eq!(proxy_port(kind, " 65535 "), Some(65535));
            assert_eq!(proxy_port(kind, "1"), Some(1));
            for bad in ["0", "-1", "65536", "80x", "+80"] {
                assert_eq!(proxy_port(kind, bad), None);
            }
        }
    }

    #[test]
    fn commands_preserve_quoted_words_and_reject_unsafe_programs_and_tokens() {
        assert_eq!(
            command_args(r#"tool "two words" %h %p %r %%"#).unwrap(),
            ["tool", "two words", "%h", "%p", "%r", "%%"]
        );
        for bad in [
            "",
            "tool 'open",
            "-flag",
            "./relative",
            "tool %x",
            "tool 'a\nb'",
        ] {
            assert!(command_args(bad).is_none());
        }
    }

    #[test]
    fn cleartext_needs_exact_host_explicit_consent_and_matching_login() {
        let mut proxy = Proxy {
            kind: ProxyKind::Http,
            host: "proxy.example".into(),
            port: 3128,
            username: None,
            credential: Some("id".into()),
        };
        let mut details =
            jettyterm_vault::Credential::new("proxy", jettyterm_vault::Kind::Password);
        details.hosts.push("PROXY.example".into());
        details.username = Some("alice".into());
        assert_eq!(check_password(&proxy, &details), Err("session-px-scope"));
        details.allow_unencrypted = true;
        assert!(check_password(&proxy, &details).is_ok());
        details.hosts = vec!["*.example".into()];
        assert_eq!(check_password(&proxy, &details), Err("session-px-scope"));
        details.hosts.push(proxy.host.clone());
        proxy.username = Some("bob".into());
        assert_eq!(check_password(&proxy, &details), Err("session-px-mismatch"));
        proxy.username = None;
        details.username = None;
        assert_eq!(check_password(&proxy, &details), Err("session-px-required"));
    }

    #[gpui::test]
    fn switching_modes_preserves_drafts_and_only_saves_the_active_route(cx: &mut TestAppContext) {
        let (editor, cx) = cx.add_window_view(|window, cx| {
            SessionEditor::new(None, vec![], vec![], vec![], window, cx)
        });
        editor.update(cx, |editor, cx| {
            let mut entry = Entry {
                jump: Some("jump.example".into()),
                ..Default::default()
            };
            editor.engine = Engine::Builtin;
            editor
                .proxy_host
                .update(cx, |field, cx| field.set_text("proxy.example", cx));
            editor
                .proxy_cmd
                .update(cx, |field, cx| field.set_text("nc %h %p", cx));
            for (mode, port) in [(ProxyMode::Socks5, 1080), (ProxyMode::Http, 3128)] {
                editor.proxy_mode = mode;
                editor.build_proxy(&mut entry, cx).unwrap();
                assert_eq!(entry.ssh.proxy.as_ref().unwrap().port, port);
                assert!(entry.ssh.proxy_command.is_empty());
            }
            editor.proxy_credential = Some("missing".into());
            assert!(editor.build_proxy(&mut entry, cx).is_err());
            editor.proxy_mode = ProxyMode::Command;
            editor.build_proxy(&mut entry, cx).unwrap();
            assert!(entry.ssh.proxy.is_none());
            assert_eq!(entry.ssh.proxy_command, ["nc", "%h", "%p"]);
            editor.engine = Engine::System;
            assert_eq!(
                editor.build_proxy(&mut entry, cx),
                Err("session-px-jump-error")
            );
            editor.proxy_mode = ProxyMode::None;
            editor.build_proxy(&mut entry, cx).unwrap();
            assert!(entry.ssh.proxy_command.is_empty() && entry.ssh.proxy.is_none());
            assert_eq!(entry.jump.as_deref(), Some("jump.example"));
            entry.jump = None;
            editor.proxy_mode = ProxyMode::Http;
            assert_eq!(editor.build_proxy(&mut entry, cx), Err("session-px-system"));
            editor.engine = Engine::Builtin;
            entry.set_tags(vec!["PROD".into()]);
            assert_eq!(editor.build_proxy(&mut entry, cx), Err("session-px-prod"));
            editor.proxy_credential = None;
            editor.build_proxy(&mut entry, cx).unwrap();
            assert_eq!(entry.ssh.proxy.unwrap().host, "proxy.example");
        });
    }
}
