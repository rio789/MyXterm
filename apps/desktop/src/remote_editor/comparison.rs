//! EDIT-002. Align one local buffer and one reviewed remote snapshot.
use super::*;
use gpui::{
    ListAlignment, ListOffset, ListState, ScrollStrategy, UniformListScrollHandle, list,
    uniform_list,
};
pub(super) use jettyterm_compare_core::text::Comparison;
use jettyterm_compare_core::text::{Row, Side};
use std::{ops::Range, rc::Rc};

mod horizontal;
mod overview;
use horizontal::HorizontalScroll;
use overview::Overview;

const CONTEXT_LINES: usize = 3;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum RowFilter {
    #[default]
    All,
    Changes,
    Equal,
    Context,
    Minor,
}

impl RowFilter {
    const CHOICES: [(Self, &'static str, &'static str); 5] = [
        (Self::All, "remote-diff-filter-all", "All lines"),
        (
            Self::Changes,
            "remote-diff-filter-changes",
            "Differences only",
        ),
        (Self::Equal, "remote-diff-filter-equal", "Matching lines"),
        (
            Self::Context,
            "remote-diff-filter-context",
            "Context (3 lines)",
        ),
        (Self::Minor, "remote-diff-filter-minor", "Minor differences"),
    ];
}

trait ComparisonRows {
    fn visible_rows(&self, filter: RowFilter) -> Vec<usize>;
}

impl ComparisonRows for Comparison {
    fn visible_rows(&self, filter: RowFilter) -> Vec<usize> {
        let mut changes = self.changes().iter().peekable();
        self.rows()
            .iter()
            .enumerate()
            .filter_map(|(index, row)| {
                let show = match filter {
                    RowFilter::All => true,
                    RowFilter::Changes => row.changed && !row.minor,
                    RowFilter::Equal => !row.changed,
                    RowFilter::Minor => row.minor,
                    RowFilter::Context => {
                        while changes
                            .peek()
                            .is_some_and(|change| change.end + CONTEXT_LINES <= index)
                        {
                            changes.next();
                        }
                        changes.peek().is_some_and(|change| {
                            change.start.saturating_sub(CONTEXT_LINES) <= index
                        })
                    }
                };
                show.then_some(index)
            })
            .collect()
    }
}

pub(super) trait ComparisonHost: Sized + 'static {
    const SHOW_OVERVIEW: bool = false;

    fn comparison(&self) -> Option<&ComparisonView>;
    fn comparison_mut(&mut self) -> Option<&mut ComparisonView>;

    fn left_share(&self) -> f32 {
        0.5
    }

    fn merge_targets(&self) -> [bool; 2] {
        [false; 2]
    }

    fn merge_enabled(&self) -> bool {
        false
    }

    fn merge_block(&mut self, _: usize, _: usize, _: &mut Window, _: &mut Context<Self>) {}

    fn inspectable(&self) -> bool {
        false
    }

    fn code_cell(
        &self,
        _: usize,
        _: Option<usize>,
        _: &str,
        code: gpui::StyledText,
        _: &Context<Self>,
    ) -> gpui::AnyElement {
        code.into_any_element()
    }

    fn inspect_line(&mut self, _: usize, _: Option<usize>, _: &mut Window, _: &mut Context<Self>) {}
}

impl ComparisonHost for RemoteEditor {
    fn comparison(&self) -> Option<&ComparisonView> {
        self.comparison.as_ref()
    }

    fn comparison_mut(&mut self) -> Option<&mut ComparisonView> {
        self.comparison.as_mut()
    }
}

pub(super) fn view_button<V: 'static>(
    id: &'static str,
    label: &'static str,
    enabled: bool,
    cx: &Context<V>,
    action: impl Fn(&mut V, &mut Window, &mut Context<V>) + 'static,
) -> impl IntoElement {
    comparison_button(id, label, enabled, false, cx, action)
}

pub(super) fn comparison_button<V: 'static>(
    id: &'static str,
    label: &'static str,
    enabled: bool,
    selected: bool,
    cx: &Context<V>,
    action: impl Fn(&mut V, &mut Window, &mut Context<V>) + 'static,
) -> impl IntoElement {
    let icon = match id {
        "remote-compare-reload" => Some("refresh"),
        "remote-compare-swap" => Some("multi-input"),
        "remote-diff-previous" => Some("arrow-up"),
        "remote-diff-next" => Some("arrow-down"),
        "remote-compare-show-files" | "remote-compare-show-diff" => Some("columns"),
        "remote-diff-filter-all" => Some("list"),
        "remote-diff-filter-changes" | "remote-diff-filter-major" => Some("contrast"),
        "remote-diff-filter-equal" => Some("check"),
        "remote-diff-filter-context" => Some("file"),
        "remote-diff-filter-minor" => Some("minus"),
        _ => None,
    };
    div()
        .id(id)
        .debug_selector(move || id.into())
        .px_2()
        .py_1()
        .rounded_sm()
        .when(selected, |d| {
            d.bg(c(color::RAISED))
                .font_weight(gpui::FontWeight::SEMIBOLD)
        })
        .text_color(c(if enabled {
            color::TEXT
        } else {
            color::TEXT_TERTIARY
        }))
        .flex()
        .items_center()
        .gap_1()
        .when_some(icon, |d, name| {
            d.child(crate::assets::icon(
                name,
                13.,
                if enabled {
                    color::TEXT_SECONDARY
                } else {
                    color::TEXT_TERTIARY
                },
            ))
        })
        .child(tr(cx, id, label))
        .when(enabled, |d| {
            d.cursor_pointer()
                .hover(|s| s.bg(c(color::HOVER)))
                .on_click(cx.listener(move |view, _, window, cx| action(view, window, cx)))
        })
}

pub(super) struct ComparisonView {
    diff: Comparison,
    scroll: UniformListScrollHandle,
    wrapped_list: ListState,
    wrap: bool,
    horizontal: [HorizontalScroll; 2],
    current: Option<usize>,
    inspected_row: Option<usize>,
    filter: RowFilter,
    visible_rows: Rc<[usize]>,
    visible_blocks: Vec<usize>,
    overview: Rc<Overview>,
}

pub(super) fn comparison_line_height(font_size: f32) -> gpui::Pixels {
    px((font_size * 1.5).ceil())
}

pub(super) fn overview_inset(overview: bool) -> f32 {
    if overview { overview::WIDTH } else { 0. }
}

pub(super) fn comparison_column(side: usize, left_share: f32) -> gpui::Div {
    div().min_w_0().map(|column| {
        if side == 0 {
            column.flex_none().w(gpui::relative(left_share))
        } else {
            column.flex_1()
        }
    })
}

pub(super) fn comparison_headers_with_overview(
    [left, right]: [String; 2],
    [left_details, right_details]: [Option<gpui::AnyElement>; 2],
    [left_control, right_control]: [Option<gpui::AnyElement>; 2],
    overview: bool,
    left_share: f32,
) -> impl IntoElement {
    let header = |side, id: &'static str, title: String, details, control| {
        comparison_column(side, left_share)
            .flex()
            .flex_col()
            .child(
                div()
                    .id(id)
                    .debug_selector(move || id.into())
                    .mx_2()
                    .my_1()
                    .map(|d| match control {
                        Some(element) => d.child(element),
                        None => d
                            .px_2()
                            .py_1()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .when(overview, |d| {
                                d.rounded_sm()
                                    .border_1()
                                    .border_color(c(color::BORDER))
                                    .bg(c(color::SURFACE))
                            })
                            .child(title.clone())
                            .tooltip(crate::files_panel::tip(title, &[])),
                    }),
            )
            .children(details)
    };
    div()
        .flex()
        .bg(c(color::RAISED))
        .border_b_1()
        .border_color(c(color::BORDER))
        .when(overview, |d| {
            d.child(div().flex_none().w(px(overview_inset(overview))))
        })
        .child(
            div()
                .flex()
                .flex_1()
                .min_w_0()
                .child(header(
                    0,
                    "comparison-left-source",
                    left,
                    left_details,
                    left_control,
                ))
                .child(
                    header(
                        1,
                        "comparison-right-source",
                        right,
                        right_details,
                        right_control,
                    )
                    .border_l_1()
                    .border_color(c(color::BORDER)),
                ),
        )
}

impl ComparisonView {
    pub(super) fn new(diff: Comparison) -> Self {
        let filter = RowFilter::default();
        let mut view = Self {
            visible_rows: diff.visible_rows(filter).into(),
            visible_blocks: (0..diff.changes().len()).collect(),
            overview: Rc::new(Overview::new(&diff)),
            filter,
            diff,
            scroll: UniformListScrollHandle::new(),
            wrapped_list: ListState::new(0, ListAlignment::Top, px(160.)),
            wrap: false,
            horizontal: Default::default(),
            current: None,
            inspected_row: None,
        };
        view.select(0);
        view
    }

    pub(super) fn set_wrap(&mut self, wrap: bool) {
        if self.wrap == wrap {
            return;
        }
        if wrap {
            let top = overview::uniform_visible_positions(&self.visible_rows, &self.scroll)
                .map(|rows| rows.start as usize)
                .or_else(|| {
                    self.current.and_then(|block| {
                        self.visible_rows
                            .binary_search(&self.diff.changes()[block].start)
                            .ok()
                    })
                })
                .unwrap_or_default();
            self.wrapped_list.reset(self.visible_rows.len());
            self.scroll_wrapped_to(top);
        } else {
            self.scroll.scroll_to_item(
                self.wrapped_list.logical_scroll_top().item_ix,
                ScrollStrategy::Top,
            );
        }
        self.wrap = wrap;
    }

    pub(super) fn remeasure_wrapped_rows(&self) {
        if self.wrap {
            self.wrapped_list.remeasure();
        }
    }

    fn scroll_wrapped_to(&self, item_ix: usize) {
        self.wrapped_list.scroll_to(ListOffset {
            item_ix,
            offset_in_item: px(0.),
        });
    }

    fn scroll_to_caret(&self, index: usize) {
        if self.wrap {
            self.wrapped_list.scroll_to_reveal_item(index);
        } else {
            self.scroll.scroll_to_item(index, ScrollStrategy::Nearest);
        }
    }

    fn reset_wrapped_rows(&self, count: usize, top: usize) {
        self.wrapped_list.reset(count);
        if count > 0 {
            self.scroll_wrapped_to(top.min(count - 1));
        }
    }

    pub(super) fn horizontal_footer(&self, side: usize, badge: String) -> gpui::Div {
        self.horizontal[side].footer(side, badge)
    }

    #[cfg(all(test, target_os = "macos"))]
    pub(super) fn test_horizontal_offset(&self, side: usize) -> gpui::Pixels {
        self.horizontal[side].x()
    }

    fn empty_end_row(&self, targets: [bool; 2]) -> Option<Row> {
        if self.filter != RowFilter::All {
            return None;
        }
        let [local, remote] =
            [0, 1].map(|side| self.diff.side(side).and_then(Side::empty_end_line));
        (local.is_some() && targets[0] || remote.is_some() && targets[1]).then_some(Row {
            local,
            remote,
            changed: false,
            minor: false,
        })
    }

    pub(super) fn is_current_text(&self, side: usize, text: &str) -> bool {
        self.diff
            .side(side)
            .is_some_and(|source| source.text() == text)
    }

    pub(super) fn replace_live_diff(&mut self, diff: Comparison, caret: Option<(usize, usize)>) {
        let filter = self.filter;
        let current = self.current;
        let scroll = self.scroll.clone();
        let wrap = self.wrap;
        let horizontal = self.horizontal.clone();
        let wrapped_top = self.wrapped_list.logical_scroll_top().item_ix;
        *self = Self::new(diff);
        if wrap {
            self.wrap = true;
            self.reset_wrapped_rows(self.visible_rows.len(), wrapped_top);
        }
        self.set_filter(filter);
        self.scroll = scroll;
        self.horizontal = horizontal;
        for pane in &self.horizontal {
            pane.reset_width();
        }
        self.current = current
            .filter(|current| self.visible_blocks.contains(current))
            .or_else(|| self.visible_blocks.first().copied());
        if let Some((side, line)) = caret {
            self.reveal_caret(side, line);
        }
    }

    pub(super) fn displays_caret(&self, side: usize, line: usize) -> bool {
        self.row_for_line(side, line)
            .is_some_and(|row| self.visible_rows.binary_search(&row).is_ok())
            || (self.filter == RowFilter::All
                && self.diff.side(side).and_then(Side::empty_end_line) == Some(line))
    }

    pub(super) fn reveal_caret(&mut self, side: usize, line: usize) {
        if let Some(row) = self.row_for_line(side, line) {
            if self.inspected_row != Some(row) {
                self.inspected_row = Some(row);
                if let Ok(index) = self.visible_rows.binary_search(&row) {
                    self.scroll_to_caret(index);
                }
            }
        } else if self.filter == RowFilter::All
            && self.diff.side(side).and_then(Side::empty_end_line) == Some(line)
        {
            let index = self.visible_rows.len();
            if self.wrap && self.wrapped_list.item_count() == index {
                self.wrapped_list.splice(index..index, 1);
            }
            self.scroll_to_caret(index);
            self.inspected_row = None;
        }
    }

    fn select(&mut self, index: usize) -> bool {
        self.select_with_scroll(index, false)
    }

    fn select_with_scroll(&mut self, index: usize, strict: bool) -> bool {
        let Some(change) = self.diff.changes().get(index) else {
            return false;
        };
        let Ok(visible_index) = self.visible_rows.binary_search(&change.start) else {
            return false;
        };
        self.current = Some(index);
        self.inspected_row = None;
        let top = if self.filter == RowFilter::Context {
            visible_index.saturating_sub(CONTEXT_LINES)
        } else {
            visible_index
        };
        if self.wrap {
            self.scroll_wrapped_to(top);
        } else if strict {
            self.scroll.scroll_to_item_strict(top, ScrollStrategy::Top);
        } else {
            self.scroll.scroll_to_item(top, ScrollStrategy::Top);
        }
        true
    }

    fn row_for_line(&self, side: usize, line: usize) -> Option<usize> {
        self.diff
            .rows()
            .iter()
            .position(|row| [row.local, row.remote][side] == Some(line))
    }

    pub(super) fn inspect(&mut self, side: usize, line: usize) {
        self.inspected_row = self.row_for_line(side, line);
    }

    fn preview_row(&self, caret: Option<(usize, usize)>) -> Option<Row> {
        let index = if let Some((side, line)) = caret {
            self.row_for_line(side, line)
        } else {
            self.inspected_row
                .or_else(|| self.current.map(|index| self.diff.changes()[index].start))
                .or_else(|| self.visible_rows.first().copied())
        };
        index.and_then(|index| self.diff.rows().get(index).copied())
    }

    pub(super) fn preview_lines(&self, caret: Option<(usize, usize)>) -> [Option<usize>; 2] {
        self.preview_row(caret)
            .map_or([None, None], |row| [row.local, row.remote])
    }

    pub(super) fn styled_preview(
        &self,
        caret: Option<(usize, usize)>,
    ) -> [Option<gpui::StyledText>; 2] {
        let Some(row) = self.preview_row(caret) else {
            return [None, None];
        };
        let changes = self.diff.character_changes(row);
        let lines = [row.local, row.remote];
        [0, 1].map(|side| {
            lines[side].map(|line| {
                jettyterm_compare_ui::text::line_preview(
                    self.diff.side(side).unwrap().line(line),
                    &changes[side],
                    c(if row.minor {
                        color::ACCENT
                    } else if side == 0 {
                        color::ERROR
                    } else {
                        color::OK
                    })
                    .into(),
                )
            })
        })
    }

    pub(super) fn filter(&self) -> RowFilter {
        self.filter
    }

    pub(super) fn set_filter(&mut self, filter: RowFilter) {
        if self.filter == filter {
            return;
        }
        self.filter = filter;
        for pane in &self.horizontal {
            pane.reset_width();
        }
        self.visible_rows = self.diff.visible_rows(filter).into();
        if self.wrap {
            self.reset_wrapped_rows(self.visible_rows.len(), 0);
        }
        self.visible_blocks = (0..self.diff.changes().len())
            .filter(|&index| match filter {
                RowFilter::Equal => false,
                RowFilter::Minor => self.diff.is_minor_change(index),
                RowFilter::Changes => !self.diff.is_minor_change(index),
                _ => true,
            })
            .collect();
        if !self.current.is_some_and(|index| self.select(index))
            && !self
                .visible_blocks
                .first()
                .copied()
                .is_some_and(|index| self.select(index))
        {
            if self.visible_rows.is_empty() {
                self.scroll = UniformListScrollHandle::new();
            } else {
                self.scroll.scroll_to_item(0, ScrollStrategy::Top);
            }
        }
    }

    pub(super) fn swap_sides(&mut self) {
        self.diff.swap_sides();
        self.horizontal.swap(0, 1);
        Rc::make_mut(&mut self.overview).swap_sides();
        self.remeasure_wrapped_rows();
    }

    pub(super) fn merge_text(&self, block: usize, target: usize) -> Option<String> {
        self.diff.merge_text(block, target)
    }

    pub(super) fn select_nearest(&mut self, index: usize) {
        if !self.diff.changes().is_empty() {
            self.select(index.min(self.diff.changes().len() - 1));
        }
    }

    pub(super) fn filter_buttons<V: ComparisonHost>(
        &self,
        rules_active: bool,
        cx: &Context<V>,
    ) -> impl IntoElement {
        div().flex().flex_wrap().items_center().gap_1().children(
            RowFilter::CHOICES
                .into_iter()
                .filter(|(filter, _, _)| *filter != RowFilter::Minor || rules_active)
                .map(|(filter, id, label)| {
                    let (id, label) = if filter == RowFilter::Changes && rules_active {
                        ("remote-diff-filter-major", "Major differences")
                    } else {
                        (id, label)
                    };
                    comparison_button(
                        id,
                        label,
                        true,
                        self.filter == filter,
                        cx,
                        move |view: &mut V, _, cx| {
                            if let Some(comparison) = view.comparison_mut() {
                                comparison.set_filter(filter);
                                cx.notify();
                            }
                        },
                    )
                }),
        )
    }

    fn step(&mut self, direction: isize) -> bool {
        self.current
            .and_then(|current| self.visible_blocks.binary_search(&current).ok())
            .and_then(|position| position.checked_add_signed(direction))
            .and_then(|position| self.visible_blocks.get(position).copied())
            .is_some_and(|index| self.select(index))
    }

    #[cfg(all(test, target_os = "macos"))]
    pub(super) fn test_position(&self) -> (Option<usize>, usize) {
        (self.current, self.diff.changes().len())
    }

    #[cfg(all(test, target_os = "macos"))]
    pub(super) fn test_overview_viewport(&self) -> Option<Range<f32>> {
        overview::viewport_rows(
            &self.visible_rows,
            &self.scroll,
            self.wrap.then_some(&self.wrapped_list),
        )
    }

    #[cfg(all(test, target_os = "macos"))]
    pub(super) fn test_scroll_y(&self) -> gpui::Pixels {
        self.scroll.0.borrow().base_handle.offset().y
    }

    fn selected_position(&self) -> Option<usize> {
        self.current
            .and_then(|index| self.visible_blocks.binary_search(&index).ok())
    }

    pub(super) fn navigation<V: ComparisonHost>(&self, cx: &Context<V>) -> impl IntoElement {
        div()
            .flex()
            .items_center()
            .gap_1()
            .when_some(self.selected_position(), |d, position| {
                d.children(
                    [
                        ("remote-diff-previous", "Previous change", -1, position > 0),
                        (
                            "remote-diff-next",
                            "Next change",
                            1,
                            position + 1 < self.visible_blocks.len(),
                        ),
                    ]
                    .map(|(id, label, direction, enabled)| {
                        view_button(id, label, enabled, cx, move |e, _, cx| {
                            if e.comparison_mut().is_some_and(|view| view.step(direction)) {
                                cx.notify();
                            }
                        })
                    }),
                )
            })
    }

    pub(super) fn status(&self, cx: &App) -> String {
        let total = self.diff.changes().len();
        if total == 0 {
            tr(cx, "remote-diff-identical", "No text differences")
        } else if let Some(index) = self.selected_position() {
            tr(cx, "remote-diff-position", "Change %current% of %total%")
                .replace("%current%", &(index + 1).to_string())
                .replace("%total%", &self.visible_blocks.len().to_string())
        } else {
            tr(cx, "remote-diff-block-count", "Difference blocks: %total%")
                .replace("%total%", &total.to_string())
        }
    }

    pub(super) fn render<V: ComparisonHost>(
        &self,
        font_size: f32,
        labels: [String; 2],
        cx: &mut Context<V>,
    ) -> impl IntoElement {
        let header = comparison_headers_with_overview(
            labels,
            [None, None],
            [None, None],
            V::SHOW_OVERVIEW,
            0.5,
        );
        self.render_with_header(font_size, header, [false; 2], cx)
    }

    pub(super) fn render_with_header<V: ComparisonHost>(
        &self,
        font_size: f32,
        header: impl IntoElement,
        targets: [bool; 2],
        cx: &mut Context<V>,
    ) -> gpui::Div {
        let total = self.diff.changes().len();
        let eof = self.empty_end_row(targets);
        let row_count = self.visible_rows.len() + usize::from(eof.is_some());
        if self.wrap && self.wrapped_list.item_count() != row_count {
            let count = self.wrapped_list.item_count();
            self.wrapped_list
                .splice(row_count.min(count)..count, row_count.saturating_sub(count));
        }
        div()
            .debug_selector(|| "remote-comparison".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .when(
                !V::SHOW_OVERVIEW && self.selected_position().is_some(),
                |d| {
                    d.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .px_2()
                            .child(div().flex_1().child(self.status(cx)))
                            .child(self.navigation(cx)),
                    )
                },
            )
            .child(header)
            .when(
                !V::SHOW_OVERVIEW && total == 0 && self.filter != RowFilter::Minor,
                |d| {
                    d.child(div().px_3().py_1().child(tr(
                        cx,
                        "remote-diff-identical",
                        "No text differences",
                    )))
                },
            )
            .when(
                self.visible_rows.is_empty() && (total > 0 || self.filter == RowFilter::Minor),
                |d| {
                    let (id, fallback) = if self.filter == RowFilter::Minor {
                        ("remote-diff-no-minor", "No minor differences")
                    } else if self.filter == RowFilter::Changes {
                        ("remote-diff-no-major", "No major differences")
                    } else {
                        ("remote-diff-no-matching-lines", "No matching lines")
                    };
                    d.child(div().px_3().py_1().child(tr(cx, id, fallback)))
                },
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .when(V::SHOW_OVERVIEW, |d| {
                        d.child(self.overview.render(self, cx))
                    })
                    .when(row_count > 0, |d| {
                        if self.wrap {
                            d.child(
                                list(
                                    self.wrapped_list.clone(),
                                    cx.processor(move |editor: &mut V, position, window, cx| {
                                        render_row(editor, position, eof, font_size, window, cx)
                                            .unwrap_or_else(div)
                                            .into_any_element()
                                    }),
                                )
                                .flex_1()
                                .min_w_0()
                                .h_full(),
                            )
                        } else {
                            d.child(
                                uniform_list(
                                    "remote-comparison-rows",
                                    row_count,
                                    cx.processor(
                                        move |editor: &mut V, range: Range<usize>, window, cx| {
                                            range
                                                .filter_map(|position| {
                                                    render_row(
                                                        editor, position, eof, font_size, window,
                                                        cx,
                                                    )
                                                })
                                                .collect()
                                        },
                                    ),
                                )
                                .track_scroll(&self.scroll)
                                .flex_1()
                                .min_w_0()
                                .h_full(),
                            )
                        }
                    }),
            )
    }
}

fn render_row<V: ComparisonHost>(
    editor: &V,
    position: usize,
    eof: Option<Row>,
    font_size: f32,
    window: &Window,
    cx: &Context<V>,
) -> Option<gpui::Div> {
    let view = editor.comparison()?;
    let (index, row) = view
        .visible_rows
        .get(position)
        .map(|&index| (index, view.diff.rows()[index]))
        .or_else(|| eof.map(|row| (view.diff.rows().len(), row)))?;
    let selected = view
        .current
        .is_some_and(|i| view.diff.changes()[i].contains(&index));
    let block = view
        .diff
        .changes()
        .binary_search_by_key(&index, |r| r.start)
        .ok();
    let targets = editor.merge_targets();
    let arrows = [1, 0].map(|target| {
        block
            .filter(|_| targets[target])
            .map(|block| merge_arrow(&view.diff, block, target, editor.merge_enabled(), cx))
    });
    Some(comparison_row(
        &view.diff,
        row,
        editor.left_share(),
        editor,
        selected,
        font_size,
        targets.contains(&true),
        view.wrap,
        (V::SHOW_OVERVIEW && !view.wrap).then_some(&view.horizontal),
        arrows,
        window,
        cx,
    ))
}

fn comparison_row<V: ComparisonHost>(
    diff: &Comparison,
    row: Row,
    left_share: f32,
    host: &V,
    selected: bool,
    font_size: f32,
    gutter: bool,
    wrap: bool,
    horizontal: Option<&[HorizontalScroll; 2]>,
    [left, right]: [Option<gpui::AnyElement>; 2],
    window: &Window,
    cx: &Context<V>,
) -> gpui::Div {
    let changes = diff.character_changes(row);
    let selectable = |cell: gpui::Div, side: usize, line: Option<usize>| {
        cell.when(host.inspectable(), |cell| {
            cell.when_some(line, |cell, line| {
                cell.debug_selector(move || format!("compare-inspect-{side}-{line}"))
            })
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(move |host: &mut V, _: &gpui::MouseDownEvent, window, cx| {
                    host.inspect_line(side, line, window, cx);
                }),
            )
        })
    };
    let column = |side: usize, content: gpui::Div, arrow: Option<gpui::AnyElement>| {
        let scroll = horizontal.map(|panes| panes[side].clone());
        comparison_column(side, left_share)
            .flex()
            .when(gutter, |d| {
                d.child(div().w(px(23.)).flex_none().children(arrow))
            })
            .child(content)
            .when_some(scroll, |d, scroll| {
                d.on_scroll(cx.listener(move |_, event: &gpui::ScrollEvent, _, cx| {
                    let delta = event.delta.pixel_delta(px(20.));
                    if delta.x.abs() > delta.y.abs() && scroll.scroll_by(delta.x) {
                        cx.stop_propagation();
                        cx.notify();
                    }
                }))
            })
    };
    let measure = |side: usize, line: Option<usize>| {
        let pane = &horizontal?[side];
        let source = diff.side(side)?;
        let text = line
            .filter(|&line| source.empty_end_line() != Some(line))
            .map_or("", |line| source.line(line));
        let width = horizontal::text_width(
            jettyterm_compare_ui::text::preview_text(text),
            font_size,
            window,
        )
        .ceil()
            + px(2.);
        let notice = if row.changed && line.is_some() && !text.ends_with('\n') {
            horizontal::text_width(
                tr(cx, "remote-diff-no-newline", "No final newline"),
                font_size,
                window,
            )
            .ceil()
                + px(8.)
        } else {
            px(0.)
        };
        // Line number, diff marker, optional merge arrow and right-hand divider.
        let fixed = px(80. + if gutter { 23. } else { 0. } + side as f32);
        pane.record_width(width + notice + fixed);
        Some((pane.x(), width))
    };
    div()
        .flex()
        .w_full()
        .map(|d| {
            let height = comparison_line_height(font_size);
            if wrap {
                d.min_h(height).line_height(height)
            } else {
                d.h(height)
            }
        })
        .font_family(crate::theme::MONO_FONT)
        .text_size(px(font_size))
        .relative()
        .child(column(
            0,
            selectable(
                cell(
                    diff.side(0).unwrap(),
                    row.local,
                    row.changed,
                    row.minor,
                    false,
                    wrap,
                    measure(0, row.local),
                    &changes[0],
                    |text, code| host.code_cell(0, row.local, text, code, cx),
                    cx,
                ),
                0,
                row.local,
            ),
            left,
        ))
        .child(
            column(
                1,
                selectable(
                    cell(
                        diff.side(1).unwrap(),
                        row.remote,
                        row.changed,
                        row.minor,
                        true,
                        wrap,
                        measure(1, row.remote),
                        &changes[1],
                        |text, code| host.code_cell(1, row.remote, text, code, cx),
                        cx,
                    ),
                    1,
                    row.remote,
                ),
                right,
            )
            .border_l_1()
            .border_color(c(color::BORDER)),
        )
        .when(selected, |d| {
            d.child(
                div()
                    .absolute()
                    .left_0()
                    .top_0()
                    .bottom_0()
                    .w(px(2.))
                    .bg(c(color::ACCENT)),
            )
        })
}

fn merge_arrow<V: ComparisonHost>(
    diff: &Comparison,
    block_index: usize,
    target: usize,
    enabled: bool,
    cx: &Context<V>,
) -> gpui::AnyElement {
    let counts = diff.block_line_counts(block_index).unwrap();
    let [old, new] = [counts[target], counts[1 - target]];
    let side = if target == 0 {
        tr(cx, "remote-merge-left", "Left")
    } else {
        tr(cx, "remote-merge-right", "Right")
    };
    let (key, fallback) = match (old, new) {
        (0, _) => (
            "remote-merge-insert",
            "Insert $new line(s) into the draft ($side)",
        ),
        (_, 0) => (
            "remote-merge-delete",
            "Delete $old line(s) from the draft ($side)",
        ),
        _ => (
            "remote-merge-replace",
            "Replace $old line(s) with $new in the draft ($side)",
        ),
    };
    let hint = tr(cx, key, fallback)
        .replace("$new", &new.to_string())
        .replace("$old", &old.to_string())
        .replace("$side", &side);
    div()
        .id(("merge-block", block_index * 2 + target))
        .debug_selector(move || format!("remote-merge-block-{block_index}-{target}"))
        .size_full()
        .flex()
        .justify_center()
        .items_center()
        .text_color(c(if enabled {
            color::ACCENT
        } else {
            color::TEXT_TERTIARY
        }))
        .child(if target == 0 { "←" } else { "→" })
        .tooltip(crate::files_panel::tip(hint, &[]))
        .when(enabled, |d| {
            d.cursor_pointer()
                .hover(|d| d.bg(c(color::HOVER)))
                .on_click(cx.listener(move |view: &mut V, _, window, cx| {
                    view.merge_block(block_index, target, window, cx);
                }))
        })
        .into_any_element()
}

fn cell(
    side: &Side,
    index: Option<usize>,
    changed: bool,
    minor: bool,
    remote: bool,
    wrap: bool,
    horizontal: Option<(gpui::Pixels, gpui::Pixels)>,
    changes: &[Range<usize>],
    render_code: impl FnOnce(&str, gpui::StyledText) -> gpui::AnyElement,
    cx: &App,
) -> gpui::Div {
    jettyterm_compare_ui::text::cell_with_code(
        side,
        index,
        changed,
        remote,
        changes,
        &jettyterm_compare_ui::text::TextCellStyle {
            wrap,
            horizontal,
            minor: minor.then(|| c(color::ACCENT).into()),
            added: c(color::OK).into(),
            removed: c(color::ERROR).into(),
            gutter: c(color::TEXT_SECONDARY).into(),
            no_final_newline: tr(cx, "remote-diff-no-newline", "No final newline").into(),
        },
        render_code,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editor_and_engine_decode_to_the_same_aligned_blocks() {
        use jettyterm_compare_core::text::{MAX_TEXT_BYTES, decode_text};

        assert_eq!(MAX_TEXT_BYTES, jettyterm_files::EDITOR_MAX_BYTES);
        // The engine integration test checks printed blocks and source lines for these bytes.
        let left = b"\xef\xbb\xbfhead\r\nold\rkeep\nlast";
        let right = b"head\nnew\nextra\nkeep\nlast\n";
        let editor_diff = Comparison::new(
            Format::decode(left).unwrap().0,
            Format::decode(right).unwrap().0,
        )
        .unwrap();
        let cli_diff =
            Comparison::try_new(decode_text(left).unwrap(), decode_text(right).unwrap()).unwrap();
        assert_eq!(editor_diff.changes(), [1..3, 4..5]);
        assert_eq!(editor_diff.changes(), cli_diff.changes());
        assert_eq!(editor_diff.rows(), cli_diff.rows());
        for bytes in [&b"\xff"[..], b"binary\0", b"control\xc2\x85"] {
            assert!(Format::decode(bytes).is_err());
            assert!(decode_text(bytes).is_err());
        }
    }

    #[test]
    fn aligns_equal_rows_and_leaves_a_gap_for_a_one_sided_insert() {
        let diff = Comparison::new("one\nthree\n".into(), "one\n二\nthree\n".into()).unwrap();
        assert_eq!(
            diff.rows(),
            [
                Row {
                    local: Some(0),
                    remote: Some(0),
                    changed: false,
                    minor: false,
                },
                Row {
                    local: None,
                    remote: Some(1),
                    changed: true,
                    minor: false,
                },
                Row {
                    local: Some(1),
                    remote: Some(2),
                    changed: false,
                    minor: false,
                },
            ]
        );
        assert_eq!(diff.side(1).unwrap().line(1), "二\n");
    }

    #[test]
    fn marks_replacements_and_the_final_newline() {
        let diff = Comparison::new("old\nlast".into(), "new\nlast\n".into()).unwrap();
        assert_eq!(diff.rows().len(), 2);
        assert!(diff.rows().iter().all(|row| row.changed));
        assert_eq!(diff.side(0).unwrap().line(1), "last");
        assert_eq!(diff.side(1).unwrap().line(1), "last\n");
        let diff = Comparison::new("old\n".into(), String::new()).unwrap();
        assert_eq!(
            diff.rows()[0],
            Row {
                local: Some(0),
                remote: None,
                changed: true,
                minor: false,
            }
        );
    }

    #[test]
    fn groups_adjacent_changes_and_navigates_between_blocks_without_wrapping() {
        let diff = Comparison::new(
            "same\nold\nold again\nshared\nlast\nending\n".into(),
            "same\nnew\nshared\nother\nending\n".into(),
        )
        .unwrap();
        assert_eq!(diff.changes(), [1..3, 4..5]);
        let mut view = ComparisonView::new(diff);
        assert_eq!(view.current, Some(0));
        assert!(!view.step(-1));
        assert!(view.step(1));
        assert_eq!(view.current, Some(1));
        assert!(!view.step(1));
        assert!(view.step(-1));
        assert_eq!(view.current, Some(0));

        let empty = Comparison::new("same\n".into(), "same\n".into()).unwrap();
        let mut empty_view = ComparisonView::new(empty);
        assert!(empty_view.diff.changes().is_empty());
        assert_eq!(empty_view.current, None);
        assert!(!empty_view.step(1));
    }

    #[test]
    fn filters_project_original_rows_and_keep_navigation_on_visible_changes() {
        let left = (0..23).map(|i| format!("line {i}\n")).collect::<String>();
        let right = left
            .replace("line 2\n", "first change\n")
            .replace("line 7\n", "second change\n")
            .replace("line 18\n", "third change\n");
        let mut view = ComparisonView::new(Comparison::new(left, right).unwrap());
        assert_eq!(view.visible_rows.as_ref(), (0..23).collect::<Vec<_>>());
        view.set_filter(RowFilter::Changes);
        assert_eq!(view.visible_rows.as_ref(), [2, 7, 18]);
        assert!(view.step(1));
        assert!(view.step(1));
        assert_eq!(view.current, Some(2));
        assert!(!view.step(1));

        view.set_filter(RowFilter::Context);
        assert_eq!(
            view.visible_rows.as_ref(),
            (0..11).chain(15..22).collect::<Vec<_>>()
        );
        assert_eq!(view.current, Some(2));
        assert!(view.step(-1));

        view.set_filter(RowFilter::Equal);
        assert_eq!(
            view.visible_rows.as_ref(),
            (0..23)
                .filter(|i| ![2, 7, 18].contains(i))
                .collect::<Vec<_>>(),
        );
        assert!(!view.step(1));
        view.set_filter(RowFilter::Changes);
        assert_eq!(view.current, Some(1));
        assert!(view.step(1));
    }

    #[test]
    fn filtered_empty_results_and_swapped_insertions_preserve_alignment() {
        let mut diff = Comparison::new("a\nb\n".into(), "a\nx\nb\n".into()).unwrap();
        diff.swap_sides();
        assert_eq!(diff.side(0).unwrap().line(1), "x\n");
        assert_eq!(diff.rows()[1].local, Some(1));
        assert_eq!(diff.rows()[1].remote, None);
        assert_eq!(diff.visible_rows(RowFilter::Changes), [1]);

        let identical = Comparison::new("a\n".into(), "a\n".into()).unwrap();
        assert!(identical.visible_rows(RowFilter::Context).is_empty());
        assert!(identical.visible_rows(RowFilter::Changes).is_empty());
        let replaced = Comparison::new("a\n".into(), "b\n".into()).unwrap();
        assert!(replaced.visible_rows(RowFilter::Equal).is_empty());
    }

    #[test]
    fn merging_blocks_preserves_unrelated_lines_and_handles_empty_sides() {
        let view = ComparisonView::new(
            Comparison::new(
                "before\nafter\nkeep left".into(),
                "before\n增加\nafter\nkeep right\n".into(),
            )
            .unwrap(),
        );
        assert_eq!(
            view.merge_text(0, 0).as_deref(),
            Some("before\n增加\nafter\nkeep left")
        );
        assert_eq!(
            view.merge_text(0, 1).as_deref(),
            Some("before\nafter\nkeep right\n")
        );
        assert_eq!(
            view.merge_text(1, 0).as_deref(),
            Some("before\nafter\nkeep right\n")
        );
        let view = ComparisonView::new(Comparison::new(String::new(), "one".into()).unwrap());
        assert_eq!(view.merge_text(0, 0).as_deref(), Some("one"));
        assert_eq!(view.merge_text(0, 1).as_deref(), Some(""));
        let view =
            ComparisonView::new(Comparison::new("common\n".into(), "common\ntail".into()).unwrap());
        assert_eq!(view.merge_text(0, 0).as_deref(), Some("common\ntail"));
        assert_eq!(view.merge_text(0, 1).as_deref(), Some("common\n"));
    }

    #[test]
    fn refuses_to_allocate_comparison_rows_for_extreme_inputs() {
        assert!(
            Comparison::new(
                "\n".repeat(jettyterm_compare_core::text::MAX_LINES + 1),
                String::new()
            )
            .is_none()
        );
    }
}
