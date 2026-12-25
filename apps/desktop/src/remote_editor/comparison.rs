//! EDIT-002. Align one local buffer and one reviewed remote snapshot.
use super::*;
use gpui::{ScrollStrategy, SharedString, UniformListScrollHandle, uniform_list};
use similar::{DiffTag, TextDiff};
use std::{ops::Range, time::Duration};

const MAX_LINES: usize = 50_000;
const MAX_PREVIEW_BYTES: usize = 1024;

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
}

pub(super) trait ComparisonHost: Sized + 'static {
    fn comparison(&self) -> Option<&ComparisonView>;
    fn comparison_mut(&mut self) -> Option<&mut ComparisonView>;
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
    div()
        .id(id)
        .debug_selector(move || id.into())
        .px_2()
        .py_1()
        .rounded_sm()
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
}

pub(super) fn comparison_headers([left, right]: [String; 2]) -> impl IntoElement {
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
        .child(header("comparison-left-source", left))
        .child(
            header("comparison-right-source", right)
                .border_l_1()
                .border_color(c(color::BORDER)),
        )
}

impl ComparisonView {
    pub(super) fn new(diff: Comparison) -> Self {
        let mut view = Self {
            diff,
            scroll: UniformListScrollHandle::new(),
            current: None,
        };
        view.select(0);
        view
    }

    fn select(&mut self, index: usize) -> bool {
        let Some(change) = self.diff.changes.get(index) else {
            return false;
        };
        self.current = Some(index);
        self.scroll
            .scroll_to_item(change.start, ScrollStrategy::Top);
        true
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
            .when_some(self.current, |d, current| {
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
            })
            .child(comparison_headers([local, remote]))
            .when(total == 0, |d| {
                d.child(div().px_3().py_1().child(tr(
                    cx,
                    "remote-diff-identical",
                    "No text differences",
                )))
            })
            .child(
                div().flex_1().min_h_0().overflow_hidden().child(
                    uniform_list(
                        "remote-comparison-rows",
                        self.diff.rows.len(),
                        cx.processor(move |editor: &mut V, range: Range<usize>, _, cx| {
                            let Some(diff) = editor.comparison() else {
                                return Vec::new();
                            };
                            let selected = diff.current.map(|i| &diff.diff.changes[i]);
                            range
                                .map(|index| {
                                    diff.diff.row(
                                        diff.diff.rows[index],
                                        selected.is_some_and(|range| range.contains(&index)),
                                        font_size,
                                        cx,
                                    )
                                })
                                .collect()
                        }),
                    )
                    .track_scroll(&self.scroll)
                    .size_full(),
                ),
            )
    }
}

impl Comparison {
    fn row(&self, row: Row, selected: bool, font_size: f32, cx: &App) -> gpui::Div {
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
            .child(cell(&self.local, row.local, row.changed, false, cx))
            .child(
                cell(&self.remote, row.remote, row.changed, true, cx)
                    .border_l_1()
                    .border_color(c(color::BORDER)),
            )
    }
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
    fn refuses_to_allocate_comparison_rows_for_extreme_inputs() {
        assert!(Comparison::new("\n".repeat(MAX_LINES + 1), String::new()).is_none());
    }
}
