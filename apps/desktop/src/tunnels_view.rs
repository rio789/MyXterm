//! Tunnels tool tab (MobaXterm's MobaSSHTunnel, TUN-001): saved local / remote / dynamic (SOCKS) forwards, each
//! carried by a saved SSH session or an explicit `user@host`, with start/stop, live state, reconnect status, the
//! LAN-exposure warning, conflict warnings and "Open in browser" for web targets.
//!
//! The runner lives as long as the app (the workspace keeps this entity when the tab is closed), so closing the tab
//! never drops a running tunnel. Authentication is key/agent only (BatchMode); see ADR-0005.

use crate::assets::icon;
use crate::i18n::{revision, text};
use crate::text_input::TextInput;
use crate::theme::{self, c, color, size};
use crate::workspace::toasts::ToastLevel;
use crate::workspace::{Workspace, keycap, plate};
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, KeyDownEvent, Window,
    div, prelude::*, px,
};
use jettyterm_sessions::{Entry, Kind as SessionKind};
use jettyterm_tunnels::{
    Error as StoreError, Event, Field, Kind, RunOptions, SshVia, StartError, State, Tunnel,
    TunnelStore, Tunnels, ValidationError, Via, conflicts,
};
use std::collections::HashMap;

struct Form {
    locale_revision: u64,
    editing: Option<String>,
    name: Entity<TextInput>,
    port: Entity<TextInput>,
    target_host: Entity<TextInput>,
    target_port: Entity<TextInput>,
    destination: Entity<TextInput>,
    /// Search over saved SSH sessions for the carrier (UI review R2: no chip wall, no preselection).
    carrier_query: Entity<TextInput>,
    /// The user chose an explicit user@host instead of a saved session.
    other: bool,
    carrier_open: bool,
    kind: Kind,
    /// Chosen saved session id (None = explicit destination).
    session: Option<String>,
    autostart: bool,
    error: Option<FormError>,
}

impl Form {
    fn refresh_placeholders(&self, cx: &mut Context<TunnelsView>) {
        for (field, placeholder) in [
            (
                &self.name,
                text(cx, "tunnels-placeholder-name", "e.g. Grafana via bastion"),
            ),
            (
                &self.target_host,
                text(
                    cx,
                    "tunnels-placeholder-target-host",
                    "host as seen from the SSH server, e.g. 127.0.0.1",
                ),
            ),
            (
                &self.carrier_query,
                text(
                    cx,
                    "tunnels-placeholder-carrier-query",
                    "Find a saved SSH session, or type user@host",
                ),
            ),
        ] {
            field.update(cx, |input, cx| {
                if input.set_placeholder(&placeholder) {
                    cx.notify();
                }
            });
        }
    }
}

enum LoadError {
    NoHome,
    Read(StoreError),
}

enum FormError {
    InvalidListenPort(String),
    InvalidTargetPort(String),
    ListenPortRequired,
    CarrierRequired,
    Invalid(ValidationError),
    Save(StoreError),
}

impl FormError {
    fn message(&self, cx: &App) -> String {
        match self {
            Self::InvalidListenPort(value) => text(
                cx,
                "tunnels-error-invalid-listen-port",
                "Listen port: `%value%` is not a port number",
            )
            .replace("%value%", value),
            Self::InvalidTargetPort(value) => text(
                cx,
                "tunnels-error-invalid-target-port",
                "Target port: `%value%` is not a port number",
            )
            .replace("%value%", value),
            Self::ListenPortRequired => text(
                cx,
                "tunnels-error-listen-port-required",
                "Listen port is required",
            ),
            Self::CarrierRequired => text(
                cx,
                "tunnels-error-carrier-required",
                "Choose the SSH server that carries the tunnel.",
            ),
            Self::Invalid(error) => validation_message(error, cx),
            Self::Save(error) => text(
                cx,
                "tunnels-error-save",
                "Couldn't save the tunnel: %reason%",
            )
            .replace("%reason%", &error.to_string()),
        }
    }
}

enum Notice {
    InvalidCarrier(ValidationError),
    Start(StartError),
    Delete(StoreError),
}

impl Notice {
    fn message(&self, cx: &App) -> String {
        match self {
            Self::InvalidCarrier(error) => validation_message(error, cx),
            Self::Start(error) => match error {
                StartError::Invalid(error) => validation_message(error, cx),
                StartError::AlreadyRunning => text(
                    cx,
                    "tunnels-error-already-running",
                    "This tunnel is already running",
                ),
                StartError::PortInUse { host, port } => text(
                    cx,
                    "tunnels-error-port-in-use",
                    "Port %port% on %host% is already in use",
                )
                .replace("%port%", &port.to_string())
                .replace("%host%", host),
                StartError::CantListen { address, reason } => interpolate_pair(
                    &text(
                        cx,
                        "tunnels-error-cant-listen",
                        "Can't listen on %address%: %reason%",
                    ),
                    ("%address%", address),
                    ("%reason%", reason),
                ),
            },
            Self::Delete(error) => text(cx, "tunnels-error-delete", "Couldn't delete: %reason%")
                .replace("%reason%", &error.to_string()),
        }
    }
}

fn validation_message(error: &ValidationError, cx: &App) -> String {
    // ValidationError has a typed field but its individual reasons are backend strings.
    let reason = error.message.as_str();
    let quoted_value = |prefix| {
        reason
            .strip_prefix(prefix)
            .and_then(|value| value.strip_suffix('`'))
    };
    match (error.field, reason) {
        (Field::Name, "name is required") => {
            text(cx, "tunnels-error-name-required", "Name is required")
        }
        (Field::Group, "group name is empty") => {
            text(cx, "tunnels-error-group-empty", "Group name is empty")
        }
        (Field::BindPort | Field::TargetPort, "port must be 1–65535") => {
            text(cx, "tunnels-error-port-range", "Port must be 1–65535")
        }
        (Field::Target, "target host is required") => text(
            cx,
            "tunnels-error-target-host-required",
            "Target host is required",
        ),
        (Field::Target, _) if let Some(host) = quoted_value("invalid target host `") => text(
            cx,
            "tunnels-error-invalid-target-host",
            "Invalid target host `%host%`",
        )
        .replace("%host%", host),
        (Field::TargetPort, "target port is required") => text(
            cx,
            "tunnels-error-target-port-required",
            "Target port is required",
        ),
        (Field::Via, "SSH port must be 1–65535") => text(
            cx,
            "tunnels-error-ssh-port-range",
            "SSH port must be 1–65535",
        ),
        (Field::Via, "choose a saved session or an SSH destination") => text(
            cx,
            "tunnels-error-choose-carrier",
            "Choose a saved session or an SSH destination",
        ),
        (Field::Via, "the saved session for this tunnel no longer exists") => text(
            cx,
            "tunnels-error-missing-carrier",
            "The saved session for this tunnel no longer exists",
        ),
        (Field::Via, _) if let Some(host) = quoted_value("invalid host `") => text(
            cx,
            "tunnels-error-invalid-ssh-host",
            "Invalid SSH host `%host%`",
        )
        .replace("%host%", host),
        (Field::Via, _) if let Some(user) = quoted_value("invalid user name `") => text(
            cx,
            "tunnels-error-invalid-ssh-user",
            "Invalid SSH user name `%user%`",
        )
        .replace("%user%", user),
        (Field::Via, _) if let Some(port) = quoted_value("invalid port `") => text(
            cx,
            "tunnels-error-invalid-ssh-port",
            "Invalid SSH port `%port%`",
        )
        .replace("%port%", port),
        (Field::Via, _) => text(
            cx,
            "tunnels-error-invalid-carrier",
            "Invalid SSH carrier: %reason%",
        )
        .replace("%reason%", &error.message),
        _ => text(
            cx,
            "tunnels-error-invalid-settings",
            "Invalid tunnel settings: %reason%",
        )
        .replace("%reason%", &error.message),
    }
}

// Replace the markers in the template only. Names, destinations and diagnostics may contain marker text.
fn interpolate_pair(template: &str, first: (&str, &str), second: (&str, &str)) -> String {
    template
        .split_inclusive(first.0)
        .map(|segment| match segment.strip_suffix(first.0) {
            Some(prefix) => prefix.replace(second.0, second.1) + first.1,
            None => segment.replace(second.0, second.1),
        })
        .collect()
}

pub struct TunnelsView {
    /// The page's scroll position and scrollbar (BUG-110).
    pub(crate) scroll: crate::page_scroll::PageScroll,
    store: Result<TunnelStore, LoadError>,
    runner: Tunnels,
    states: HashMap<String, State>,
    last_log: HashMap<String, String>,
    sessions: Vec<Entry>,
    form: Option<Form>,
    confirm_delete: Option<String>,
    notice: Option<Notice>,
    focus: FocusHandle,
    _events: gpui::Task<()>,
    _query_sub: Option<gpui::Subscription>,
}

/// Reports tunnel confirmations to the workspace notification stack.
pub(crate) enum TunnelsEvent {
    Notification(ToastLevel, String),
}

impl EventEmitter<TunnelsEvent> for TunnelsView {}

impl Focusable for TunnelsView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

fn open_store() -> Result<TunnelStore, LoadError> {
    let path = if std::env::var_os("MYXTERM_DEMO").is_some() {
        // Demo sessions recreate their database when a workspace opens.
        Some(
            std::env::temp_dir()
                .join(format!("jettyterm-demo-{}", std::process::id()))
                .join("tunnels")
                .join(jettyterm_paths::profile_db::FILE_NAME),
        )
    } else {
        TunnelStore::default_path()
    };
    let path = path.ok_or(LoadError::NoHome)?;
    TunnelStore::load(path).map_err(LoadError::Read)
}

fn state_chip(state: &State, cx: &App) -> gpui::Div {
    let col = match state {
        State::Up => color::OK,
        State::Starting { .. } => color::ACCENT,
        State::Failed { .. } => color::ERROR,
        State::Stopped => color::TEXT_TERTIARY,
    };
    let label = match state {
        State::Stopped => text(cx, "tunnels-state-stopped", "Stopped"),
        State::Starting { attempt: 1 } => text(cx, "tunnels-state-starting", "Starting…"),
        State::Starting { attempt } => text(
            cx,
            "tunnels-state-reconnecting",
            "Reconnecting… (try %attempt%)",
        )
        .replace("%attempt%", &attempt.to_string()),
        State::Up => text(cx, "tunnels-state-up", "Up"),
        State::Failed {
            retry_in: Some(delay),
            ..
        } => text(cx, "tunnels-state-retrying", "Retrying in %seconds% s")
            .replace("%seconds%", &delay.as_secs().max(1).to_string()),
        State::Failed { .. } => text(cx, "tunnels-state-failed", "Failed"),
    };
    plate(label.to_uppercase(), col, matches!(state, State::Up))
}

impl TunnelsView {
    pub fn new(sessions: Vec<Entry>, cx: &mut Context<Self>) -> TunnelsView {
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<Event>();
        let opts = RunOptions::default();
        // Close ssh masters left behind by a crash before anything starts (ADR-0005).
        let _ = jettyterm_tunnels::reap_orphans(&opts);
        let runner = Tunnels::new(opts, move |e| {
            let _ = tx.unbounded_send(e);
        });
        let events = cx.spawn(async move |this, cx| {
            use futures::StreamExt;
            while let Some(first) = rx.next().await {
                let mut batch = vec![first];
                while let Ok(e) = rx.try_recv() {
                    batch.push(e);
                }
                let ok = this.update(cx, |v, cx| {
                    for e in batch {
                        match e {
                            Event::State { id, state } => {
                                v.states.insert(id, state);
                            }
                            Event::Log { id, line } => {
                                v.last_log.insert(id, line);
                            }
                        }
                    }
                    cx.notify();
                });
                if ok.is_err() {
                    break;
                }
            }
        });
        let mut view = TunnelsView {
            scroll: crate::page_scroll::PageScroll::new(),
            store: open_store(),
            runner,
            states: HashMap::new(),
            last_log: HashMap::new(),
            sessions,
            form: None,
            confirm_delete: None,
            notice: None,
            focus: cx.focus_handle(),
            _events: events,
            _query_sub: None,
        };
        view.autostart();
        view
    }

    /// Tunnels running now (each one stops when the app quits): the quit and restart guards count them (BUG-064).
    pub fn running_count(&self) -> usize {
        self.runner.running_ids().len()
    }

    pub fn set_sessions(&mut self, sessions: Vec<Entry>, cx: &mut Context<Self>) {
        self.sessions = sessions;
        cx.notify();
    }

    /// Starts tunnels marked autostart, except ones carried by PROD sessions (UI_SPEC §5).
    fn autostart(&mut self) {
        let Ok(store) = self.store.as_ref() else {
            return;
        };
        let plan = store.autostart_plan(&self.sessions);
        for (id, carrier) in plan {
            if let (Ok(carrier), Some(t)) = (carrier, store.get(&id).cloned()) {
                let _ = self.runner.start(&t, &carrier.ssh);
            }
        }
    }

    fn ssh_sessions(&self) -> Vec<&Entry> {
        self.sessions
            .iter()
            .filter(|e| e.kind == SessionKind::Ssh)
            .collect()
    }

    fn toggle(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.runner.is_running(id) {
            self.runner.stop(id);
        } else if let Ok(store) = self.store.as_ref()
            && let Some(t) = store.get(id).cloned()
        {
            self.notice = match t.via.resolve(&self.sessions) {
                Ok(carrier) => self.runner.start(&t, &carrier.ssh).err().map(Notice::Start),
                Err(e) => Some(Notice::InvalidCarrier(e)),
            };
        }
        cx.notify();
    }

    fn field(placeholder: &str, value: &str, cx: &mut Context<Self>) -> Entity<TextInput> {
        cx.new(|cx| TextInput::new(placeholder, value, cx).mono().max_len(256))
    }

    pub(crate) fn open_form(
        &mut self,
        editing: Option<Tunnel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let t = editing.clone().unwrap_or_default();
        let (destination, session) = match &t.via {
            Via::Ssh(v) => (v.destination.clone(), None),
            Via::Session(id) => (String::new(), Some(id.clone())),
        };
        let num = |p: Option<u16>| p.map(|p| p.to_string()).unwrap_or_default();
        let form = Form {
            locale_revision: revision(cx),
            editing: editing.map(|t| t.id),
            name: cx.new(|cx| TextInput::new("", &t.name, cx).max_len(64)),
            port: Self::field("8080", &num((t.bind_port != 0).then_some(t.bind_port)), cx),
            target_host: Self::field("", t.target_host.as_deref().unwrap_or(""), cx),
            target_port: Self::field("80", &num(t.target_port), cx),
            other: !destination.is_empty(),
            carrier_open: false,
            destination: Self::field("user@ssh-server[:port]", &destination, cx),
            carrier_query: Self::field("", "", cx),
            kind: t.kind,
            // Never preselect a carrier: tunnelling through the wrong (e.g. PROD) host must be a deliberate choice.
            session,
            autostart: t.autostart,
            error: None,
        };
        form.refresh_placeholders(cx);
        let q = form.carrier_query.clone();
        self._query_sub = Some(
            cx.subscribe(&q, |_, _, _: &crate::text_input::InputEvent, cx| {
                cx.notify()
            }),
        );
        window.focus(&form.name.focus_handle(cx), cx);
        self.form = Some(form);
        self.notice = None;
        cx.notify();
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(f) = self.form.as_mut() else { return };
        let Ok(store) = self.store.as_mut() else {
            return;
        };
        let text = |e: &Entity<TextInput>| e.read(cx).text().trim().to_string();
        let port =
            |s: String, invalid: fn(String) -> FormError| -> Result<Option<u16>, FormError> {
                if s.is_empty() {
                    return Ok(None);
                }
                s.parse().map(Some).map_err(|_| invalid(s))
            };
        let built = (|| -> Result<Tunnel, FormError> {
            let bind_port = port(text(&f.port), FormError::InvalidListenPort)?
                .ok_or(FormError::ListenPortRequired)?;
            let via = match (&f.session, f.other) {
                (Some(id), _) => Via::Session(id.clone()),
                (None, true) => Via::Ssh(SshVia {
                    destination: text(&f.destination),
                    ..SshVia::default()
                }),
                // Typed `user@host` (or a host) in the search without picking a row: use it directly instead of
                // failing with "choose the server" (found in the lab test: it looked like a dead end).
                (None, false) if !text(&f.carrier_query).is_empty() => Via::Ssh(SshVia {
                    destination: text(&f.carrier_query),
                    ..SshVia::default()
                }),
                (None, false) => return Err(FormError::CarrierRequired),
            };
            let mut t = Tunnel::new(&text(&f.name), f.kind, bind_port, via);
            if let Some(id) = &f.editing
                && let Some(old) = store.get(id)
            {
                t.id = id.clone();
                t.bind_host = old.bind_host.clone();
                t.allow_lan = old.allow_lan;
                t.group = old.group.clone();
            }
            if f.kind != Kind::Dynamic {
                let h = text(&f.target_host);
                t.target_host = (!h.is_empty()).then_some(h);
                t.target_port = port(text(&f.target_port), FormError::InvalidTargetPort)?;
            }
            t.autostart = f.autostart;
            t.validate().map_err(FormError::Invalid)?;
            Ok(t)
        })();
        let result = built.and_then(|t| {
            let name = t.name.clone();
            let added = t.id.is_empty();
            if added {
                store.add(t).map(|_| (name, added))
            } else {
                store.update(t).map(|_| (name, added))
            }
            .map_err(FormError::Save)
        });
        match result {
            Ok((name, added)) => {
                self.form = None;
                let message = if added {
                    crate::i18n::text(cx, "tunnels-notice-saved", "Saved “%name%”.")
                } else {
                    crate::i18n::text(cx, "tunnels-notice-updated", "Updated “%name%”.")
                }
                .replace("%name%", &name);
                cx.emit(TunnelsEvent::Notification(ToastLevel::Success, message));
                window.focus(&self.focus, cx);
            }
            Err(e) => f.error = Some(e),
        }
        cx.notify();
    }

    fn delete(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.confirm_delete.as_deref() != Some(id) {
            self.confirm_delete = Some(id.to_string());
            cx.notify();
            return;
        }
        self.confirm_delete = None;
        self.runner.stop(id);
        if let Ok(store) = self.store.as_mut()
            && let Err(e) = store.remove(id)
        {
            self.notice = Some(Notice::Delete(e));
        }
        cx.notify();
    }

    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.form.is_none() {
            return;
        }
        let carrier_open = self.form.as_ref().is_some_and(|f| f.carrier_open);
        match ev.keystroke.key.as_str() {
            "escape" => {
                if carrier_open {
                    if let Some(f) = self.form.as_mut() {
                        f.carrier_open = false;
                    }
                } else {
                    self.form = None;
                    window.focus(&self.focus, cx);
                }
            }
            "enter" if carrier_open => {
                if let Some(f) = self.form.as_mut() {
                    f.carrier_open = false;
                }
            }
            "enter" => self.save(window, cx),
            "tab" if ev.keystroke.modifiers.shift => window.focus_prev(cx),
            "tab" => window.focus_next(cx),
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn chip(
        id: impl Into<gpui::ElementId>,
        on: bool,
        label: impl Into<gpui::SharedString>,
    ) -> gpui::Stateful<gpui::Div> {
        crate::workspace::focusable(div().id(id))
            .h(px(26.0))
            .px_2()
            .flex()
            .items_center()
            .gap_1()
            .rounded(px(size::R_MD))
            .cursor_pointer()
            .border_1()
            .border_color(c(if on {
                color::ACCENT
            } else {
                color::SEPARATOR_STRONG
            }))
            .when(on, |d| d.bg(c(color::SELECTED)))
            .hover(|s| s.bg(c(color::HOVER)))
            .text_size(px(size::UI_SECONDARY))
            .text_color(c(color::TEXT))
            .child(label.into())
    }

    /// "Through SSH": a dropdown for choosing a saved SSH session or entering user@host.
    fn carrier_picker(&self, f: &Form, cx: &mut Context<Self>) -> gpui::Div {
        let selected = f
            .session
            .as_deref()
            .and_then(|id| self.sessions.iter().find(|e| e.id == id));
        let q = f.carrier_query.read(cx).text();
        let mut ranked: Vec<(i32, &Entry)> = self
            .ssh_sessions()
            .into_iter()
            .filter_map(|e| {
                let hay = format!("{} {} {}", e.name, e.label(), e.folder.join(" "));
                crate::palette::fuzzy_score(&q, &hay).map(|s| (s, e))
            })
            .collect();
        ranked.sort_by_key(|(s, _)| std::cmp::Reverse(*s));
        let mut list = div()
            .id("tunnel-carrier-options")
            .role(gpui::Role::Menu)
            .flex()
            .flex_col()
            .gap(px(2.0))
            .max_h(px(160.0))
            .overflow_y_scroll();
        for (row, (_, e)) in ranked.iter().take(6).enumerate() {
            let id = e.id.clone();
            list = list.child(
                crate::workspace::focusable(div().id(("via", row)))
                    .role(gpui::Role::MenuItem)
                    .h(px(28.0))
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_2()
                    .rounded(px(size::R_SM))
                    .cursor_pointer()
                    .hover(|s| s.bg(c(color::HOVER)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(f) = this.form.as_mut() {
                            f.session = Some(id.clone());
                            f.other = false;
                            f.carrier_open = false;
                            f.carrier_query
                                .update(cx, |input, cx| input.set_text("", cx));
                        }
                        cx.notify();
                    }))
                    .child(icon("server", 14.0, color::TEXT_SECONDARY))
                    .child(div().text_color(c(color::TEXT)).child(e.name.clone()))
                    // ENV_COLOUR_R1 §2.1: the list form (PROD plate, quiet marker, label), as in every list.
                    .children(crate::workspace::env_marker(e.primary_environment()))
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .justify_end()
                            .font_family(theme::MONO_FONT)
                            .text_size(px(size::UI_SECONDARY))
                            .text_color(c(color::TEXT_TERTIARY))
                            .child(e.label()),
                    ),
            );
        }
        let typed = q.trim().to_string();
        if typed.contains('@') {
            list = list.child(
                Self::chip(
                    "via-typed",
                    false,
                    text(cx, "tunnels-use-destination", "Use %destination% directly")
                        .replace("%destination%", &typed),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(f) = this.form.as_mut() {
                        f.other = true;
                        f.session = None;
                        f.carrier_open = false;
                        let t = typed.clone();
                        f.destination.update(cx, |d, cx| d.set_text(&t, cx));
                    }
                    cx.notify();
                })),
            );
        } else if ranked.is_empty() {
            list = list.child(
                div()
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(color::TEXT_TERTIARY))
                    .child(text(
                        cx,
                        "tunnels-no-matching-session",
                        "No saved SSH session matches. Type user@host to use a server directly.",
                    )),
            );
        }
        let summary = if let Some(e) = selected {
            format!("{} · {}", e.name, e.label())
        } else if f.other {
            f.destination.read(cx).text().to_string()
        } else {
            text(
                cx,
                "tunnels-select-carrier",
                "Select an SSH session or enter user@host",
            )
        };
        let open = f.carrier_open;
        let trigger = crate::workspace::focusable(div().id("tunnel-carrier-select"))
            .h(px(30.0))
            .w_full()
            .px_2()
            .flex()
            .items_center()
            .gap_2()
            .rounded(px(size::R_MD))
            .border_1()
            .border_color(c(color::CONTROL_BORDER))
            .bg(c(crate::text_input::field_fill(theme::theme())))
            .cursor_pointer()
            .hover(|s| s.bg(c(color::HOVER)))
            .child(icon("server", 14.0, color::TEXT_SECONDARY))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .text_color(c(if selected.is_some() || f.other {
                        color::TEXT
                    } else {
                        color::TEXT_TERTIARY
                    }))
                    .child(summary),
            )
            .child(icon("chevron-down", 12.0, color::TEXT_TERTIARY))
            .on_click(cx.listener(|this, _, window, cx| {
                if let Some(f) = this.form.as_mut() {
                    f.carrier_open = !f.carrier_open;
                    if f.carrier_open {
                        window.focus(&f.carrier_query.focus_handle(cx), cx);
                    }
                }
                cx.notify();
                cx.stop_propagation();
            }));
        let mut picker = div().relative().child(trigger);
        if open {
            picker = picker.child(
                gpui::deferred(
                    div()
                        .id("tunnel-carrier-popover")
                        .absolute()
                        .top(px(34.0))
                        .left(px(0.0))
                        .right(px(0.0))
                        .p_2()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .rounded(px(size::R_MD))
                        .border_1()
                        .border_color(c(color::BORDER))
                        .bg(c(color::RAISED))
                        .shadow(theme::elevation(2))
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(f.carrier_query.clone())
                        .child(list),
                )
                .priority(10),
            );
        }
        picker
    }

    fn form_view(&self, f: &Form, cx: &mut Context<Self>) -> gpui::AnyElement {
        let row = |label: String, control: gpui::AnyElement| {
            div()
                .flex()
                .items_center()
                .gap_3()
                .min_h(px(32.0))
                .child(
                    div()
                        .w(px(140.0))
                        .flex_none()
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(label),
                )
                .child(div().flex_1().min_w_0().child(control))
        };
        let mut kinds = div().flex().gap_2();
        for (k, id, label) in [
            // Short labels: the long ones ran past the form at 1280 px (lab test). The hint under the row explains.
            (
                Kind::Local,
                "Local → remote",
                text(cx, "tunnels-kind-local", "Local → remote"),
            ),
            (
                Kind::Remote,
                "Remote → local",
                text(cx, "tunnels-kind-remote", "Remote → local"),
            ),
            (
                Kind::Dynamic,
                "SOCKS proxy",
                text(cx, "tunnels-kind-dynamic", "SOCKS proxy"),
            ),
        ] {
            kinds = kinds.child(Self::chip(id, f.kind == k, label).on_click(cx.listener(
                move |this, _, _, cx| {
                    if let Some(f) = this.form.as_mut() {
                        f.kind = k;
                    }
                    cx.notify();
                },
            )));
        }
        let carriers = self.carrier_picker(f, cx);
        let autostart = f.autostart;
        let mut d = div()
            .id("tunnel-form-content")
            .on_key_down(cx.listener(Self::on_key))
            .p_4()
            .rounded(px(8.0))
            .bg(c(color::RAISED))
            .border_1()
            .border_color(c(color::BORDER))
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .text_size(px(14.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c(color::TEXT))
                    .child(if f.editing.is_some() {
                        text(cx, "tunnels-edit-title", "Edit tunnel")
                    } else {
                        text(cx, "tunnels-new", "New tunnel")
                    }),
            )
            .child(row(
                text(cx, "tunnels-name", "Name"),
                f.name.clone().into_any_element(),
            ))
            .child(row(
                text(cx, "tunnels-type", "Type"),
                kinds.into_any_element(),
            ))
            .child(row(
                text(cx, "tunnels-listen-port", "Listen port"),
                div().w(px(110.0)).child(f.port.clone()).into_any_element(),
            ));
        if f.kind != Kind::Dynamic {
            d = d.child(row(
                text(cx, "tunnels-target", "Target"),
                div()
                    .flex()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(f.target_host.clone()))
                    .child(div().w(px(90.0)).child(f.target_port.clone()))
                    .into_any_element(),
            ));
        }
        d = d.child(row(
            text(cx, "tunnels-through-ssh", "Through SSH"),
            carriers.into_any_element(),
        ));
        if f.other {
            d = d.child(row(
                text(cx, "tunnels-ssh-server", "SSH server"),
                f.destination.clone().into_any_element(),
            ));
        }
        d.child(row(
            String::new(),
            div()
                .id("t-autostart")
                .flex()
                .items_center()
                .gap_2()
                .text_color(c(color::TEXT))
                .cursor_pointer()
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(f) = this.form.as_mut() {
                        f.autostart = !f.autostart;
                    }
                    cx.notify();
                }))
                .child(
                    div()
                        .size(px(16.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(size::R_SM))
                        .border_1()
                        .border_color(c(if autostart {
                            color::ACCENT
                        } else {
                            color::CONTROL_BORDER
                        }))
                        .when(autostart, |d| {
                            d.bg(c(color::ACCENT))
                                .child(icon("check", 12.0, color::ON_FILL))
                        }),
                )
                .child(text(
                    cx,
                    "tunnels-autostart",
                    "Start when JettyTerm opens (never for PROD sessions)",
                ))
                .into_any_element(),
        ))
        .when_some(f.error.as_ref(), |d, e| {
            d.child(div().text_color(c(color::ERROR)).child(e.message(cx)))
        })
        .child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .items_center()
                        .gap_1()
                        .text_size(px(size::CAPTION))
                        .text_color(c(color::TEXT_TERTIARY))
                        .child(keycap("↩"))
                        .child(text(cx, "tunnels-shortcut-save", "save"))
                        .child(keycap("esc"))
                        .child(text(cx, "tunnels-shortcut-cancel", "cancel"))
                        .child(text(
                            cx,
                            "tunnels-form-hint",
                            "· listens on 127.0.0.1 only · key / agent sign-in",
                        )),
                )
                .child(
                    Workspace::button(
                        "t-cancel",
                        "close",
                        text(cx, "tunnels-cancel", "Cancel"),
                        false,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.form = None;
                        window.focus(&this.focus, cx);
                        cx.notify();
                    })),
                )
                .child(
                    Workspace::button(
                        "t-save",
                        "check",
                        text(cx, "tunnels-save", "Save tunnel"),
                        true,
                    )
                    .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
                ),
        )
        .into_any_element()
    }
}

impl Render for TunnelsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let current_revision = revision(cx);
        if let Some(form) = &mut self.form
            && form.locale_revision != current_revision
        {
            form.locale_revision = current_revision;
            form.refresh_placeholders(cx);
        }
        let mut body = div().flex_1().flex().flex_col().gap_3();
        if let Some(n) = &self.notice {
            body = body.child(
                div()
                    .px_3()
                    .py_2()
                    .rounded(px(6.0))
                    .bg(c(color::SURFACE))
                    .text_color(c(color::TEXT_SECONDARY))
                    .child(n.message(cx)),
            );
        }
        let new_tunnel = text(cx, "tunnels-new", "New tunnel");
        match &self.store {
            Err(error) => {
                let reason = match error {
                    LoadError::NoHome => text(cx, "tunnels-error-no-home", "No home directory"),
                    LoadError::Read(error) => error.to_string(),
                };
                let message = text(
                    cx,
                    "tunnels-error-load",
                    "Saved tunnels couldn't be read: %reason%. The file was left untouched.",
                )
                .replace("%reason%", &reason);
                body = body.child(div().text_color(c(color::WARN)).child(message));
            }
            Ok(store) if store.tunnels().is_empty() => {
                // Keep the empty state behind the modal so opening the form does not make the page jump.
                body = body.child(Workspace::empty_state(
                    "link",
                    text(cx, "tunnels-empty-title", "No tunnels yet"),
                    text(
                        cx,
                        "tunnels-empty-description",
                        "Forward a remote port to this computer (e.g. a database or a web console behind a bastion), or run a SOCKS proxy.",
                    ),
                    Workspace::button("t-new-empty", "plus", new_tunnel.clone(), true)
                        .on_click(cx.listener(|this, _, window, cx| this.open_form(None, window, cx))),
                ))
            }
            Ok(store) => {
                let clashes = conflicts(store.tunnels());
                for cl in &clashes {
                    body = body.child(
                        div()
                            .px_3()
                            .py_1()
                            .rounded(px(6.0))
                            .bg(c(color::SURFACE))
                            .text_color(c(color::WARN))
                            .child(
                                text(
                                    cx,
                                    "tunnels-conflict",
                                    "Conflict: both tunnels listen on %address%",
                                )
                                .replace("%address%", &cl.address),
                            ),
                    );
                }
                let mut list = div()
                    .flex()
                    .flex_col()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(c(color::SEPARATOR))
                    .overflow_hidden();
                for (i, t) in store.tunnels().iter().enumerate() {
                    let state = self.states.get(&t.id).cloned().unwrap_or(State::Stopped);
                    let active = state.is_active();
                    let carrier = match &t.via {
                        Via::Session(id) => self.sessions.iter().find(|e| &e.id == id).map_or_else(
                            || text(cx, "tunnels-missing-session", "missing session"),
                            |e| e.name.clone(),
                        ),
                        Via::Ssh(v) => v.destination.clone(),
                    };
                    let (id1, id2, id3, edit) =
                        (t.id.clone(), t.id.clone(), t.id.clone(), t.clone());
                    let url = t.browser_url().filter(|_| matches!(state, State::Up));
                    let confirming = self.confirm_delete.as_deref() == Some(t.id.as_str());
                    let detail = match &state {
                        State::Failed { reason, .. } => Some(reason.clone()),
                        _ => None,
                    };
                    list = list.child(
                        div()
                            .id(("tun", i))
                            .px_3()
                            .py_2()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .bg(c(color::SURFACE))
                            .when(i > 0, |d| d.border_t_1().border_color(c(color::SEPARATOR)))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_3()
                                    .child(state_chip(&state, cx))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .flex_col()
                                            .child(
                                                div()
                                                    .text_color(c(color::TEXT))
                                                    .child(t.name.clone()),
                                            )
                                            .child(
                                                div()
                                                    .font_family(theme::MONO_FONT)
                                                    .text_size(px(size::CAPTION))
                                                    .text_color(c(color::TEXT_TERTIARY))
                                                    .child(tunnel_summary(t, &carrier, cx)),
                                            ),
                                    )
                                    .when_some(url, |d, url| {
                                        d.child(
                                            Workspace::button(
                                                "t-open",
                                                "globe",
                                                text(cx, "tunnels-open", "Open"),
                                                false,
                                            )
                                            .id(("open", i))
                                            .h(px(28.0))
                                            .on_click(
                                                cx.listener(move |_, _, _, cx| cx.open_url(&url)),
                                            ),
                                        )
                                    })
                                    .child(
                                        Workspace::button(
                                            "t-run",
                                            if active { "close" } else { "plug" },
                                            if active {
                                                text(cx, "tunnels-stop", "Stop")
                                            } else {
                                                text(cx, "tunnels-start", "Start")
                                            },
                                            !active,
                                        )
                                        .id(("run", i))
                                        .h(px(28.0))
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                this.toggle(&id1, cx)
                                            }),
                                        ),
                                    )
                                    .child(
                                        Workspace::button(
                                            "t-edit",
                                            "gear",
                                            text(cx, "tunnels-edit", "Edit"),
                                            false,
                                        )
                                        .id(("edit", i))
                                        .h(px(28.0))
                                        .on_click(
                                            cx.listener(move |this, _, window, cx| {
                                                this.open_form(Some(edit.clone()), window, cx)
                                            }),
                                        ),
                                    )
                                    .child(
                                        Workspace::button(
                                            "t-del",
                                            "close",
                                            if confirming {
                                                text(
                                                    cx,
                                                    "tunnels-confirm-delete",
                                                    "Click to delete",
                                                )
                                            } else {
                                                text(cx, "tunnels-delete", "Delete")
                                            },
                                            false,
                                        )
                                        .id(("del", i))
                                        .h(px(28.0))
                                        .when(confirming, |d| d.text_color(c(color::ERROR)))
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                this.delete(&id2, cx)
                                            }),
                                        ),
                                    ),
                            )
                            .when_some(detail, |d, r| {
                                d.child(
                                    div()
                                        .pl_1()
                                        .text_size(px(size::CAPTION))
                                        .text_color(c(color::ERROR))
                                        .child(r),
                                )
                            })
                            .when_some(
                                self.last_log
                                    .get(&id3)
                                    .filter(|_| !matches!(state, State::Up))
                                    .cloned(),
                                |d, l| {
                                    d.child(
                                        div()
                                            .pl_1()
                                            .font_family(theme::MONO_FONT)
                                            .text_size(px(size::CAPTION))
                                            .text_color(c(color::TEXT_TERTIARY))
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis()
                                            .child(l),
                                    )
                                },
                            ),
                    );
                }
                body = body.child(list);
            }
        }
        let page = div()
            .id("tunnels")
            .track_focus(&self.focus)
            .size_full()
            .overflow_y_scroll()
            .bg(c(color::TERMINAL))
            .text_size(px(size::UI_TEXT))
            .text_color(c(color::TEXT))
            .flex()
            .justify_center()
            .items_start() // BUG-098: the page keeps its own height, so it scrolls
            .child(
                div()
                    .w_full()
                    .max_w(px(size::TOOL_PAGE))
                    .px_6()
                    .py_6()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .text_size(px(20.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(c(color::TEXT))
                                            .child(text(cx, "menus-command-a-tunnels", "Tunnels")),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(size::UI_SECONDARY))
                                            .text_color(c(color::TEXT_TERTIARY))
                                            .child(text(
                                                cx,
                                                "tunnels-description",
                                                "SSH port forwarding. Tunnels keep running when this tab is closed; they stop when JettyTerm quits.",
                                            )),
                                    ),
                            )
                            .when(
                                self.store.as_ref().is_ok_and(|st| !st.tunnels().is_empty()),
                                |d| {
                                    d.child(
                                        Workspace::button("t-new", "plus", new_tunnel, true)
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.open_form(None, window, cx)
                                            })),
                                    )
                                },
                            ),
                    )
                    .child(body),
            );
        // BUG-110: the scroll position and the scrollbar.
        let page = self.scroll.wrap(page).into_any_element();
        if let Some(form) = &self.form {
            let title = if form.editing.is_some() {
                text(cx, "tunnels-edit-title", "Edit tunnel")
            } else {
                text(cx, "tunnels-new", "New tunnel")
            };
            div()
                .size_full()
                .relative()
                .child(page)
                .child(
                    div()
                        .id("tunnel-form-scrim")
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(f) = this.form.as_mut()
                                && f.carrier_open
                            {
                                f.carrier_open = false;
                                cx.notify();
                            }
                        }))
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(crate::theme::scrim())
                        .occlude()
                        .child(
                            div()
                                .id("tunnel-form-dialog")
                                .track_focus(&self.focus)
                                .role(gpui::Role::Dialog)
                                .aria_label(title)
                                .w(px(900.0))
                                .max_w(gpui::relative(0.92))
                                .max_h(gpui::relative(0.9))
                                .overflow_y_scroll()
                                .shadow(crate::theme::elevation(3))
                                .child(self.form_view(form, cx)),
                        ),
                )
                .into_any_element()
        } else {
            page
        }
    }
}

fn tunnel_summary(tunnel: &Tunnel, carrier: &str, cx: &App) -> String {
    let summary = tunnel.summary();
    // Reuse the backend's endpoint formatting, including IPv6 brackets. Translate its direction label here.
    let (summary, template) = match summary
        .strip_prefix("remote ")
        .filter(|_| tunnel.kind == Kind::Remote)
    {
        Some(endpoints) => (
            endpoints,
            text(
                cx,
                "tunnels-summary-remote",
                "remote %endpoints% · via %carrier%",
            ),
        ),
        None => (
            summary.as_str(),
            text(cx, "tunnels-summary", "%endpoints% · via %carrier%"),
        ),
    };
    interpolate_pair(&template, ("%endpoints%", summary), ("%carrier%", carrier))
}

#[cfg(test)]
mod tests {
    use super::interpolate_pair;

    #[test]
    fn interpolating_tunnel_text_preserves_marker_text_in_values() {
        assert_eq!(
            interpolate_pair(
                "%carrier%：%endpoints% · %carrier%",
                ("%endpoints%", "[fe80::1%carrier%]:8080"),
                ("%carrier%", "SSH %endpoints%"),
            ),
            "SSH %endpoints%：[fe80::1%carrier%]:8080 · SSH %endpoints%",
        );
    }
}
