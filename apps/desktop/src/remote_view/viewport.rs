//! Local viewport and scrollbar geometry shared by the RDP and VNC views.

use crate::theme::{c, color};
use gpui::{
    Bounds, DispatchPhase, MouseButton, MouseMoveEvent, MouseUpEvent, Pixels, Point, WeakEntity,
    Window, fill, point, px, size,
};
use jettyterm_remote_display::Fit;

const GUTTER: f32 = 12.0;
const INSET: f32 = 3.0;
const MIN_THUMB: f32 = 24.0;

#[derive(Clone, Copy, Default)]
pub struct Scroll {
    // A fraction per axis keeps the viewport in range when the pane or desktop resizes.
    position: [f32; 2],
    drag: Option<(usize, f32)>,
}

#[derive(Clone, Copy)]
pub struct Viewport {
    pub content: Bounds<Pixels>,
    pub fit: Fit,
    bars: [Option<Bar>; 2],
}

#[derive(Clone, Copy)]
struct Bar {
    axis: usize,
    gutter: Bounds<Pixels>,
    track: f32,
    thumb: f32,
    start: f32,
}

fn coordinate(p: Point<Pixels>, axis: usize) -> f32 {
    f32::from(if axis == 0 { p.x } else { p.y })
}

impl Scroll {
    pub fn layout(self, bounds: Bounds<Pixels>, remote: (u16, u16), zoom: Option<u16>) -> Viewport {
        let mut content = bounds;
        let mut fit = Fit::zoomed(
            f32::from(bounds.size.width),
            f32::from(bounds.size.height),
            remote.0,
            remote.1,
            zoom,
        );
        let mut bars = [None; 2];
        let width = f32::from(bounds.size.width);
        let height = f32::from(bounds.size.height);
        if zoom.is_some() && remote.0 > 0 && remote.1 > 0 && width > GUTTER && height > GUTTER {
            let horizontal = fit.w > width;
            let vertical = fit.h > height;
            // One gutter can leave too little room in the other direction.
            let horizontal = horizontal || (vertical && fit.w > width - GUTTER);
            let vertical = vertical || (horizontal && fit.h > height - GUTTER);
            let visible_w = if vertical { width - GUTTER } else { width };
            let visible_h = if horizontal { height - GUTTER } else { height };
            content.size = size(px(visible_w), px(visible_h));
            fit.x = if horizontal {
                -(fit.w - visible_w) * self.position[0]
            } else {
                ((visible_w - fit.w) / 2.0).floor()
            };
            fit.y = if vertical {
                -(fit.h - visible_h) * self.position[1]
            } else {
                ((visible_h - fit.h) / 2.0).floor()
            };
            if horizontal {
                let gutter = Bounds::new(
                    point(bounds.left(), content.bottom()),
                    size(px(visible_w), px(GUTTER)),
                );
                bars[0] = Some(Bar::new(0, gutter, visible_w, fit.w, self.position[0]));
            }
            if vertical {
                let gutter = Bounds::new(
                    point(content.right(), bounds.top()),
                    size(px(GUTTER), px(visible_h)),
                );
                bars[1] = Some(Bar::new(1, gutter, visible_h, fit.h, self.position[1]));
            }
        }
        Viewport { content, fit, bars }
    }

    pub fn press(&mut self, viewport: &Viewport, point: Point<Pixels>, left: bool) -> bool {
        let Some(bar) = viewport
            .bars
            .iter()
            .flatten()
            .find(|bar| bar.gutter.contains(&point))
        else {
            return false;
        };
        if left {
            let grab = bar.pointer(point) - bar.start;
            let grab = if (0.0..=bar.thumb).contains(&grab) {
                grab
            } else {
                bar.thumb / 2.0
            };
            self.drag = Some((bar.axis, grab));
            self.move_thumb(viewport, point);
        }
        true
    }

    pub fn dragging(self) -> bool {
        self.drag.is_some()
    }

    pub fn release(&mut self) -> bool {
        self.drag.take().is_some()
    }

    pub fn move_thumb(&mut self, viewport: &Viewport, point: Point<Pixels>) {
        if let Some((axis, grab)) = self.drag
            && let Some(bar) = viewport.bars[axis]
        {
            self.position[axis] =
                ((bar.pointer(point) - grab) / (bar.track - bar.thumb)).clamp(0.0, 1.0);
        }
    }
}

impl Bar {
    fn new(axis: usize, gutter: Bounds<Pixels>, visible: f32, total: f32, position: f32) -> Self {
        let track = (visible - 2.0 * INSET).max(1.0);
        // Leave some travel even when the desktop only just overflows.
        let thumb = (track * visible / total).max(MIN_THUMB).min(track * 0.98);
        Self {
            axis,
            gutter,
            track,
            thumb,
            start: (track - thumb) * position,
        }
    }

    fn pointer(self, point: Point<Pixels>) -> f32 {
        coordinate(point - self.gutter.origin, self.axis) - INSET
    }

    fn paint(self, window: &mut Window) {
        window.paint_quad(fill(self.gutter, c(color::TERMINAL)));
        let along = px(INSET + self.start);
        let across = px(INSET);
        let thickness = px(GUTTER - 2.0 * INSET);
        let (origin, extent) = if self.axis == 0 {
            (point(along, across), size(px(self.thumb), thickness))
        } else {
            (point(across, along), size(thickness, px(self.thumb)))
        };
        let thumb = Bounds::new(self.gutter.origin + origin, extent);
        window.paint_quad(fill(thumb, c(color::TEXT_SECONDARY)).corner_radii(thickness / 2.0));
    }
}

impl Viewport {
    // Follow the pointer even when it leaves the pane, until the left button is released.
    pub fn track_drag<V: 'static>(
        self,
        window: &mut Window,
        view: WeakEntity<V>,
        scroll: fn(&mut V) -> &mut Scroll,
    ) {
        let release_view = view.clone();
        window.on_mouse_event(move |ev: &MouseMoveEvent, phase, _, cx| {
            if phase == DispatchPhase::Capture {
                let _ = view.update(cx, |view, cx| {
                    if scroll(view).dragging() {
                        scroll(view).move_thumb(&self, ev.position);
                        cx.notify();
                        cx.stop_propagation();
                    }
                });
            }
        });
        window.on_mouse_event(move |ev: &MouseUpEvent, phase, _, cx| {
            if phase == DispatchPhase::Capture && ev.button == MouseButton::Left {
                let _ = release_view.update(cx, |view, cx| {
                    let scroll = scroll(view);
                    scroll.move_thumb(&self, ev.position);
                    if scroll.release() {
                        cx.notify();
                        cx.stop_propagation();
                    }
                });
            }
        });
    }

    pub fn paint_scrollbars(&self, window: &mut Window) {
        for bar in self.bars.iter().flatten() {
            bar.paint(window);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrollbars_follow_overflow_in_each_direction() {
        let bounds = Bounds::new(point(px(20.0), px(30.0)), size(px(400.0), px(300.0)));
        let mut scroll = Scroll::default();
        for (remote, expected) in [
            ((400, 100), [true, false]),
            ((100, 300), [false, true]),
            ((400, 300), [true, true]),
            ((100, 100), [false, false]),
        ] {
            let viewport = scroll.layout(bounds, remote, Some(125));
            assert_eq!(viewport.bars.map(|bar| bar.is_some()), expected);
        }
        let remote = (400, 300);
        let viewport = scroll.layout(bounds, remote, Some(125));
        assert_eq!(viewport.fit.to_remote(0.0, 0.0), (0, 0));
        assert!(scroll.press(
            &viewport,
            point(bounds.center().x, bounds.bottom() - px(6.0)),
            true
        ));
        scroll.move_thumb(&viewport, point(bounds.right(), bounds.bottom()));
        let fit = scroll.layout(bounds, remote, Some(125)).fit;
        assert_eq!(fit.x, -112.0);
        scroll.move_thumb(&viewport, bounds.origin);
        assert_eq!(scroll.layout(bounds, remote, Some(125)).fit.x, 0.0);
        let fitted = scroll.layout(bounds, remote, None);
        assert_eq!(fitted.content, bounds);
        assert!(fitted.bars.iter().all(Option::is_none));
    }
}
