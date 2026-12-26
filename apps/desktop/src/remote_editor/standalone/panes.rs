//! Keep the source headers and text panes on the same draggable divider.
use super::*;
use gpui::{DragMoveEvent, MouseButton, MouseDownEvent, relative};

struct CompareDivider(gpui::EntityId);

impl RemoteComparison {
    pub(super) fn resizable_panes(
        &self,
        overview: bool,
        contents: impl IntoElement,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let inset = overview_inset(overview);
        let id = cx.entity().entity_id();
        div()
            .id("compare-resizable-panes")
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .on_drag_move(cx.listener(
                move |view: &mut Self, ev: &DragMoveEvent<CompareDivider>, _, cx| {
                    let width = f32::from(ev.bounds.size.width) - inset;
                    if ev.drag(cx).0 == id && width > 0. {
                        let x = f32::from(ev.event.position.x - ev.bounds.left()) - inset;
                        view.left_share = (x / width).clamp(0.2, 0.8);
                        if let Some(comparison) = &view.comparison {
                            comparison.remeasure_wrapped_rows();
                        }
                        cx.notify();
                    }
                },
            ))
            .child(contents)
            .child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(px(inset))
                    .right_0()
                    .child(
                        div()
                            .id("compare-divider")
                            .debug_selector(|| "compare-divider".into())
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .left(relative(self.left_share))
                            .ml(px(-4.))
                            .w(px(9.))
                            .flex()
                            .justify_center()
                            .occlude()
                            .cursor(gpui::CursorStyle::ResizeLeftRight)
                            .hover(|d| d.bg(c(color::ACCENT).opacity(0.18)))
                            .child(div().w(px(1.)).h_full().bg(c(color::BORDER)))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|view, ev: &MouseDownEvent, window, cx| {
                                    window.prevent_default();
                                    if ev.click_count >= 2 {
                                        view.left_share = 0.5;
                                        if let Some(comparison) = &view.comparison {
                                            comparison.remeasure_wrapped_rows();
                                        }
                                        cx.notify();
                                    }
                                }),
                            )
                            .on_drag(CompareDivider(id), |_, _, _, cx| cx.new(|_| gpui::Empty))
                            .tooltip(crate::files_panel::tip(
                                tr(
                                    cx,
                                    "remote-compare-resize",
                                    "Drag to resize · double-click for equal widths",
                                ),
                                &[],
                            )),
                    ),
            )
    }
}
