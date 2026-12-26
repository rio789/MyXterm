//! The diff owns the visible rows. The existing editor owns the draft, selection,
//! keyboard actions, undo history and marked text.
use super::*;
use gpui::{
    Bounds, ElementInputHandler, EntityInputHandler, MouseButton, MouseDownEvent, MouseMoveEvent,
    Pixels, Point, StyledText, UTF16Selection, canvas, fill, point, size,
};
use jettyterm_compare_ui::text::MAX_PREVIEW_BYTES;
use std::ops::Range;

/// Displayed tab expansion must match the shared diff renderer.
fn boundary_pairs(line: &str) -> impl Iterator<Item = (usize, usize)> + '_ {
    let mut display = 0;
    std::iter::once((0, 0)).chain(line.char_indices().map(move |(index, ch)| {
        display += if ch == '\t' { 4 } else { ch.len_utf8() };
        (index + ch.len_utf8(), display)
    }))
}

impl RemoteComparison {
    pub(super) fn inline_keyboard_host(&self) -> Option<gpui::Div> {
        let side = self.inline_side?;
        let buffer = &self.buffers.as_ref()?[side];
        // Clip this editor entirely. Its focus tree still supplies the normal
        // editor actions, while the virtualized diff paints the document.
        Some(
            div()
                .key_context("ComparisonInlineEditor")
                .absolute()
                .left_0()
                .top_0()
                .w(px(0.))
                .h(px(0.))
                .overflow_hidden()
                .child(
                    editor(buffer, 13., self.working || !self.draft_writable(side))
                        .w(px(600.))
                        .h(px(360.)),
                ),
        )
    }

    pub(super) fn inline_caret(&self, window: &Window, cx: &App) -> Option<(usize, usize)> {
        let side = self.inline_side?;
        let state = self.buffers.as_ref()?[side].read(cx);
        state
            .focus_handle(cx)
            .is_focused(window)
            .then(|| (side, state.cursor_position().line as usize))
    }

    pub(super) fn inline_line(
        &self,
        side: usize,
        line: usize,
        text: &str,
        mut code: StyledText,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        // Show edits on existing rows immediately. The background comparison
        // subsequently supplies fresh row alignment and character highlights.
        let provisional = self
            .inline_side
            .filter(|&active| active == side)
            .and(self.buffers.as_ref())
            .map(|buffers| buffers[side].read(cx).text())
            .filter(|rope| line < rope.lines_len())
            .map(|rope| rope.slice(rope.line_start_offset(line)..rope.line_end_offset(line)))
            .filter(|line| *line != text.trim_end_matches('\n'))
            .map(|line| line.to_string());
        if let Some(provisional) = &provisional {
            code =
                jettyterm_compare_ui::text::line_preview(provisional, &[], c(color::TEXT).into());
        }
        let body = provisional
            .as_deref()
            .unwrap_or(text)
            .trim_end_matches('\n');
        let body = body[..body.floor_char_boundary(MAX_PREVIEW_BYTES)].to_owned();
        let click_body = body.clone();
        let drag_body = body.clone();
        let layout = code.layout().clone();
        let click_layout = layout.clone();
        let drag_layout = layout.clone();
        let entity = cx.entity();
        let wrap = self.wrap;
        div()
            .relative()
            .w_full()
            .flex()
            .overflow_hidden()
            .map(|d| {
                if wrap {
                    d.items_start().whitespace_normal()
                } else {
                    d.h_full().items_center().whitespace_nowrap()
                }
            })
            .cursor(gpui::CursorStyle::IBeam)
            .debug_selector(move || format!("compare-edit-{side}-{line}"))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                    let column = hit_column(&click_layout, &click_body, event.position, wrap);
                    if !view.click_inline(side, line, column, event.modifiers.shift, window, cx) {
                        view.inspect_line(side, Some(line), window, cx);
                    }
                    cx.stop_propagation();
                }),
            )
            .on_mouse_move(
                cx.listener(move |view, event: &MouseMoveEvent, window, cx| {
                    if event.pressed_button != Some(MouseButton::Left) {
                        view.inline_drag = false;
                    } else if view.inline_drag && view.inline_side == Some(side) {
                        let column = hit_column(&drag_layout, &drag_body, event.position, wrap);
                        view.click_inline(side, line, column, true, window, cx);
                    }
                }),
            )
            .child(div().min_w_0().flex_1().overflow_hidden().child(code))
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, cx| {
                        let view = entity.read(cx);
                        if view.inline_side != Some(side) {
                            return;
                        }
                        let Some(buffers) = &view.buffers else { return };
                        let state = buffers[side].read(cx);
                        let focus = state.focus_handle(cx);
                        if !focus.is_focused(window) {
                            return;
                        }
                        let rope = state.text();
                        if line >= rope.lines_len() {
                            return;
                        }
                        let start = rope.line_start_offset(line);
                        let end = start + body.len();
                        // During asynchronous recomputation the visible row may
                        // describe older text. Never paint a caret on a stale row.
                        if !rope
                            .try_slice(start..end)
                            .is_ok_and(|prefix| prefix == body.as_str())
                        {
                            return;
                        }
                        let display_index = |offset: usize| {
                            let column = offset.clamp(start, end) - start;
                            boundary_pairs(&body)
                                .take_while(|(byte, _)| *byte <= column)
                                .last()
                                .map_or(0, |(_, index)| index)
                        };
                        let caret_position = |offset| {
                            let mut p = layout
                                .position_for_index(display_index(offset))
                                .unwrap_or(bounds.origin);
                            p.x = p.x.clamp(bounds.left(), bounds.right());
                            if !wrap {
                                p.y = bounds.top();
                            }
                            p
                        };
                        let line_height = if wrap {
                            comparison::comparison_line_height(COMPARISON_FONT_SIZE)
                        } else {
                            bounds.size.height
                        };
                        let selection = state.selected_range();
                        if selection.start < selection.end
                            && selection.end > start
                            && selection.start < end
                        {
                            let tint = c(color::ACCENT).opacity(0.25);
                            if wrap && let Some(line) = layout.line_layout_for_index(0) {
                                // Use glyph positions at each wrap boundary to paint only
                                // the selected text on each visual line.
                                let unwrapped = &line.unwrapped_layout;
                                let from = display_index(selection.start);
                                let to = display_index(selection.end);
                                let mut start = 0;
                                for (row, end) in line
                                    .wrap_boundaries()
                                    .iter()
                                    .map(|b| unwrapped.runs[b.run_ix].glyphs[b.glyph_ix].index)
                                    .chain([line.len()])
                                    .enumerate()
                                {
                                    if from < end && to > start {
                                        let origin = unwrapped.x_for_index(start);
                                        let left = (unwrapped.x_for_index(from.max(start))
                                            - origin)
                                            .clamp(px(0.), bounds.size.width);
                                        let right = (unwrapped.x_for_index(to.min(end)) - origin)
                                            .clamp(left, bounds.size.width);
                                        window.paint_quad(fill(
                                            Bounds::new(
                                                point(
                                                    bounds.left() + left,
                                                    bounds.top() + line_height * row,
                                                ),
                                                size(right - left, line_height),
                                            ),
                                            tint,
                                        ));
                                    }
                                    if to <= end {
                                        break;
                                    }
                                    start = end;
                                }
                            } else {
                                let left = caret_position(selection.start);
                                let right = caret_position(selection.end);
                                window.paint_quad(fill(
                                    Bounds::new(
                                        left,
                                        size((right.x - left.x).max(px(0.)), line_height),
                                    ),
                                    tint,
                                ));
                            }
                        }
                        // The final visual segment also represents the logical newline.
                        // Give it a visible selection even on an empty line.
                        if end == rope.line_end_offset(line)
                            && line + 1 < rope.lines_len()
                            && selection.start <= end
                            && selection.end > end
                        {
                            let tail = caret_position(end);
                            window.paint_quad(fill(
                                Bounds::new(
                                    tail,
                                    size(px(5.).min(bounds.right() - tail.x), line_height),
                                ),
                                c(color::ACCENT).opacity(0.25),
                            ));
                        }
                        if state.cursor_position().line as usize == line {
                            let caret = Bounds::new(
                                caret_position(state.cursor()),
                                size(px(1.), line_height),
                            );
                            window.paint_quad(fill(caret, c(color::TEXT)));
                            window.handle_input(
                                &focus,
                                ElementInputHandler::new(caret, entity.clone()),
                                cx,
                            );
                        }
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
            .into_any_element()
    }

    fn click_inline(
        &mut self,
        side: usize,
        line: usize,
        column: usize,
        extend: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.working || self.loading {
            return false;
        }
        let writable = self.draft_writable(side);
        let (Some(drafts), Some(comparison), Some(buffers)) =
            (&self.drafts, &mut self.comparison, &self.buffers)
        else {
            return false;
        };
        if !comparison.is_current_text(side, &drafts[side].text) {
            return false;
        }
        let buffer = buffers[side].clone();
        let extend = extend && self.inline_side == Some(side);
        self.path_edit = None;
        self.inline_drag = true;
        self.inline_side = Some(side);
        self.inspection_side = side;
        comparison.inspect(side, line);
        buffer.update(cx, |state, cx| {
            let offset = state.text().line_start_offset(line) + column;
            let previous = state.selected_range();
            let anchor = if !extend {
                offset
            } else if state.is_selection_reversed() {
                previous.end
            } else {
                previous.start
            };
            state.set_readonly(!writable, cx);
            state.set_selected_range_with_direction(
                anchor.min(offset)..anchor.max(offset),
                offset < anchor,
                cx,
            );
            state.focus(window, cx);
            window.notify_text_selection_changed(&state.focus_handle(cx));
        });
        cx.notify();
        true
    }

    fn inline_input_buffer(&self) -> Option<Entity<EditorState>> {
        let side = self.inline_side?;
        (!self.working && !self.show_files && self.draft_writable(side))
            .then(|| self.buffers.as_ref().map(|buffers| buffers[side].clone()))
            .flatten()
    }
}

fn hit_column(layout: &gpui::TextLayout, body: &str, position: Point<Pixels>, wrap: bool) -> usize {
    let origin = layout.position_for_index(0).unwrap_or(position);
    let displayed = layout.line_layout_for_index(0).map_or(0, |line| {
        if wrap {
            let line_height = comparison::comparison_line_height(COMPARISON_FONT_SIZE);
            let position = position - origin;
            if position.y >= line.size(line_height).height {
                line.len()
            } else {
                line.closest_index_for_position(position, line_height)
                    .unwrap_or_else(|index| index)
            }
        } else {
            line.unwrapped_layout
                .closest_index_for_x(position.x - origin.x)
        }
    });
    boundary_pairs(body)
        .min_by_key(|(_, index)| index.abs_diff(displayed))
        .map_or(0, |(byte, _)| byte)
}

impl EntityInputHandler for RemoteComparison {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        self.inline_input_buffer()?.update(cx, |editor, cx| {
            editor.text_for_range(range, adjusted, window, cx)
        })
    }

    fn selected_text_range(
        &mut self,
        ignore_disabled: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        self.inline_input_buffer()?.update(cx, |editor, cx| {
            editor.selected_text_range(ignore_disabled, window, cx)
        })
    }

    fn marked_text_range(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        let buffer = self.inline_input_buffer()?;
        buffer.update(cx, |editor, cx| editor.marked_text_range(window, cx))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(buffer) = self.inline_input_buffer() {
            buffer.update(cx, |editor, cx| editor.unmark_text(window, cx));
        }
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(buffer) = self.inline_input_buffer() {
            buffer.update(cx, |editor, cx| {
                editor.replace_text_in_range(range, text, window, cx)
            });
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(buffer) = self.inline_input_buffer() {
            buffer.update(cx, |editor, cx| {
                editor.replace_and_mark_text_in_range(range, text, selected, window, cx)
            });
        }
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        caret: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        Some(caret)
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}
