use std::{ops::Range, path::PathBuf, rc::Rc};

use gpui::{
    App, Context, Entity, ExternalPaths, IntoElement, ParentElement as _, Render, ScrollHandle,
    ScrollStrategy, Styled, UniformListScrollHandle, Window, div, prelude::*, px, uniform_list,
};
use gpui_component::{
    ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _,
    button::{Button, ButtonVariants as _},
    input::{Input, InputState},
};

use crate::model::{Mode, Request, ResultView};
use jettyterm_compare_core::{folder::FolderDifferenceKind, hex::BYTES_PER_ROW};

struct Outcome {
    request: Request,
    result: Result<Rc<ResultView>, String>,
}

pub struct CompareWindow {
    mode: Mode,
    paths: [Option<PathBuf>; 2],
    ignore: Entity<InputState>,
    pending: bool,
    picking: bool,
    notice: Option<&'static str>,
    outcome: Option<Outcome>,
    parent: Option<Outcome>,
    selected: usize,
    scroll: UniformListScrollHandle,
    horizontal: ScrollHandle,
}

impl CompareWindow {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            mode: Mode::Text,
            paths: Default::default(),
            ignore: cx.new(|cx| InputState::new(window, cx).placeholder(".git, *.log")),
            pending: false,
            picking: false,
            notice: None,
            outcome: None,
            parent: None,
            selected: 0,
            scroll: UniformListScrollHandle::new(),
            horizontal: ScrollHandle::new(),
        }
    }

    fn locked(&self) -> bool {
        self.picking || self.pending
    }

    fn set_path(&mut self, side: usize, path: PathBuf, cx: &mut Context<Self>) {
        self.notice = None;
        self.outcome = None;
        self.parent = None;
        self.paths[side] = Some(path);
        cx.notify();
    }

    fn pick(&mut self, side: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.locked() {
            return;
        }
        let is_folder = self.mode == Mode::Folder;
        self.picking = true;
        cx.notify();
        let picker = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: !is_folder,
            directories: is_folder,
            multiple: false,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = picker.await;
            let _ = this.update_in(cx, |view, _, cx| {
                view.picking = false;
                match result {
                    Ok(Ok(Some(paths))) => {
                        if let [path] = paths.as_slice() {
                            view.set_path(side, path.clone(), cx);
                        }
                    }
                    Ok(Err(_)) | Err(_) => view.notice = Some("Could not open the file picker."),
                    Ok(Ok(None)) => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn reset_scroll(&mut self) {
        self.selected = 0;
        self.scroll = UniformListScrollHandle::new();
        self.horizontal = ScrollHandle::new();
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        let [Some(left), Some(right)] = self.paths.clone() else {
            return;
        };
        self.parent = None;
        self.load(
            Request {
                mode: self.mode,
                paths: [left, right],
                ignore: self.ignore.read(cx).value().to_string(),
                relative: None,
            },
            cx,
        );
    }

    fn load(&mut self, request: Request, cx: &mut Context<Self>) {
        self.notice = None;
        self.pending = true;
        self.outcome = None;
        self.reset_scroll();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let request_for_load = request.clone();
            let result = blocking::unblock(move || request_for_load.load()).await;
            let _ = this.update(cx, |view, cx| {
                view.pending = false;
                view.outcome = Some(Outcome {
                    request,
                    result: result.map(Rc::new),
                });
                view.jump(0);
                cx.notify();
            });
        })
        .detach();
    }

    fn drill(&mut self, mode: Mode, path: String, cx: &mut Context<Self>) {
        if self.locked() {
            return;
        }
        let Some(parent) = self.outcome.take() else {
            return;
        };
        let mut request = parent.request.clone();
        request.mode = mode;
        request.relative = Some(path);
        self.parent = Some(parent);
        self.load(request, cx);
    }

    fn back(&mut self, cx: &mut Context<Self>) {
        self.outcome = self.parent.take();
        self.reset_scroll();
        cx.notify();
    }

    fn jump(&mut self, index: usize) {
        let Some(result) = self
            .outcome
            .as_ref()
            .and_then(|outcome| outcome.result.as_ref().ok())
        else {
            return;
        };
        let row = match result.as_ref() {
            ResultView::Text(diff) => diff.changes().get(index).map(|range| range.start),
            ResultView::Hex(diff) => diff
                .difference(index)
                .map(|range| range.start / BYTES_PER_ROW),
            ResultView::Folder(_) => None,
        };
        if let Some(row) = row {
            self.selected = index;
            self.scroll.scroll_to_item(row, ScrollStrategy::Top);
        }
    }

    fn source(&self, side: usize, cx: &Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let idle = if self.mode == Mode::Folder {
            "Drop a folder here"
        } else {
            "Drop a file here"
        };
        let tint = theme.accent;
        let border = theme.border;
        let active = theme.primary;
        div()
            .id(("source", side))
            .debug_selector(move || {
                if side == 0 {
                    "left-source".into()
                } else {
                    "right-source".into()
                }
            })
            .flex_1()
            .min_w_0()
            .border_1()
            .border_color(border)
            .rounded_md()
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .when(!self.locked(), |view| {
                view.drag_over::<ExternalPaths>(move |view, _, _, _| {
                    view.bg(tint).border_color(active)
                })
                .on_drop(cx.listener(
                    move |view, files: &ExternalPaths, _, cx| {
                        if view.locked() {
                            return;
                        }
                        match files.paths() {
                            [path] => view.set_path(side, path.clone(), cx),
                            _ => {
                                view.notice = Some("Drop one item onto each side.");
                                cx.notify();
                            }
                        }
                    },
                ))
            })
            .child(if side == 0 { "Left" } else { "Right" })
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .truncate()
                    .child(
                        self.paths[side]
                            .as_ref()
                            .map_or_else(|| idle.to_owned(), |p| p.display().to_string()),
                    ),
            )
            .child(
                Button::new(("browse", side))
                    .outline()
                    .label("Browse…")
                    .disabled(self.locked())
                    .on_click(cx.listener(move |view, _, window, cx| view.pick(side, window, cx))),
            )
    }

    fn heading(&self, titles: [String; 2], cx: &App) -> impl IntoElement {
        let color = cx.theme().border;
        let [left, right] = titles;
        div()
            .flex()
            .flex_none()
            .border_b_1()
            .border_color(color)
            .bg(cx.theme().muted)
            .children(
                [left, right]
                    .into_iter()
                    .enumerate()
                    .map(move |(side, path)| {
                        div()
                            .flex_1()
                            .min_w_0()
                            .px_3()
                            .py_2()
                            .truncate()
                            .when(side == 0, |view| view.border_r_1().border_color(color))
                            .child(format!(
                                "{} · {path}",
                                if side == 0 { "Left" } else { "Right" }
                            ))
                    }),
            )
    }

    fn navigation(&self, count: usize, cx: &Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .p_2()
            .child(if count == 0 {
                "Files are identical".into()
            } else {
                format!("Difference {} of {count}", self.selected + 1)
            })
            .child(
                Button::new("previous")
                    .small()
                    .outline()
                    .label("Previous")
                    .disabled(self.selected == 0)
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.jump(view.selected.saturating_sub(1));
                        cx.notify();
                    })),
            )
            .child(
                Button::new("next")
                    .small()
                    .outline()
                    .label("Next")
                    .disabled(self.selected + 1 >= count)
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.jump(view.selected + 1);
                        cx.notify();
                    })),
            )
    }

    fn text_row(
        &self,
        diff: &jettyterm_compare_core::text::Comparison,
        index: usize,
        cx: &App,
    ) -> gpui::Div {
        use jettyterm_compare_ui::text::{TextCellStyle, cell};
        let row = diff.rows()[index];
        let changes = diff.character_changes(row);
        let theme = cx.theme();
        let style = TextCellStyle {
            wrap: false,
            horizontal: None,
            minor: row.minor.then(|| theme.accent_foreground.into()),
            added: theme.green.into(),
            removed: theme.red.into(),
            gutter: theme.muted_foreground.into(),
            no_final_newline: "No final newline".into(),
        };
        let selected = diff
            .changes()
            .get(self.selected)
            .is_some_and(|change| change.contains(&index));
        div()
            .w_full()
            .flex()
            .h(px(23.))
            .bg(if selected {
                theme.accent
            } else {
                theme.background
            })
            .children(
                [row.local, row.remote]
                    .into_iter()
                    .enumerate()
                    .map(|(side, line)| {
                        cell(
                            diff.side(side).unwrap(),
                            line,
                            row.changed,
                            side == 1,
                            &changes[side],
                            &style,
                        )
                        .when(side == 1, |view| {
                            view.border_l_1().border_color(theme.border)
                        })
                    }),
            )
    }

    fn hex_row(
        &self,
        diff: &jettyterm_compare_core::hex::HexComparison,
        index: usize,
        cx: &App,
    ) -> gpui::Div {
        use jettyterm_compare_ui::hex::{HexRowStyle, render_row};
        let theme = cx.theme();
        render_row(
            diff,
            index,
            diff.difference(self.selected).as_ref(),
            &HexRowStyle {
                font_family: "Menlo".into(),
                background: theme.background.into(),
                selected_row_background: theme.accent.into(),
                foreground: theme.foreground.into(),
                offset_foreground: theme.muted_foreground.into(),
                separator: theme.border.into(),
                changed_foreground: theme.danger.into(),
                changed_background: theme.red_light.into(),
                selected_foreground: theme.primary_foreground.into(),
                selected_background: theme.primary.into(),
            },
        )
    }

    fn folder_row(
        &self,
        diff: &jettyterm_compare_core::folder::FolderDifference,
        index: usize,
        cx: &Context<Self>,
    ) -> gpui::Div {
        let kind = match diff.kind {
            FolderDifferenceKind::LeftOnly => "Left only",
            FolderDifferenceKind::RightOnly => "Right only",
            FolderDifferenceKind::Content => "Content differs",
            FolderDifferenceKind::Type => "Type differs",
            FolderDifferenceKind::Unverified => "Unverified",
        };
        let path = diff.path.clone();
        let hex_path = path.clone();
        div()
            .w_full()
            .flex()
            .h(px(36.))
            .items_center()
            .gap_2()
            .px_3()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                div()
                    .w(px(138.))
                    .flex_none()
                    .text_color(cx.theme().muted_foreground)
                    .child(kind),
            )
            .child(div().flex_1().min_w_0().truncate().child(path.clone()))
            .when(diff.regular_file_pair, |row| {
                row.child(
                    Button::new(("open-text", index))
                        .small()
                        .outline()
                        .label("Compare text")
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.drill(Mode::Text, path.clone(), cx)
                        })),
                )
                .child(
                    Button::new(("open-hex", index))
                        .small()
                        .outline()
                        .label("Compare hex")
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.drill(Mode::Hex, hex_path.clone(), cx)
                        })),
                )
            })
    }

    fn results(&self, outcome: &Outcome, cx: &Context<Self>) -> impl IntoElement {
        let titles = outcome
            .request
            .labels()
            .map(|path| path.display().to_string());
        let body = match &outcome.result {
            Err(error) => div()
                .p_4()
                .text_color(cx.theme().danger)
                .child(error.clone()),
            Ok(result) => {
                let data = result.clone();
                let (rows, nav, horizontal) = match data.as_ref() {
                    ResultView::Text(diff) => {
                        (diff.rows().len(), Some(diff.changes().len()), false)
                    }
                    ResultView::Hex(diff) => {
                        (diff.row_count(), Some(diff.difference_count()), true)
                    }
                    ResultView::Folder(diff) => (diff.rows.len(), None, false),
                };
                let list = uniform_list(
                    "comparison-rows",
                    rows,
                    cx.processor(move |this, range: Range<usize>, _, cx| {
                        range
                            .map(|index| match data.as_ref() {
                                ResultView::Text(diff) => this.text_row(diff, index, cx),
                                ResultView::Hex(diff) => this.hex_row(diff, index, cx),
                                ResultView::Folder(diff) => {
                                    this.folder_row(&diff.rows[index], index, cx)
                                }
                            })
                            .collect::<Vec<_>>()
                    }),
                )
                .track_scroll(&self.scroll)
                .size_full();

                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .when_some(nav, |view, count| view.child(self.navigation(count, cx)))
                    .when(matches!(result.as_ref(), ResultView::Folder(_)), |view| {
                        let ResultView::Folder(diff) = result.as_ref() else {
                            unreachable!()
                        };
                        view.child(div().flex_none().p_2().child(if diff.incomplete {
                            format!("Incomplete scan · {} differences found", rows)
                        } else if rows == 0 {
                            "Folders are identical".into()
                        } else {
                            format!("{rows} differences")
                        }))
                    })
                    .child(
                        div()
                            .id("rows-frame")
                            .flex_1()
                            .min_h_0()
                            .min_w_0()
                            .when(horizontal, |view| {
                                view.overflow_x_scroll().track_scroll(&self.horizontal)
                            })
                            .when(!horizontal, |view| view.overflow_hidden())
                            .child(
                                div()
                                    .h_full()
                                    .w_full()
                                    .when(horizontal, |view| view.min_w(px(880.)))
                                    .when(nav.is_some(), |view| view.font_family("Menlo"))
                                    .child(list),
                            ),
                    )
            }
        };
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(self.heading(titles, cx))
            .child(body)
    }
}

impl Render for CompareWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let locked = self.locked();
        let selecting = self.outcome.is_none() && self.parent.is_none() && !self.pending;
        let mut root = div()
            .size_full()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_between()
                    .px_4()
                    .py_3()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(div().font_semibold().child("JettyCompare"))
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(cx.theme().muted_foreground)
                                    .child("Local comparison · Read only"),
                            ),
                    )
                    .when(!selecting && !self.pending, |bar| {
                        bar.child(
                            div()
                                .flex()
                                .gap_2()
                                .child(Button::new("reload").outline().label("Reload").on_click(
                                    cx.listener(|view, _, _, cx| {
                                        if let Some(request) = view
                                            .outcome
                                            .as_ref()
                                            .map(|outcome| outcome.request.clone())
                                        {
                                            view.load(request, cx);
                                        }
                                    }),
                                ))
                                .child(
                                    Button::new("back")
                                        .outline()
                                        .label(if self.parent.is_some() {
                                            "Back to folder results"
                                        } else {
                                            "Change sources"
                                        })
                                        .on_click(cx.listener(|view, _, _, cx| view.back(cx))),
                                ),
                        )
                    }),
            );
        if selecting {
            root =
                root.child(
                    div()
                        .p_4()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .child(div().flex().gap_2().children(
                            Mode::ALL.into_iter().enumerate().map(|(index, mode)| {
                                let button = Button::new(("mode", index))
                                    .label(mode.label())
                                    .disabled(locked);
                                let button = if mode == self.mode {
                                    button.primary()
                                } else {
                                    button.outline()
                                };
                                button.on_click(cx.listener(move |view, _, _, cx| {
                                    view.mode = mode;
                                    view.notice = None;
                                    cx.notify();
                                }))
                            }),
                        ))
                        .child(
                            div()
                                .flex()
                                .gap_3()
                                .child(self.source(0, cx))
                                .child(self.source(1, cx)),
                        )
                        .when(self.mode == Mode::Folder, |panel| {
                            panel.child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child("Ignore patterns")
                                    .child(Input::new(&self.ignore)),
                            )
                        })
                        .child(
                            div()
                                .flex()
                                .gap_2()
                                .child(
                                    Button::new("compare")
                                        .primary()
                                        .label("Compare")
                                        .disabled(locked || self.paths.iter().any(Option::is_none))
                                        .on_click(cx.listener(|view, _, _, cx| view.start(cx))),
                                )
                                .child(
                                    Button::new("swap")
                                        .outline()
                                        .label("Swap sides")
                                        .disabled(locked || self.paths.iter().all(Option::is_none))
                                        .on_click(cx.listener(|view, _, _, cx| {
                                            view.paths.swap(0, 1);
                                            cx.notify();
                                        })),
                                ),
                        ),
                );
        }
        root.when(self.pending, |root| {
            root.child(div().p_4().child("Comparing…"))
        })
        .when_some(self.notice, |root, notice| {
            root.child(div().px_4().text_color(cx.theme().danger).child(notice))
        })
        .when_some(self.outcome.as_ref(), |root, outcome| {
            root.child(self.results(outcome, cx))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{FileDropEvent, TestAppContext, VisualTestContext};
    use std::{
        fs,
        time::{Duration, Instant},
    };

    struct Harness {
        view: Entity<CompareWindow>,
        root: Entity<gpui_component::Root>,
    }

    impl Render for Harness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.root.clone()
        }
    }

    #[gpui::test]
    fn drops_use_the_intended_side_and_folder_result_survives_drill_down(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let paths = [root.join("left"), root.join("right")];
        for (path, content) in paths.iter().zip(["original", "modified"]) {
            fs::create_dir(path).unwrap();
            fs::write(path.join("test.txt"), content).unwrap();
        }

        cx.executor().allow_parking();
        cx.update(gpui_component::init);
        let (harness, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| CompareWindow::new(window, cx));
            let root = cx.new(|cx| gpui_component::Root::new(view.clone(), window, cx));
            Harness { view, root }
        });
        let view = harness.read_with(cx, |harness, _| harness.view.clone());
        view.update_in(cx, |view, _, cx| {
            view.mode = Mode::Folder;
            cx.notify();
        });
        cx.run_until_parked();

        let drop_at = |cx: &mut VisualTestContext, selector, paths: Vec<PathBuf>| {
            let position = cx.debug_bounds(selector).unwrap().center();
            cx.simulate_event(FileDropEvent::Entered {
                position,
                paths: ExternalPaths(paths.into_iter().collect()),
            });
            cx.simulate_event(FileDropEvent::Pending { position });
            cx.simulate_event(FileDropEvent::Submit { position });
            cx.simulate_event(FileDropEvent::Ended);
            cx.run_until_parked();
        };
        drop_at(cx, "left-source", paths.to_vec());
        assert!(view.read_with(cx, |view, _| view.paths.iter().all(Option::is_none)));
        drop_at(cx, "left-source", vec![paths[0].clone()]);
        drop_at(cx, "right-source", vec![paths[1].clone()]);
        assert_eq!(
            view.read_with(cx, |view, _| view.paths.clone()),
            paths.clone().map(Some)
        );

        let wait = |cx: &mut VisualTestContext| {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                cx.run_until_parked();
                if !view.read_with(cx, |view, _| view.pending) {
                    break;
                }
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(5));
            }
        };

        view.update_in(cx, |view, _, cx| view.start(cx));
        wait(cx);
        let original = view.read_with(cx, |view, _| {
            view.outcome
                .as_ref()
                .unwrap()
                .result
                .as_ref()
                .unwrap()
                .clone()
        });
        let ResultView::Folder(folder) = original.as_ref() else {
            panic!()
        };
        assert_eq!(folder.rows.len(), 1);
        assert!(folder.rows[0].regular_file_pair);
        for mode in [Mode::Text, Mode::Hex] {
            view.update_in(cx, |view, _, cx| {
                view.drill(mode, folder.rows[0].path.clone(), cx)
            });
            wait(cx);
            view.update_in(cx, |view, _, cx| {
                let result = view.outcome.as_ref().unwrap().result.as_ref().unwrap();
                assert!(matches!(
                    (mode, result.as_ref()),
                    (Mode::Text, ResultView::Text(_)) | (Mode::Hex, ResultView::Hex(_))
                ));
                view.back(cx);
                assert!(Rc::ptr_eq(
                    &original,
                    view.outcome.as_ref().unwrap().result.as_ref().unwrap()
                ));
            });
        }
    }
}
