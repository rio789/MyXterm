//! EDIT-104. Read-only comparison of saved bytes at equal offsets.
use super::{ComparisonSource, ReadProblem};
use crate::{
    i18n::text,
    theme::{self, c, color},
    workspace::{ButtonKind, Workspace},
};
use gpui::{
    App, Context, FocusHandle, Focusable, IntoElement, Render, ScrollHandle, ScrollStrategy,
    Styled, Task, UniformListScrollHandle, Window, div, prelude::*, px, uniform_list,
};
use gpui_component::scroll::ScrollableElement;
use jettyterm_compare_core::hex::{BYTES_PER_ROW, HexComparison};
use jettyterm_compare_ui::hex::{HexRowStyle, SIDE_WIDTH, render_row};
use std::ops::Range;

enum State {
    Loading,
    Error(usize, ReadProblem),
    Ready(HexComparison),
}

pub(crate) struct HexCompareView {
    files: [ComparisonSource; 2],
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    horizontal: ScrollHandle,
    state: State,
    selected: Option<usize>,
    task: Option<Task<()>>,
}

fn side_title(side: usize, cx: &App) -> String {
    if side == 0 {
        text(cx, "remote-merge-left", "Left")
    } else {
        text(cx, "remote-merge-right", "Right")
    }
}

impl HexCompareView {
    pub(crate) fn new(files: [ComparisonSource; 2], cx: &mut Context<Self>) -> Self {
        let mut view = Self {
            files,
            focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            horizontal: ScrollHandle::new(),
            state: State::Loading,
            selected: None,
            task: None,
        };
        view.load(cx);
        view
    }

    pub(crate) fn title(&self, cx: &App) -> String {
        let [left, right] = self.files.each_ref().map(ComparisonSource::name);
        format!(
            "{} · {left} ↔ {right}",
            text(cx, "hex-compare-title", "Hex comparison")
        )
    }

    pub(crate) fn hosts(&self, cx: &App) -> String {
        let [left, right] = self.files.each_ref().map(|source| source.host(cx));
        if left == right {
            left
        } else {
            format!("{left} ↔ {right}")
        }
    }

    pub(crate) fn environment(&self) -> Option<&str> {
        self.files
            .iter()
            .filter_map(ComparisonSource::environment)
            .find(|env| jettyterm_sessions::is_prod_env(env))
            .or_else(|| self.files.iter().find_map(ComparisonSource::environment))
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        self.selected = None;
        self.state = State::Loading;
        self.scroll = UniformListScrollHandle::new();
        let [left, right] = self.files.each_ref().map(|source| source.start(cx));
        match (left, right) {
            (Ok(left), Ok(right)) => {
                self.task = Some(cx.spawn(async move |this, cx| {
                    let result = blocking::unblock(move || {
                        let (left, _) = left.read_bytes().map_err(|err| (0, err))?;
                        let (right, _) = right.read_bytes().map_err(|err| (1, err))?;
                        Ok::<_, (usize, ReadProblem)>(HexComparison::new([left, right]))
                    })
                    .await;
                    let _ = this.update(cx, |view, cx| {
                        match result {
                            Ok(diff) => {
                                view.state = State::Ready(diff);
                                view.jump(0);
                            }
                            Err((side, err)) => view.state = State::Error(side, err),
                        }
                        view.task = None;
                        cx.notify();
                    });
                }));
            }
            (Err(err), _) => self.state = State::Error(0, err),
            (_, Err(err)) => self.state = State::Error(1, err),
        }
        cx.notify();
    }

    fn jump(&mut self, index: usize) {
        if let State::Ready(diff) = &self.state
            && let Some(range) = diff.difference(index)
        {
            self.selected = Some(index);
            self.scroll
                .scroll_to_item(range.start / BYTES_PER_ROW, ScrollStrategy::Top);
        }
    }

    fn selection(&self, diff: &HexComparison) -> Option<Range<usize>> {
        self.selected.and_then(|index| diff.difference(index))
    }

    fn side_header(&self, side: usize, cx: &App) -> gpui::Div {
        let source = &self.files[side];
        let label = source.label(cx);
        div()
            .w(px(SIDE_WIDTH))
            .flex_grow(1.)
            .flex_shrink_0()
            .min_w_0()
            .px_2()
            .py_1()
            .border_r_1()
            .border_color(c(color::SEPARATOR))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .flex_none()
                            .text_color(c(color::TEXT_SECONDARY))
                            .child(side_title(side, cx)),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .id(("hex-source-path", side))
                            .tooltip(crate::files_panel::tip(label.clone(), &[]))
                            .child(label),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .text_color(c(color::TEXT_SECONDARY))
                    .child(
                        div()
                            .w(px(66.))
                            .child(text(cx, "hex-compare-offset", "Offset")),
                    )
                    .child(
                        div()
                            .w(px(224.))
                            .child(text(cx, "hex-compare-hex", "Hexadecimal")),
                    )
                    .child(div().ml_2().child("ASCII")),
            )
    }

    #[cfg(all(test, target_os = "macos"))]
    pub(crate) fn test_horizontal(&self) -> &ScrollHandle {
        &self.horizontal
    }

    #[cfg(all(test, target_os = "macos"))]
    pub(crate) fn test_problem(&self, cx: &App) -> Option<(usize, String)> {
        match &self.state {
            State::Error(side, problem) => Some((*side, problem.label(cx))),
            _ => None,
        }
    }

    #[cfg(all(test, target_os = "macos"))]
    pub(crate) fn test_selection(&self) -> Option<Range<usize>> {
        match &self.state {
            State::Ready(diff) => self.selection(diff),
            _ => None,
        }
    }
}

impl Focusable for HexCompareView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for HexCompareView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (count, status) = match &self.state {
            State::Loading => (0, text(cx, "remote-compare-loading", "Reading both files…")),
            State::Error(side, problem) => (
                0,
                format!(
                    "{} · {} · {}",
                    side_title(*side, cx),
                    self.files[*side].label(cx),
                    problem.label(cx)
                ),
            ),
            State::Ready(diff) => (
                diff.row_count(),
                match (self.selected, self.selection(diff)) {
                    (Some(index), Some(range)) => text(
                        cx,
                        "hex-compare-position",
                        "Difference $index of $total · 0x$offset",
                    )
                    .replace("$index", &(index + 1).to_string())
                    .replace("$total", &diff.difference_count().to_string())
                    .replace("$offset", &format!("{:08X}", range.start)),
                    _ => text(cx, "folder-compare-equal", "No differences found."),
                },
            ),
        };
        let total = match &self.state {
            State::Ready(diff) => diff.difference_count(),
            _ => 0,
        };
        let active_theme = theme::theme();
        let role = |color| gpui::rgb(theme::resolve(active_theme, color));
        let row_style = HexRowStyle {
            font_family: theme::MONO_FONT.into(),
            background: role(color::APP),
            selected_row_background: role(color::SURFACE),
            foreground: role(color::TEXT),
            offset_foreground: role(color::TEXT_SECONDARY),
            separator: role(color::SEPARATOR),
            changed_foreground: role(color::WARN),
            changed_background: role(color::RAISED),
            selected_foreground: role(color::ON_ACCENT),
            selected_background: role(color::ACCENT_FILL),
        };
        let previous = self.selected.and_then(|i| i.checked_sub(1));
        let next = self.selected.map(|i| i + 1).filter(|&i| i < total);
        div()
            .id("hex-compare-view")
            .track_focus(&self.focus)
            .size_full()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(c(color::APP))
            .text_color(c(color::TEXT))
            .child(
                div()
                    .px_2()
                    .py_1()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .items_center()
                    .children(
                        [
                            (
                                "hex-previous",
                                "hex-compare-previous",
                                "Previous difference",
                                previous,
                            ),
                            ("hex-next", "hex-compare-next", "Next difference", next),
                        ]
                        .map(|(id, key, fallback, target)| {
                            let label = text(cx, key, fallback);
                            if let Some(index) = target {
                                Workspace::button_kind(id, "", label, ButtonKind::Secondary)
                                    .debug_selector(move || id.into())
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        view.jump(index);
                                        cx.notify();
                                    }))
                                    .into_any_element()
                            } else {
                                div()
                                    .px_2()
                                    .text_color(c(color::TEXT_TERTIARY))
                                    .child(label)
                                    .into_any_element()
                            }
                        }),
                    )
                    .when(!matches!(self.state, State::Loading), |d| {
                        d.child(
                            Workspace::button_kind(
                                "hex-reload",
                                "",
                                text(cx, "hex-compare-reload", "Reload files"),
                                ButtonKind::Ghost,
                            )
                            .on_click(cx.listener(|view, _, _, cx| view.load(cx))),
                        )
                    }),
            )
            .child(
                div()
                    .px_2()
                    .py_1()
                    .text_color(c(color::TEXT_SECONDARY))
                    .child(status),
            )
            .child(
                div()
                    .id("hex-scroll-frame")
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .flex()
                    .child(
                        div()
                            .id("hex-horizontal")
                            .flex_1()
                            .min_h_0()
                            .min_w_0()
                            .overflow_x_scroll()
                            .track_scroll(&self.horizontal)
                            .child(
                                div()
                                    .min_w(px(SIDE_WIDTH * 2.))
                                    .size_full()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div().flex().bg(c(color::SURFACE)).children(
                                            [0, 1].map(|side| self.side_header(side, cx)),
                                        ),
                                    )
                                    .when(count > 0, |d| {
                                        d.child(
                                            div()
                                                .id("hex-vertical")
                                                .relative()
                                                .flex_1()
                                                .min_h_0()
                                                .overflow_hidden()
                                                .vertical_scrollbar(&self.scroll)
                                                .child(
                                                    uniform_list(
                                                        "hex-bytes",
                                                        count,
                                                        cx.processor(
                                                            move |view, range: Range<usize>, _, _| {
                                                                if let State::Ready(diff) =
                                                                    &view.state
                                                                {
                                                                    let selection = view.selection(diff);
                                                                    range
                                                                        .map(|row| {
                                                                            render_row(diff, row, selection.as_ref(), &row_style)
                                                                        })
                                                                        .collect()
                                                                } else {
                                                                    Vec::new()
                                                                }
                                                            },
                                                        ),
                                                    )
                                                    .track_scroll(&self.scroll)
                                                    .size_full(),
                                                ),
                                        )
                                    }),
                            ),
                    )
                    .horizontal_scrollbar(&self.horizontal),
            )
    }
}
