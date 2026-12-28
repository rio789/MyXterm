//! Protocol-neutral floating controls shared by the built-in RDP and VNC views.

use crate::i18n::text;
use crate::theme::{self, c, color, size};
use gpui::{
    Bounds, ClickEvent, Context, DispatchPhase, DragMoveEvent, FocusHandle, KeyDownEvent,
    MouseDownEvent, MouseExitEvent, MouseMoveEvent, Pixels, Point, Role, WeakEntity, Window,
    canvas, div, prelude::*, px,
};
use jettyterm_vnc::proto::Quality;
use std::{cell::Cell, rc::Rc};

#[cfg(test)]
pub(crate) fn finish_slide(cx: &mut gpui::VisualTestContext) {
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(120));
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
}

#[derive(Default)]
pub(crate) struct Slide {
    start: Option<std::time::Instant>,
    from: f32,
    open: bool,
}

impl Slide {
    fn sample(&self, now: std::time::Instant) -> f32 {
        let target = if self.open { 1.0 } else { 0.0 };
        let Some(start) = self.start else {
            return target;
        };
        let t = (now.duration_since(start).as_secs_f32() / 0.120).min(1.0);
        let eased = if self.open {
            1.0 - (1.0 - t).powi(3)
        } else {
            t * t
        };
        self.from + (target - self.from) * eased
    }

    fn update(&mut self, open: bool, now: std::time::Instant, animate: bool) -> f32 {
        if !animate {
            self.start = None;
            self.open = open;
        } else if self.open != open {
            self.from = self.sample(now);
            self.open = open;
            self.start = Some(now);
        }
        let value = self.sample(now);
        if value == if open { 1.0 } else { 0.0 } {
            self.start = None;
        }
        value
    }
}

pub(crate) struct HideDelay(pub u8);
impl gpui::Global for HideDelay {}

pub(crate) fn hide_delay(cx: &gpui::App) -> std::time::Duration {
    let seconds = cx
        .try_global::<HideDelay>()
        .map(|delay| delay.0)
        .filter(|seconds| crate::app_settings::TOOLBAR_SECONDS_OPTIONS.contains(seconds))
        .unwrap_or_else(crate::app_settings::default_toolbar_seconds);
    std::time::Duration::from_secs(u64::from(seconds))
}

// Reserve one row even when both file upload and the clipboard menu are available.
pub(crate) const FULL_WIDTH: f32 = 648.0;

/// Observe pointer position even after it leaves the desktop pane or application window.
pub(crate) fn observe_pointer<T: 'static>(
    window: &mut Window,
    view: WeakEntity<T>,
    update: fn(&mut T, Option<Point<Pixels>>, &mut Context<T>),
) {
    let moving = view.clone();
    window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
        if phase == DispatchPhase::Capture {
            let _ = moving.update(cx, |view, cx| update(view, Some(event.position), cx));
        }
    });
    window.on_mouse_event(move |_: &MouseExitEvent, phase, _, cx| {
        if phase == DispatchPhase::Capture {
            let _ = view.update(cx, |view, cx| update(view, None, cx));
        }
    });
}
/// Window bounds for the bar, the open menu, then the three menu triggers.
#[derive(Clone, Default)]
pub(crate) struct HitAreas(Rc<Cell<[Option<Bounds<Pixels>>; 6]>>);

impl HitAreas {
    pub(crate) fn contains(&self, point: Point<Pixels>) -> bool {
        self.0
            .get()
            .into_iter()
            .flatten()
            .any(|bounds| bounds.contains(&point))
    }

    fn track(&self, index: usize) -> impl IntoElement + use<> {
        let areas = self.clone();
        canvas(
            move |bounds, _, _| {
                let mut current = areas.0.get();
                current[index] = Some(bounds);
                areas.0.set(current);
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Menu {
    Zoom,
    Quality,
    Shortcuts,
    More,
}

impl Menu {
    fn anchor(self) -> usize {
        2 + self as usize
    }
}

/// An intent emitted by the toolbar. The owning remote view performs the operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ToolbarAction {
    TogglePinned,
    ToggleCollapsed,
    Zoom,
    SetZoom(Option<u16>),
    Fullscreen,
    Shortcuts,
    SendShortcut(Shortcut),
    ToggleInput,
    Screenshot,
    Refresh,
    Reconnect,
    Disconnect,
    Clipboard,
    SendFiles,
    ToggleViewOnly,
    Quality,
    SetQuality(Quality),
    CopyRemoteClipboard,
    More,
    DismissMenus,
    MoveBy(i8, i8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Shortcut {
    CtrlAltDelete,
    AltTab,
    Windows,
    AltF4,
    Escape,
    CtrlAltTab,
}

pub(crate) fn drag_position(
    position: (f32, f32),
    previous_pointer: (f32, f32),
    pointer: Point<Pixels>,
    extent: (f32, f32),
) -> ((f32, f32), (f32, f32)) {
    let pointer = (f32::from(pointer.x), f32::from(pointer.y));
    let origin_x = if position.0 < 0.0 {
        (extent.0 - FULL_WIDTH).max(0.0) / 2.0
    } else {
        position.0
    };
    (
        (
            (origin_x + pointer.0 - previous_pointer.0)
                .clamp(0.0, (extent.0 - FULL_WIDTH).max(0.0)),
            (position.1 + pointer.1 - previous_pointer.1).clamp(0.0, (extent.1 - 48.0).max(0.0)),
        ),
        pointer,
    )
}

pub(crate) fn constrain_position(position: (f32, f32), extent: (f32, f32)) -> (f32, f32) {
    let x = if position.0 < 0.0 {
        (extent.0 - FULL_WIDTH).max(0.0) / 2.0
    } else {
        position.0
    };
    (
        x.clamp(0.0, (extent.0 - FULL_WIDTH).max(0.0)),
        position.1.clamp(0.0, (extent.1 - 48.0).max(0.0)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toolbar_slide_reverses_smoothly_and_respects_reduced_motion() {
        let mut slide = Slide::default();
        let start = std::time::Instant::now();
        let half = std::time::Duration::from_millis(60);
        assert_eq!(slide.update(true, start, true), 0.0);
        let mid = slide.update(true, start + half, true);
        assert!(mid > 0.5 && mid < 1.0);
        assert_eq!(slide.update(false, start + half, true), mid);
        let closing = slide.update(false, start + half * 2, true);
        assert!(closing > 0.0 && closing < mid);
        assert_eq!(slide.update(false, start + half * 3, true), 0.0);
        assert!(slide.start.is_none());
        assert_eq!(slide.update(true, start + half * 3, false), 1.0);
        assert!(slide.start.is_none());
    }
    use gpui::point;

    #[test]
    fn toolbar_drag_tracks_pointer_delta_and_stays_inside_view() {
        let (position, pointer) = drag_position(
            (80.0, 40.0),
            (200.0, 100.0),
            point(px(240.0), px(130.0)),
            (1000.0, 600.0),
        );
        assert_eq!(position, (120.0, 70.0));
        assert_eq!(pointer, (240.0, 130.0));

        let (position, _) = drag_position(
            position,
            pointer,
            point(px(2000.0), px(2000.0)),
            (1000.0, 600.0),
        );
        assert_eq!(position, (1000.0 - FULL_WIDTH, 552.0));
    }

    #[test]
    fn centered_toolbar_drag_starts_from_center_and_clamps_narrow_view() {
        let (position, _) = drag_position(
            (-1.0, 12.0),
            (100.0, 100.0),
            point(px(110.0), px(90.0)),
            (480.0, 400.0),
        );
        assert_eq!(position, (0.0, 2.0));
        assert_eq!(
            constrain_position((500.0, 700.0), (480.0, 400.0)),
            (0.0, 352.0)
        );
    }
}

/// Render toolbar controls for a remote view. State remains owned by the caller.
///
/// The callback receives the owning view and GPUI contexts, so protocol-specific work stays outside this module.
pub(crate) fn render<T: 'static, F, D, P>(
    cx: &mut Context<T>,
    window: &Window,
    visible: bool,
    pinned: bool,
    collapsed: bool,
    selected_zoom: Option<u16>,
    menu: Option<Menu>,
    compact: bool,
    input_captured: bool,
    confirm_input: bool,
    vnc: Option<(bool, String, Quality)>,
    can_send_clipboard: bool,
    can_send_files: bool,
    can_copy_clipboard: bool,
    position: (f32, f32),
    desktop_height: Pixels,
    hit_areas: HitAreas,
    drag_focus: &FocusHandle,
    slide: &mut Slide,
    on_pointer_down: P,
    on_drag: D,
    on_action: F,
) -> impl IntoElement + use<T, F, D, P>
where
    F: Fn(&mut T, ToolbarAction, &mut Window, &mut Context<T>) + 'static,
    D: Fn(&mut T, Point<Pixels>, &mut Context<T>) + 'static,
    P: Fn(&mut T, Point<Pixels>, &mut Context<T>) + 'static,
{
    let has_more_actions = compact || can_copy_clipboard;
    let menu = menu.filter(|menu| *menu != Menu::More || has_more_actions);
    let shortcuts_open = menu == Some(Menu::Shortcuts);
    let more_open = menu == Some(Menu::More);
    let quality_open = menu == Some(Menu::Quality);
    let selected_quality = vnc.as_ref().map(|v| v.2);
    let zoom_open = menu == Some(Menu::Zoom);
    let previous = hit_areas.0.replace([None; 6]);
    let bar_height = previous[0].map_or(px(42.0), |bounds| bounds.size.height);
    let menu_width = px(if zoom_open { 144.0 } else { 210.0 });
    let menu_left = menu
        .and_then(|kind| {
            let bar = previous[0]?;
            let trigger = previous[kind.anchor()]?;
            Some(
                (trigger.center().x - bar.origin.x - menu_width / 2.0)
                    .clamp(px(0.0), (bar.size.width - menu_width).max(px(0.0))),
            )
        })
        .unwrap_or_default();
    let show_tips = menu.is_none();
    let progress = slide.update(
        visible && !collapsed,
        cx.background_executor().now(),
        visible && !cx.reduce_motion() && theme::theme() != theme::Theme::HighContrast,
    );
    if slide.start.is_some() {
        window.request_animation_frame();
    }
    let collapsed = collapsed && progress == 0.0;
    if !visible {
        return div().into_any_element();
    }

    let on_action = Rc::new(on_action);
    let on_pointer_down = Rc::new(on_pointer_down);
    let on_pointer_down_listener = on_pointer_down.clone();
    let button = |menu: bool, id: &'static str, label: String, action: ToolbarAction| {
        let on_action = on_action.clone();
        let clipboard_keys = if vnc.is_some() {
            match action {
                ToolbarAction::Clipboard => {
                    crate::platform::keys(&["⌘", "⇧", "V"], &["Ctrl", "Shift", "V"])
                }
                ToolbarAction::CopyRemoteClipboard => {
                    crate::platform::keys(&["⌘", "⇧", "C"], &["Ctrl", "Shift", "C"])
                }
                _ => &[],
            }
        } else {
            &[]
        };
        crate::workspace::focusable(
            div()
                .id(id)
                .debug_selector(move || id.to_string())
                .min_w(px(32.0))
                .h(px(32.0))
                .px_2()
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .gap_1()
                .rounded(px(size::R_SM))
                .cursor_pointer()
                .hover(|s| s.bg(c(color::HOVER)))
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(color::TEXT))
                .role(Role::Button)
                .aria_label(label.clone())
                .map(|button| {
                    if menu {
                        return button
                            .justify_start()
                            .when(
                                action == ToolbarAction::SetZoom(selected_zoom)
                                    || selected_quality.map(ToolbarAction::SetQuality)
                                        == Some(action),
                                |b| b.bg(c(color::SELECTED)).text_color(c(color::ACCENT)),
                            )
                            .when(show_tips && !clipboard_keys.is_empty(), |d| {
                                d.tooltip(crate::files_panel::tip(label.clone(), clipboard_keys))
                            })
                            .child(label);
                    }
                    let (icon, active) = match action {
                        ToolbarAction::TogglePinned => ("pin", pinned),
                        ToolbarAction::ToggleCollapsed => (
                            if collapsed {
                                "chevron-down"
                            } else {
                                "chevron-up"
                            },
                            false,
                        ),
                        ToolbarAction::Fullscreen => ("fullscreen", false),
                        ToolbarAction::ToggleInput => ("cursor", input_captured || confirm_input),
                        ToolbarAction::Shortcuts => ("keyboard", shortcuts_open),
                        ToolbarAction::Clipboard => ("clipboard", false),
                        ToolbarAction::ToggleViewOnly => ("eye", vnc.as_ref().is_some_and(|v| v.0)),
                        ToolbarAction::Quality => ("monitor", quality_open),
                        ToolbarAction::SendFiles => ("upload", false),
                        ToolbarAction::Screenshot => ("capture-camera", false),
                        ToolbarAction::Refresh => ("refresh", false),
                        ToolbarAction::Reconnect => ("plug", false),
                        ToolbarAction::More => ("more-horizontal", more_open),
                        ToolbarAction::Disconnect => ("exit-session", false),
                        _ => return button.child(label),
                    };
                    let tint = if action == ToolbarAction::Disconnect {
                        color::ERROR
                    } else if action == ToolbarAction::ToggleInput && confirm_input {
                        color::WARN
                    } else if active {
                        color::ACCENT
                    } else {
                        color::TEXT
                    };
                    button
                        .when(show_tips, |d| {
                            d.tooltip(crate::files_panel::tip(label, clipboard_keys))
                        })
                        .when(action == ToolbarAction::Quality, |d| {
                            d.child(hit_areas.track(Menu::Quality.anchor()))
                                .aria_expanded(quality_open)
                        })
                        .when(action == ToolbarAction::Shortcuts, |d| {
                            d.child(hit_areas.track(Menu::Shortcuts.anchor()))
                        })
                        .when(action == ToolbarAction::More, |d| {
                            d.child(hit_areas.track(Menu::More.anchor()))
                        })
                        .when(active, |d| d.bg(c(color::SELECTED)))
                        .when(action == ToolbarAction::ToggleCollapsed, |d| {
                            d.aria_expanded(!collapsed)
                        })
                        .child(crate::assets::icon(icon, 16.0, tint))
                })
                .when(
                    matches!(action, ToolbarAction::Shortcuts | ToolbarAction::More),
                    |d| {
                        d.aria_expanded(if action == ToolbarAction::Shortcuts {
                            shortcuts_open
                        } else {
                            more_open
                        })
                    },
                )
                .on_click(cx.listener(move |view, _: &ClickEvent, window, cx| {
                    on_action(view, action, window, cx);
                })),
        )
    };

    let control = |id, label, action| button(false, id, label, action);
    if collapsed {
        return control(
            "remote-toolbar-expand",
            text(cx, "remote-toolbar-expand", "Expand toolbar"),
            ToolbarAction::ToggleCollapsed,
        )
        .absolute()
        .top_0()
        .left(gpui::relative(0.5))
        .ml(px(-24.0))
        .w(px(48.0))
        .h(px(24.0))
        .rounded(px(0.0))
        .rounded_b(px(10.0))
        .bg(c(color::RAISED))
        .shadow(theme::elevation(1))
        .child(hit_areas.track(0))
        .on_any_mouse_down(cx.listener(move |view, ev: &MouseDownEvent, _, cx| {
            on_pointer_down_listener(view, ev.position, cx);
            cx.stop_propagation();
        }))
        .into_any_element();
    }
    let menu_item = |id, label, action| button(true, id, label, action).role(Role::MenuItem);
    let menu_frame = |id: &'static str, label| {
        let above = px(position.1);
        let below = (desktop_height - above - bar_height).max(px(0.0));
        div()
            .id(id)
            .debug_selector(move || id.to_string())
            .absolute()
            .left(menu_left)
            .w(menu_width)
            .max_w_full()
            .max_h(above.max(below))
            .when(above > below, |menu| menu.bottom(gpui::relative(1.0)))
            .when(above <= below, |menu| menu.top(gpui::relative(1.0)))
            .p_1()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .overflow_y_scroll()
            .rounded(px(size::R_MD))
            .bg(c(color::RAISED))
            .border_1()
            .border_color(c(color::BORDER))
            .shadow(theme::elevation(2))
            .role(Role::Menu)
            .aria_label(label)
    };
    let input_label = if confirm_input {
        text(cx, "remote-toolbar-confirm", "Press again to control")
    } else if input_captured {
        text(cx, "remote-toolbar-release", "Release input")
    } else {
        text(cx, "remote-toolbar-control", "Control input")
    };

    let zoom_label = selected_zoom.map_or_else(
        || text(cx, "remote-toolbar-fit", "Fit"),
        |zoom| format!("{zoom}%"),
    );
    let zoom_control = {
        let on_action = on_action.clone();
        crate::workspace::focusable(
            div()
                .id("remote-toolbar-zoom-fit")
                .debug_selector(|| "remote-toolbar-zoom-fit".into())
                .min_w(px(40.0))
                .h(px(32.0))
                .px_2()
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(size::R_SM))
                .cursor_pointer()
                .hover(|s| s.bg(c(color::HOVER)))
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(color::TEXT))
                .role(Role::Button)
                .aria_label(
                    text(cx, "remote-toolbar-current", "Zoom, currently %value%")
                        .replace("%value%", &zoom_label),
                )
                .gap_1()
                .when(show_tips, |d| {
                    d.tooltip(crate::files_panel::tip(
                        text(cx, "remote-toolbar-zoom", "Zoom"),
                        &[],
                    ))
                })
                .child(hit_areas.track(Menu::Zoom.anchor()))
                .child(crate::assets::icon("search", 15.0, color::TEXT_SECONDARY))
                .aria_expanded(zoom_open)
                .when(zoom_open, |b| b.bg(c(color::SELECTED)))
                .child(zoom_label)
                .child(crate::assets::icon(
                    "chevron-down",
                    12.0,
                    color::TEXT_SECONDARY,
                ))
                .on_click(cx.listener(move |view, _: &ClickEvent, window, cx| {
                    on_action(view, ToolbarAction::Zoom, window, cx);
                })),
        )
    };

    let pin_label = if pinned {
        text(cx, "remote-toolbar-unpin", "Unpin toolbar")
    } else {
        text(cx, "remote-toolbar-pin", "Pin toolbar")
    };
    let collapse_label = text(cx, "remote-toolbar-collapse", "Collapse toolbar");
    let on_drag = Rc::new(on_drag);
    let on_drag_move = on_drag.clone();
    let on_menu_key = on_action.clone();
    let toolbar_focus = drag_focus.clone();
    let mut toolbar = div()
        .id("remote-desktop-toolbar")
        .debug_selector(|| "remote-desktop-toolbar".into())
        .track_focus(drag_focus)
        .aria_label(text(cx, "remote-toolbar-title", "Remote desktop toolbar"))
        .absolute()
        .top(px(position.1 - (1.0 - progress) * 42.0))
        .opacity(progress)
        .left(px(position.0))
        .w(px(FULL_WIDTH))
        .max_w_full()
        .p_1()
        .flex()
        .items_center()
        .justify_center()
        .gap(px(if compact { 2.0 } else { 4.0 }))
        .rounded(px(13.0))
        .bg(c(color::RAISED))
        .border_1()
        .border_color(c(color::BORDER))
        .shadow(theme::elevation(2))
        .text_size(px(size::UI_SECONDARY))
        .child(hit_areas.track(0))
        .on_any_mouse_down(cx.listener(move |view, ev: &MouseDownEvent, _, cx| {
            on_pointer_down_listener(view, ev.position, cx);
            cx.stop_propagation();
        }))
        .on_mouse_move(cx.listener(|_, _, _, cx| cx.stop_propagation()))
        .on_scroll(cx.listener(|_, _, _, cx| cx.stop_propagation()))
        .on_key_down(cx.listener(move |view, event: &KeyDownEvent, window, cx| {
            if event.keystroke.key == "escape" && menu.is_some() {
                on_menu_key(view, ToolbarAction::DismissMenus, window, cx);
                cx.stop_propagation();
            } else if toolbar_focus.is_focused(window)
                && let Some(action) = move_action(event)
            {
                on_menu_key(view, action, window, cx);
                cx.stop_propagation();
            }
        }))
        .on_drag_move(cx.listener(move |view, ev: &DragMoveEvent<()>, _, cx| {
            on_drag_move(view, ev.event.position, cx);
            cx.stop_propagation();
        }));

    // Position dragging belongs to the owning view, which owns the overlay bounds.
    let drag_action = on_action.clone();
    toolbar = toolbar.child(crate::workspace::focusable(
        div()
            .id("remote-toolbar-drag-handle")
            .min_w(px(28.0))
            .h(px(32.0))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .text_color(c(color::TEXT_SECONDARY))
            .role(Role::Button)
            .aria_label(text(
                cx,
                "remote-toolbar-move",
                "Move toolbar. Use arrow keys to move",
            ))
            .on_key_down(cx.listener(move |view, event: &KeyDownEvent, window, cx| {
                if let Some(action) = move_action(event) {
                    drag_action(view, action, window, cx);
                    cx.stop_propagation();
                }
            }))
            .on_drag((), |_, _, _, cx| cx.new(|_| gpui::Empty))
            .child(crate::assets::icon("grip", 16.0, color::TEXT_SECONDARY)),
    ));

    toolbar = toolbar.child(
        div()
            .id("remote-toolbar-connection")
            .flex_none()
            .text_color(c(color::OK))
            .aria_label(text(
                cx,
                "remote-toolbar-connected",
                "Connected. Network latency unavailable",
            ))
            .tooltip(crate::files_panel::tip(
                text(cx, "remote-toolbar-latency", "Network latency unavailable"),
                &[],
            ))
            .child("● —"),
    );
    let divider = || {
        div()
            .flex_none()
            .w(px(1.0))
            .h(px(16.0))
            .mx(px(3.0))
            .bg(c(color::SEPARATOR))
    };
    toolbar = toolbar.child(divider()).child(zoom_control);
    let qualities = [
        (Quality::Auto, "vnc-quality-auto", "Automatic"),
        (Quality::Smooth, "vnc-quality-smooth", "Favor smoothness"),
        (Quality::High, "vnc-quality-high", "Favor image quality"),
    ];
    if quality_open {
        let mut options = menu_frame(
            "vnc-quality-menu",
            text(cx, "vnc-quality-menu", "Picture quality"),
        )
        .child(hit_areas.track(1));
        for (q, key, fallback) in qualities {
            options = options.child(menu_item(
                key,
                text(cx, key, fallback),
                ToolbarAction::SetQuality(q),
            ));
        }
        toolbar = toolbar.child(options);
    }
    if zoom_open {
        toolbar = toolbar.child(
            menu_frame(
                "remote-toolbar-zoom-menu",
                text(cx, "remote-toolbar-zoom", "Zoom"),
            )
            .child(hit_areas.track(1))
            .child(menu_item(
                "remote-toolbar-fit",
                text(cx, "remote-toolbar-fit-window", "Fit to window"),
                ToolbarAction::SetZoom(None),
            ))
            .child(menu_item(
                "remote-toolbar-zoom-75",
                "75%".into(),
                ToolbarAction::SetZoom(Some(75)),
            ))
            .child(menu_item(
                "remote-toolbar-zoom-100",
                "100% (1:1)".into(),
                ToolbarAction::SetZoom(Some(100)),
            ))
            .child(menu_item(
                "remote-toolbar-zoom-125",
                "125%".into(),
                ToolbarAction::SetZoom(Some(125)),
            )),
        );
    }

    toolbar = toolbar
        .child(divider())
        .child(control(
            "remote-toolbar-fullscreen",
            text(cx, "remote-toolbar-fullscreen", "Fullscreen"),
            ToolbarAction::Fullscreen,
        ))
        .child(control(
            "remote-toolbar-input",
            input_label,
            ToolbarAction::ToggleInput,
        ))
        .when_some(vnc.as_ref(), |bar, (_, label, current)| {
            let (_, key, fallback) = qualities.iter().find(|(q, _, _)| q == current).unwrap();
            let quality_label = format!(
                "{} · {}",
                text(cx, "vnc-quality-menu", "Picture quality"),
                text(cx, key, fallback)
            );
            bar.child(control(
                "vnc-view-only",
                label.clone(),
                ToolbarAction::ToggleViewOnly,
            ))
            .child(control(
                "vnc-quality",
                quality_label,
                ToolbarAction::Quality,
            ))
        })
        .child(control(
            "remote-toolbar-shortcuts",
            text(cx, "remote-toolbar-shortcuts", "Send keyboard shortcuts"),
            ToolbarAction::Shortcuts,
        ))
        .when(can_send_clipboard, |bar| {
            bar.child(control(
                "remote-toolbar-clipboard",
                text(cx, "remote-toolbar-clipboard", "Send local clipboard"),
                ToolbarAction::Clipboard,
            ))
        })
        .when(can_send_files, |bar| {
            bar.child(control(
                "remote-toolbar-send-files",
                text(cx, "remote-toolbar-send-files", "Send files…"),
                ToolbarAction::SendFiles,
            ))
        })
        .child(control(
            "remote-toolbar-screenshot",
            text(cx, "remote-toolbar-screenshot", "Take screenshot"),
            ToolbarAction::Screenshot,
        ));
    if !compact {
        toolbar = toolbar
            .child(divider())
            .child(control(
                "remote-toolbar-refresh",
                text(cx, "remote-toolbar-refresh", "Refresh display"),
                ToolbarAction::Refresh,
            ))
            .child(control(
                "remote-toolbar-reconnect",
                text(cx, "remote-toolbar-reconnect", "Reconnect"),
                ToolbarAction::Reconnect,
            ));
    }
    toolbar = toolbar
        .when(has_more_actions, |bar| {
            bar.child(control(
                "remote-toolbar-more",
                text(cx, "remote-toolbar-more", "More"),
                ToolbarAction::More,
            ))
        })
        .child(divider())
        .child(control(
            "remote-toolbar-pin",
            pin_label,
            ToolbarAction::TogglePinned,
        ))
        .child(control(
            "remote-toolbar-collapse",
            collapse_label,
            ToolbarAction::ToggleCollapsed,
        ));
    toolbar = toolbar.child(divider()).child(control(
        "remote-toolbar-exit",
        text(cx, "remote-toolbar-disconnect", "Disconnect"),
        ToolbarAction::Disconnect,
    ));

    if shortcuts_open {
        toolbar = toolbar.child(
            menu_frame(
                "remote-toolbar-shortcuts-menu",
                text(cx, "remote-toolbar-shortcut-menu", "Send keyboard shortcut"),
            )
            .child(hit_areas.track(1))
            .child(menu_item(
                "remote-toolbar-send-cad",
                "Ctrl+Alt+Del".into(),
                ToolbarAction::SendShortcut(Shortcut::CtrlAltDelete),
            ))
            .child(menu_item(
                "remote-toolbar-send-alt-tab",
                "Alt+Tab".into(),
                ToolbarAction::SendShortcut(Shortcut::AltTab),
            ))
            .child(menu_item(
                "remote-toolbar-send-windows",
                text(cx, "remote-toolbar-windows", "Windows / Super"),
                ToolbarAction::SendShortcut(Shortcut::Windows),
            ))
            .child(menu_item(
                "remote-toolbar-send-alt-f4",
                "Alt+F4".into(),
                ToolbarAction::SendShortcut(Shortcut::AltF4),
            ))
            .child(menu_item(
                "remote-toolbar-send-escape",
                text(cx, "remote-toolbar-escape", "Escape"),
                ToolbarAction::SendShortcut(Shortcut::Escape),
            ))
            .child(menu_item(
                "remote-toolbar-send-ctrl-alt-tab",
                "Ctrl+Alt+Tab".into(),
                ToolbarAction::SendShortcut(Shortcut::CtrlAltTab),
            )),
        );
    }

    if more_open {
        toolbar = toolbar.child(
            menu_frame(
                "remote-toolbar-more-menu",
                text(
                    cx,
                    "remote-toolbar-more-menu",
                    "More remote desktop actions",
                ),
            )
            .child(hit_areas.track(1))
            .when(compact, |menu| {
                menu.child(menu_item(
                    "remote-toolbar-refresh-menu",
                    text(cx, "remote-toolbar-refresh", "Refresh display"),
                    ToolbarAction::Refresh,
                ))
                .child(menu_item(
                    "remote-toolbar-reconnect-menu",
                    text(cx, "remote-toolbar-reconnect", "Reconnect"),
                    ToolbarAction::Reconnect,
                ))
            })
            .when(can_copy_clipboard, |menu| {
                menu.child(menu_item(
                    "remote-toolbar-copy-clipboard",
                    text(cx, "remote-toolbar-copy", "Copy remote text"),
                    ToolbarAction::CopyRemoteClipboard,
                ))
            }),
        );
    }

    toolbar.into_any_element()
}

fn move_action(event: &KeyDownEvent) -> Option<ToolbarAction> {
    Some(match event.keystroke.key.as_str() {
        "left" => ToolbarAction::MoveBy(-1, 0),
        "right" => ToolbarAction::MoveBy(1, 0),
        "up" => ToolbarAction::MoveBy(0, -1),
        "down" => ToolbarAction::MoveBy(0, 1),
        _ => return None,
    })
}
