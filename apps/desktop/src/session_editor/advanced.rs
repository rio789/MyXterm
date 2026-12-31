use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Keepalive {
    Off,
    Thirty,
    Sixty,
    Custom,
}
impl Keepalive {
    pub(super) fn new(value: Option<u32>) -> Self {
        match value {
            None => Self::Off,
            Some(30) => Self::Thirty,
            Some(60) => Self::Sixty,
            _ => Self::Custom,
        }
    }
}

#[derive(Clone)]
pub(super) struct Jump {
    address: String,
    reference: Option<String>,
}
impl Jump {
    pub(super) fn load(entry: &Entry) -> Vec<Self> {
        let hops: Vec<_> = entry
            .jump
            .iter()
            .flat_map(|s| s.split(','))
            .enumerate()
            .map(|(i, a)| Self {
                address: a.trim().into(),
                reference: entry.ssh.jump_refs.get(i).cloned().flatten(),
            })
            .collect();
        // Never reinterpret a malformed reference chain as manual hosts.
        if !entry.ssh.jump_refs.is_empty() && hops.len() != entry.ssh.jump_refs.len() {
            return vec![Self {
                address: String::new(),
                reference: Some(String::new()),
            }];
        }
        hops
    }
    fn manual(text: &str) -> Result<Vec<Self>, &'static str> {
        text.split(',')
            .map(|a| {
                let address = a.trim();
                if !matches!(connect::parse_destination(address),Ok((_,_,port)) if port!=Some(0)) {
                    return Err("session-hop-invalid");
                }
                Ok(Self {
                    address: address.into(),
                    reference: None,
                })
            })
            .collect()
    }
}

fn seconds(text: &str) -> Option<u32> {
    let s = text.trim();
    s.bytes()
        .all(|b| b.is_ascii_digit())
        .then(|| s.parse().ok())
        .flatten()
        .filter(|v| (1..=3600).contains(v))
}
fn tr(cx: &App, key: &str) -> String {
    i18n_text(cx, key, key)
}
fn note(text: String, warn: bool) -> gpui::Div {
    div()
        .pl(px(162.))
        .text_size(px(size::UI_SECONDARY))
        .text_color(c(if warn {
            color::WARN
        } else {
            color::TEXT_SECONDARY
        }))
        .child(text)
}
impl SessionEditor {
    pub fn set_jump_sessions(&mut self, mut sessions: Vec<Entry>) {
        sessions.retain(|e| e.kind == Kind::Ssh && !e.id.is_empty() && e.id != self.base.id);
        self.jump_sessions = sessions;
    }
    pub(super) fn visible_page(&self) -> Option<Page> {
        if self.kind == Kind::Ssh && !self.advanced_open {
            None
        } else {
            self.page
        }
    }
    pub(super) fn apply_settings(
        &self,
        e: &mut Entry,
        cx: &App,
    ) -> Result<(), (Stop, &'static str)> {
        if self.uses_named_key() && self.engine == Engine::System {
            return Err((Button::Engine.into(), "session-key-binding-hint"));
        }
        if self.engine == Engine::Builtin && e.ssh.remote_command.is_some() {
            return Err((Field::RemoteCmd.into(), "session-command-system"));
        }
        if e.ssh
            .remote_command
            .as_ref()
            .is_some_and(|s| connect::clean_text("command", s, 1024).is_err())
        {
            return Err((Field::RemoteCmd.into(), "session-command-invalid"));
        }
        if self.engine == Engine::Builtin && self.agent {
            return Err((Check::Agent.into(), "session-agent-system"));
        }
        e.ssh.keepalive_secs = match self.keep_mode {
            Keepalive::Off => None,
            Keepalive::Thirty => Some(30),
            Keepalive::Sixty => Some(60),
            Keepalive::Custom => Some(
                seconds(&self.text(&self.keepalive, cx))
                    .ok_or((Field::Keepalive.into(), "session-keep-error"))?,
            ),
        };
        let timeout = self.text(&self.timeout, cx);
        e.ssh.connect_timeout_secs = if timeout.trim().is_empty() {
            None
        } else {
            Some(seconds(&timeout).ok_or((Field::Timeout.into(), "session-timeout-error"))?)
        };
        let mut hops = self.hops.clone();
        let draft = self.text(&self.jump, cx);
        if !draft.trim().is_empty() {
            hops.extend(Jump::manual(&draft).map_err(|key| (Field::Jump.into(), key))?)
        }
        e.jump = (!hops.is_empty()).then(|| {
            hops.iter()
                .map(|h| h.address.as_str())
                .collect::<Vec<_>>()
                .join(",")
        });
        e.ssh.jump_refs = hops.into_iter().map(|h| h.reference).collect();
        if self.engine == Engine::System
            && e.ssh.jump_refs.iter().flatten().any(|id| {
                self.jump_sessions
                    .iter()
                    .any(|s| s.id == *id && (s.credential.is_some() || s.identity_file.is_some()))
            })
        {
            return Err((Button::Engine.into(), "session-hop-engine"));
        }
        if e.jump.is_some() {
            e.jump = connect::resolve_jumps(e, &self.jump_sessions)
                .map_err(|_| (Field::Jump.into(), "session-hop-chain"))?
                .jump;
        }
        if e.ssh.jump_refs.iter().all(Option::is_none) {
            e.ssh.jump_refs.clear()
        }
        self.build_proxy(e, cx).map_err(|key| {
            let stop = match key {
                "session-px-host-error" => Field::ProxyHost.into(),
                "session-px-port-error" => Field::ProxyPort.into(),
                "session-px-command-error" => Field::ProxyCmd.into(),
                "session-px-user-error"
                | "session-px-required"
                | "session-px-mismatch"
                | "session-px-password-error" => Field::ProxyUser.into(),
                "session-px-system" | "session-px-windows-error" | "session-px-jump-error" => {
                    Group::ProxyMode.into()
                }
                _ => Group::ProxyCred.into(),
            };
            (stop, key)
        })
    }
    pub(super) fn locate_error(&mut self, stop: Stop, key: &'static str) {
        self.pending_focus = Some(stop);
        self.validation_key = Some(key);
        if matches!(self.kind, Kind::Rdp | Kind::Vnc) && stop == Group::Via.into() {
            self.advanced_open = true;
        }
        if self.kind != Kind::Ssh {
            return;
        }
        self.advanced_open = true;
        self.page = Some(match stop {
            Stop::Field(Field::Keepalive | Field::RemoteCmd) | Stop::Button(Button::Engine) => {
                Page::Advanced
            }
            Stop::Check(Check::Agent) => {
                self.more_open = true;
                Page::Advanced
            }
            _ => Page::Network,
        });
    }
    fn activate_setting(&mut self, b: Button, cx: &mut Context<Self>) {
        self.error = None;
        self.validation_key = None;
        self.confirm = None;
        self.copied = None;
        match b {
            Button::Advanced => {
                self.advanced_open = !self.advanced_open;
                self.desktop_client_cursor = None;
            }
            Button::More => self.more_open = !self.more_open,
            Button::Help => self.help_open = !self.help_open,
            Button::Engine => self.engine_open = !self.engine_open,
            Button::SavedHop => {
                self.jump_open = !self.jump_open;
                self.jump_scroll.set_offset(Default::default());
                self.jump_cursor = 0
            }
            Button::RemoveHop(i) if i < self.hops.len() => {
                self.hops.remove(i);
                self.pending_focus = Some(Field::Jump.into());
            }
            Button::AddHop => {
                match Jump::manual(&self.text(&self.jump, cx)) {
                    Ok(hops) => {
                        self.hops.extend(hops);
                        self.jump.update(cx, |v, cx| v.set_text("", cx));
                    }
                    Err(key) => {
                        self.error = Some(tr(cx, key));
                        self.validation_key = Some(key)
                    }
                }
                self.pending_focus = Some(Field::Jump.into());
            }
            _ => {}
        }
        cx.notify();
    }
    pub(super) fn select_hop(&mut self, i: usize, cx: &mut Context<Self>) {
        if let Some(e) = self.jump_sessions.get(i) {
            match connect::jump_address(e) {
                Ok(address) => {
                    self.hops.push(Jump {
                        address,
                        reference: Some(e.id.clone()),
                    });
                    self.error = None;
                    self.confirm = None;
                }
                Err(_) => {
                    self.error = Some(tr(cx, "session-hop-invalid"));
                    self.validation_key = Some("session-hop-invalid")
                }
            }
        }
        self.jump_open = false;
        self.pending_focus = Some(Button::SavedHop.into());
        cx.notify();
    }
    fn set_engine(&mut self, engine: Engine, cx: &mut Context<Self>) {
        self.engine = engine;
        self.engine_open = false;
        self.error = None;
        self.confirm = None;
        self.copied = None;
        cx.notify();
    }
    pub(super) fn settings_key(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let k = &ev.keystroke;
        if k.modifiers.modified() {
            return false;
        }
        let key = k.key.as_str();
        if self.kind == Kind::Vnc && matches!(key, "enter" | "space") {
            let focus = |stop| {
                self.stop_handle(stop, cx)
                    .is_some_and(|handle| handle.is_focused(window))
            };
            if focus(Button::Advanced.into()) {
                if !ev.is_held {
                    self.activate_setting(Button::Advanced, cx);
                }
            } else if self.advanced_open
                && self.vnc_security_shown()
                && focus(Check::RequireTls.into())
            {
                if !ev.is_held {
                    self.toggle_require_tls(cx);
                    cx.notify();
                }
            } else if self.advanced_open
                && self.tls_forget_shown(cx)
                && focus(Button::TlsForget.into())
            {
                if !ev.is_held {
                    self.forget_tls(cx);
                }
            } else {
                return false;
            }
            return true;
        }
        if self.kind == Kind::Rdp {
            if !matches!(key, "enter" | "space") {
                return false;
            }
            let focus = |stop| {
                self.stop_handle(stop, cx)
                    .is_some_and(|h| h.is_focused(window))
            };
            if focus(Button::Advanced.into()) {
                self.activate_setting(Button::Advanced, cx);
            } else if self.advanced_open && focus(Check::Fullscreen.into()) {
                self.fullscreen = !self.fullscreen;
            } else if self.advanced_open && focus(Check::Tofu.into()) {
                self.cert_tofu = !self.cert_tofu;
            } else if self.advanced_open && focus(Check::RequireNla.into()) {
                self.toggle_require_nla();
            } else if cfg!(target_os = "macos")
                && self.advanced_open
                && self.rdp_builtin()
                && focus(Check::RdpLegacy.into())
            {
                self.toggle_rdp_legacy();
            } else if self.advanced_open && focus(Check::LegacyGraphics.into()) {
                self.legacy_graphics = !self.legacy_graphics;
            } else {
                return false;
            }
            self.confirm = None;
            cx.notify();
            return true;
        }
        if self.kind != Kind::Ssh {
            return false;
        }
        if key == "escape" && (self.engine_open || self.jump_open || self.help_open) {
            if self.engine_open || self.jump_open {
                self.engine_open = false;
                self.jump_open = false
            } else {
                self.help_open = false
            }
            cx.notify();
            return true;
        }
        let focused = self.rendered.borrow().iter().copied().find(|s| {
            self.stop_handle(*s, cx)
                .is_some_and(|h| h.is_focused(window))
        });
        let activate = matches!(key, "enter" | "space");
        match focused {
            Some(Stop::Check(check)) if activate => {
                match check {
                    Check::Agent => self.agent = !self.agent,
                    Check::Compress => self.compression = !self.compression,
                    Check::X11 => self.x11 = !self.x11,
                    Check::X11Trusted => self.x11_trusted = !self.x11_trusted,
                    _ => return false,
                }
                self.error = None;
                self.confirm = None;
                cx.notify();
            }
            Some(Stop::Button(Button::SavedHop)) if self.jump_open => {
                if activate {
                    self.select_hop(self.jump_cursor, cx)
                } else if let Some(i) =
                    arrow_target(key, Some(self.jump_cursor), self.jump_sessions.len())
                {
                    self.jump_cursor = i;
                    self.jump_scroll
                        .set_offset(gpui::point(px(0.), px(-(i.saturating_sub(4) as f32) * 24.)));
                    cx.notify()
                } else {
                    return false;
                }
            }
            Some(Stop::Button(Button::Engine)) if matches!(key, "up" | "down" | "home" | "end") => {
                self.set_engine(
                    if matches!(key, "up" | "home") {
                        Engine::Builtin
                    } else {
                        Engine::System
                    },
                    cx,
                )
            }
            Some(Stop::Field(Field::Jump)) if key == "enter" => {
                self.activate_setting(Button::AddHop, cx)
            }
            Some(Stop::Button(Button::TogglePreview)) if activate => self.toggle_preview(cx),
            Some(Stop::Button(Button::CopyCmd)) if activate => self.copy_preview(cx),
            Some(Stop::Button(
                b @ (Button::Advanced
                | Button::Engine
                | Button::SavedHop
                | Button::More
                | Button::Help
                | Button::AddHop
                | Button::RemoveHop(_)),
            )) if activate => self.activate_setting(b, cx),
            _ => return false,
        }
        true
    }
    pub(super) fn disclosure(
        &self,
        b: Button,
        id: &'static str,
        key: &'static str,
        open: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        self.stop(b.into(), div().id(id), cx)
            .flex()
            .items_center()
            .gap_1()
            .h(px(28.))
            .cursor_pointer()
            .text_color(c(color::TEXT))
            .text_size(px(size::UI_TEXT))
            .child(icon(
                if open {
                    "chevron-down"
                } else {
                    "chevron-right"
                },
                12.,
                color::TEXT_SECONDARY,
            ))
            .child(tr(cx, key))
            .on_click(cx.listener(move |this, _, _, cx| this.activate_setting(b, cx)))
    }
    pub(super) fn advanced(&self, cx: &mut Context<Self>) -> gpui::Div {
        let selected_engine = tr(
            cx,
            if self.engine == Engine::Builtin {
                "session-builtin"
            } else {
                "session-system"
            },
        );
        let trigger = self
            .stop(Button::Engine.into(), div().id("ssh-engine"), cx)
            .role(gpui::Role::Button)
            .flex()
            .items_center()
            .justify_between()
            .w_full()
            .h(px(36.))
            .px_2()
            .rounded(px(size::R_MD))
            .border_1()
            .border_color(c(color::CONTROL_BORDER))
            .bg(c(crate::text_input::field_fill(theme::theme())))
            .hover(|d| d.bg(c(color::HOVER)))
            .cursor_pointer()
            .text_size(px(size::UI_TEXT))
            .text_color(c(color::TEXT))
            .child(selected_engine)
            .child(icon("chevron-down", 12., color::TEXT_SECONDARY))
            .on_click(cx.listener(|this, _, _, cx| this.activate_setting(Button::Engine, cx)))
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                if !ev.keystroke.modifiers.modified()
                    && matches!(ev.keystroke.key.as_str(), "enter" | "space")
                {
                    this.activate_setting(Button::Engine, cx);
                    window.focus(&this.stop_handle(Button::Engine.into(), cx).unwrap(), cx);
                    cx.stop_propagation();
                }
            }));
        let mut engine = div().relative().child(trigger);
        if self.engine_open {
            let mut options = div()
                .id("ssh-engine-options")
                .role(gpui::Role::Menu)
                .flex()
                .flex_col()
                .gap(px(4.));
            for (v, key) in [
                (Engine::Builtin, "session-builtin"),
                (Engine::System, "session-system"),
            ] {
                options = options.child(
                    div()
                        .id(key)
                        .role(gpui::Role::MenuItem)
                        .h(px(30.))
                        .flex()
                        .items_center()
                        .px_2()
                        .rounded(px(size::R_SM))
                        .cursor_pointer()
                        .when(self.engine == v, |d| d.bg(c(color::SELECTED)))
                        .hover(|d| d.bg(c(color::HOVER)))
                        .text_size(px(size::UI_TEXT))
                        .text_color(c(color::TEXT))
                        .child(tr(cx, key))
                        .on_click(cx.listener(move |this, _, _, cx| this.set_engine(v, cx))),
                );
            }
            let popup = div()
                .id("ssh-engine-popup")
                .absolute()
                .top(px(40.))
                .left(px(0.))
                .right(px(0.))
                .occlude()
                .rounded(px(size::R_MD))
                .bg(c(color::RAISED))
                .border_1()
                .border_color(c(color::BORDER))
                .shadow(theme::elevation(2))
                .p_2()
                .on_mouse_down_out(cx.listener(|this, event: &gpui::MouseDownEvent, _, cx| {
                    if !this
                        .stop_bounds
                        .borrow()
                        .get(&Button::Engine.into())
                        .is_some_and(|bounds| bounds.contains(&event.position))
                    {
                        this.engine_open = false;
                        cx.notify();
                    }
                }))
                .child(options);
            engine = engine.child(gpui::deferred(popup).priority(10));
        }
        let mut form = div()
            .flex()
            .flex_col()
            .pt_3()
            .gap_1()
            .child(Self::row("SSH engine", engine, None, cx))
            .child(div().pl(px(162.)).child(self.disclosure(
                Button::Help,
                "settings-help",
                "session-ssh-help",
                self.help_open,
                cx,
            )));
        if self.help_open {
            form = form
                .child(note(engine_hint_text(cx, self.engine), false))
                .child(note(tr(cx, "session-command-help"), false))
                .child(note(tr(cx, "session-hint-keepalive"), false))
                .child(note(i18n_text(cx, "session-x11-hint", X11_HINT), false));
        }
        if self.uses_named_key() {
            form = form.child(note(tr(cx, "session-key-binding-hint"), true))
        }
        form = form.child(Self::row(
            "Remote command",
            self.drop_field(Field::RemoteCmd, cx),
            None,
            cx,
        ));
        if self.engine == Engine::Builtin && !self.text(&self.remote_cmd, cx).trim().is_empty() {
            form = form.child(note(tr(cx, "session-command-system"), true))
        }
        let items = [
            (Keepalive::Off, "session-keep-off"),
            (Keepalive::Thirty, "session-keep-30"),
            (Keepalive::Sixty, "session-keep-60"),
            (Keepalive::Custom, "session-keep-custom"),
        ]
        .into_iter()
        .map(|(v, key)| {
            let on = self.keep_mode == v;
            (
                Self::chip(key.into(), tr(cx, key), on, cx),
                on,
                pick(move |this, _, _| {
                    this.keep_mode = v;
                    this.error = None;
                    this.confirm = None;
                }),
            )
        })
        .collect();
        let mut keep = div().flex().flex_col().gap_1().child(self.choices(
            Group::Keep,
            div().flex().flex_wrap().gap_1(),
            items,
            cx,
        ));
        if self.keep_mode == Keepalive::Custom {
            keep = keep.child(div().w(px(162.)).child(self.input(Field::Keepalive)))
        }
        form = form
            .child(Self::row("Keepalive (s)", keep, None, cx))
            .child(div().pl(px(162.)).child(self.checkbox(
                Check::Compress,
                self.compression,
                "Compression",
                None,
                |s| s.compression = !s.compression,
                cx,
            )));
        if self.compression && self.engine == Engine::Builtin {
            form = form.child(note(tr(cx, "session-compression-system"), false));
        }
        form = form.child(self.disclosure(
            Button::More,
            "more-settings",
            "session-ssh-more",
            self.more_open,
            cx,
        ));
        if self.more_open {
            form = form
                .child(div().pl(px(162.)).child(self.checkbox(
                    Check::X11,
                    self.x11,
                    "X11 forwarding",
                    None,
                    |s| s.x11 = !s.x11,
                    cx,
                )))
                .child(div().pl(px(162.)).child(self.checkbox(
                    Check::Agent,
                    self.agent,
                    "Agent forwarding",
                    None,
                    |s| s.agent = !s.agent,
                    cx,
                )));
            if self.agent {
                form = form.child(note(tr(cx, "session-hint-agent"), true));
                if self.engine == Engine::Builtin {
                    form = form.child(note(tr(cx, "session-agent-system"), true))
                }
            }
            if self.x11 {
                form = form.child(div().pl(px(162.)).child(self.checkbox(
                    Check::X11Trusted,
                    self.x11_trusted,
                    "Trusted X11",
                    None,
                    |s| s.x11_trusted = !s.x11_trusted,
                    cx,
                )));
                if self.x11_trusted {
                    form = form.child(note(tr(cx, "session-hint-trusted-x11"), true))
                }
            }
        }
        form
    }
    pub(super) fn network(&self, cx: &mut Context<Self>) -> gpui::Div {
        let mut list = div().flex().flex_col().gap_1();
        for (i, hop) in self.hops.iter().enumerate() {
            let name = hop
                .reference
                .as_ref()
                .map(|id| {
                    self.jump_sessions
                        .iter()
                        .find(|e| e.id == *id)
                        .map(|e| {
                            format!(
                                "{} · {}",
                                e.name,
                                connect::jump_address(e).unwrap_or_default()
                            )
                        })
                        .unwrap_or_else(|| tr(cx, "session-hop-missing"))
                })
                .unwrap_or_else(|| hop.address.clone());
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(div().flex_1().min_w_0().truncate().child(format!(
                        "{}. {}",
                        i + 1,
                        name
                    )))
                    .child(
                        self.stop(
                            Button::RemoveHop(i).into(),
                            Self::chip(
                                format!("remove-hop-{i}").into(),
                                tr(cx, "session-hop-remove"),
                                false,
                                cx,
                            ),
                            cx,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.activate_setting(Button::RemoveHop(i), cx)
                        })),
                    ),
            );
        }
        list = list.child(self.input(Field::Jump)).child(
            div()
                .flex()
                .flex_wrap()
                .gap_2()
                .child(
                    self.stop(
                        Button::AddHop.into(),
                        Self::chip("add-hop".into(), tr(cx, "session-hop-add"), false, cx),
                        cx,
                    )
                    .on_click(
                        cx.listener(|this, _, _, cx| this.activate_setting(Button::AddHop, cx)),
                    ),
                )
                .child(self.disclosure(
                    Button::SavedHop,
                    "saved-hops",
                    "session-hop-saved",
                    self.jump_open,
                    cx,
                )),
        );
        if self.jump_open {
            if self.jump_sessions.is_empty() {
                list = list.child(tr(cx, "session-hop-empty"))
            }
            let mut options = div()
                .id("ssh-hop-options")
                .flex()
                .flex_col()
                .max_h(px(120.))
                .overflow_y_scroll()
                .track_scroll(&self.jump_scroll);
            for (i, e) in self.jump_sessions.iter().enumerate() {
                options = options.child(
                    Self::chip(
                        format!("saved-hop-{i}").into(),
                        e.name.clone(),
                        i == self.jump_cursor,
                        cx,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.select_hop(i, cx))),
                );
            }
            list = list.child(options);
        }
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(Self::row(
                "Connect timeout (s)",
                div().w(px(162.)).child(self.input(Field::Timeout)),
                None,
                cx,
            ))
            .child(Self::row("Jump hosts", list, None, cx))
            .child(note(tr(cx, "session-hop-hint"), false))
    }
}
