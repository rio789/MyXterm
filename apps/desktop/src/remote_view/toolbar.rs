//! Protocol-neutral floating controls shared by the built-in RDP and VNC views.

use crate::theme::{self, c, color, size};
use gpui::{
    Bounds, ClickEvent, Context, DispatchPhase, DragMoveEvent, FocusHandle, FontWeight,
    KeyDownEvent, MouseDownEvent, MouseExitEvent, MouseMoveEvent, Pixels, Point, Role, WeakEntity,
    Window, canvas, div, prelude::*, px,
};
use std::{cell::Cell, rc::Rc};

pub(crate) const FULL_WIDTH: f32 = 820.0;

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
/// Layout bounds in window coordinates for the bar and its open menus.
#[derive(Clone, Default)]
pub(crate) struct HitAreas(Rc<Cell<[Option<Bounds<Pixels>>; 3]>>);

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

/// An intent emitted by the toolbar. The owning remote view performs the operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ToolbarAction {
    TogglePinned,
    ToggleCollapsed,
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
        assert_eq!(position, (180.0, 552.0));
    }

    #[test]
    fn centered_toolbar_drag_starts_from_center_and_clamps_narrow_view() {
        let (position, _) = drag_position(
            (-1.0, 12.0),
            (100.0, 100.0),
            point(px(110.0), px(90.0)),
            (600.0, 400.0),
        );
        assert_eq!(position, (0.0, 2.0));
        assert_eq!(
            constrain_position((500.0, 700.0), (600.0, 400.0)),
            (0.0, 352.0)
        );
    }
}

/// Render toolbar controls for a remote view. State remains owned by the caller.
///
/// The callback receives the owning view and GPUI contexts, so protocol-specific work stays outside this module.
pub(crate) fn render<T: 'static, F, D, P>(
    cx: &mut Context<T>,
    visible: bool,
    pinned: bool,
    collapsed: bool,
    selected_zoom: Option<u16>,
    shortcuts_open: bool,
    more_open: bool,
    compact: bool,
    input_captured: bool,
    confirm_input: bool,
    can_send_clipboard: bool,
    can_copy_clipboard: bool,
    position: (f32, f32),
    desktop_height: Pixels,
    hit_areas: HitAreas,
    drag_focus: &FocusHandle,
    on_pointer_down: P,
    on_drag: D,
    on_action: F,
) -> impl IntoElement + use<T, F, D, P>
where
    F: Fn(&mut T, ToolbarAction, &mut Window, &mut Context<T>) + 'static,
    D: Fn(&mut T, Point<Pixels>, &mut Context<T>) + 'static,
    P: Fn(&mut T, Point<Pixels>, &mut Context<T>) + 'static,
{
    let bar_height =
        hit_areas.0.replace([None; 3])[0].map_or(px(42.0), |bounds| bounds.size.height);
    if !visible {
        return div().into_any_element();
    }

    let on_action = Rc::new(on_action);
    let on_pointer_down = Rc::new(on_pointer_down);
    let on_pointer_down_listener = on_pointer_down.clone();
    let control = |id: &'static str, label: &'static str, action: ToolbarAction| {
        let on_action = on_action.clone();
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
                .aria_label(label)
                .child(label)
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

    let menu_item = |id, label, action| control(id, label, action).role(Role::MenuItem);
    let menu_frame = |id: &'static str, label| {
        let above = px(position.1);
        let below = (desktop_height - above - bar_height).max(px(0.0));
        div()
            .id(id)
            .debug_selector(move || id.to_string())
            .absolute()
            .right_0()
            .w(px(210.0))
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
        "Press again to control"
    } else if input_captured {
        "Release input"
    } else {
        "Control input"
    };

    let zoom_label = selected_zoom.map_or_else(|| "Fit".to_string(), |zoom| format!("{zoom}%"));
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
                .aria_label(format!(
                    "Zoom, currently {zoom_label}. Activate to fit window"
                ))
                .child(zoom_label)
                .on_click(cx.listener(move |view, _: &ClickEvent, window, cx| {
                    on_action(view, ToolbarAction::SetZoom(None), window, cx);
                })),
        )
    };

    let pin_label = if pinned {
        "Unpin toolbar"
    } else {
        "Pin toolbar"
    };
    let collapse_label = if collapsed {
        "Expand toolbar"
    } else {
        "Collapse toolbar"
    };
    let on_drag = Rc::new(on_drag);
    let on_drag_move = on_drag.clone();
    let on_menu_key = on_action.clone();
    let toolbar_focus = drag_focus.clone();
    let mut toolbar = div()
        .id("remote-desktop-toolbar")
        .debug_selector(|| "remote-desktop-toolbar".into())
        .track_focus(drag_focus)
        .aria_label("Remote desktop toolbar")
        .absolute()
        .top(px(position.1))
        .left(px(position.0))
        .w(px(FULL_WIDTH))
        .max_w_full()
        .p_1()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_center()
        .gap(px(2.0))
        .rounded(px(size::R_MD))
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
            if event.keystroke.key == "escape" && (shortcuts_open || more_open) {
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
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(c(color::TEXT_SECONDARY))
            .role(Role::Button)
            .aria_label("Move toolbar. Use arrow keys to move")
            .on_key_down(cx.listener(move |view, event: &KeyDownEvent, window, cx| {
                if let Some(action) = move_action(event) {
                    drag_action(view, action, window, cx);
                    cx.stop_propagation();
                }
            }))
            .on_drag((), |_, _, _, cx| cx.new(|_| gpui::Empty))
            .child("⠿"),
    ));

    if !collapsed {
        toolbar = toolbar.child(
            div()
                .id("remote-toolbar-connection")
                .flex_none()
                .text_color(c(color::OK))
                .aria_label("Connected. Network latency unavailable")
                .tooltip(crate::files_panel::tip("Network latency unavailable", &[]))
                .child("● —"),
        );
    }

    if collapsed {
        toolbar = toolbar
            .child(control(
                "remote-toolbar-expand",
                collapse_label,
                ToolbarAction::ToggleCollapsed,
            ))
            .child(control(
                "remote-toolbar-pin",
                pin_label,
                ToolbarAction::TogglePinned,
            ));
    } else if compact {
        toolbar = toolbar
            .child(zoom_control)
            .child(control(
                "remote-toolbar-input",
                input_label,
                ToolbarAction::ToggleInput,
            ))
            .child(control(
                "remote-toolbar-fullscreen",
                "Fullscreen",
                ToolbarAction::Fullscreen,
            ))
            .child(control(
                "remote-toolbar-shortcuts",
                "Send keyboard shortcuts",
                ToolbarAction::Shortcuts,
            ))
            .child(control(
                "remote-toolbar-screenshot",
                "Take screenshot",
                ToolbarAction::Screenshot,
            ))
            .child(control("remote-toolbar-more", "More", ToolbarAction::More))
            .child(control(
                "remote-toolbar-collapse",
                collapse_label,
                ToolbarAction::ToggleCollapsed,
            ))
            .child(control(
                "remote-toolbar-pin",
                pin_label,
                ToolbarAction::TogglePinned,
            ));
    } else {
        toolbar = toolbar
            .child(zoom_control)
            .child(control(
                "remote-toolbar-zoom-75",
                "75% zoom",
                ToolbarAction::SetZoom(Some(75)),
            ))
            .child(control(
                "remote-toolbar-zoom-100",
                "100% zoom",
                ToolbarAction::SetZoom(Some(100)),
            ))
            .child(control(
                "remote-toolbar-zoom-125",
                "125% zoom",
                ToolbarAction::SetZoom(Some(125)),
            ))
            .child(control(
                "remote-toolbar-fullscreen",
                "Fullscreen",
                ToolbarAction::Fullscreen,
            ))
            .child(control(
                "remote-toolbar-input",
                input_label,
                ToolbarAction::ToggleInput,
            ))
            .child(control(
                "remote-toolbar-shortcuts",
                "Send keyboard shortcuts",
                ToolbarAction::Shortcuts,
            ))
            .child(control(
                "remote-toolbar-screenshot",
                "Take screenshot",
                ToolbarAction::Screenshot,
            ))
            .child(control(
                "remote-toolbar-refresh",
                "Refresh display",
                ToolbarAction::Refresh,
            ))
            .child(control(
                "remote-toolbar-reconnect",
                "Reconnect",
                ToolbarAction::Reconnect,
            ))
            .child(control("remote-toolbar-more", "More", ToolbarAction::More))
            .child(control(
                "remote-toolbar-collapse",
                collapse_label,
                ToolbarAction::ToggleCollapsed,
            ))
            .child(control(
                "remote-toolbar-pin",
                pin_label,
                ToolbarAction::TogglePinned,
            ));
    }

    if shortcuts_open {
        toolbar = toolbar.child(
            menu_frame("remote-toolbar-shortcuts-menu", "Send keyboard shortcut")
                .child(hit_areas.track(1))
                .child(menu_item(
                    "remote-toolbar-send-cad",
                    "Ctrl+Alt+Del",
                    ToolbarAction::SendShortcut(Shortcut::CtrlAltDelete),
                ))
                .child(menu_item(
                    "remote-toolbar-send-alt-tab",
                    "Alt+Tab",
                    ToolbarAction::SendShortcut(Shortcut::AltTab),
                ))
                .child(menu_item(
                    "remote-toolbar-send-windows",
                    "Windows / Super",
                    ToolbarAction::SendShortcut(Shortcut::Windows),
                ))
                .child(menu_item(
                    "remote-toolbar-send-alt-f4",
                    "Alt+F4",
                    ToolbarAction::SendShortcut(Shortcut::AltF4),
                ))
                .child(menu_item(
                    "remote-toolbar-send-escape",
                    "Escape",
                    ToolbarAction::SendShortcut(Shortcut::Escape),
                ))
                .child(menu_item(
                    "remote-toolbar-send-ctrl-alt-tab",
                    "Ctrl+Alt+Tab",
                    ToolbarAction::SendShortcut(Shortcut::CtrlAltTab),
                )),
        );
    }

    if more_open {
        toolbar = toolbar.child(
            menu_frame("remote-toolbar-more-menu", "More remote desktop actions")
                .child(hit_areas.track(2))
                .when(compact, |menu| {
                    menu.child(menu_item(
                        "remote-toolbar-zoom-75-menu",
                        "75% zoom",
                        ToolbarAction::SetZoom(Some(75)),
                    ))
                    .child(menu_item(
                        "remote-toolbar-zoom-100-menu",
                        "100% zoom",
                        ToolbarAction::SetZoom(Some(100)),
                    ))
                    .child(menu_item(
                        "remote-toolbar-zoom-125-menu",
                        "125% zoom",
                        ToolbarAction::SetZoom(Some(125)),
                    ))
                    .child(menu_item(
                        "remote-toolbar-refresh-menu",
                        "Refresh display",
                        ToolbarAction::Refresh,
                    ))
                    .child(menu_item(
                        "remote-toolbar-reconnect-menu",
                        "Reconnect",
                        ToolbarAction::Reconnect,
                    ))
                })
                .when(can_send_clipboard, |menu| {
                    menu.child(menu_item(
                        "remote-toolbar-clipboard",
                        "Send local clipboard",
                        ToolbarAction::Clipboard,
                    ))
                })
                .when(can_copy_clipboard, |menu| {
                    menu.child(menu_item(
                        "remote-toolbar-copy-clipboard",
                        "Copy remote text",
                        ToolbarAction::CopyRemoteClipboard,
                    ))
                })
                .child(menu_item(
                    "remote-toolbar-disconnect",
                    "Disconnect",
                    ToolbarAction::Disconnect,
                )),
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
