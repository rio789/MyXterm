//! Full-document navigation for the standalone comparison.
use super::*;
use gpui::{
    BorderStyle, Bounds, DispatchPhase, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    Pixels, canvas, fill, outline, point, size,
};
use std::cell::Cell;

pub(super) const WIDTH: f32 = 22.;

#[derive(Clone, Copy)]
struct Drag {
    start_y: Pixels,
    grab_rows: f32,
    moved: bool,
}

#[derive(Clone)]
pub(super) struct Overview {
    drag: Cell<Option<Drag>>,
    len: usize,
    blocks: Vec<Range<usize>>,
    // Left only, replacement, right only. Use separate lanes even when colors
    // are hard to distinguish or different changes land on the same pixel.
    lanes: [Vec<Range<usize>>; 3],
}

impl Overview {
    pub(super) fn new(diff: &Comparison) -> Self {
        let mut lanes: [Vec<Range<usize>>; 3] = Default::default();
        for (i, row) in diff
            .rows()
            .iter()
            .enumerate()
            .filter(|(_, row)| row.changed)
        {
            let lane = match (row.local, row.remote) {
                (Some(_), None) => 0,
                (None, Some(_)) => 2,
                _ => 1,
            };
            let ranges = &mut lanes[lane];
            if let Some(last) = ranges.last_mut().filter(|last| last.end == i) {
                last.end += 1;
            } else {
                ranges.push(i..i + 1);
            }
        }
        Self {
            drag: Cell::new(None),
            len: diff.rows().len(),
            blocks: diff.changes().to_vec(),
            lanes,
        }
    }

    pub(super) fn swap_sides(&mut self) {
        self.lanes.swap(0, 2);
    }

    fn nearest_block(&self, fraction: f32) -> Option<usize> {
        let row = fraction.clamp(0., 1.) * self.len as f32;
        let next = self.blocks.partition_point(|block| block.end as f32 <= row);
        match (
            next.checked_sub(1).and_then(|i| self.blocks.get(i)),
            self.blocks.get(next),
        ) {
            (Some(before), Some(after))
                if row < after.start as f32
                    && row - before.end as f32 <= after.start as f32 - row =>
            {
                Some(next - 1)
            }
            (_, Some(_)) => Some(next),
            (Some(_), None) => Some(next - 1),
            _ => None,
        }
    }

    fn row_at(&self, y: Pixels, bounds: Bounds<Pixels>) -> f32 {
        ((y - bounds.top()) / bounds.size.height) * self.len as f32
    }

    fn scroll_to_row(view: &ComparisonView, row: f32) {
        let visible = &view.visible_rows;
        if visible.is_empty() {
            return;
        }
        let row = row.max(0.);
        let index = visible.partition_point(|&candidate| candidate < row.floor() as usize);
        let fraction = if visible
            .get(index)
            .is_some_and(|&line| line == row.floor() as usize)
        {
            row.fract()
        } else {
            0.
        };

        if view.wrap {
            let list = &view.wrapped_list;
            let height = list
                .bounds_for_item(index)
                .map_or(px(0.), |bounds| bounds.size.height);
            list.scroll_to(ListOffset {
                item_ix: index,
                offset_in_item: height * fraction,
            });
        } else {
            let state = view.scroll.0.borrow();
            if let Some(layout) = state.last_item_size {
                let row_height = layout.contents.height / visible.len() as f32;
                let max = (layout.contents.height - layout.item.height).max(px(0.));
                state.base_handle.set_offset(point(
                    state.base_handle.offset().x,
                    -(row_height * (index as f32 + fraction)).clamp(px(0.), max),
                ));
            }
        }
    }

    fn track_drag<V: ComparisonHost>(
        self: &Rc<Self>,
        bounds: Bounds<Pixels>,
        host: gpui::WeakEntity<V>,
        window: &mut Window,
    ) {
        let overview = self.clone();
        let move_host = host.clone();
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
            if phase != DispatchPhase::Capture {
                return;
            }
            let Some(mut drag) = overview.drag.get() else {
                return;
            };
            if !event.dragging() {
                overview.drag.set(None);
                return;
            }
            drag.moved |= (event.position.y - drag.start_y).abs() >= px(3.);
            overview.drag.set(Some(drag));
            if drag.moved {
                let row = overview.row_at(event.position.y, bounds) - drag.grab_rows;
                let _ = move_host.update(cx, |host, cx| {
                    if let Some(view) = host.comparison()
                        && Rc::ptr_eq(&view.overview, &overview)
                    {
                        Self::scroll_to_row(view, row);
                        cx.notify();
                        cx.stop_propagation();
                    }
                });
            }
        });
        let overview = self.clone();
        window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
            if phase != DispatchPhase::Capture || event.button != MouseButton::Left {
                return;
            }
            let Some(drag) = overview.drag.take() else {
                return;
            };
            let _ = host.update(cx, |host, cx| {
                let Some(view) = host
                    .comparison_mut()
                    .filter(|view| Rc::ptr_eq(&view.overview, &overview))
                else {
                    return;
                };
                if drag.moved || (event.position.y - drag.start_y).abs() >= px(3.) {
                    let row = overview.row_at(event.position.y, bounds) - drag.grab_rows;
                    Self::scroll_to_row(view, row);
                } else if bounds.contains(&event.position)
                    && let Some(block) = overview.nearest_block(
                        overview.row_at(event.position.y, bounds) / overview.len as f32,
                    )
                {
                    if view.visible_blocks.binary_search(&block).is_err() {
                        view.set_filter(RowFilter::Context);
                    }
                    view.select_with_scroll(block, true);
                }
                cx.notify();
                cx.stop_propagation();
            });
        });
    }

    pub(super) fn render<V: ComparisonHost>(
        self: &Rc<Self>,
        view: &ComparisonView,
        cx: &Context<V>,
    ) -> impl IntoElement {
        let geometry = Rc::new(Cell::new(None::<Bounds<Pixels>>));
        let hit_bounds = geometry.clone();
        let overview = self.clone();
        let host = cx.entity().downgrade();
        let selected = view.current;
        let visible = view.visible_rows.clone();
        let scroll = view.scroll.clone();
        let wrapped = view.wrap.then(|| view.wrapped_list.clone());
        let track = c(color::BORDER);
        let [left, replacement, right, focus, viewport] = [
            color::ERROR,
            color::WARN,
            color::OK,
            color::ACCENT,
            color::TEXT_SECONDARY,
        ]
        .map(c);
        div()
            .id("remote-diff-overview")
            .debug_selector(|| "remote-diff-overview".into())
            .flex_none()
            .w(px(WIDTH))
            .bg(c(color::RAISED))
            .border_r_1()
            .border_color(track)
            .tooltip(crate::files_panel::tip(
                tr(
                    cx,
                    "remote-diff-overview-tip",
                    "Difference overview. Drag to scroll both panes. Click to jump to the nearest change. Left: left-only. Center: replacement. Right: right-only. Outline: visible rows.",
                ),
                &[],
            ))
            .when(!visible.is_empty() || !self.blocks.is_empty(), |d| {
                d.cursor_pointer().on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |host, event: &MouseDownEvent, window, cx| {
                        let Some(bounds) = hit_bounds.get().filter(|b| b.size.height > px(0.)) else {
                            return;
                        };
                        let Some(view) = host.comparison() else {
                            return;
                        };
                        let rows = viewport_rows(
                            &view.visible_rows,
                            &view.scroll,
                            view.wrap.then_some(&view.wrapped_list),
                        );
                        let row = view.overview.row_at(event.position.y, bounds);
                        let grab_rows = rows.map_or(0., |rows| {
                            if rows.contains(&row) {
                                row - rows.start
                            } else {
                                (rows.end - rows.start) / 2.
                            }
                        });
                        view.overview.drag.set(Some(Drag {
                            start_y: event.position.y,
                            grab_rows,
                            moved: false,
                        }));
                        window.prevent_default();
                        cx.stop_propagation();
                    }),
                )
            })
            .child(
                canvas(
                    move |bounds, _, _| geometry.set(Some(bounds)),
                    move |bounds, (), window, _| {
                        if overview.len == 0 || bounds.size.height < px(1.) {
                            return;
                        }
                        overview.track_drag(bounds, host.clone(), window);
                        let height = f32::from(bounds.size.height);
                        let len = overview.len as f32;
                        let at = |row: f32| height * row / len;
                        let rect = |x: f32, width: f32, top: f32, bottom: f32| {
                            Bounds::new(
                                point(bounds.left() + px(x), bounds.top() + px(top)),
                                size(px(width), px(bottom.min(height) - top)),
                            )
                        };

                        if let Some(block) = selected.and_then(|i| overview.blocks.get(i)) {
                            let top = at(block.start as f32).min(height - 2.).max(0.);
                            let bottom = at(block.end as f32).max(top + 2.);
                            window.paint_quad(fill(rect(1., 19., top, bottom), focus.opacity(0.30)));
                            window.paint_quad(fill(rect(1., 2., top, bottom), focus));
                        }

                        // Work per screen pixel, even for a 50,000-line file.
                        // Merge consecutive occupied pixels into one painted rectangle.
                        for (lane, (ranges, tint)) in overview.lanes.iter().zip([left, replacement, right]).enumerate() {
                            let mut start = None;
                            let pixels = height.ceil() as usize;
                            for y in 0..=pixels {
                                let top = y as f32 / height * len;
                                let bottom = (y + 1) as f32 / height * len;
                                let hit = y < pixels && ranges
                                    .get(ranges.partition_point(|r| r.end as f32 <= top))
                                    .is_some_and(|r| (r.start as f32) < bottom);
                                match (start, hit) {
                                    (None, true) => start = Some(y),
                                    (Some(from), false) => {
                                        window.paint_quad(fill(
                                            rect(4. + 5. * lane as f32, 4., from as f32, y as f32),
                                            tint,
                                        ));
                                        start = None;
                                    }
                                    _ => {}
                                }
                            }
                        }

                        // Paint runs after list prepaint, when the scroll handle
                        // already contains the offset for this frame.
                        if let Some(rows) = viewport_rows(&visible, &scroll, wrapped.as_ref()) {
                            let top = at(rows.start).min(height - 3.).max(0.);
                            let bottom = at(rows.end).max(top + 3.);
                            window.paint_quad(outline(
                                rect(1., 19., top, bottom),
                                viewport,
                                BorderStyle::Solid,
                            ));
                        }
                    },
                )
                .size_full(),
            )
    }
}

pub(super) fn viewport_rows(
    visible: &[usize],
    scroll: &UniformListScrollHandle,
    wrapped: Option<&ListState>,
) -> Option<Range<f32>> {
    let rows = if let Some(wrapped) = wrapped {
        wrapped_visible_positions(visible.len(), wrapped)?
    } else {
        uniform_visible_positions(visible, scroll)?
    };
    full_row_range(visible, rows.start, rows.end)
}

fn wrapped_visible_positions(count: usize, list: &ListState) -> Option<Range<f32>> {
    let top = list.logical_scroll_top();
    let viewport = list.viewport_bounds();
    let first = list.bounds_for_item(top.item_ix)?;
    if first.size.height <= px(0.) || viewport.size.height <= px(0.) {
        return None;
    }
    let start = top.item_ix as f32 + (top.offset_in_item / first.size.height).clamp(0., 1.);
    let mut end = start;
    for index in top.item_ix..count {
        let Some(row) = list.bounds_for_item(index) else {
            break;
        };
        if row.top() >= viewport.bottom() || row.size.height <= px(0.) {
            break;
        }
        let fraction = ((viewport.bottom() - row.top()) / row.size.height).min(1.);
        end = index as f32 + fraction;
        if fraction < 1. {
            break;
        }
    }
    (end > start).then_some(start..end)
}

pub(super) fn uniform_visible_positions(
    visible: &[usize],
    scroll: &UniformListScrollHandle,
) -> Option<Range<f32>> {
    let state = scroll.0.borrow();
    let layout = state.last_item_size?;
    let row_height = layout.contents.height / visible.len().max(1) as f32;
    if visible.is_empty() || row_height <= px(0.) || layout.item.height <= px(0.) {
        return None;
    }
    let top = (-state.base_handle.offset().y / row_height).max(0.);
    let bottom = (top + layout.item.height / row_height).min(visible.len() as f32);
    Some(top..bottom)
}

fn full_row_range(visible: &[usize], top: f32, bottom: f32) -> Option<Range<f32>> {
    let first = *visible.get(top.floor() as usize)? as f32 + top.fract();
    let last = bottom.ceil() - 1.;
    let end = *visible.get(last as usize)? as f32 + bottom - last;
    Some(first..end)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_document_coordinates_preserve_direction_and_nearest_block() {
        let diff = Comparison::new(
            "left\na\nb\nold\nc\nd\n".into(),
            "a\nb\nnew\nc\nd\nright\n".into(),
        )
        .unwrap();
        let mut overview = Overview::new(&diff);
        assert_eq!(overview.lanes, [vec![0..1], vec![3..4], vec![6..7]]);
        for (fraction, expected) in [(0., 0), (1. / 7., 0), (0.5, 1), (1., 2)] {
            assert_eq!(overview.nearest_block(fraction), Some(expected));
        }
        overview.swap_sides();
        assert_eq!(overview.lanes, [vec![6..7], vec![3..4], vec![0..1]]);
        assert_eq!(overview.nearest_block(0.5), Some(1));
    }

    #[test]
    fn viewport_projects_partial_rows_and_filter_gaps() {
        assert_eq!(full_row_range(&[5, 6, 20, 31], 0.5, 2.25), Some(5.5..20.25));
        assert_eq!(full_row_range(&[5, 6, 20, 31], 1., 4.), Some(6.0..32.0));
        assert_eq!(full_row_range(&[], 0., 0.), None);
    }
}
