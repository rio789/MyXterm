//! EDIT-002. Align one local buffer and one reviewed remote snapshot.
use super::*;
use gpui::{ScrollStrategy, SharedString, UniformListScrollHandle, uniform_list};
use similar::{DiffTag, TextDiff};
use std::{ops::Range, rc::Rc, time::Duration};

mod overview;
use overview::Overview;

const MAX_LINES: usize = 50_000;
const MAX_PREVIEW_BYTES: usize = 1024;
const CONTEXT_LINES: usize = 3;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum RowFilter {
    #[default]
    All,
    Changes,
    Equal,
    Context,
}

impl RowFilter {
    const CHOICES: [(Self, &'static str, &'static str); 4] = [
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
    ];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Row {
    local: Option<usize>,
    remote: Option<usize>,
    changed: bool,
}

struct Side {
    text: String,
    lines: Vec<Range<usize>>,
}

impl Side {
    fn new(text: String) -> Option<Self> {
        if text.len() > jettyterm_files::EDITOR_MAX_BYTES {
            return None;
        }
        let mut start = 0;
        let lines: Vec<_> = text
            .split_inclusive('\n')
            .take(MAX_LINES + 1)
            .map(|line| {
                let end = start + line.len();
                let range = start..end;
                start = end;
                range
            })
            .collect();
        (lines.len() <= MAX_LINES).then_some(Self { text, lines })
    }

    fn line(&self, index: usize) -> &str {
        &self.text[self.lines[index].clone()]
    }
}

pub(super) struct Comparison {
    local: Side,
    remote: Side,
    rows: Vec<Row>,
    changes: Vec<Range<usize>>,
}

impl Comparison {
    pub(super) fn new(local: String, remote: String) -> Option<Self> {
        let local = Side::new(local)?;
        let remote = Side::new(remote)?;
        let left: Vec<_> = (0..local.lines.len()).map(|i| local.line(i)).collect();
        let right: Vec<_> = (0..remote.lines.len()).map(|i| remote.line(i)).collect();
        // A time limit bounds worst-case alignment. The library can group
        // unmatched lines into a larger change when the limit is reached.
        let diff = TextDiff::configure()
            .timeout(Duration::from_millis(250))
            .diff_slices(&left, &right);
        let mut rows = Vec::new();
        for op in diff.ops() {
            let (tag, old, new) = op.as_tag_tuple();
            for offset in 0..old.len().max(new.len()) {
                rows.push(Row {
                    local: (offset < old.len()).then(|| old.start + offset),
                    remote: (offset < new.len()).then(|| new.start + offset),
                    changed: tag != DiffTag::Equal,
                });
            }
        }
        let mut changes: Vec<Range<usize>> = Vec::new();
        for (index, _) in rows.iter().enumerate().filter(|(_, row)| row.changed) {
            if let Some(last) = changes.last_mut().filter(|last| last.end == index) {
                last.end += 1;
            } else {
                changes.push(index..index + 1);
            }
        }
        Some(Self {
            local,
            remote,
            rows,
            changes,
        })
    }

    fn visible_rows(&self, filter: RowFilter) -> Vec<usize> {
        let mut changes = self.changes.iter().peekable();
        self.rows
            .iter()
            .enumerate()
            .filter_map(|(index, row)| {
                let show = match filter {
                    RowFilter::All => true,
                    RowFilter::Changes => row.changed,
                    RowFilter::Equal => !row.changed,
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

    fn block_span(&self, block: &Range<usize>, side: usize) -> (Range<usize>, usize) {
        let (file, line): (&Side, fn(Row) -> Option<usize>) = if side == 0 {
            (&self.local, |row| row.local)
        } else {
            (&self.remote, |row| row.remote)
        };
        let start = block
            .start
            .checked_sub(1)
            .and_then(|i| line(self.rows[i]))
            .map_or(0, |i| i + 1);
        let end = self
            .rows
            .get(block.end)
            .and_then(|row| line(*row))
            .unwrap_or(file.lines.len());
        let offset = |line| {
            file.lines
                .get(line)
                .map_or(file.text.len(), |r: &Range<usize>| r.start)
        };
        (offset(start)..offset(end), end - start)
    }

    fn swap_sides(&mut self) {
        std::mem::swap(&mut self.local, &mut self.remote);
        for row in &mut self.rows {
            std::mem::swap(&mut row.local, &mut row.remote);
        }
    }
}

pub(super) trait ComparisonHost: Sized + 'static {
    const SHOW_OVERVIEW: bool = false;

    fn comparison(&self) -> Option<&ComparisonView>;
    fn comparison_mut(&mut self) -> Option<&mut ComparisonView>;

    fn merge_targets(&self) -> [bool; 2] {
        [false; 2]
    }

    fn merge_enabled(&self) -> bool {
        false
    }

    fn merge_block(&mut self, _: usize, _: usize, _: &mut Window, _: &mut Context<Self>) {}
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

fn comparison_button<V: 'static>(
    id: &'static str,
    label: &'static str,
    enabled: bool,
    selected: bool,
    cx: &Context<V>,
    action: impl Fn(&mut V, &mut Window, &mut Context<V>) + 'static,
) -> impl IntoElement {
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
    current: Option<usize>,
    filter: RowFilter,
    visible_rows: Rc<[usize]>,
    overview: Rc<Overview>,
}

pub(super) fn comparison_headers(labels: [String; 2]) -> impl IntoElement {
    comparison_headers_with_overview(labels, false)
}

fn comparison_headers_with_overview(
    [left, right]: [String; 2],
    overview: bool,
) -> impl IntoElement {
    let header = |id: &'static str, title: String| {
        div()
            .id(id)
            .debug_selector(move || id.into())
            .flex_1()
            .min_w_0()
            .px_3()
            .py_1()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .child(title.clone())
            .tooltip(crate::files_panel::tip(title, &[]))
    };
    div()
        .flex()
        .bg(c(color::RAISED))
        .when(overview, |d| {
            d.child(div().flex_none().w(px(overview::WIDTH)))
        })
        .child(header("comparison-left-source", left))
        .child(
            header("comparison-right-source", right)
                .border_l_1()
                .border_color(c(color::BORDER)),
        )
}

impl ComparisonView {
    pub(super) fn new(diff: Comparison) -> Self {
        let filter = RowFilter::default();
        let mut view = Self {
            visible_rows: diff.visible_rows(filter).into(),
            overview: Rc::new(Overview::new(&diff)),
            filter,
            diff,
            scroll: UniformListScrollHandle::new(),
            current: None,
        };
        view.select(0);
        view
    }

    fn select(&mut self, index: usize) -> bool {
        self.select_with_scroll(index, false)
    }

    fn select_with_scroll(&mut self, index: usize, strict: bool) -> bool {
        let Some(change) = self.diff.changes.get(index) else {
            return false;
        };
        let Ok(visible_index) = self.visible_rows.binary_search(&change.start) else {
            return false;
        };
        self.current = Some(index);
        let top = if self.filter == RowFilter::Context {
            visible_index.saturating_sub(CONTEXT_LINES)
        } else {
            visible_index
        };
        if strict {
            self.scroll.scroll_to_item_strict(top, ScrollStrategy::Top);
        } else {
            self.scroll.scroll_to_item(top, ScrollStrategy::Top);
        }
        true
    }

    pub(super) fn filter(&self) -> RowFilter {
        self.filter
    }

    pub(super) fn set_filter(&mut self, filter: RowFilter) {
        if self.filter == filter {
            return;
        }
        self.filter = filter;
        self.visible_rows = self.diff.visible_rows(filter).into();
        if !self.current.is_some_and(|index| self.select(index)) {
            if self.visible_rows.is_empty() {
                self.scroll = UniformListScrollHandle::new();
            } else {
                self.scroll.scroll_to_item(0, ScrollStrategy::Top);
            }
        }
    }

    pub(super) fn swap_sides(&mut self) {
        self.diff.swap_sides();
        Rc::make_mut(&mut self.overview).swap_sides();
    }

    pub(super) fn merge_text(&self, block: usize, target: usize) -> Option<String> {
        let block = self.diff.changes.get(block)?;
        let [left, right] = [&self.diff.local.text, &self.diff.remote.text];
        let texts = [left, right];
        let (source, _) = self.diff.block_span(block, 1 - target);
        let (dest, _) = self.diff.block_span(block, target);
        let mut merged = texts[target].clone();
        merged.replace_range(dest, &texts[1 - target][source]);
        Some(merged)
    }

    pub(super) fn select_nearest(&mut self, index: usize) {
        if !self.diff.changes.is_empty() {
            self.select(index.min(self.diff.changes.len() - 1));
        }
    }

    pub(super) fn filter_buttons<V: ComparisonHost>(&self, cx: &Context<V>) -> impl IntoElement {
        div().flex().flex_wrap().items_center().gap_1().children(
            RowFilter::CHOICES.into_iter().map(|(filter, id, label)| {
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
            .and_then(|current| current.checked_add_signed(direction))
            .is_some_and(|index| self.select(index))
    }

    #[cfg(all(test, target_os = "macos"))]
    pub(super) fn test_position(&self) -> (Option<usize>, usize) {
        (self.current, self.diff.changes.len())
    }

    #[cfg(all(test, target_os = "macos"))]
    pub(super) fn test_overview_viewport(&self) -> Option<Range<f32>> {
        overview::viewport_rows(&self.visible_rows, &self.scroll)
    }

    #[cfg(all(test, target_os = "macos"))]
    pub(super) fn test_scroll_y(&self) -> gpui::Pixels {
        self.scroll.0.borrow().base_handle.offset().y
    }

    pub(super) fn render<V: ComparisonHost>(
        &self,
        font_size: f32,
        [local, remote]: [String; 2],
        cx: &mut Context<V>,
    ) -> impl IntoElement {
        let total = self.diff.changes.len();
        let position = tr(cx, "remote-diff-position", "Change %current% of %total%")
            .replace(
                "%current%",
                &self.current.map_or(0, |index| index + 1).to_string(),
            )
            .replace("%total%", &total.to_string());
        div()
            .debug_selector(|| "remote-comparison".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .when_some(
                self.current.filter(|_| self.filter != RowFilter::Equal),
                |d, current| {
                    d.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .px_2()
                            .child(div().flex_1().child(position))
                            .child(view_button(
                                "remote-diff-previous",
                                "Previous change",
                                current > 0,
                                cx,
                                |e, _, cx| {
                                    if e.comparison_mut().is_some_and(|view| view.step(-1)) {
                                        cx.notify();
                                    }
                                },
                            ))
                            .child(view_button(
                                "remote-diff-next",
                                "Next change",
                                current + 1 < total,
                                cx,
                                |e, _, cx| {
                                    if e.comparison_mut().is_some_and(|view| view.step(1)) {
                                        cx.notify();
                                    }
                                },
                            )),
                    )
                },
            )
            .child(comparison_headers_with_overview(
                [local, remote],
                V::SHOW_OVERVIEW,
            ))
            .when(total == 0, |d| {
                d.child(div().px_3().py_1().child(tr(
                    cx,
                    "remote-diff-identical",
                    "No text differences",
                )))
            })
            .when(self.visible_rows.is_empty() && total > 0, |d| {
                d.child(div().px_3().py_1().child(tr(
                    cx,
                    "remote-diff-no-matching-lines",
                    "No matching lines",
                )))
            })
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .when(V::SHOW_OVERVIEW, |d| {
                        d.child(self.overview.render(self, cx))
                    })
                    .when(!self.visible_rows.is_empty(), |d| {
                        d.child(
                            uniform_list(
                                "remote-comparison-rows",
                                self.visible_rows.len(),
                                cx.processor(move |editor: &mut V, range: Range<usize>, _, cx| {
                                    let Some(diff) = editor.comparison() else {
                                        return Vec::new();
                                    };
                                    let selected = diff.current.map(|i| &diff.diff.changes[i]);
                                    range
                                        .filter_map(|index| diff.visible_rows.get(index).copied())
                                        .map(|index| {
                                            let block = diff
                                                .diff
                                                .changes
                                                .binary_search_by_key(&index, |r| r.start)
                                                .ok();
                                            let targets = editor.merge_targets();
                                            let arrows = [1, 0].map(|target| {
                                                block.filter(|_| targets[target]).map(|block| {
                                                    merge_arrow(
                                                        &diff.diff,
                                                        block,
                                                        target,
                                                        editor.merge_enabled(),
                                                        cx,
                                                    )
                                                })
                                            });
                                            diff.diff.row(
                                                diff.diff.rows[index],
                                                selected
                                                    .is_some_and(|range| range.contains(&index)),
                                                font_size,
                                                targets.contains(&true),
                                                arrows,
                                                cx,
                                            )
                                        })
                                        .collect()
                                }),
                            )
                            .track_scroll(&self.scroll)
                            .flex_1()
                            .min_w_0()
                            .h_full(),
                        )
                    }),
            )
    }
}

impl Comparison {
    fn row(
        &self,
        row: Row,
        selected: bool,
        font_size: f32,
        gutter: bool,
        [left, right]: [Option<gpui::AnyElement>; 2],
        cx: &App,
    ) -> gpui::Div {
        let column = |content: gpui::Div, arrow: Option<gpui::AnyElement>| {
            div()
                .flex()
                .flex_1()
                .min_w_0()
                .when(gutter, |d| {
                    d.child(div().w(px(23.)).flex_none().children(arrow))
                })
                .child(content)
        };
        div()
            .flex()
            .w_full()
            .h(px((font_size * 1.5).ceil()))
            .font_family(crate::theme::MONO_FONT)
            .text_size(px(font_size))
            .border_l_2()
            .border_color(if selected {
                c(color::ACCENT)
            } else {
                gpui::transparent_black()
            })
            .child(column(
                cell(&self.local, row.local, row.changed, false, cx),
                left,
            ))
            .child(
                column(cell(&self.remote, row.remote, row.changed, true, cx), right)
                    .border_l_1()
                    .border_color(c(color::BORDER)),
            )
    }
}

fn merge_arrow<V: ComparisonHost>(
    diff: &Comparison,
    block_index: usize,
    target: usize,
    enabled: bool,
    cx: &Context<V>,
) -> gpui::AnyElement {
    let block = &diff.changes[block_index];
    let (_, old) = diff.block_span(block, target);
    let (_, new) = diff.block_span(block, 1 - target);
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

fn cell(side: &Side, index: Option<usize>, changed: bool, remote: bool, cx: &App) -> gpui::Div {
    let tint = if remote { color::OK } else { color::ERROR };
    let marker = if changed && index.is_some() {
        if remote { "+" } else { "−" }
    } else {
        " "
    };
    let number = index.map(|i| (i + 1).to_string()).unwrap_or_default();
    let line = index.map(|i| side.line(i));
    let code: SharedString = line
        .map(|line| {
            let shown = line.trim_end_matches('\n');
            let end = shown.floor_char_boundary(MAX_PREVIEW_BYTES);
            let mut text = shown[..end].replace('\t', "    ");
            if end < shown.len() {
                text.push('…');
            }
            text.into()
        })
        .unwrap_or_default();
    div()
        .flex()
        .flex_1()
        .min_w_0()
        .items_center()
        .overflow_hidden()
        .when(changed && index.is_some(), |d| d.bg(c(tint).opacity(0.13)))
        .child(
            div()
                .w(px(64.))
                .flex_none()
                .text_right()
                .pr_2()
                .text_color(c(color::TEXT_SECONDARY))
                .child(number),
        )
        .child(
            div()
                .w(px(16.))
                .flex_none()
                .text_color(c(tint))
                .child(marker),
        )
        .child(
            div()
                .min_w_0()
                .flex_1()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(code),
        )
        .when(
            changed && line.is_some_and(|line| !line.ends_with('\n')),
            |d| {
                d.child(
                    div()
                        .flex_none()
                        .px_1()
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(tr(cx, "remote-diff-no-newline", "No final newline")),
                )
            },
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aligns_equal_rows_and_leaves_a_gap_for_a_one_sided_insert() {
        let diff = Comparison::new("one\nthree\n".into(), "one\n二\nthree\n".into()).unwrap();
        assert_eq!(
            diff.rows,
            [
                Row {
                    local: Some(0),
                    remote: Some(0),
                    changed: false
                },
                Row {
                    local: None,
                    remote: Some(1),
                    changed: true
                },
                Row {
                    local: Some(1),
                    remote: Some(2),
                    changed: false
                },
            ]
        );
        assert_eq!(diff.remote.line(1), "二\n");
    }

    #[test]
    fn marks_replacements_and_the_final_newline() {
        let diff = Comparison::new("old\nlast".into(), "new\nlast\n".into()).unwrap();
        assert_eq!(diff.rows.len(), 2);
        assert!(diff.rows.iter().all(|row| row.changed));
        assert_eq!(diff.local.line(1), "last");
        assert_eq!(diff.remote.line(1), "last\n");
        let diff = Comparison::new("old\n".into(), String::new()).unwrap();
        assert_eq!(
            diff.rows[0],
            Row {
                local: Some(0),
                remote: None,
                changed: true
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
        assert_eq!(diff.changes, [1..3, 4..5]);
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
        assert!(empty_view.diff.changes.is_empty());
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
        assert_eq!(diff.local.line(1), "x\n");
        assert_eq!(diff.rows[1].local, Some(1));
        assert_eq!(diff.rows[1].remote, None);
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
        assert!(Comparison::new("\n".repeat(MAX_LINES + 1), String::new()).is_none());
    }
}
