//! Draft editing and line inspection in the saved-file comparison tab.
use super::*;

const DIFF_DELAY: std::time::Duration = std::time::Duration::from_millis(150);
const PREVIEW_CHARS: usize = 512;

impl RemoteComparison {
    pub(super) fn watch_draft(
        &self,
        buffer: &Entity<EditorState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.subscribe_in(
            buffer,
            window,
            |view, buffer, event: &InputEvent, window, cx| {
                let Some(side) = view
                    .buffers
                    .as_ref()
                    .and_then(|buffers| buffers.iter().position(|candidate| candidate == buffer))
                else {
                    return;
                };
                if matches!(event, InputEvent::Focus) {
                    view.inspection_side = side;
                    cx.notify();
                }
                if !matches!(event, InputEvent::Change)
                    || view.working
                    || (!view.editing && view.inline_side != Some(side))
                {
                    return;
                }
                let Some(drafts) = &mut view.drafts else {
                    return;
                };
                let text = buffer.read(cx).text();
                if !drafts[side].writable() || text == drafts[side].text.as_str() {
                    return;
                }
                drafts[side].text = text.to_string();
                // An earlier block undo cannot safely replace a subsequently typed draft.
                view.undo.retain(|(target, _)| *target != side);
                view.generation += 1;
                view.notice = None;
                view.refresh_draft_diff(window, cx);
                cx.notify();
            },
        )
        .detach();
        cx.observe(buffer, |view, buffer, cx| {
            if view.show_files {
                cx.notify();
            } else if let Some(side) = view.inline_side
                && view
                    .buffers
                    .as_ref()
                    .is_some_and(|buffers| buffers[side] == buffer)
            {
                if view.live_diff.is_none()
                    && !view.live_diff_failed
                    && let Some(diff) = &mut view.comparison
                {
                    diff.reveal_caret(side, buffer.read(cx).cursor_position().line as usize);
                }
                cx.notify();
            }
        })
        .detach();
    }

    fn refresh_draft_diff(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        const MAX: usize = jettyterm_compare_core::text::MAX_TEXT_BYTES;
        self.live_diff.take();
        self.live_diff = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(DIFF_DELAY).await;
            let Ok(texts) = this.update_in(cx, |view, _, _| {
                view.drafts.as_ref().and_then(|drafts| {
                    drafts.iter().all(|draft| draft.text.len() <= MAX).then(|| {
                        (
                            drafts.each_ref().map(|draft| draft.text.clone()),
                            view.rules,
                        )
                    })
                })
            }) else {
                return;
            };
            let diff = if let Some(([left, right], rules)) = texts {
                blocking::unblock(move || Comparison::with_rules(left, right, rules).ok()).await
            } else {
                None
            };
            let _ = this.update_in(cx, |view, window, cx| {
                let caret = view.inline_caret(window, cx);
                view.live_diff_failed = diff.is_none();
                match (diff, &mut view.comparison) {
                    (Some(diff), Some(current)) => current.replace_live_diff(diff, caret),
                    (Some(diff), slot @ None) => {
                        let mut comparison = ComparisonView::new(diff);
                        comparison.set_wrap(view.wrap);
                        *slot = Some(comparison);
                    }
                    (None, _) if !view.show_files => {
                        // Keep the aligned view and current draft open. Disable stale
                        // row actions until the edit is undone or the draft is shortened.
                        view.notice = Some(MergeNotice::Limit);
                    }
                    (None, slot) => *slot = None,
                }
                view.live_diff.take();
                if !view.live_diff_failed
                    && let Some((side, line)) = caret
                    && !view
                        .comparison
                        .as_ref()
                        .is_some_and(|diff| diff.displays_caret(side, line))
                {
                    view.inspect_line(side, None, window, cx);
                }
                cx.notify();
            });
        }));
    }

    pub(super) fn start_editing(
        &mut self,
        side: usize,
        line: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.loading || self.working || !self.draft_writable(side) {
            return;
        }
        let Some(buffers) = &self.buffers else { return };
        self.path_edit = None;
        self.inline_side = None;
        self.editing = true;
        self.show_files = true;
        self.inspection_side = side;
        let mut lines = self.comparison.as_ref().map_or([None, None], |comparison| {
            line.map_or([None, None], |line| {
                comparison.preview_lines(Some((side, line)))
            })
        });
        lines[side] = line;
        for (index, line) in lines.into_iter().enumerate() {
            let Some(line) = line else { continue };
            let buffer = &buffers[index];
            let offset = buffer.update(cx, |state, cx| {
                let offset = state.text().line_start_offset(line);
                state.set_selected_range(offset..offset, cx);
                offset
            });
            // The editor's scroll limits update after the panes are mounted.
            let buffer = buffer.downgrade();
            window.on_next_frame(move |_, cx| {
                let _ = buffer.update(cx, |state, cx| {
                    if state.selected_range() == (offset..offset) {
                        state.set_selected_range(offset..offset, cx);
                    }
                });
            });
        }
        // Commit focus after the click finishes bubbling through the comparison tab.
        let view = cx.entity().downgrade();
        let buffer = buffers[side].downgrade();
        window.defer(cx, move |window, cx| {
            let Some(view) = view.upgrade() else { return };
            let Some(buffer) = buffer.upgrade() else {
                return;
            };
            let view = view.read(cx);
            if view.editing
                && view
                    .buffers
                    .as_ref()
                    .is_some_and(|buffers| buffers[side] == buffer)
            {
                buffer.update(cx, |state, cx| state.focus(window, cx));
            }
        });
        cx.notify();
    }

    pub(super) fn edit_drafts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let preferred = self.inspection_side;
        let side = [preferred, 1 - preferred]
            .into_iter()
            .find(|&side| self.draft_writable(side));
        if let Some(side) = side {
            let line = (!self.show_files)
                .then(|| {
                    self.comparison
                        .as_ref()
                        .and_then(|comparison| comparison.preview_lines(None)[side])
                })
                .flatten();
            self.start_editing(side, line, window, cx);
        }
    }

    pub(super) fn draft_writable(&self, side: usize) -> bool {
        self.drafts
            .as_ref()
            .is_some_and(|drafts| drafts[side].writable())
    }

    pub(super) fn inspection_footer(&self, overview: bool, cx: &App) -> Option<gpui::Div> {
        let buffers = self.buffers.as_ref()?;
        let states = buffers.each_ref().map(|buffer| buffer.read(cx));
        let positions = states.map(EditorState::cursor_position);
        let side = self.inspection_side;
        let focused_line = positions[side].line as usize;
        let has_caret = self.show_files || self.inline_side == Some(side);
        let caret = has_caret.then_some((side, focused_line));
        let comparison = self
            .comparison
            .as_ref()
            .filter(|_| self.live_diff.is_none());
        let lines = comparison.map_or([None, None], |diff| diff.preview_lines(caret));
        let [left, right] = comparison.map_or([None, None], |diff| diff.styled_preview(caret));
        let badge = |side: usize| {
            let position = if self.show_files || self.inline_side == Some(side) {
                Some(positions[side])
            } else {
                lines[side].map(|line| Position::new(line as u32, 0))
            };
            let label = if side == 0 {
                tr(cx, "remote-merge-left", "Left")
            } else {
                tr(cx, "remote-merge-right", "Right")
            };
            let position = position.map_or_else(
                || "—".into(),
                |pos| {
                    format!(
                        "{} {} · {} {}",
                        tr(cx, "editor-status-line", "Ln"),
                        pos.line + 1,
                        tr(cx, "editor-status-column", "Col"),
                        pos.character + 1
                    )
                },
            );
            format!("{label} · {position}")
        };
        let preview = |index: usize, styled: Option<gpui::StyledText>| {
            let line =
                lines[index].or_else(|| (index == side && has_caret).then_some(focused_line));
            let text = styled.map_or_else(
                || {
                    line.map(|line| {
                        let rope = states[index].text();
                        let slice =
                            rope.slice(rope.line_start_offset(line)..rope.line_end_offset(line));
                        let mut chars = slice.chars();
                        let mut preview: String = chars.by_ref().take(PREVIEW_CHARS).collect();
                        if chars.next().is_some() {
                            preview.push('…');
                        }
                        preview
                    })
                    .unwrap_or_else(|| "—".into())
                    .into_any_element()
                },
                IntoElement::into_any_element,
            );
            div()
                .flex()
                .min_w_0()
                .gap_2()
                .px_3()
                .font_family(crate::theme::MONO_FONT)
                .child(
                    div()
                        .w(px(24.))
                        .flex_none()
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(if index == 0 { "→" } else { "←" }),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(text),
                )
        };
        Some(
            div()
                .debug_selector(|| "compare-line-inspection".into())
                .flex_none()
                .min_w_0()
                .bg(c(color::SURFACE))
                .border_t_1()
                .border_color(c(color::BORDER))
                .child(
                    div()
                        .flex()
                        .border_b_1()
                        .border_color(c(color::BORDER))
                        .text_color(c(color::TEXT_SECONDARY))
                        .when(overview, |d| {
                            d.child(div().flex_none().w(px(overview_inset(overview))))
                        })
                        .child(div().flex().flex_1().min_w_0().children((0..2).map(|side| {
                            comparison_column(side, self.left_share)
                                .debug_selector(move || format!("compare-line-position-{side}"))
                                .map(|d| {
                                    if let Some(diff) = self
                                        .comparison
                                        .as_ref()
                                        .filter(|_| overview && !self.wrap && !self.show_files)
                                    {
                                        d.child(diff.horizontal_footer(side, badge(side)))
                                    } else {
                                        d.px_3().child(badge(side))
                                    }
                                })
                        }))),
                )
                .child(preview(0, left))
                .child(preview(1, right)),
        )
    }
}
