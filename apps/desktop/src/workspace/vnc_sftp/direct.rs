//! A VNC tab can own a separate SSH connection for its SFTP panel, without opening a terminal.

use super::*;
use crate::secure_input::SecureInput;
use futures::{StreamExt, channel::mpsc};
use gpui::{Bounds, Pixels, Task};
use jettyterm_ssh::{
    Answer, AuthMethods, Broker, ConnectConfig, Connection, HopConfig, Prompt, PromptKind, Secret,
};
use std::sync::{Arc, Mutex};
use std::{cell::Cell, rc::Rc};
use tokio::{sync::oneshot, task::JoinHandle};

pub(super) struct Direct {
    host: String,
    user: Entity<TextInput>,
    password: Entity<SecureInput>,
    form_error: Option<String>,
    error: Option<jettyterm_ssh::Error>,
    trust: Option<Trust>,
    attempt: Option<Attempt>,
    credential_picker: Option<CredentialPicker>,
    credential_trigger: FocusHandle,
    credential_trigger_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    pending_credential: Option<String>,
    panel: Option<Entity<FilesPanel>>,
    _connection: Option<Arc<Connection>>,
    _files_events: Option<Subscription>,
}

struct CredentialPicker {
    choices: Vec<(String, String)>,
    query: Entity<TextInput>,
    scroll: gpui::ScrollHandle,
    cursor: usize,
    _query_observer: Subscription,
}

fn matching_credentials<'a>(
    choices: &'a [(String, String)],
    query: &str,
) -> Vec<&'a (String, String)> {
    let query = query.trim();
    if query.is_empty() {
        return choices.iter().collect();
    }
    let mut matches: Vec<_> = choices
        .iter()
        .filter_map(|choice| {
            crate::palette::fuzzy_score(query, &choice.1).map(|score| (score, choice))
        })
        .collect();
    matches.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
    matches.into_iter().map(|(_, choice)| choice).collect()
}

struct Attempt {
    worker: JoinHandle<()>,
    _updates: Task<()>,
}

impl Drop for Attempt {
    fn drop(&mut self) {
        self.worker.abort();
    }
}

struct Trust {
    fingerprint: String,
    reply: oneshot::Sender<Answer>,
}

enum Update {
    Trust(Trust),
    CredentialUnavailable,
    Finished(String, Result<Connection, jettyterm_ssh::Error>),
}

enum SignIn {
    Password(String, Secret),
    Credential { id: String, interactive: bool },
}

enum LoginPassword {
    Manual(Secret),
    Credential {
        id: String,
        interactive: bool,
        prod: bool,
    },
}

fn credential_user(
    credential: jettyterm_vault::Credential,
    host: &str,
    interactive: bool,
) -> Option<String> {
    (credential.kind == jettyterm_vault::Kind::Password
        && credential.source.is_none()
        && (interactive || !credential.require_presence)
        && credential.allows_host(host))
    .then_some(credential.username)
    .flatten()
    .filter(|user| crate::connect::valid_user(user))
}

struct Login {
    password: Mutex<Option<LoginPassword>>,
    events: mpsc::UnboundedSender<Update>,
}

impl Broker for Login {
    async fn prompt(&self, prompt: Prompt) -> Answer {
        if !prompt.hop.is_target() || prompt.after_partial_success {
            return Answer::Cancel;
        }
        match prompt.kind {
            PromptKind::HostKey { fingerprint, .. } => {
                let (reply, result) = oneshot::channel();
                if self
                    .events
                    .unbounded_send(Update::Trust(Trust { fingerprint, reply }))
                    .is_err()
                {
                    return Answer::Cancel;
                }
                result.await.unwrap_or(Answer::Cancel)
            }
            PromptKind::Password if prompt.attempt == 1 && prompt.host_key_status.is_some() => {
                let password = self.password.lock().ok().and_then(|mut p| p.take());
                match password {
                    Some(LoginPassword::Manual(password)) => Answer::Secret(password),
                    Some(LoginPassword::Credential {
                        id,
                        interactive,
                        prod,
                    }) => {
                        let hop = prompt.hop;
                        let password = crate::vault_io::spawn(move || {
                            let store = crate::ssh_tab::opened_store().ok()?;
                            let to = jettyterm_vault::Destination {
                                host: &hop.host,
                                encrypted: true,
                                prod,
                                exact_scope: false,
                            };
                            let user =
                                credential_user(store.details(&id).ok()?, &hop.host, interactive)?;
                            if user != hop.user {
                                return None;
                            }
                            let release =
                                jettyterm_sshterm::broker::release_stored_to(&store, &id, &to)
                                    .ok()?;
                            let password = std::str::from_utf8(release.secret.expose()).ok()?;
                            (release.username.as_deref() == Some(hop.user.as_str())
                                && !password.is_empty())
                            .then(|| Secret::new(password))
                        })
                        .await
                        .ok()
                        .flatten();
                        if password.is_none() {
                            let _ = self.events.unbounded_send(Update::CredentialUnavailable);
                        }
                        password.map_or(Answer::Cancel, Answer::Secret)
                    }
                    None => Answer::Cancel,
                }
            }
            _ => Answer::Cancel,
        }
    }
}

impl Workspace {
    pub(in crate::workspace) fn direct_vnc_file_connection(
        &self,
        id: EntityId,
        cx: &App,
    ) -> Option<Entity<FileConn>> {
        let panel = self.vnc_sftp.get(&id)?.direct.as_ref()?.panel.as_ref()?;
        Some(panel.read(cx).connection().clone())
    }

    pub(in crate::workspace) fn refresh_vnc_direct(
        &mut self,
        id: EntityId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(dock) = self.vnc_sftp.get_mut(&id) else {
            return;
        };
        let Some(Tab::Vnc(view)) = self
            .tabs
            .iter()
            .find(|tab| matches!(tab, Tab::Vnc(v) if v.entity_id() == id))
        else {
            return;
        };
        let view = view.read(cx);
        let host = view.sftp_host();
        if dock
            .direct
            .as_ref()
            .is_some_and(|direct| Some(direct.host.as_str()) != host)
        {
            dock.direct = None;
        }
        if !dock.open || dock.binding.is_some() || dock.direct.is_some() {
            return;
        }
        let Some(host) = host else { return };
        let remembered = self
            .vnc_ids
            .get(&id)
            .and_then(|session| self.store.as_ref()?.get(session))
            .and_then(|entry| saved_credential(entry, host))
            .map(str::to_owned);
        let initial = view
            .sftp_login()
            .filter(|(user, pass)| crate::connect::valid_user(user) && !pass.is_empty())
            .map(|(user, pass)| (user.to_owned(), Secret::new(pass)));
        let user_label = text(cx, "vnc-sftp-direct-user", "SSH username");
        let password_label = text(cx, "vnc-sftp-direct-password", "SSH password");
        let direct = Direct {
            host: host.to_owned(),
            user: cx.new(|cx| {
                TextInput::new(
                    &user_label,
                    initial.as_ref().map_or("", |(user, _)| user),
                    cx,
                )
            }),
            password: cx.new(|cx| {
                let mut input = SecureInput::new("SSH password", cx);
                input.set_placeholder(password_label);
                input
            }),
            form_error: None,
            error: None,
            trust: None,
            attempt: None,
            credential_picker: None,
            credential_trigger: cx.focus_handle().tab_index(0).tab_stop(true),
            credential_trigger_bounds: Rc::default(),
            pending_credential: None,
            panel: None,
            _connection: None,
            _files_events: None,
        };
        dock.direct = Some(direct);
        let sign_in = remembered
            .map(|id| SignIn::Credential {
                id,
                interactive: false,
            })
            .or_else(|| initial.map(|(user, password)| SignIn::Password(user, password)));
        if let Some(sign_in) = sign_in {
            self.connect_vnc_direct(id, sign_in, window, cx);
        }
    }

    fn submit_vnc_direct(&mut self, id: EntityId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(direct) = self
            .vnc_sftp
            .get_mut(&id)
            .and_then(|dock| dock.direct.as_mut())
        else {
            return;
        };
        let user = direct.user.read(cx).text().trim().to_owned();
        if let Some(problem) = direct.password.read(cx).input_problem() {
            direct.form_error = Some(crate::secure_input::problem_text(problem).into());
            cx.notify();
            return;
        }
        if !crate::connect::valid_user(&user) || direct.password.read(cx).is_empty() {
            direct.form_error = Some(text(
                cx,
                "vnc-sftp-direct-required",
                "Enter an SSH username and password.",
            ));
            cx.notify();
            return;
        }
        let password = direct
            .password
            .update(cx, |field, cx| field.take_zeroizing(cx));
        self.connect_vnc_direct(
            id,
            SignIn::Password(user, Secret::new(password.as_str())),
            window,
            cx,
        );
    }

    fn connect_vnc_direct(
        &mut self,
        id: EntityId,
        sign_in: SignIn,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let prod = self
            .tabs
            .iter()
            .find_map(|tab| match tab {
                Tab::Vnc(view) if view.entity_id() == id => view.read(cx).environment(),
                _ => None,
            })
            .as_deref()
            .is_some_and(jettyterm_sessions::is_prod_env);
        let Some(direct) = self
            .vnc_sftp
            .get_mut(&id)
            .and_then(|dock| dock.direct.as_mut())
        else {
            return;
        };
        if direct.attempt.is_some() || direct.panel.is_some() {
            return;
        }
        let (Ok(runtime), Some(known_hosts)) = (
            jettyterm_sshterm::runtime(),
            jettyterm_paths::known_hosts_override().or_else(jettyterm_ssh::default_known_hosts),
        ) else {
            direct.form_error = Some(text(
                cx,
                "vnc-sftp-direct-unavailable",
                "Could not start SSH or locate its known hosts file.",
            ));
            cx.notify();
            return;
        };
        direct.form_error = None;
        direct.error = None;
        direct.credential_picker = None;
        let credential = match &sign_in {
            SignIn::Credential { id, .. } => Some(id.clone()),
            SignIn::Password(..) => None,
        };
        let host = direct.host.clone();
        let (events, mut updates) = mpsc::unbounded();
        let worker = runtime.spawn(async move {
            let (user, password) = match sign_in {
                SignIn::Password(user, password) => (user, LoginPassword::Manual(password)),
                SignIn::Credential { id, interactive } => {
                    let (credential, destination) = (id.clone(), host.clone());
                    let user = crate::vault_io::spawn(move || {
                        let store = crate::ssh_tab::opened_store().ok()?;
                        credential_user(store.details(&credential).ok()?, &destination, interactive)
                    })
                    .await
                    .ok()
                    .flatten();
                    let Some(user) = user else {
                        let _ = events.unbounded_send(Update::CredentialUnavailable);
                        return;
                    };
                    (
                        user,
                        LoginPassword::Credential {
                            id,
                            interactive,
                            prod,
                        },
                    )
                }
            };
            let hop = HopConfig::new(&host, 22, &user).with_methods(AuthMethods {
                agent: false,
                key_files: false,
                password: true,
                keyboard_interactive: false,
            });
            let config = ConnectConfig::new(hop, vec![known_hosts]);
            let login = Arc::new(Login {
                password: Mutex::new(Some(password)),
                events: events.clone(),
            });
            let result = jettyterm_ssh::connect(config, login).await;
            let _ = events.unbounded_send(Update::Finished(user, result));
        });
        let updates = cx.spawn_in(window, async move |this, cx| {
            while let Some(update) = updates.next().await {
                let Ok(keep_reading) = this.update_in(cx, |ws, window, cx| match update {
                    Update::Trust(trust) => {
                        if let Some(direct) = ws
                            .vnc_sftp
                            .get_mut(&id)
                            .and_then(|dock| dock.direct.as_mut())
                        {
                            direct.trust = Some(trust);
                        }
                        cx.notify();
                        true
                    }
                    Update::CredentialUnavailable => {
                        if let Some(direct) = ws.vnc_sftp.get_mut(&id).and_then(|dock| dock.direct.as_mut()) {
                            direct.form_error = Some(text(cx, "vnc-sftp-credential-unavailable", "Could not use this credential. Choose another or enter an SSH username and password."));
                            direct.trust = None;
                            direct.attempt = None;
                        }
                        cx.notify();
                        false
                    }
                    Update::Finished(user, result) => {
                        ws.finish_vnc_direct(
                            id,
                            user,
                            credential.clone(),
                            result,
                            runtime.handle().clone(),
                            window,
                            cx,
                        );
                        false
                    }
                }) else {
                    break;
                };
                if !keep_reading {
                    break;
                }
            }
        });
        direct.attempt = Some(Attempt {
            worker,
            _updates: updates,
        });
        cx.notify();
    }

    fn finish_vnc_direct(
        &mut self,
        id: EntityId,
        user: String,
        credential: Option<String>,
        result: Result<Connection, jettyterm_ssh::Error>,
        runtime: tokio::runtime::Handle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let environment = self.tabs.iter().find_map(|tab| match tab {
            Tab::Vnc(view) if view.entity_id() == id => view.read(cx).environment(),
            _ => None,
        });
        let Some(direct) = self
            .vnc_sftp
            .get_mut(&id)
            .and_then(|dock| dock.direct.as_mut())
        else {
            return;
        };
        direct.attempt = None;
        direct.trust = None;
        direct
            .user
            .update(cx, |field, cx| field.set_text(&user, cx));
        match result {
            Ok(connection) => {
                let connection = Arc::new(connection);
                let link = jettyterm_sshterm::EngineLink::for_connection(&connection, runtime);
                let mut target = SshTarget {
                    host: direct.host.clone(),
                    user: Some(user),
                    ..Default::default()
                };
                target.options.engine = jettyterm_sessions::Engine::Builtin;
                let conn = cx.new(|cx| FileConn::new(&target, Some(link), environment, cx));
                let baseline = self.comparison_baseline.clone();
                let panel = cx.new(|cx| {
                    let mut panel =
                        FilesPanel::new(conn, &target, None, Default::default(), None, cx);
                    panel.detach_terminal_controls();
                    panel.share_comparison_baseline(baseline, cx);
                    panel
                });
                direct.pending_credential = credential;
                direct._files_events = Some(cx.subscribe_in(
                    &panel,
                    window,
                    move |ws, panel, event, window, cx| match event {
                        FilesEvent::SftpChanged => {
                            if panel.read(cx).sftp() == crate::files_auto::Sftp::Up {
                                ws.remember_vnc_sftp_credential(id, cx);
                            }
                            cx.notify();
                        }
                        FilesEvent::OpenEditor { dir, name } => {
                            ws.open_remote_editor(panel.clone(), dir, name, window, cx)
                        }
                        FilesEvent::CompareFolders(roots) => {
                            ws.open_folder_comparison(roots.clone(), window, cx)
                        }
                        FilesEvent::CompareFiles { files } => {
                            ws.open_file_comparison(files.clone(), window, cx)
                        }
                        FilesEvent::OpenSearchHit { dir, name, line } => {
                            ws.open_remote_editor_at_line(
                                panel.clone(),
                                dir,
                                name,
                                *line,
                                window,
                                cx,
                            )
                        }
                        _ => {}
                    },
                ));
                direct.panel = Some(panel);
                direct._connection = Some(connection);
            }
            Err(error) => direct.error = Some(error),
        }
        cx.notify();
    }

    fn remember_vnc_sftp_credential(&mut self, id: EntityId, cx: &mut Context<Self>) {
        let Some(direct) = self
            .vnc_sftp
            .get_mut(&id)
            .and_then(|dock| dock.direct.as_mut())
        else {
            return;
        };
        let Some(credential) = direct.pending_credential.take() else {
            return;
        };
        let Some(session) = self.vnc_ids.get(&id) else {
            return;
        };
        let Some(store) = self.store.as_mut() else {
            return;
        };
        let Some(mut entry) = store.get(session).cloned() else {
            return;
        };
        if entry.kind != Kind::Vnc
            || !entry.host.trim().eq_ignore_ascii_case(&direct.host)
            || entry.desktop.vnc_sftp_credential.as_deref() == Some(&credential)
        {
            return;
        }
        entry.desktop.vnc_sftp_credential = Some(credential);
        match store.update(entry) {
            Ok(true) => self.credentials_changed(cx),
            Ok(false) => {}
            Err(err) => {
                self.banner = Some(format!(
                    "{} {err}",
                    text(
                        cx,
                        "vnc-sftp-credential-save-failed",
                        "SFTP connected, but the credential could not be saved."
                    )
                ));
            }
        }
    }

    pub(super) fn direct_vnc_files(
        &self,
        id: EntityId,
        direct: &Direct,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if let Some(panel) = &direct.panel {
            let lost = direct
                ._connection
                .as_ref()
                .is_some_and(|connection| connection.is_closed());
            return div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .when(lost, |d| {
                    d.child(
                        Self::button(
                            "vnc-sftp-reconnect",
                            "",
                            text(cx, "vnc-sftp-direct-reconnect", "Sign in to SSH again"),
                            false,
                        )
                        .on_click(cx.listener(move |ws, _, window, cx| {
                            if let Some(dock) = ws.vnc_sftp.get_mut(&id) {
                                dock.direct = None;
                            }
                            ws.refresh_vnc_direct(id, window, cx);
                            cx.notify();
                        })),
                    )
                })
                .child(div().flex_1().min_h_0().child(panel.clone()))
                .into_any_element();
        }
        let mut body = div()
            .p_2()
            .flex()
            .flex_col()
            .gap_2()
            .child(text(cx, "vnc-sftp-direct-title", "Direct SFTP"))
            .child(hop_chain(
                &format!(
                    "{}:22",
                    if direct.host.contains(':') {
                        format!("[{}]", direct.host)
                    } else {
                        direct.host.clone()
                    }
                ),
                None,
            ));
        if let Some(trust) = &direct.trust {
            body = body
                .child(text(
                    cx,
                    "vnc-sftp-direct-trust",
                    "Verify the SSH host key fingerprint before trusting it.",
                ))
                .child(div().whitespace_normal().child(trust.fingerprint.clone()))
                .child(
                    Self::button(
                        "vnc-sftp-trust",
                        "",
                        text(cx, "vnc-sftp-direct-accept", "Trust host key"),
                        true,
                    )
                    .on_click(cx.listener(move |ws, _, _, cx| {
                        if let Some(trust) = ws
                            .vnc_sftp
                            .get_mut(&id)
                            .and_then(|dock| dock.direct.as_mut())
                            .and_then(|direct| direct.trust.take())
                        {
                            let _ = trust.reply.send(Answer::AcceptHostKey);
                        }
                        cx.notify();
                    })),
                );
        }
        if direct.attempt.is_some() {
            return body
                .child(text(
                    cx,
                    "vnc-sftp-direct-connecting",
                    "Connecting to SFTP…",
                ))
                .child(
                    Self::button(
                        "vnc-sftp-cancel",
                        "",
                        text(cx, "vnc-sftp-direct-cancel", "Cancel"),
                        false,
                    )
                    .on_click(cx.listener(move |ws, _, _, cx| {
                        if let Some(direct) = ws
                            .vnc_sftp
                            .get_mut(&id)
                            .and_then(|dock| dock.direct.as_mut())
                        {
                            direct.trust = None;
                            direct.attempt = None;
                        }
                        cx.notify();
                    })),
                )
                .into_any_element();
        }
        let error = direct.form_error.clone().or_else(|| {
            direct.error.as_ref().map(|error| match error {
                jettyterm_ssh::Error::AuthFailed { .. } => text(
                    cx,
                    "vnc-sftp-direct-rejected",
                    "SSH rejected the username or password.",
                ),
                other => other.to_string(),
            })
        });
        body.children(error.map(|error| {
            div()
                .whitespace_normal()
                .text_color(c(color::WARN))
                .child(error)
        }))
        .child(direct.user.clone())
        .child(direct.password.clone())
        .child(
            Self::button(
                "vnc-sftp-connect",
                "",
                text(cx, "vnc-sftp-direct-connect", "Connect"),
                true,
            )
            .on_click(cx.listener(move |ws, _, window, cx| ws.submit_vnc_direct(id, window, cx))),
        )
        .child(self.vnc_credential_dropdown(id, direct, cx))
        .into_any_element()
    }

    fn toggle_vnc_credential_picker(
        &mut self,
        id: EntityId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(direct) = self
            .vnc_sftp
            .get_mut(&id)
            .and_then(|dock| dock.direct.as_mut())
        else {
            return;
        };
        if direct.credential_picker.take().is_some() {
            window.focus(&direct.credential_trigger, cx);
        } else {
            let choices = crate::credentials_view::open_store()
                .map(|store| {
                    store
                        .list()
                        .iter()
                        .filter(|row| {
                            row.kind == jettyterm_vault::Kind::Password && row.provider.is_none()
                        })
                        .map(|row| (row.id.clone(), row.label.clone()))
                        .collect()
                })
                .unwrap_or_default();
            let placeholder = text(cx, "vnc-sftp-credential-search", "Search credentials");
            let query = cx.new(|cx| TextInput::new(&placeholder, "", cx));
            let _query_observer = cx.observe(&query, move |ws, _, cx| {
                if let Some(picker) = ws
                    .vnc_sftp
                    .get_mut(&id)
                    .and_then(|dock| dock.direct.as_mut())
                    .and_then(|direct| direct.credential_picker.as_mut())
                {
                    picker.cursor = 0;
                    picker.scroll.set_offset(gpui::point(px(0.), px(0.)));
                    cx.notify();
                }
            });
            window.focus(&query.focus_handle(cx), cx);
            direct.credential_picker = Some(CredentialPicker {
                choices,
                query,
                scroll: gpui::ScrollHandle::new(),
                cursor: 0,
                _query_observer,
            });
        }
        cx.notify();
    }

    fn vnc_credential_dropdown(
        &self,
        id: EntityId,
        direct: &Direct,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        const ROW_HEIGHT: f32 = 28.;
        const VISIBLE_ROWS: usize = 6;
        let bounds = direct.credential_trigger_bounds.clone();
        let trigger = Self::button(
            "vnc-sftp-choose-credential",
            "",
            text(cx, "vnc-sftp-credential-choose", "Choose from Credentials"),
            false,
        )
        .role(Role::Button)
        .debug_selector(|| "vnc-sftp-choose-credential".into())
        .track_focus(&direct.credential_trigger)
        .w_full()
        .justify_between()
        .child(icon("chevron-down", 12., color::TEXT_SECONDARY))
        .on_click(
            cx.listener(move |ws, _, window, cx| ws.toggle_vnc_credential_picker(id, window, cx)),
        )
        .child(
            gpui::canvas(move |b, _, _| bounds.set(Some(b)), |_, _, _, _| {})
                .absolute()
                .inset_0(),
        );
        let mut dropdown = div().relative().child(trigger);
        let Some(picker) = &direct.credential_picker else {
            return dropdown;
        };
        let matches = matching_credentials(&picker.choices, &picker.query.read(cx).text());
        let ids: Vec<_> = matches.iter().map(|(id, _)| id.clone()).collect();
        let bounds = direct.credential_trigger_bounds.clone();
        let popup = div()
            .id("vnc-sftp-credential-popup")
            .debug_selector(|| "vnc-sftp-credential-popup".into())
            .absolute()
            .top(px(32.))
            .left(px(0.))
            .right(px(0.))
            .occlude()
            .p_2()
            .flex()
            .flex_col()
            .gap_2()
            .rounded(px(size::R_MD))
            .border_1()
            .border_color(c(color::BORDER))
            .bg(c(color::RAISED))
            .shadow(theme::elevation(2))
            .on_mouse_down_out(cx.listener(move |ws, event: &MouseDownEvent, _, cx| {
                if !bounds.get().is_some_and(|b| b.contains(&event.position))
                    && let Some(direct) = ws
                        .vnc_sftp
                        .get_mut(&id)
                        .and_then(|dock| dock.direct.as_mut())
                {
                    direct.credential_picker = None;
                    cx.notify();
                }
            }))
            .on_key_down(cx.listener(move |ws, event: &KeyDownEvent, window, cx| {
                if event.keystroke.modifiers.modified() {
                    return;
                }
                let Some(picker) = ws
                    .vnc_sftp
                    .get_mut(&id)
                    .and_then(|dock| dock.direct.as_mut())
                    .and_then(|direct| direct.credential_picker.as_mut())
                else {
                    return;
                };
                match event.keystroke.key.as_str() {
                    "escape" => ws.toggle_vnc_credential_picker(id, window, cx),
                    "enter" if picker.query.focus_handle(cx).is_focused(window) => {
                        if let Some(credential) = ids.get(picker.cursor) {
                            ws.connect_vnc_direct(
                                id,
                                SignIn::Credential {
                                    id: credential.clone(),
                                    interactive: true,
                                },
                                window,
                                cx,
                            );
                        }
                    }
                    key @ ("up" | "down") if !ids.is_empty() => {
                        picker.cursor = if key == "down" {
                            (picker.cursor + 1) % ids.len()
                        } else {
                            (picker.cursor + ids.len() - 1) % ids.len()
                        };
                        let top = -f32::from(picker.scroll.offset().y);
                        let top = top.clamp(
                            picker.cursor.saturating_sub(VISIBLE_ROWS - 1) as f32 * ROW_HEIGHT,
                            picker.cursor as f32 * ROW_HEIGHT,
                        );
                        picker.scroll.set_offset(gpui::point(px(0.), px(-top)));
                        cx.notify();
                    }
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .child(picker.query.clone())
            .child(
                div()
                    .id("vnc-sftp-credential-choices")
                    .role(Role::Menu)
                    .flex()
                    .flex_col()
                    .max_h(px(VISIBLE_ROWS as f32 * ROW_HEIGHT))
                    .overflow_y_scroll()
                    .track_scroll(&picker.scroll)
                    .when(matches.is_empty(), |list| {
                        list.child(div().p_2().text_color(c(color::TEXT_SECONDARY)).child(
                            if picker.choices.is_empty() {
                                text(
                                    cx,
                                    "vnc-sftp-credential-empty",
                                    "No saved SSH password credentials.",
                                )
                            } else {
                                text(
                                    cx,
                                    "vnc-sftp-credential-no-match",
                                    "No matching credentials.",
                                )
                            },
                        ))
                    })
                    .children(matches.into_iter().enumerate().map(
                        |(index, (credential, label))| {
                            let credential = credential.clone();
                            div()
                                .id(("vnc-sftp-credential-option", index))
                                .role(Role::MenuItem)
                                .h(px(ROW_HEIGHT))
                                .flex_none()
                                .px_2()
                                .flex()
                                .items_center()
                                .rounded(px(size::R_SM))
                                .cursor_pointer()
                                .when(index == picker.cursor, |row| row.bg(c(color::SELECTED)))
                                .hover(|row| row.bg(c(color::HOVER)))
                                .child(
                                    div()
                                        .min_w_0()
                                        .text_ellipsis()
                                        .overflow_hidden()
                                        .child(label.clone()),
                                )
                                .on_click(cx.listener(move |ws, _, window, cx| {
                                    ws.connect_vnc_direct(
                                        id,
                                        SignIn::Credential {
                                            id: credential.clone(),
                                            interactive: true,
                                        },
                                        window,
                                        cx,
                                    );
                                }))
                        },
                    )),
            );
        dropdown = dropdown.child(gpui::deferred(popup).priority(10));
        dropdown
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jettyterm_ssh::{HopLabel, HostKey, HostKeyStatus};

    #[test]
    fn vnc_sftp_credential_search_filters_labels_and_keeps_empty_query_order() {
        let choices = vec![
            ("mac".into(), "Office Mac".into()),
            ("debian".into(), "root@Debian 13".into()),
            ("lab".into(), "测试主机".into()),
        ];
        assert_eq!(
            matching_credentials(&choices, "  "),
            choices.iter().collect::<Vec<_>>()
        );
        assert_eq!(
            matching_credentials(&choices, " DEB 13 "),
            vec![&choices[1]]
        );
        assert_eq!(matching_credentials(&choices, "测试"), vec![&choices[2]]);
        assert!(matching_credentials(&choices, "unknown").is_empty());
    }

    fn prompt(kind: PromptKind, status: Option<HostKeyStatus>) -> Prompt {
        Prompt {
            hop: HopLabel {
                index: 0,
                count: 1,
                host: "files.example.test".into(),
                port: 22,
                user: "alice".into(),
            },
            host_key: HostKey::from_openssh(
                "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIIM8/1OxuVJfoJwfOegTJmVYKog1p11Ojnp0PmCJDhdF",
            )
            .unwrap(),
            kind,
            attempt: 1,
            host_key_status: status,
            host_key_first_use: status == Some(HostKeyStatus::AcceptedFirstUse),
            after_partial_success: false,
        }
    }

    #[test]
    fn vnc_sftp_credential_requires_a_scoped_password_and_ssh_username() {
        let mut credential =
            jettyterm_vault::Credential::new("Debian", jettyterm_vault::Kind::Password);
        credential.hosts = vec!["files.example.test".into()];
        assert_eq!(
            credential_user(credential.clone(), "files.example.test", true),
            None
        );
        credential.username = Some("alice".into());
        assert_eq!(
            credential_user(credential.clone(), "other.example.test", true),
            None
        );
        credential.require_presence = true;
        assert_eq!(
            credential_user(credential.clone(), "files.example.test", false),
            None
        );
        assert_eq!(
            credential_user(credential, "files.example.test", true).as_deref(),
            Some("alice")
        );
    }

    #[test]
    fn vnc_sftp_password_requires_verified_ssh_and_is_offered_once() {
        futures::executor::block_on(async {
            let (events, _updates) = mpsc::unbounded();
            let login = Login {
                password: Mutex::new(Some(LoginPassword::Manual(Secret::new("test-only")))),
                events,
            };
            assert!(matches!(
                login.prompt(prompt(PromptKind::Password, None)).await,
                Answer::Cancel
            ));
            let known = Some(HostKeyStatus::Known);
            assert!(
                matches!(login.prompt(prompt(PromptKind::Password, known)).await, Answer::Secret(password) if password.expose() == "test-only")
            );
            assert!(matches!(
                login.prompt(prompt(PromptKind::Password, known)).await,
                Answer::Cancel
            ));
        });
    }

    #[test]
    fn vnc_sftp_unknown_host_key_waits_for_user_approval() {
        futures::executor::block_on(async {
            let (events, mut updates) = mpsc::unbounded();
            let login = Login {
                password: Mutex::new(Some(LoginPassword::Manual(Secret::new("test-only")))),
                events,
            };
            let fingerprint = "SHA256:test";
            let confirm = async {
                let Some(Update::Trust(trust)) = updates.next().await else {
                    panic!("expected a host key confirmation");
                };
                assert_eq!(trust.fingerprint, fingerprint);
                trust.reply.send(Answer::AcceptHostKey).unwrap();
            };
            let request = prompt(
                PromptKind::HostKey {
                    algorithm: "ssh-ed25519".into(),
                    fingerprint: fingerprint.into(),
                },
                None,
            );
            let (answer, ()) = futures::join!(login.prompt(request), confirm);
            assert!(matches!(answer, Answer::AcceptHostKey));
        });
    }
}
