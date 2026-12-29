//! The VNC Files dock connects directly by default or borrows the Files panel of a selected SSH session.

mod direct;

use super::*;
use gpui::{AnyElement, EntityId, Role};
use std::cell::RefCell;

pub(super) fn saved_credential<'a>(entry: &'a Entry, host: &str) -> Option<&'a str> {
    (entry.kind == Kind::Vnc && entry.host.trim().eq_ignore_ascii_case(host))
        .then_some(entry.desktop.vnc_sftp_credential.as_deref())
        .flatten()
}

#[derive(Default)]
pub(super) struct Dock {
    pub(super) open: bool,
    binding: Option<Binding>,
    direct: Option<direct::Direct>,
}

struct Binding {
    session: String,
    target: SshTarget,
    credential: Option<String>,
    /// Pin the exact pane once found, even if another tab opens the same SSH session.
    source: Option<EntityId>,
}

impl Binding {
    fn matches_pane(&self, pane: &Pane, cx: &App) -> bool {
        pane.session.as_deref() == Some(self.session.as_str())
            && matches!(pane.view.read(cx).identity(), Identity::Ssh(target) if same_target(&self.target, target))
    }
}

/// The login card may supply a username that was absent in the saved destination. System ssh also
/// adds a private control socket name at launch. Compare everything else against the saved route.
fn same_target(saved: &SshTarget, opened: &SshTarget) -> bool {
    saved.host.eq_ignore_ascii_case(&opened.host)
        && saved.port.unwrap_or(22) == opened.port.unwrap_or(22)
        && saved
            .user
            .as_ref()
            .is_none_or(|user| opened.user.as_ref() == Some(user))
        && saved.jump == opened.jump
        && saved.identity_file == opened.identity_file
        && saved.options == opened.options
}

pub(super) struct Picker {
    pub(super) tab: EntityId,
    results: RefCell<Option<PickerResults>>,
}

struct PickerResults {
    revision: u64,
    query: String,
    rows: (Vec<PaletteItem>, usize),
}

impl Picker {
    pub(super) fn rows(&self, store: Option<&Store>, query: &str) -> (Vec<PaletteItem>, usize) {
        let Some(store) = store else {
            return (Vec::new(), 0);
        };
        let query = query.trim();
        let revision = store.revision();
        let mut results = self.results.borrow_mut();
        if let Some(cached) = results.as_ref()
            && cached.revision == revision
            && cached.query == query
        {
            return cached.rows.clone();
        }
        let rows = ssh_session_rows(store.entries(), query);
        *results = Some(PickerResults {
            revision,
            query: query.to_owned(),
            rows: rows.clone(),
        });
        rows
    }
}

fn ssh_session_rows(entries: &[Entry], query: &str) -> (Vec<PaletteItem>, usize) {
    let query = query.trim();
    let mut rows: Vec<_> = entries
        .iter()
        .filter(|entry| entry.kind == Kind::Ssh && !entry.id.is_empty())
        .filter_map(|entry| {
            let score = if query.is_empty() {
                Some(0)
            } else {
                [entry.name.as_str(), entry.label().as_str()]
                    .into_iter()
                    .filter_map(|field| crate::palette::fuzzy_score(query, field))
                    .max()
            }?;
            Some((std::cmp::Reverse(score), entry))
        })
        .collect();
    rows.sort_by(|(a, left), (b, right)| a.cmp(b).then_with(|| left.name.cmp(&right.name)));
    let total = rows.len();
    let items = rows
        .into_iter()
        .take(crate::palette::MAX_ROWS)
        .map(|(_, e)| PaletteItem::Host(e.id.clone()))
        .collect();
    (items, total)
}

impl Workspace {
    pub(super) fn active_vnc(&self) -> Option<EntityId> {
        match self.tabs.get(self.active) {
            Some(Tab::Vnc(view)) => Some(view.entity_id()),
            _ => None,
        }
    }

    pub(super) fn toggle_vnc_files(
        &mut self,
        id: EntityId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active_vnc() != Some(id) {
            return;
        }
        let dock = self.vnc_sftp.entry(id).or_default();
        dock.open = !dock.open;
        if dock.open {
            self.ensure_vnc_files(id, window, cx);
        } else {
            self.refocus_active(window, cx);
        }
        cx.notify();
    }

    fn pick_vnc_ssh(&mut self, id: EntityId, window: &mut Window, cx: &mut Context<Self>) {
        if self.active_vnc() != Some(id) {
            return;
        }
        let prompt = text(cx, "vnc-sftp-pick", "Choose a saved SSH session");
        self.open_palette_with(&prompt, "", window, cx);
        if let Some(palette) = &mut self.palette {
            palette.vnc_sftp = Some(Picker {
                tab: id,
                results: RefCell::new(None),
            });
            palette.selected = None;
        }
    }

    pub(super) fn bind_vnc_files(
        &mut self,
        id: EntityId,
        session: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active_vnc() != Some(id) || !self.dock_visible(cx) {
            return;
        }
        let Some(entry) = self.store.as_ref().and_then(|store| store.get(session)) else {
            return;
        };
        if entry.kind != Kind::Ssh {
            return;
        }
        let target = match self.saved_target(entry) {
            Ok(target) => target,
            Err(error) => {
                self.banner = Some(error);
                self.palette = None;
                self.refocus_active(window, cx);
                cx.notify();
                return;
            }
        };
        let credential = entry.credential.clone();
        self.palette = None;
        if let Some(dock) = self.vnc_sftp.get_mut(&id) {
            dock.direct = None;
            dock.binding = Some(Binding {
                session: session.to_owned(),
                target,
                credential,
                source: None,
            });
        }
        self.ensure_vnc_files(id, window, cx);
        self.refocus_active(window, cx);
        cx.notify();
    }

    /// Invalidate a binding if the saved profile is deleted or its connection settings change.
    pub(super) fn revalidate_vnc_files(&mut self) {
        let stale: Vec<_> = self
            .vnc_sftp
            .iter()
            .filter_map(|(&id, dock)| {
                let bound = dock.binding.as_ref()?;
                let valid = self
                    .store
                    .as_ref()
                    .and_then(|store| store.get(&bound.session))
                    .is_some_and(|entry| {
                        entry.kind == Kind::Ssh
                            && entry.credential == bound.credential
                            && self
                                .saved_target(entry)
                                .is_ok_and(|target| target == bound.target)
                    });
                (!valid).then_some(id)
            })
            .collect();
        for id in stale {
            if let Some(dock) = self.vnc_sftp.get_mut(&id) {
                dock.binding = None;
            }
        }
    }

    fn vnc_source_pane<'a>(
        &'a self,
        bound: &Binding,
        cx: &App,
    ) -> Option<(usize, usize, &'a Pane)> {
        let pinned = bound.source;
        self.tabs.iter().enumerate().find_map(|(tab_index, tab)| {
            let Tab::Terminal(tab) = tab else {
                return None;
            };
            tab.panes.iter().enumerate().find_map(|(pane_index, pane)| {
                (pinned.is_none_or(|id| pane.view.entity_id() == id)
                    && bound.matches_pane(pane, cx)
                    && (pinned.is_some() || !pane.view.read(cx).exited()))
                .then_some((tab_index, pane_index, pane))
            })
        })
    }

    pub(super) fn ensure_vnc_files(
        &mut self,
        id: EntityId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.refresh_vnc_direct(id, window, cx);
        let Some(bound) = self
            .vnc_sftp
            .get(&id)
            .and_then(|dock| dock.binding.as_ref())
        else {
            return;
        };
        let Some((_, _, pane)) = self.vnc_source_pane(bound, cx) else {
            return;
        };
        let view = pane.view.clone();
        if let Some(bound) = self
            .vnc_sftp
            .get_mut(&id)
            .and_then(|dock| dock.binding.as_mut())
        {
            bound.source = Some(view.entity_id());
        }
        self.ensure_files_for(&view, window, cx);
    }

    fn open_vnc_ssh(&mut self, id: EntityId, window: &mut Window, cx: &mut Context<Self>) {
        if self.active_vnc() != Some(id) {
            return;
        }
        let Some(bound) = self
            .vnc_sftp
            .get(&id)
            .and_then(|dock| dock.binding.as_ref())
        else {
            return;
        };
        let session = bound.session.clone();
        if self.vnc_source_pane(bound, cx).is_none()
            && let Some(bound) = self
                .vnc_sftp
                .get_mut(&id)
                .and_then(|dock| dock.binding.as_mut())
        {
            bound.source = None;
        }
        let Some(bound) = self
            .vnc_sftp
            .get(&id)
            .and_then(|dock| dock.binding.as_ref())
        else {
            return;
        };
        if let Some((tab, pane, _)) = self.vnc_source_pane(bound, cx) {
            self.ensure_vnc_files(id, window, cx);
            if let Tab::Terminal(term) = &mut self.tabs[tab] {
                term.focused = pane;
            }
            self.activate(tab, window, cx);
            return;
        }
        if let Some(tab) = self
            .tabs
            .iter()
            .position(|tab| matches!(tab, Tab::SshLogin(login) if login.entry_id == session))
        {
            self.activate(tab, window, cx);
            return;
        }
        if let Some(entry) = self
            .store
            .as_ref()
            .and_then(|store| store.get(&session))
            .cloned()
            && entry.kind == Kind::Ssh
        {
            // An exited pane or a pane opened before the SSH profile was edited may have this id.
            // The normal open path would focus it. Ask for a fresh SSH connection in that case.
            let force_new = self.tabs.iter().any(|tab| {
                matches!(tab, Tab::Terminal(t) if t.panes.iter().any(|p| p.session.as_deref() == Some(session.as_str())))
            });
            self.open_entry(&entry, force_new, window, cx);
        }
    }

    pub(super) fn vnc_files_dock(&self, id: EntityId, cx: &mut Context<Self>) -> AnyElement {
        let bound = self
            .vnc_sftp
            .get(&id)
            .and_then(|dock| dock.binding.as_ref());
        let panel = bound
            .filter(|bound| bound.source.is_some())
            .and_then(|bound| self.vnc_source_pane(bound, cx))
            .and_then(|(_, _, pane)| pane.files.clone());
        let choose = Self::button(
            "vnc-sftp-choose",
            "",
            if bound.is_some() {
                text(cx, "vnc-sftp-change", "Change SSH session")
            } else {
                text(cx, "vnc-sftp-pick", "Choose a saved SSH session")
            },
            false,
        )
        .debug_selector(|| "vnc-sftp-choose".into())
        .on_click(cx.listener(move |ws, _, window, cx| ws.pick_vnc_ssh(id, window, cx)));
        if let Some(direct) = self.vnc_sftp.get(&id).and_then(|dock| dock.direct.as_ref()) {
            let connected = self
                .direct_vnc_file_connection(id, cx)
                .is_some_and(|conn| conn.read(cx).conn == crate::file_conn::Conn::Ready);
            return div()
                .size_full()
                .flex()
                .flex_col()
                .bg(c(color::SURFACE))
                .text_size(px(size::UI_SECONDARY))
                .child(self.direct_vnc_files(id, direct, cx))
                .when(!connected, |dock| dock.child(div().p_2().child(choose)))
                .into_any_element();
        }
        let ssh_tab = text(cx, "vnc-sftp-open-ssh", "Open SSH tab");
        let unbind = text(cx, "vnc-sftp-unbind", "Remove SSH binding");
        let mut dock = div()
            .size_full()
            .flex()
            .flex_col()
            .bg(c(color::SURFACE))
            .text_size(px(size::UI_SECONDARY))
            .child(
                div()
                    .p_2()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(choose)
                    .when(panel.is_some(), |d| {
                        d.child(
                            Self::button_kind(
                                "vnc-sftp-focus-ssh",
                                "terminal",
                                "",
                                ButtonKind::Ghost,
                            )
                            .role(Role::Button)
                            .aria_label(ssh_tab.clone())
                            .px_1()
                            .tooltip(crate::files_panel::tip(ssh_tab.clone(), &[]))
                            .on_click(
                                cx.listener(move |ws, _, window, cx| {
                                    ws.open_vnc_ssh(id, window, cx)
                                }),
                            ),
                        )
                    })
                    .when(bound.is_some(), |d| {
                        d.child(
                            Self::button_kind("vnc-sftp-unbind", "close", "", ButtonKind::Ghost)
                                .role(Role::Button)
                                .aria_label(unbind.clone())
                                .px_1()
                                .tooltip(crate::files_panel::tip(unbind, &[]))
                                .on_click(cx.listener(move |ws, _, window, cx| {
                                    if let Some(dock) = ws.vnc_sftp.get_mut(&id) {
                                        dock.binding = None;
                                        ws.ensure_vnc_files(id, window, cx);
                                        ws.refocus_active(window, cx);
                                        cx.notify();
                                    }
                                })),
                        )
                    }),
            );
        if let Some(panel) = panel {
            dock = dock.child(div().flex_1().min_h_0().child(panel));
        } else if let Some(bound) = bound {
            let entry = self.store.as_ref().and_then(|s| s.get(&bound.session));
            dock = dock.child(
                div()
                    .p_2()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .items_start()
                    .children(entry.map(|e| e.name.clone()))
                    .child(hop_chain(
                        &bound.target.label(),
                        bound.target.jump.as_deref(),
                    ))
                    .children(
                        entry
                            .and_then(Entry::primary_environment)
                            .map(|env| env_plate(env, true)),
                    )
                    .child(text(
                        cx,
                        "vnc-sftp-sign-in",
                        "Sign in from the SSH tab, then return here to browse files.",
                    ))
                    .child(
                        Self::button("vnc-sftp-open-ssh", "terminal", ssh_tab, true).on_click(
                            cx.listener(move |ws, _, window, cx| ws.open_vnc_ssh(id, window, cx)),
                        ),
                    ),
            );
        }
        dock.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::hosts_ui_tests::{in_profile, open};
    use gpui::TestAppContext;

    #[test]
    fn vnc_sftp_picker_only_lists_saved_ssh_sessions() {
        let mut ssh = jettyterm_sessions::entry("Server Files", "server.example.test", None, None);
        ssh.id = "ssh".into();
        let mut vnc = ssh.clone();
        vnc.id = "vnc".into();
        vnc.kind = Kind::Vnc;
        let mut unsaved = ssh.clone();
        unsaved.id.clear();
        let entries = [vnc, unsaved, ssh];

        for query in ["", "server", "files"] {
            assert_eq!(
                ssh_session_rows(&entries, query),
                (vec![PaletteItem::Host("ssh".into())], 1)
            );
        }
        assert_eq!(
            ssh_session_rows(&entries, "unrelated@example.test"),
            (vec![], 0)
        );
    }

    #[test]
    fn vnc_sftp_attachment_keeps_the_saved_ssh_route_and_account() {
        let saved = SshTarget {
            host: "server.example.test".into(),
            user: Some("alice".into()),
            jump: Some("jump.example.test".into()),
            ..SshTarget::default()
        };
        let mut opened = saved.clone();
        opened.port = Some(22);
        opened.control_name = Some("private".into());
        assert!(same_target(&saved, &opened));
        opened.user = Some("bob".into());
        assert!(!same_target(&saved, &opened));
        opened.user.clone_from(&saved.user);
        opened.jump = None;
        assert!(!same_target(&saved, &opened));
        opened.jump.clone_from(&saved.jump);
        opened.port = Some(2200);
        assert!(!same_target(&saved, &opened));
    }

    #[test]
    fn vnc_sftp_uses_only_the_selected_ssh_panel() {
        in_profile("workspace::vnc_sftp::tests::vnc_sftp_workspace");
    }

    #[test]
    fn vnc_sftp_credential_round_trips_independently_of_vnc_login() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(jettyterm_sessions::PROFILE_DB_FILE);
        let mut store = Store::load(&path).unwrap();
        let mut entry = jettyterm_sessions::entry("Debian", "files.example.test", None, None);
        entry.kind = Kind::Vnc;
        entry.credential = Some("vnc-password-reference".into());
        entry.desktop.vnc_sftp_credential = Some("ssh-password-reference".into());
        let id = store.add(entry).unwrap();
        let reloaded = Store::load(&path).unwrap();
        let entry = reloaded.get(&id).unwrap();
        assert_eq!(entry.credential.as_deref(), Some("vnc-password-reference"));
        assert_eq!(
            saved_credential(entry, "FILES.example.test"),
            Some("ssh-password-reference")
        );
        assert_eq!(saved_credential(entry, "other.example.test"), None);
    }

    #[gpui::test]
    #[ignore = "runs in a throw-away profile via vnc_sftp_uses_only_the_selected_ssh_panel"]
    fn vnc_sftp_workspace(cx: &mut TestAppContext) {
        let (workspace, cx) = open(cx, 0);
        let dir = tempfile::tempdir().unwrap();
        let (id, ssh_tab, vnc_tab, session, terminal) =
            workspace.update_in(cx, |ws, window, cx| {
                let host = "server.example.test";
                let mut ssh = jettyterm_sessions::entry("Saved SSH", host, Some("alice"), None);
                ssh.ssh.engine = jettyterm_sessions::Engine::Builtin;
                let session = ws.store.as_mut().unwrap().add(ssh.clone()).unwrap();
                let target = ws.saved_target(&ssh).unwrap();
                // A synthetic pane supplies the normal workspace identity without an external SSH server.
                let spec = StreamSpec {
                    connecting: None,
                    connect: Box::new(|| {
                        loop {
                            std::thread::park()
                        }
                    }),
                };
                let terminal = TerminalView::open_stream(spec, Identity::Ssh(target), cx).unwrap();
                let pane = ws.wire_pane(terminal.clone(), Some(session.clone()), window, cx);
                ws.tabs.push(Tab::Terminal(TermTab::single(pane, cx)));
                let ssh_tab = ws.tabs.len() - 1;
                let entry = Entry {
                    name: "VNC".into(),
                    host: host.into(),
                    kind: Kind::Vnc,
                    ..Entry::default()
                };
                let view = cx.new(|cx| {
                    crate::vnc_view::VncView::new_for_test(
                        &entry,
                        std::rc::Rc::new(|_| None),
                        dir.path().join("records"),
                        dir.path().join("pins"),
                        window,
                        cx,
                    )
                });
                let id = view.entity_id();
                view.update(cx, |view, _| view.mark_connected_for_sftp_test());
                ws.tabs.push(Tab::Vnc(view));
                let vnc_tab = ws.tabs.len() - 1;
                ws.activate(vnc_tab, window, cx);

                assert!(!ws.dock_visible(cx));
                ws.toggle_vnc_files(id, window, cx);
                assert!(ws.dock_visible(cx));
                assert!(ws.vnc_sftp[&id].binding.is_none());
                assert!(ws.vnc_sftp[&id].direct.is_some());
                assert!(matches!(&ws.tabs[ssh_tab], Tab::Terminal(t) if t.pane().files.is_none()));

                (id, ssh_tab, vnc_tab, session, terminal)
            });
        cx.run_until_parked();
        let trigger = cx.debug_bounds("vnc-sftp-choose-credential").unwrap();
        let saved_ssh = cx.debug_bounds("vnc-sftp-choose").unwrap();
        cx.simulate_click(trigger.center(), gpui::Modifiers::none());
        cx.run_until_parked();
        let popup = cx.debug_bounds("vnc-sftp-credential-popup").unwrap();
        assert!(popup.origin.y >= trigger.bottom());
        assert_eq!(cx.debug_bounds("vnc-sftp-choose"), Some(saved_ssh));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(cx.debug_bounds("vnc-sftp-credential-popup").is_none());

        let panel = workspace.update_in(cx, |ws, window, cx| {
            ws.pick_vnc_ssh(id, window, cx);
            assert!(ws.palette_items("other@example.test", cx).0.is_empty());
            let item = ws.palette_items("saved", cx).0.pop().unwrap();
            ws.run_palette_item(item, false, false, window, cx);
            let binding = ws.vnc_sftp[&id].binding.as_ref().unwrap();
            let (_, _, pane) = ws.vnc_source_pane(binding, cx).unwrap();
            assert_eq!(binding.session, session);
            assert_eq!(pane.view, terminal);
            pane.files.clone().unwrap()
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("vnc-sftp-toggle").is_none());
        for id in ["files-dock", "files-upload", "files-download"] {
            assert!(
                cx.debug_bounds(id).is_some(),
                "{id} must render in the VNC tab"
            );
        }

        workspace.update_in(cx, |ws, window, cx| {
            ws.activate(ssh_tab, window, cx);
            ws.activate(vnc_tab, window, cx);
            let binding = ws.vnc_sftp[&id].binding.as_ref().unwrap();
            let (_, _, pane) = ws.vnc_source_pane(binding, cx).unwrap();
            assert_eq!(pane.files.as_ref(), Some(&panel));

            let store = ws.store.as_mut().unwrap();
            let mut changed = store.get(&session).unwrap().clone();
            changed.host = "new.example.test".into();
            store.update(changed).unwrap();
            ws.sync_safety(cx);
            assert!(ws.vnc_sftp[&id].binding.is_none());
            assert!(matches!(&ws.tabs[ssh_tab], Tab::Terminal(t) if t.pane().files.as_ref() == Some(&panel)));
        });
    }
}
