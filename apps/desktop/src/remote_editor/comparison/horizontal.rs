//! One horizontal offset per pane, shared by its virtualized rows and footer.
use super::*;
use gpui::{Bounds, Pixels, Point, Size, canvas, point, size};
use gpui_component::scroll::{Scrollbar, ScrollbarHandle, ScrollbarMode};
use std::cell::Cell;

#[derive(Clone, Default)]
pub(super) struct HorizontalScroll(Rc<State>);

#[derive(Default)]
struct State {
    offset: Cell<Pixels>,
    content_width: Cell<Pixels>,
    pane_width: Cell<Pixels>,
    track: Cell<Bounds<Pixels>>,
}

impl HorizontalScroll {
    pub(super) fn x(&self) -> Pixels {
        self.0.offset.get()
    }

    pub(super) fn record_width(&self, width: Pixels) {
        self.0
            .content_width
            .set(self.0.content_width.get().max(width));
    }

    pub(super) fn reset_width(&self) {
        self.0.content_width.set(px(0.));
    }

    fn extent(&self) -> Pixels {
        (self.0.content_width.get() - self.0.pane_width.get()).max(px(0.))
    }

    pub(super) fn footer(&self, side: usize, badge: String) -> gpui::Div {
        let pane = self.clone();
        let track = self.clone();
        div()
            .relative()
            .flex()
            .items_center()
            .gap_2()
            .child(
                canvas(
                    move |bounds, _, _| pane.0.pane_width.set(bounds.size.width),
                    |_, _, _, _| (),
                )
                .absolute()
                .size_full(),
            )
            .child(div().flex_none().px_3().child(badge))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .h(px(16.))
                    .mr_2()
                    .debug_selector(move || format!("compare-horizontal-scroll-{side}"))
                    .child(
                        canvas(
                            move |bounds, window, _| {
                                track.0.track.set(bounds);
                                // The list above has measured its visible rows.
                                let offset = track.offset();
                                track.set_offset(offset);
                                if track.offset() != offset {
                                    window.refresh();
                                }
                            },
                            |_, _, _, _| (),
                        )
                        .absolute()
                        .size_full(),
                    )
                    .child(
                        Scrollbar::horizontal(self)
                            .id(("compare-horizontal-scrollbar", side))
                            .viewport_from_layout()
                            .mode(ScrollbarMode::Always),
                    ),
            )
    }

    pub(super) fn scroll_by(&self, delta: Pixels) -> bool {
        let previous = self.offset();
        self.set_offset(point(previous.x + delta, px(0.)));
        self.offset() != previous
    }
}

impl ScrollbarHandle for HorizontalScroll {
    fn viewport_bounds(&self) -> Bounds<Pixels> {
        self.0.track.get()
    }

    fn content_size(&self) -> Size<Pixels> {
        let track = self.viewport_bounds().size;
        size(track.width + self.extent(), track.height)
    }

    fn offset(&self) -> Point<Pixels> {
        point(self.x(), px(0.))
    }

    fn set_offset(&self, offset: Point<Pixels>) {
        self.0.offset.set(offset.x.clamp(-self.extent(), px(0.)));
    }
}

pub(super) fn text_width(text: String, font_size: f32, window: &Window) -> Pixels {
    let run = gpui::TextRun {
        len: text.len(),
        font: gpui::font(crate::theme::MONO_FONT),
        color: c(color::TEXT),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    window
        .text_system()
        .shape_line(text.into(), px(font_size), &[run], None)
        .width()
}
