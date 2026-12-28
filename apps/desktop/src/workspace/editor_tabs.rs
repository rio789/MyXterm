use super::*;
use crate::remote_editor::{
    CloseApproved, CloseCancelled,
    standalone::{ComparisonPathsChanged, ComparisonSource},
};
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
    approved_comparisons: HashMap<EntityId, u64>,
}

impl Workspace {
    pub(super) fn open_folder_comparison(
        &mut self,
        roots: [FolderRoot; 2],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_folder_comparison_with_rules(roots, None, window, cx);
    }

    pub(super) fn open_folder_comparison_with_rules(
        &mut self,
        roots: [FolderRoot; 2],
        rules: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = cx.new(|cx| FolderCompareView::new(roots, window, cx));
        cx.subscribe_in(
            &view,
            window,
            |ws, _, event: &crate::folder_compare::OpenDifference, window, cx| {
                ws.open_comparison_sources(event.0.clone(), window, cx);
            },
        )
        .detach();
        cx.subscribe_in(
            &view,
            window,
            |ws, _, event: &crate::folder_compare::OpenHexDifference, window, cx| {
                ws.note_hex_from_folder(&event.0, cx);
                ws.open_hex_comparison(event.0.clone(), window, cx);
            },
        )
        .detach();
        let at = self.active + 1;
        self.tabs.insert(at, Tab::FolderComparison(view));
        self.activate(at, window, cx);
        if let (Some(rules), Tab::FolderComparison(view)) = (rules, &self.tabs[at]) {
            view.update(cx, |view, cx| view.compare_with_rules(rules, window, cx));
        }
    }

    pub(super) fn open_hex_comparison(
        &mut self,
        files: [ComparisonSource; 2],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = cx.new(|cx| HexCompareView::new(files, cx));
        let at = self.active + 1;
        self.tabs.insert(at, Tab::HexComparison(view));
        self.activate(at, window, cx);
    }

    pub(super) fn open_file_comparison(
        &mut self,
        files: [ComparisonFile; 2],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_comparison_sources(files.map(ComparisonSource::Sftp), window, cx);
    }

    pub(super) fn open_comparison_sources(
        &mut self,
        files: [ComparisonSource; 2],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = cx.new(|cx| RemoteComparison::new(files, window, cx));
        cx.subscribe(&view, |_, _, _: &ComparisonPathsChanged, cx| cx.notify())
            .detach();
        let workspace = cx.entity().downgrade();
        let id = view.entity_id();
        view.update(cx, |view, cx| {
            view.start_change_watch(window, cx, move |cx| {
                workspace.upgrade().is_some_and(|workspace| {
                    let workspace = workspace.read(cx);
                    matches!(workspace.tabs.get(workspace.active), Some(Tab::FileComparison(view)) if view.entity_id() == id)
                })
            });
        });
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
                && v.read(cx).panel().is_some_and(|p| p.read(cx).connection() == conn))
        }) {
            i
        } else {
            let editor = cx.new(|cx| RemoteEditor::new(panel, dir.into(), name.into(), window, cx));
            self.insert_editor(editor, window, cx)
        };
        if let (Some(line), Tab::Editor(editor)) = (line, &self.tabs[at]) {
            editor.update(cx, |editor, cx| editor.jump_to_line(line, cx));
        }
        self.activate(at, window, cx);
    }

    fn insert_editor(
        &mut self,
        editor: Entity<RemoteEditor>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> usize {
        cx.observe(&editor, |_, _, cx| cx.notify()).detach();
        cx.subscribe_in(&editor, window, Self::editor_close_approved)
            .detach();
        cx.subscribe_in(&editor, window, Self::editor_close_cancelled)
            .detach();
        let at = self.active + 1;
        self.tabs.insert(at, Tab::Editor(editor));
        at
    }

    pub(super) fn open_local_editor_at_line(
        &mut self,
        path: &std::path::Path,
        line: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(full), Some(dir), Some(name)) = (
            path.to_str(),
            path.parent().and_then(std::path::Path::to_str),
            path.file_name().and_then(std::ffi::OsStr::to_str),
        ) else {
            return;
        };
        if !path.is_absolute() {
            return;
        }
        let at = if let Some(at) = self.tabs.iter().position(|tab| {
            matches!(tab, Tab::Editor(editor) if editor.read(cx).panel().is_none()
                && editor.read(cx).path() == full)
        }) {
            at
        } else {
            let editor = cx.new(|cx| {
                RemoteEditor::new_local(dir.into(), name.into(), full.into(), window, cx)
            });
            self.insert_editor(editor, window, cx)
        };
        if let Tab::Editor(editor) = &self.tabs[at] {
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
        self.tabs.iter().any(|tab| match tab {
            Tab::Editor(v) => v.read(cx).busy() || v.read(cx).dirty(cx),
            Tab::FileComparison(v) => v.read(cx).busy() || v.read(cx).dirty(),
            _ => false,
        })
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
                    approved_comparisons: HashMap::new(),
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
                v.read(cx)
                    .panel()
                    .filter(|p| closing_connections.contains(&p.read(cx).connection()))
                    .map(|_| i)
            }));
            indices.sort_unstable();
            indices.dedup();
        }
        for &index in &indices {
            if let Tab::FileComparison(comparison) = &self.tabs[index] {
                let state = comparison.read(cx);
                if state.busy() {
                    self.activate(index, window, cx);
                    return;
                }
                let id = comparison.entity_id();
                let generation = state.generation();
                if state.dirty() && plan.approved_comparisons.get(&id) != Some(&generation) {
                    let comparison = comparison.clone();
                    self.activate(index, window, cx);
                    let prompt = comparison
                        .update(cx, |view, cx| view.open_discard_close_dialog(window, cx));
                    self.editor_close = Some(plan);
                    cx.spawn_in(window, async move |this, cx| {
                        let confirmed = prompt.await.unwrap_or(false);
                        let _ = this.update_in(cx, |ws, window, cx| {
                            if let Some(mut plan) = ws.editor_close.take()
                                && confirmed
                            {
                                plan.approved_comparisons.insert(id, generation);
                                ws.advance_editor_close(plan, window, cx);
                            }
                            cx.notify();
                        });
                    })
                    .detach();
                    return;
                }
            }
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

    #[cfg(target_os = "macos")]
    #[test]
    fn local_folder_search_opens_and_reuses_the_editor() {
        super::super::hosts_ui_tests::in_profile(
            "workspace::editor_tabs::tests::local_folder_search_profile",
        );
    }

    #[cfg(target_os = "macos")]
    #[gpui::test]
    #[ignore = "runs in an isolated profile through local_folder_search_opens_and_reuses_the_editor"]
    fn local_folder_search_profile(cx: &mut TestAppContext) {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap();
        let folder = root.join("sub");
        std::fs::create_dir(&folder).unwrap();
        let path = folder.join("config.yaml");
        let original = b"head: fixture\r\nport: 8032\r\nend: test\r\n";
        std::fs::write(&path, original).unwrap();
        std::fs::write(folder.join("ignored.txt"), original).unwrap();
        cx.executor().allow_parking();
        cx.update(|cx| crate::remote_editor::init(cx));
        let (workspace, cx) = super::super::hosts_ui_tests::open(cx, 0);
        let commander = workspace.update_in(cx, |ws, window, cx| {
            crate::i18n::change_language_in_memory(crate::i18n::Language::SimplifiedChinese, cx);
            ws.open_local(window, cx);
            let Tab::Terminal(terminal) = &ws.tabs[ws.active] else {
                panic!("missing terminal")
            };
            let source = terminal.pane().view.downgrade();
            let target = crate::connect::SshTarget {
                host: "fixture.invalid".into(),
                ..Default::default()
            };
            let connection = cx.new(|cx| FileConn::new(&target, None, None, cx));
            let commander = ws.make_commander(connection, source, "fixture".into(), window, cx);
            commander.update(cx, |cmd, cx| cmd.test_local_folder(&root, cx));
            ws.tabs.push(Tab::Commander(commander.clone()));
            ws.activate(ws.tabs.len() - 1, window, cx);
            assert_eq!(
                ws.tabs[ws.active].tool_title(cx),
                "双栏文件管理器 · fixture.invalid"
            );
            commander
        });
        wait(cx, |cx| cx.debug_bounds("cmd-local-find").is_some());
        let click = |cx: &mut VisualTestContext, selector: &'static str| {
            let point = cx.debug_bounds(selector).expect(selector).center();
            cx.simulate_click(point, gpui::Modifiers::none());
            cx.run_until_parked();
        };
        click(cx, "cmd-local-find");
        cx.simulate_input("port: 80[0-9]+");
        click(cx, "sftp-find-filename");
        cx.simulate_input("*.yaml");
        click(cx, "sftp-find-regex");
        click(cx, "sftp-find-start");
        wait(cx, |cx| cx.debug_bounds("sftp-find-result-0").is_some());
        assert!(cx.debug_bounds("sftp-find-result-1").is_none());
        click(cx, "sftp-find-result-0");
        let active_editor = |cx: &mut VisualTestContext| {
            workspace.read_with(cx, |ws, _| match &ws.tabs[ws.active] {
                Tab::Editor(editor) => editor.clone(),
                _ => panic!("expected local editor"),
            })
        };
        let editor = active_editor(cx);
        wait(cx, |cx| !editor.read_with(cx, |editor, _| editor.busy()));
        let state = editor.read_with(cx, |editor, cx| {
            assert!(editor.panel().is_none());
            assert_eq!(editor.path(), path.to_str().unwrap());
            assert_eq!(editor.source_label(cx), "这台计算机");
            editor.test_input().clone()
        });
        assert_eq!(
            state.read_with(cx, |state, _| state.cursor_position().line),
            1
        );
        state.update_in(cx, |state, window, cx| {
            state.set_value("head: changed\nport: 8033\nend: test\n", window, cx);
        });
        workspace.update_in(cx, |ws, window, cx| {
            let at = ws
                .tabs
                .iter()
                .position(|tab| matches!(tab, Tab::Commander(v) if v == &commander))
                .unwrap();
            ws.activate(at, window, cx);
        });
        cx.run_until_parked();
        click(cx, "sftp-find-result-0");
        assert_eq!(active_editor(cx), editor);
        assert!(editor.read_with(cx, |editor, cx| editor.dirty(cx)));
        assert_eq!(
            state.read_with(cx, |state, _| state.cursor_position().line),
            1
        );
        assert_eq!(
            state.read_with(cx, |state, _| state.value().to_string()),
            "head: changed\nport: 8033\nend: test\n"
        );
        assert_eq!(std::fs::read(&path).unwrap(), original);
        click(cx, "remote-save");
        wait(cx, |cx| !editor.read_with(cx, |editor, _| editor.busy()));
        assert!(!editor.read_with(cx, |editor, cx| editor.dirty(cx)));
        assert_eq!(
            std::fs::read(&path).unwrap(),
            b"head: changed\r\nport: 8033\r\nend: test\r\n"
        );
        state.update_in(cx, |state, window, cx| {
            state.set_value("head: unsaved\nport: 8034\n", window, cx);
        });
        let disk_change = b"head: changed outside\r\nport: 8035\r\n";
        std::fs::write(&path, disk_change).unwrap();
        click(cx, "remote-save");
        wait(cx, |cx| !editor.read_with(cx, |editor, _| editor.busy()));
        assert!(editor.read_with(cx, |editor, cx| editor.dirty(cx)));
        assert_eq!(std::fs::read(&path).unwrap(), disk_change);
        click(cx, "editor-local-review");
        wait(cx, |cx| {
            cx.debug_bounds("remote-overwrite").is_some()
                && !editor.read_with(cx, |editor, _| editor.busy())
        });
        assert_eq!(
            state.read_with(cx, |state, _| state.value().to_string()),
            "head: unsaved\nport: 8034\n"
        );
        workspace.update_in(cx, |ws, _, cx| {
            crate::i18n::change_language_in_memory(crate::i18n::Language::English, cx);
            let tab = ws
                .tabs
                .iter()
                .find(|tab| matches!(tab, Tab::Commander(v) if v == &commander))
                .expect("the same Commander tab remains open");
            assert_eq!(tab.tool_title(cx), "Commander · fixture.invalid");
        });
        assert_eq!(
            editor.read_with(cx, |editor, cx| editor.source_label(cx)),
            "This computer"
        );
        assert_eq!(std::fs::read(&path).unwrap(), disk_change);
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn commander_opens_local_remote_folder_comparison() {
        super::super::hosts_ui_tests::in_profile(
            "workspace::editor_tabs::tests::folder_comparison_profile",
        );
    }

    #[cfg(target_os = "macos")]
    #[gpui::test]
    #[ignore = "runs in an isolated profile via commander_opens_local_remote_folder_comparison"]
    fn folder_comparison_profile(cx: &mut TestAppContext) {
        use jettyterm_files::FolderDifferenceKind::*;
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap();
        let left = root.join("local");
        let right = root.join("remote");
        std::fs::create_dir_all(left.join("nested")).unwrap();
        std::fs::create_dir_all(right.join("nested")).unwrap();
        std::fs::write(left.join("nested/config.yaml"), "port: 8000").unwrap();
        std::fs::write(right.join("nested/config.yaml"), "port: 9000").unwrap();
        std::fs::write(left.join("only-local"), "local").unwrap();
        std::fs::write(right.join("only-remote"), "remote").unwrap();
        std::fs::write(left.join("ignore.log"), "ignore").unwrap();
        std::fs::create_dir(left.join("type")).unwrap();
        std::fs::write(right.join("type"), "file").unwrap();
        cx.executor().allow_parking();
        cx.update(|cx| crate::remote_editor::init(cx));
        let (workspace, cx) = super::super::hosts_ui_tests::open(cx, 0);
        let right_conn = workspace.update_in(cx, |ws, window, cx| {
            crate::i18n::change_language_in_memory(crate::i18n::Language::SimplifiedChinese, cx);
            ws.open_local(window, cx);
            let Tab::Terminal(terminal) = &ws.tabs[ws.active] else {
                panic!("terminal")
            };
            let source = terminal.pane().view.downgrade();
            let target = crate::connect::SshTarget {
                host: "folder.test".into(),
                ..Default::default()
            };
            let conn = cx.new(|cx| FileConn::new(&target, None, None, cx));
            conn.update(cx, |conn, cx| {
                conn.attach_test_channels(
                    Arc::new(LocalSftp {
                        program: "/usr/libexec/sftp-server".into(),
                        root: right.clone(),
                    }),
                    cx,
                )
            });
            let commander = ws.make_commander(conn.clone(), source, "fixture".into(), window, cx);
            commander.update(cx, |cmd, cx| cmd.test_local_folder(&left, cx));
            ws.tabs.push(Tab::Commander(commander));
            ws.activate(ws.tabs.len() - 1, window, cx);
            conn
        });
        let click = |cx: &mut VisualTestContext, id: &'static str| {
            let at = cx.debug_bounds(id).expect(id).center();
            cx.simulate_click(at, gpui::Modifiers::none());
            cx.run_until_parked();
        };
        wait(cx, |cx| cx.debug_bounds("cmd-compare-folders").is_some());
        click(cx, "cmd-compare-folders");
        let view = workspace.read_with(cx, |ws, cx| {
            let Tab::FolderComparison(view) = &ws.tabs[ws.active] else {
                panic!("folder comparison")
            };
            assert_eq!(ws.tab_title(&ws.tabs[ws.active], cx), "比较目录");
            assert_eq!(view.read(cx).hosts(cx), "本地 · folder.test");
            view.clone()
        });
        assert!(cx.debug_bounds("folder-compare-root-0").is_some());
        assert!(cx.debug_bounds("folder-compare-root-1").is_some());
        cx.simulate_input("*.log");
        click(cx, "folder-compare-start");
        wait(cx, |cx| {
            view.read_with(cx, |view, _| view.test_result().is_some())
        });
        view.read_with(cx, |view, _| {
            let result = view.test_result().unwrap();
            assert!(!result.incomplete);
            assert_eq!(
                result
                    .rows
                    .iter()
                    .map(|row| (row.path.as_str(), row.kind))
                    .collect::<Vec<_>>(),
                vec![
                    ("nested/config.yaml", Content),
                    ("only-local", LeftOnly),
                    ("only-remote", RightOnly),
                    ("type", Type)
                ]
            );
        });
        let active_diff = |cx: &VisualTestContext| {
            workspace.read_with(cx, |ws, _| {
                let Tab::FileComparison(diff) = &ws.tabs[ws.active] else {
                    panic!("file comparison")
                };
                diff.clone()
            })
        };
        let expect_diff = |cx: &mut VisualTestContext, left_host: &str| {
            let diff = active_diff(cx);
            wait(cx, |cx| {
                diff.read_with(cx, |view, _| view.test_position().is_some())
            });
            assert_eq!(
                diff.read_with(cx, |view, _| view.test_position()),
                Some((Some(0), 1)),
            );
            assert_eq!(
                diff.read_with(cx, |diff, cx| diff.labels(cx)),
                [
                    format!(
                        "{left_host} · {}",
                        left.join("nested/config.yaml").display()
                    ),
                    format!(
                        "folder.test · {}",
                        right.join("nested/config.yaml").display()
                    ),
                ]
            );
            diff.read_with(cx, |diff, cx| {
                let [a, b] = diff.test_full_files().unwrap();
                assert_eq!(a.read(cx).value().as_ref(), "port: 8000");
                assert_eq!(b.read(cx).value().as_ref(), "port: 9000");
            });
            assert!(cx.debug_bounds("remote-save").is_none());
            diff
        };
        assert!(cx.debug_bounds("folder-compare-open-1").is_none());
        assert!(cx.debug_bounds("folder-compare-open-2").is_none());
        assert!(cx.debug_bounds("folder-compare-open-3").is_none());
        click(cx, "folder-compare-path-0");
        workspace.read_with(cx, |ws, _| {
            assert!(matches!(&ws.tabs[ws.active], Tab::FolderComparison(open) if open == &view));
        });
        click(cx, "folder-compare-open-0");
        let local_diff = expect_diff(cx, "本地");
        workspace.update_in(cx, |ws, window, cx| {
            crate::i18n::change_language_in_memory(crate::i18n::Language::English, cx);
            assert!(local_diff.read(cx).labels(cx)[0].starts_with("Local · "));
            let index = ws
                .tabs
                .iter()
                .position(|tab| matches!(tab, Tab::FolderComparison(open) if open == &view))
                .unwrap();
            ws.activate(index, window, cx);
            assert_eq!(ws.tab_title(&ws.tabs[ws.active], cx), "Compare folders");
            assert_eq!(view.read(cx).hosts(cx), "Local · folder.test");
            assert_eq!(view.read(cx).test_result().unwrap().rows.len(), 4);
        });
        let second_conn = workspace.update_in(cx, |_, _, cx| {
            let target = crate::connect::SshTarget {
                host: "second-folder.test".into(),
                ..Default::default()
            };
            let conn = cx.new(|cx| FileConn::new(&target, None, None, cx));
            conn.update(cx, |conn, cx| {
                conn.attach_test_channels(
                    Arc::new(LocalSftp {
                        program: "/usr/libexec/sftp-server".into(),
                        root: left.clone(),
                    }),
                    cx,
                )
            });
            conn
        });
        wait(cx, |cx| {
            second_conn.read_with(cx, |conn, _| conn.files().is_some())
        });
        let remote_view = workspace.update_in(cx, |ws, window, cx| {
            ws.open_folder_comparison(
                [
                    FolderRoot::remote(left.display().to_string(), &second_conn, cx),
                    FolderRoot::remote(right.display().to_string(), &right_conn, cx),
                ],
                window,
                cx,
            );
            let Tab::FolderComparison(view) = &ws.tabs[ws.active] else {
                panic!("folder comparison")
            };
            assert_eq!(view.read(cx).hosts(cx), "second-folder.test · folder.test");
            view.clone()
        });
        cx.simulate_input("*.log");
        click(cx, "folder-compare-start");
        wait(cx, |cx| {
            remote_view.read_with(cx, |view, _| view.test_result().is_some())
        });
        let paths = |view: &Entity<FolderCompareView>, cx: &VisualTestContext| {
            view.read_with(cx, |view, _| {
                let result = view.test_result().unwrap();
                assert!(!result.incomplete);
                result
                    .rows
                    .iter()
                    .map(|row| (row.path.clone(), row.kind))
                    .collect::<Vec<_>>()
            })
        };
        assert_eq!(paths(&view, cx), paths(&remote_view, cx));
        let position = cx.debug_bounds("folder-compare-path-0").unwrap().center();
        for click_count in 1..=2 {
            cx.simulate_event(gpui::MouseDownEvent {
                button: gpui::MouseButton::Left,
                position,
                click_count,
                modifiers: gpui::Modifiers::none(),
                first_mouse: false,
            });
            cx.simulate_event(gpui::MouseUpEvent {
                button: gpui::MouseButton::Left,
                position,
                click_count,
                modifiers: gpui::Modifiers::none(),
            });
        }
        cx.run_until_parked();
        let diff = expect_diff(cx, "second-folder.test");

        let expect_error = |cx: &mut VisualTestContext, prefix: &str| {
            click(cx, "remote-compare-reload");
            wait(cx, |cx| {
                diff.read_with(cx, |view, _| view.test_error().is_some())
            });
            assert!(diff.read_with(cx, |view, _| view.test_error().unwrap().starts_with(prefix)));
        };
        assert_eq!(
            std::fs::read(left.join("nested/config.yaml")).unwrap(),
            b"port: 8000"
        );
        assert_eq!(
            std::fs::read(right.join("nested/config.yaml")).unwrap(),
            b"port: 9000"
        );
        let path = right.join("nested/config.yaml");
        std::fs::write(&path, b"a\0b").unwrap();
        expect_error(cx, "1: Binary");
        std::fs::remove_file(&path).unwrap();
        expect_error(cx, "1: Engine(");
        let local_path = left.join("nested/config.yaml");
        std::fs::write(&path, b"port: 9000").unwrap();
        let activate_folder = |cx: &mut VisualTestContext, folder: &Entity<FolderCompareView>| {
            workspace.update_in(cx, |ws, window, cx| {
                let index = ws
                    .tabs
                    .iter()
                    .position(|tab| matches!(tab, Tab::FolderComparison(open) if open == folder))
                    .unwrap();
                ws.activate(index, window, cx);
            });
            cx.run_until_parked();
        };
        let expect_copy =
            |cx: &mut VisualTestContext, folder: &Entity<FolderCompareView>, message: &str| {
                wait(cx, |cx| {
                    folder.read_with(cx, |view, cx| {
                        let status = view.test_copy_status(cx);
                        if message.is_empty() {
                            status.is_empty()
                        } else {
                            status.contains(message)
                        }
                    })
                });
            };
        let prompt = |cx: &mut VisualTestContext, button, from: String, to: String| {
            click(cx, button);
            wait(cx, |cx| cx.has_pending_prompt());
            let (title, detail) = cx.pending_prompt().unwrap();
            assert!(
                title.contains("Overwrite") || title.contains("覆盖"),
                "{title}"
            );
            assert!(
                detail.find(&from).unwrap() < detail.find(&to).unwrap(),
                "{detail}"
            );
        };
        let local = || format!("Local · {}", local_path.display());
        let second = || format!("second-folder.test · {}", local_path.display());
        let remote = || format!("folder.test · {}", path.display());
        let other_rows = paths(&view, cx)[1..].to_vec();

        activate_folder(cx, &view);
        assert!(cx.debug_bounds("folder-copy-1-0").is_none());
        assert!(cx.debug_bounds("folder-copy-3-1").is_none());
        prompt(cx, "folder-copy-0-0", remote(), local());
        assert_eq!(std::fs::read(&local_path).unwrap(), b"port: 8000");
        cx.simulate_prompt_answer("Cancel");
        expect_copy(cx, &view, "");
        assert_eq!(std::fs::read(&local_path).unwrap(), b"port: 8000");

        prompt(cx, "folder-copy-0-0", remote(), local());
        std::fs::write(&local_path, b"port: 8001").unwrap();
        cx.simulate_prompt_answer("Overwrite file");
        expect_copy(cx, &view, "A file changed during review");
        assert_eq!(std::fs::read(&local_path).unwrap(), b"port: 8001");

        prompt(cx, "folder-copy-0-0", remote(), local());
        std::fs::write(&path, b"port: 9001").unwrap();
        cx.simulate_prompt_answer("Overwrite file");
        expect_copy(cx, &view, "A file changed during review");
        assert_eq!(std::fs::read(&local_path).unwrap(), b"port: 8001");

        prompt(cx, "folder-copy-0-0", remote(), local());
        cx.simulate_prompt_answer("Overwrite file");
        expect_copy(cx, &view, "Both files now match");
        assert_eq!(std::fs::read(&local_path).unwrap(), b"port: 9001");
        assert_eq!(paths(&view, cx), other_rows);

        std::fs::write(&local_path, b"local\0binary").unwrap();
        click(cx, "folder-compare-start");
        wait(cx, |cx| {
            view.read_with(cx, |view, _| view.test_result().is_some())
        });
        prompt(cx, "folder-copy-0-1", local(), remote());
        cx.simulate_prompt_answer("Overwrite file");
        expect_copy(cx, &view, "Both files now match");
        assert_eq!(std::fs::read(&path).unwrap(), b"local\0binary");
        assert_eq!(paths(&view, cx), other_rows);

        let create_prompt = |cx: &mut VisualTestContext, button, from: String, to: String| {
            click(cx, button);
            wait(cx, |cx| cx.has_pending_prompt());
            let (title, detail) = cx.pending_prompt().unwrap();
            assert!(title.contains("missing destination"), "{title}");
            assert!(
                detail.find(&from).unwrap() < detail.find(&to).unwrap(),
                "{detail}"
            );
        };
        let only_local = left.join("only-local");
        let missing_remote = right.join("only-local");
        let only_remote = right.join("only-remote");
        let missing_local = left.join("only-remote");
        let copy_right = |cx: &mut VisualTestContext| {
            create_prompt(
                cx,
                "folder-copy-0-1",
                format!("Local · {}", only_local.display()),
                format!("folder.test · {}", missing_remote.display()),
            );
        };
        assert!(cx.debug_bounds("folder-copy-0-0").is_none());
        assert!(cx.debug_bounds("folder-copy-1-1").is_none());
        copy_right(cx);
        cx.simulate_prompt_answer("Cancel");
        expect_copy(cx, &view, "");
        assert!(!missing_remote.exists());

        copy_right(cx);
        std::fs::write(&missing_remote, b"do not overwrite").unwrap();
        cx.simulate_prompt_answer("Copy file");
        expect_copy(cx, &view, "A file changed during review");
        assert_eq!(std::fs::read(&missing_remote).unwrap(), b"do not overwrite");
        assert_eq!(paths(&view, cx), other_rows);
        std::fs::remove_file(&missing_remote).unwrap();

        copy_right(cx);
        std::os::unix::fs::symlink("absent-link-target", &missing_remote).unwrap();
        cx.simulate_prompt_answer("Copy file");
        expect_copy(cx, &view, "A file changed during review");
        assert!(
            std::fs::symlink_metadata(&missing_remote)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert!(!right.join("absent-link-target").exists());
        std::fs::remove_file(&missing_remote).unwrap();

        copy_right(cx);
        std::fs::write(&only_local, b"changed source").unwrap();
        cx.simulate_prompt_answer("Copy file");
        expect_copy(cx, &view, "A file changed during review");
        assert!(!missing_remote.exists());

        std::fs::write(&only_local, b"local\0binary").unwrap();
        copy_right(cx);
        cx.simulate_prompt_answer("Copy file");
        expect_copy(cx, &view, "Both files now match");
        assert_eq!(std::fs::read(&missing_remote).unwrap(), b"local\0binary");
        assert_eq!(paths(&view, cx), other_rows[1..]);

        let copy_left = |cx: &mut VisualTestContext| {
            create_prompt(
                cx,
                "folder-copy-0-0",
                format!("folder.test · {}", only_remote.display()),
                format!("Local · {}", missing_local.display()),
            );
        };
        copy_left(cx);
        std::fs::write(&missing_local, b"do not overwrite either").unwrap();
        cx.simulate_prompt_answer("Copy file");
        expect_copy(cx, &view, "A file changed during review");
        assert_eq!(
            std::fs::read(&missing_local).unwrap(),
            b"do not overwrite either"
        );
        std::fs::remove_file(&missing_local).unwrap();

        copy_left(cx);
        cx.simulate_prompt_answer("Copy file");
        expect_copy(cx, &view, "Both files now match");
        assert_eq!(std::fs::read(&missing_local).unwrap(), b"remote");
        assert_eq!(paths(&view, cx), other_rows[2..]);
        // Restore the fixture for the independent remote-to-remote scan below.
        std::fs::remove_file(&missing_remote).unwrap();
        std::fs::remove_file(&missing_local).unwrap();

        std::fs::write(&local_path, b"port: 8000").unwrap();
        activate_folder(cx, &remote_view);
        workspace.update_in(cx, |_, _, cx| {
            crate::i18n::change_language_in_memory(crate::i18n::Language::SimplifiedChinese, cx);
        });
        prompt(cx, "folder-copy-0-1", second(), remote());
        cx.simulate_prompt_answer("覆盖文件");
        expect_copy(cx, &remote_view, "两个文件现在一致");
        assert_eq!(std::fs::read(&path).unwrap(), b"port: 8000");
        assert_eq!(paths(&remote_view, cx), other_rows);

        click(cx, "folder-copy-0-1");
        wait(cx, |cx| cx.has_pending_prompt());
        let (title, detail) = cx.pending_prompt().unwrap();
        assert!(title.contains("缺失"));
        assert!(detail.contains(&format!("second-folder.test · {}", only_local.display())));
        assert!(detail.contains(&format!("folder.test · {}", missing_remote.display())));
        cx.simulate_prompt_answer("复制文件");
        expect_copy(cx, &remote_view, "两个文件现在一致");
        assert_eq!(std::fs::read(&missing_remote).unwrap(), b"local\0binary");
        assert_eq!(paths(&remote_view, cx), other_rows[1..]);
        std::fs::remove_file(&missing_remote).unwrap();

        std::fs::write(&path, b"port: 9000").unwrap();
        click(cx, "folder-compare-start");
        wait(cx, |cx| {
            remote_view.read_with(cx, |view, _| view.test_result().is_some())
        });
        prompt(cx, "folder-copy-0-1", second(), remote());
        // Rebinding the same FileConn must not authorize the pending overwrite on its new worker.
        right_conn.update(cx, |conn, cx| {
            conn.disconnect(cx);
            conn.attach_test_channels(
                Arc::new(LocalSftp {
                    program: "/usr/libexec/sftp-server".into(),
                    root: right.clone(),
                }),
                cx,
            );
        });
        wait(cx, |cx| {
            right_conn.read_with(cx, |conn, _| conn.files().is_some())
        });
        cx.simulate_prompt_answer("覆盖文件");
        expect_copy(cx, &remote_view, "无法确认复制成功");
        assert_eq!(std::fs::read(&path).unwrap(), b"port: 9000");

        let delete_prompt = |cx: &mut VisualTestContext, button, side, label: String| {
            click(cx, button);
            wait(cx, |cx| cx.has_pending_prompt());
            let (title, detail) = cx.pending_prompt().unwrap();
            assert!(title.contains("永久删除"));
            assert_eq!(detail, format!("{side}\n{label}"));
        };
        delete_prompt(cx, "folder-delete-0-1", "右侧", remote());
        right_conn.update(cx, |conn, cx| {
            conn.disconnect(cx);
            conn.attach_test_channels(
                Arc::new(LocalSftp {
                    program: "/usr/libexec/sftp-server".into(),
                    root: right.clone(),
                }),
                cx,
            );
        });
        wait(cx, |cx| {
            right_conn.read_with(cx, |conn, _| conn.files().is_some())
        });
        cx.simulate_prompt_answer("删除文件");
        expect_copy(cx, &remote_view, "文件连接已断开或已重新建立");
        assert_eq!(std::fs::read(&path).unwrap(), b"port: 9000");

        delete_prompt(cx, "folder-delete-0-1", "右侧", remote());
        cx.simulate_prompt_answer("取消");
        expect_copy(cx, &remote_view, "");
        assert_eq!(std::fs::read(&path).unwrap(), b"port: 9000");
        delete_prompt(cx, "folder-delete-0-1", "右侧", remote());
        std::fs::write(&path, b"port: 9001").unwrap();
        cx.simulate_prompt_answer("删除文件");
        expect_copy(cx, &remote_view, "所选文件在确认期间发生了变化");
        assert_eq!(std::fs::read(&path).unwrap(), b"port: 9001");
        delete_prompt(cx, "folder-delete-0-1", "右侧", remote());
        let mut before_delete = paths(&remote_view, cx);
        before_delete[0].1 = jettyterm_files::FolderDifferenceKind::LeftOnly;
        cx.simulate_prompt_answer("删除文件");
        expect_copy(cx, &remote_view, "文件已删除");
        assert!(!path.exists());
        assert_eq!(std::fs::read(&local_path).unwrap(), b"port: 8000");
        assert_eq!(paths(&remote_view, cx), before_delete);
        remote_view.read_with(cx, |view, _| {
            let row = &view.test_result().unwrap().rows[0];
            assert_eq!(row.kind, jettyterm_files::FolderDifferenceKind::LeftOnly);
            assert_eq!(row.missing_file_target, Some(1));
            assert_eq!(row.deletable, [true, false]);
        });

        activate_folder(cx, &view);
        click(cx, "folder-compare-start");
        wait(cx, |cx| {
            view.read_with(cx, |view, _| view.test_result().is_some())
        });
        let before_delete = paths(&view, cx);
        let row = before_delete
            .iter()
            .position(|(path, _)| path == "only-local")
            .unwrap();
        let button = [
            "folder-delete-0-0",
            "folder-delete-1-0",
            "folder-delete-2-0",
            "folder-delete-3-0",
            "folder-delete-4-0",
        ][row];
        delete_prompt(
            cx,
            button,
            "左侧",
            format!("本地 · {}", only_local.display()),
        );
        cx.simulate_prompt_answer("删除文件");
        expect_copy(cx, &view, "文件已删除");
        assert!(!only_local.exists());
        assert_eq!(
            paths(&view, cx),
            before_delete
                .into_iter()
                .filter(|(path, _)| path != "only-local")
                .collect::<Vec<_>>()
        );

        right_conn.update(cx, |conn, cx| conn.disconnect(cx));
        workspace.update_in(cx, |ws, window, cx| {
            let index = ws
                .tabs
                .iter()
                .position(|tab| matches!(tab, Tab::FileComparison(open) if open == &diff))
                .unwrap();
            ws.activate(index, window, cx);
        });
        cx.run_until_parked();
        expect_error(cx, "1: Disconnected");
    }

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
        cx.update(|window, cx| {
            window.replace_root(cx, |window, cx| {
                gpui_component::Root::new(workspace.clone(), window, cx)
            });
        });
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
                    comparison.read_with(cx, |view, cx| view.labels(cx)),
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
            let click_overview = |cx: &mut VisualTestContext, at: f32| {
                let rail = cx.debug_bounds("remote-diff-overview").unwrap();
                cx.simulate_click(
                    gpui::point(rail.center().x, rail.top() + rail.size.height * at),
                    gpui::Modifiers::none(),
                );
                cx.run_until_parked();
            };
            let viewport = |cx: &mut VisualTestContext| {
                comparison
                    .read_with(cx, |view, _| view.test_overview_viewport())
                    .unwrap()
            };
            let rail = cx.debug_bounds("remote-diff-overview").unwrap();
            let left_header = cx.debug_bounds("comparison-left-source").unwrap();
            assert!(rail.size.width < gpui::px(30.) && rail.top() >= left_header.bottom());
            let initial = viewport(cx);
            cx.simulate_event(gpui::ScrollEvent {
                position: gpui::point(rail.right() + gpui::px(40.), rail.center().y),
                delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(-340.))),
                ..Default::default()
            });
            cx.run_until_parked();
            assert!(viewport(cx).start > initial.start);

            click_overview(cx, 0.01);
            assert_eq!(viewport(cx).start, initial.start);
            click_overview(cx, 0.99);
            assert!(viewport(cx).start > initial.start);
            assert_eq!(
                comparison.read_with(cx, |view, _| view.test_position()),
                Some((Some(1), 2))
            );
            click_overview(cx, 0.01);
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

            click(cx, "remote-diff-filter-changes");
            click(cx, "remote-diff-next");
            assert_eq!(
                comparison.read_with(cx, |view, _| view.test_position()),
                Some((Some(1), 2))
            );
            click(cx, "remote-diff-filter-equal");
            assert!(cx.debug_bounds("remote-diff-next").is_none());
            click_overview(cx, 0.99);
            assert!(cx.debug_bounds("remote-diff-previous").is_some());
            assert_eq!(
                comparison.read_with(cx, |view, _| view.test_position()),
                Some((Some(1), 2))
            );
            click(cx, "remote-diff-previous");
            assert_eq!(
                comparison.read_with(cx, |view, _| view.test_position()),
                Some((Some(0), 2))
            );
            click(cx, "remote-diff-filter-all");

            let ordered = comparison.read_with(cx, |view, cx| view.labels(cx));
            click(cx, "remote-compare-swap");
            assert_eq!(
                comparison.read_with(cx, |view, cx| view.labels(cx)),
                [ordered[1].clone(), ordered[0].clone()]
            );
            click(cx, "remote-compare-show-files");
            comparison.read_with(cx, |view, cx| {
                let [left, right] = view.test_full_files().unwrap();
                assert_eq!(left.read(cx).value().as_ref(), other_text);
                assert_eq!(right.read(cx).value().as_ref(), original);
            });
            click(cx, "remote-compare-reload");
            wait(cx, |cx| {
                comparison.read_with(cx, |view, _| view.test_position().is_some())
            });
            click(cx, "remote-compare-show-files");
            comparison.read_with(cx, |view, cx| {
                let [left, right] = view.test_full_files().unwrap();
                assert_eq!(left.read(cx).value().as_ref(), other_text);
                assert_eq!(right.read(cx).value().as_ref(), original);
            });
            click(cx, "remote-compare-swap");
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

            let merging = open_compare(cx, &other);
            wait(cx, |cx| {
                merging.read_with(cx, |view, _| view.test_position().is_some())
            });
            click(cx, "remote-diff-filter-changes");
            click(cx, "remote-merge-block-0-0");
            wait(cx, |cx| merging.read_with(cx, |view, _| view.dirty()));
            assert_eq!(std::fs::read_to_string(root.join(name)).unwrap(), original);
            click_overview(cx, 0.01);
            assert_eq!(
                merging.read_with(cx, |view, _| view.test_position()),
                Some((Some(0), 1))
            );
            click(cx, "remote-merge-undo");
            wait(cx, |cx| merging.read_with(cx, |view, _| !view.dirty()));
            assert_eq!(
                merging.read_with(cx, |view, _| view.test_position()),
                Some((Some(0), 2))
            );

            click_overview(cx, 0.99);
            assert_eq!(
                merging.read_with(cx, |view, _| view.test_position()),
                Some((Some(1), 2))
            );
            click_overview(cx, 0.01);
            click(cx, "remote-merge-block-0-1");
            wait(cx, |cx| merging.read_with(cx, |view, _| view.dirty()));
            assert_eq!(std::fs::read_to_string(&other).unwrap(), other_text);
            click(cx, "remote-compare-swap");
            click_overview(cx, 0.99);
            assert_eq!(
                merging.read_with(cx, |view, _| view.test_position()),
                Some((Some(0), 1))
            );
            click(cx, "remote-merge-save-left");
            assert!(cx.debug_bounds("compare-save-dialog").is_none());
            wait(cx, |cx| merging.read_with(cx, |view, _| !view.dirty()));
            let saved = std::fs::read_to_string(&other).unwrap();
            assert_eq!(saved.lines().next(), original.lines().next());
            assert!(saved.ends_with("last: different"));
            assert_eq!(std::fs::read_to_string(root.join(name)).unwrap(), original);

            click(cx, "remote-merge-block-0-0");
            wait(cx, |cx| merging.read_with(cx, |view, _| view.dirty()));
            std::fs::write(&other, "external edit\n").unwrap();
            cx.simulate_keystrokes("cmd-s");
            assert!(cx.debug_bounds("compare-save-dialog").is_none());
            wait(cx, |cx| {
                merging.read_with(cx, |view, _| view.test_merge_conflict())
            });
            assert!(merging.read_with(cx, |view, _| view.dirty()));
            assert_eq!(std::fs::read_to_string(&other).unwrap(), "external edit\n");
            click(cx, "remote-compare-reload");
            cx.simulate_prompt_answer("Cancel");
            cx.run_until_parked();
            assert!(merging.read_with(cx, |view, _| view.dirty()));
            let assert_draft_open = |cx: &mut VisualTestContext| {
                assert!(cx.debug_bounds("compare-discard-dialog").is_none());
                assert!(merging.read_with(cx, |view, _| view.dirty()));
                workspace.read_with(cx, |ws, _| {
                    assert!(ws.editor_close.is_none());
                    assert!(
                        matches!(&ws.tabs[ws.active], Tab::FileComparison(view) if view == &merging)
                    );
                });
            };
            close(cx);
            cx.run_until_parked();
            click(cx, "compare-discard-dialog-cancel");
            assert_draft_open(cx);
            close(cx);
            cx.run_until_parked();
            assert!(cx.debug_bounds("compare-discard-dialog").is_some());
            cx.simulate_keystrokes("escape");
            cx.run_until_parked();
            assert_draft_open(cx);
            close(cx);
            cx.run_until_parked();
            click(cx, "compare-discard-dialog-confirm");
            workspace.read_with(cx, |ws, _| {
                assert!(
                    !ws.tabs
                        .iter()
                        .any(|tab| matches!(tab, Tab::FileComparison(view) if view == &merging))
                );
            });
            assert_eq!(std::fs::read_to_string(&other).unwrap(), "external edit\n");
            assert_eq!(std::fs::read_to_string(root.join(name)).unwrap(), original);
            assert_eq!(open(cx), editor);
            std::fs::write(&other, &other_text).unwrap();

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
            click(cx, "remote-compare-swap");
            let conn = right_panel.read_with(cx, |p, _| p.connection().clone());
            conn.update(cx, |conn, cx| conn.disconnect(cx));
            cx.run_until_parked();
            click(cx, "remote-compare-reload");
            assert_eq!(
                disconnected
                    .read_with(cx, |view, _| view.test_error())
                    .as_deref(),
                Some("0: Disconnected")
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
