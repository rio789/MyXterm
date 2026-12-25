use super::*;
use crate::remote_editor::{CloseApproved, CloseCancelled};
use gpui::EntityId;
use gpui_component::input::Rope;
use std::collections::HashMap;

pub(super) enum EditorCloseTarget {
    Tabs(Vec<u64>),
    Pane(Entity<TerminalView>),
    Quit,
    Restart { revert: bool },
}

pub(super) struct EditorClose {
    target: EditorCloseTarget,
    current: Option<EntityId>,
    approved: HashMap<EntityId, Rope>,
}

impl Workspace {
    pub(super) fn open_file_comparison(
        &mut self,
        files: [ComparisonFile; 2],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = cx.new(|cx| RemoteComparison::new(files, window, cx));
        let at = self.active + 1;
        self.tabs.insert(at, Tab::FileComparison(view));
        self.activate(at, window, cx);
    }

    pub(super) fn open_remote_editor(
        &mut self,
        panel: Entity<FilesPanel>,
        dir: &str,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_remote_editor_target(panel, dir, name, None, window, cx);
    }

    /// Open or reuse a connection's editor and jump to a one-based line.
    pub(super) fn open_remote_editor_at_line(
        &mut self,
        panel: Entity<FilesPanel>,
        dir: &str,
        name: &str,
        line: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_remote_editor_target(panel, dir, name, Some(line), window, cx);
    }

    fn open_remote_editor_target(
        &mut self,
        panel: Entity<FilesPanel>,
        dir: &str,
        name: &str,
        line: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = jettyterm_files::join_remote(dir, name) else {
            return;
        };
        let conn = panel.read(cx).connection();
        let at = if let Some(i) = self.tabs.iter().position(|t| {
            matches!(t, Tab::Editor(v) if v.read(cx).path() == path
                && v.read(cx).panel().read(cx).connection() == conn)
        }) {
            i
        } else {
            let editor = cx.new(|cx| RemoteEditor::new(panel, dir.into(), name.into(), window, cx));
            cx.observe(&editor, |_, _, cx| cx.notify()).detach();
            cx.subscribe_in(&editor, window, Self::editor_close_approved)
                .detach();
            cx.subscribe_in(&editor, window, Self::editor_close_cancelled)
                .detach();
            let at = self.active + 1;
            self.tabs.insert(at, Tab::Editor(editor));
            at
        };
        if let (Some(line), Tab::Editor(editor)) = (line, &self.tabs[at]) {
            editor.update(cx, |editor, cx| editor.jump_to_line(line, cx));
        }
        self.activate(at, window, cx);
    }

    pub(super) fn close_with_editors(
        &mut self,
        tabs: Vec<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = if std::mem::take(&mut self.pending_quit) {
            EditorCloseTarget::Quit
        } else if let Some(view) = self.pending_pane.take() {
            EditorCloseTarget::Pane(view)
        } else {
            EditorCloseTarget::Tabs(self.keys_of(&tabs))
        };
        self.start_editor_close(target, window, cx);
    }

    pub(super) fn editor_needs_close(&self, cx: &App) -> bool {
        self.tabs
            .iter()
            .any(|tab| matches!(tab, Tab::Editor(v) if v.read(cx).busy() || v.read(cx).dirty(cx)))
    }

    pub(super) fn start_editor_close(
        &mut self,
        target: EditorCloseTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.editor_close.is_none() {
            self.advance_editor_close(
                EditorClose {
                    target,
                    current: None,
                    approved: HashMap::new(),
                },
                window,
                cx,
            );
        }
    }

    fn advance_editor_close(
        &mut self,
        mut plan: EditorClose,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut indices = match &plan.target {
            EditorCloseTarget::Tabs(keys) => self.indices_of(keys),
            EditorCloseTarget::Pane(_) => Vec::new(),
            _ => (0..self.tabs.len()).collect(),
        };
        let closing_connections: Vec<_> = match &plan.target {
            EditorCloseTarget::Tabs(_) => indices
                .iter()
                .flat_map(|&i| match &self.tabs[i] {
                    Tab::Terminal(t) => t.panes.iter().filter_map(|p| p.conn.as_ref()).collect(),
                    _ => Vec::new(),
                })
                .collect(),
            EditorCloseTarget::Pane(view) => self
                .tabs
                .iter()
                .filter_map(|t| match t {
                    Tab::Terminal(t) => t.panes.iter().find(|p| &p.view == view)?.conn.as_ref(),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        };
        if !closing_connections.is_empty() {
            indices.extend(self.tabs.iter().enumerate().filter_map(|(i, t)| {
                let Tab::Editor(v) = t else { return None };
                closing_connections
                    .contains(&v.read(cx).panel().read(cx).connection())
                    .then_some(i)
            }));
            indices.sort_unstable();
            indices.dedup();
        }
        for &index in &indices {
            let Tab::Editor(editor) = &self.tabs[index] else {
                continue;
            };
            let state = editor.read(cx);
            if state.busy() {
                self.banner = Some(
                    "A remote editor is still working. Try closing again when it finishes.".into(),
                );
                self.activate(index, window, cx);
                return;
            }
            if state.dirty(cx) && plan.approved.get(&editor.entity_id()) != Some(&state.buffer(cx))
            {
                let editor = editor.clone();
                plan.current = Some(editor.entity_id());
                self.editor_close = Some(plan);
                self.activate(index, window, cx);
                editor.update(cx, |editor, cx| editor.request_close(window, cx));
                return;
            }
        }
        match plan.target {
            EditorCloseTarget::Tabs(_) => self.close_now(indices, window, cx),
            EditorCloseTarget::Pane(view) => {
                if !indices.is_empty() {
                    self.close_now(indices, window, cx);
                }
                self.close_pane_of(&view, window, cx);
            }
            EditorCloseTarget::Quit => cx.quit(),
            EditorCloseTarget::Restart { revert } => {
                self.upd.restart_after = true;
                if revert {
                    self.upd.revert_on_quit = true;
                }
                cx.quit();
            }
        }
    }

    fn editor_close_approved(
        &mut self,
        editor: &Entity<RemoteEditor>,
        _: &CloseApproved,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.editor_close.as_ref().and_then(|plan| plan.current) == Some(editor.entity_id())
            && let Some(mut plan) = self.editor_close.take()
        {
            plan.approved
                .insert(editor.entity_id(), editor.read(cx).buffer(cx));
            self.advance_editor_close(plan, window, cx);
        }
    }

    fn editor_close_cancelled(
        &mut self,
        editor: &Entity<RemoteEditor>,
        _: &CloseCancelled,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.editor_close.as_ref().and_then(|plan| plan.current) == Some(editor.entity_id()) {
            self.editor_close = None;
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote_editor::integration_tests::{LocalSftp, wait};
    use gpui::{TestAppContext, VisualTestContext};
    use std::{path::Path, sync::Arc};

    #[test]
    fn editor_tabs_reuse_buffers_and_guard_dirty_close() {
        super::super::hosts_ui_tests::in_profile(
            "workspace::editor_tabs::tests::editor_tabs_profile",
        );
    }

    #[gpui::test]
    #[ignore = "runs with an isolated profile via editor_tabs_reuse_buffers_and_guard_dirty_close"]
    fn editor_tabs_profile(cx: &mut TestAppContext) {
        let Some(program) = [
            "/usr/libexec/sftp-server",
            "/usr/lib/openssh/sftp-server",
            "/usr/lib/ssh/sftp-server",
        ]
        .into_iter()
        .map(Path::new)
        .find(|path| path.is_file()) else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let path = root.to_str().unwrap();
        let name = "config.yaml";
        let original = format!("{}last: original", "fixture: true\n".repeat(160));
        std::fs::write(root.join(name), &original).unwrap();
        let target = crate::connect::SshTarget {
            host: "fixture.invalid".into(),
            user: Some("fixture".into()),
            options: jettyterm_sessions::SshOptions {
                engine: jettyterm_sessions::Engine::Builtin,
                ..Default::default()
            },
            ..Default::default()
        };
        cx.executor().allow_parking();
        cx.update(|cx| {
            crate::remote_editor::init(cx);
            crate::i18n::install_initial_language(crate::i18n::Language::English, cx);
        });
        let (workspace, cx) = super::super::hosts_ui_tests::open(cx, 0);
        let panel = cx.update(|_, cx| {
            let conn = cx.new(|cx| FileConn::new(&target, None, None, cx));
            conn.update(cx, |conn, cx| {
                conn.attach_test_channels(
                    Arc::new(LocalSftp {
                        program: program.into(),
                        root: root.clone(),
                    }),
                    cx,
                )
            });
            cx.new(|cx| FilesPanel::new(conn, &target, None, Default::default(), None, cx))
        });
        wait(cx, |cx| {
            cx.read(|cx| panel.read(cx).editor_files(cx).is_some())
        });
        let open = |cx: &mut VisualTestContext| {
            workspace.update_in(cx, |ws, window, cx| {
                ws.open_remote_editor(panel.clone(), path, name, window, cx);
                let Tab::Editor(editor) = &ws.tabs[ws.active] else {
                    panic!("expected an editor tab");
                };
                editor.clone()
            })
        };
        let open_at_line = |cx: &mut VisualTestContext, line| {
            workspace.update_in(cx, |ws, window, cx| {
                ws.open_remote_editor_at_line(panel.clone(), path, name, line, window, cx);
                let Tab::Editor(editor) = &ws.tabs[ws.active] else {
                    panic!("expected an editor tab");
                };
                editor.clone()
            })
        };
        let editor = open_at_line(cx, 120);
        wait(cx, |cx| !editor.read_with(cx, |e, _| e.busy()));
        let input = editor.read_with(cx, |e, _| e.test_input().clone());
        let cursor = |cx: &mut VisualTestContext| input.read_with(cx, |s, _| s.cursor_position());
        assert_eq!(input.read_with(cx, |s, _| s.value().to_string()), original);
        assert_eq!((cursor(cx).line, cursor(cx).character), (119, 0));
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
        assert!(
            input
                .read_with(cx, |s, _| s.visible_row_range())
                .is_some_and(|rows| rows.contains(&119))
        );
        let edited = "fixture: local\nsecond: local\nthird: local";
        input.update_in(cx, |s, window, cx| {
            s.set_value(edited, window, cx);
            s.set_selected_range(0..7, cx);
        });
        workspace.update_in(cx, |ws, window, cx| ws.activate(0, window, cx));
        cx.run_until_parked();
        assert_eq!(open(cx), editor);
        assert_eq!(input.read_with(cx, |s, _| s.selected_range()), 0..7);
        assert_eq!(open_at_line(cx, 0), editor);
        assert_eq!(input.read_with(cx, |s, _| s.selected_range()), 0..7);
        assert_eq!(open_at_line(cx, usize::MAX), editor);
        assert_eq!((cursor(cx).line, cursor(cx).character), (2, 0));
        assert_eq!(open_at_line(cx, 1), editor);
        assert_eq!((cursor(cx).line, cursor(cx).character), (0, 0));
        assert_eq!(input.read_with(cx, |s, _| s.value().to_string()), edited);
        assert!(!editor.read_with(cx, |e, _| e.busy()));
        assert!(editor.read_with(cx, |e, cx| e.dirty(cx)));

        let close = |cx: &mut VisualTestContext| {
            workspace.update_in(cx, |ws, window, cx| {
                ws.request_close(vec![ws.active], window, cx)
            });
        };
        #[cfg(target_os = "macos")]
        {
            let other_dir = root.join("other");
            std::fs::create_dir(&other_dir).unwrap();
            let other = other_dir.join(name);
            let other_text = format!(
                "first: different\n{}last: different",
                "fixture: true\n".repeat(159),
            );
            std::fs::write(&other, &other_text).unwrap();
            let right_panel = cx.update(|_, cx| {
                let target = crate::connect::SshTarget {
                    host: "second.fixture.invalid".into(),
                    ..target.clone()
                };
                let conn = cx.new(|cx| FileConn::new(&target, None, None, cx));
                conn.update(cx, |conn, cx| {
                    conn.attach_test_channels(
                        Arc::new(LocalSftp {
                            program: program.into(),
                            root: other_dir.clone(),
                        }),
                        cx,
                    )
                });
                cx.new(|cx| FilesPanel::new(conn, &target, None, Default::default(), None, cx))
            });
            wait(cx, |cx| {
                cx.read(|cx| right_panel.read(cx).editor_files(cx).is_some())
            });
            let open_compare = |cx: &mut VisualTestContext, right: &Path| {
                workspace.update_in(cx, |ws, window, cx| {
                    ws.open_file_comparison(
                        [
                            panel
                                .read(cx)
                                .comparison_file(root.join(name).display().to_string()),
                            right_panel
                                .read(cx)
                                .comparison_file(right.display().to_string()),
                        ],
                        window,
                        cx,
                    );
                    let Tab::FileComparison(view) = &ws.tabs[ws.active] else {
                        panic!("comparison must be an independent tab");
                    };
                    view.clone()
                })
            };
            let comparison = open_compare(cx, &other);
            wait(cx, |cx| {
                comparison.read_with(cx, |view, _| view.test_position().is_some())
            });
            assert_eq!(
                comparison.read_with(cx, |view, _| view.test_position()),
                Some((Some(0), 2))
            );
            let headers = |cx: &mut VisualTestContext| {
                assert!(cx.debug_bounds("comparison-left-source").is_some());
                assert!(cx.debug_bounds("comparison-right-source").is_some());
                assert_eq!(
                    comparison.read_with(cx, |view, _| view.labels()),
                    [
                        format!("fixture@fixture.invalid · {}", root.join(name).display()),
                        format!("fixture@second.fixture.invalid · {}", other.display()),
                    ],
                );
            };
            headers(cx);
            assert!(cx.debug_bounds("remote-save").is_none());
            let click = |cx: &mut VisualTestContext, selector: &'static str| {
                let at = cx.debug_bounds(selector).unwrap().center();
                cx.simulate_click(at, gpui::Modifiers::none());
                cx.run_until_parked();
            };
            click(cx, "remote-diff-next");
            assert_eq!(
                comparison.read_with(cx, |view, _| view.test_position()),
                Some((Some(1), 2))
            );
            click(cx, "remote-diff-next");
            assert_eq!(
                comparison.read_with(cx, |view, _| view.test_position()),
                Some((Some(1), 2))
            );
            click(cx, "remote-diff-previous");
            assert_eq!(
                comparison.read_with(cx, |view, _| view.test_position()),
                Some((Some(0), 2))
            );

            click(cx, "remote-compare-show-files");
            headers(cx);
            assert!(cx.debug_bounds("remote-compare-show-diff").is_some());
            comparison.read_with(cx, |view, cx| {
                let [left, right] = view.test_full_files().unwrap();
                assert!(!left.read(cx).is_editable() && !right.read(cx).is_editable());
                assert_eq!(left.read(cx).value().as_ref(), original);
                assert_eq!(right.read(cx).value().as_ref(), other_text);
            });
            close(cx);
            cx.run_until_parked();
            assert_eq!(open(cx), editor);
            assert_eq!(input.read_with(cx, |s, _| s.value().to_string()), edited);
            assert!(editor.read_with(cx, |e, cx| e.dirty(cx)));
            assert_eq!(std::fs::read_to_string(&other).unwrap(), other_text);

            let binary = root.join("binary.dat");
            std::fs::write(&binary, b"binary\0data").unwrap();
            let rejected = open_compare(cx, &binary);
            wait(cx, |cx| {
                rejected.read_with(cx, |view, _| view.test_error().is_some())
            });
            assert_eq!(
                rejected
                    .read_with(cx, |view, _| view.test_error())
                    .as_deref(),
                Some("1: Binary")
            );
            close(cx);
            cx.run_until_parked();
            assert_eq!(open(cx), editor);

            let disconnected = open_compare(cx, &other);
            wait(cx, |cx| {
                disconnected.read_with(cx, |view, _| view.test_position().is_some())
            });
            let conn = right_panel.read_with(cx, |p, _| p.connection().clone());
            conn.update(cx, |conn, cx| conn.disconnect(cx));
            cx.run_until_parked();
            click(cx, "remote-compare-reload");
            assert_eq!(
                disconnected
                    .read_with(cx, |view, _| view.test_error())
                    .as_deref(),
                Some("1: Disconnected")
            );
            assert!(cx.read(|cx| panel.read(cx).editor_files(cx).is_some()));
            close(cx);
            cx.run_until_parked();
            assert_eq!(open(cx), editor);
        }
        let mixed = "mixed.yaml";
        std::fs::write(root.join(mixed), "a: 1\r\nb: 2\nc: 3").unwrap();
        let read_only = workspace.update_in(cx, |ws, window, cx| {
            ws.open_remote_editor_at_line(panel.clone(), path, mixed, 3, window, cx);
            let Tab::Editor(editor) = &ws.tabs[ws.active] else {
                panic!("expected an editor tab");
            };
            editor.clone()
        });
        wait(cx, |cx| !read_only.read_with(cx, |e, _| e.busy()));
        read_only.read_with(cx, |editor, cx| {
            let state = editor.test_input().read(cx);
            assert!(!state.is_editable());
            assert_eq!(state.cursor_position().line, 2);
            assert_eq!(state.value().as_ref(), "a: 1\nb: 2\nc: 3");
        });
        close(cx);
        cx.run_until_parked();
        assert_eq!(open(cx), editor);
        close(cx);
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
        assert_eq!(workspace.read_with(cx, |ws, _| ws.tabs.len()), 2);
        close(cx);
        cx.simulate_prompt_answer("Discard");
        cx.run_until_parked();
        assert_eq!(workspace.read_with(cx, |ws, _| ws.tabs.len()), 1);
        assert_eq!(std::fs::read_to_string(root.join(name)).unwrap(), original);
    }
}
