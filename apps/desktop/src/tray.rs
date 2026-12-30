//! Native tray integration boundary. Menu callbacks only enqueue application actions.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ActivitySummary {
    pub connections: usize,
    pub transfers: usize,
}
use crate::i18n::text;
use std::cell::Cell;

impl ActivitySummary {
    fn label(self, cx: &App) -> String {
        let count = |n: usize, one, many, singular, plural| {
            let (key, fallback) = if n == 1 {
                (one, singular)
            } else {
                (many, plural)
            };
            text(cx, key, fallback).replace("$count", &n.to_string())
        };
        let summary = if self == Self::default() {
            text(cx, "tray-idle", "No active work")
        } else {
            let connections = count(
                self.connections,
                "tray-connection-one",
                "tray-connection-many",
                "$count connection",
                "$count connections",
            );
            if self.transfers == 0 {
                connections
            } else {
                let transfers = count(
                    self.transfers,
                    "tray-transfer-one",
                    "tray-transfer-many",
                    "$count transfer",
                    "$count transfers",
                );
                text(cx, "tray-combined", "$connections, $transfers")
                    .replace("$connections", &connections)
                    .replace("$transfers", &transfers)
            }
        };
        text(cx, "tray-activity", "Activity: $summary").replace("$summary", &summary)
    }
}

struct Labels {
    actions: [String; 3],
    tooltip: String,
    activity: String,
}
impl Labels {
    fn new(summary: ActivitySummary, cx: &App) -> Self {
        Self {
            actions: MENU_ACTIONS.map(|action| match action {
                TrayAction::ShowWindow => text(cx, "window-show", "Show Window"),
                TrayAction::HideWindow => text(cx, "window-hide", "Hide Window"),
                TrayAction::Quit => text(cx, "tray-quit", "Quit"),
            }),
            tooltip: text(cx, "tray-tooltip", "JettyTerm menu"),
            activity: summary.label(cx),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayAction {
    ShowWindow,
    HideWindow,
    Quit,
}

struct NativeTray {
    summary: Cell<ActivitySummary>,
    update: Box<dyn Fn(Labels)>,
    left_click_menu: Box<dyn Fn(bool)>,
}
impl gpui::Global for NativeTray {}

pub fn set_left_click_menu(menu: bool, cx: &App) {
    if let Some(tray) = cx.try_global::<NativeTray>() {
        (tray.left_click_menu)(menu);
    }
}

fn show_on_click(
    menu: bool,
    button: tray_icon::MouseButton,
    state: tray_icon::MouseButtonState,
) -> bool {
    !menu && button == tray_icon::MouseButton::Left && state == tray_icon::MouseButtonState::Up
}

pub fn refresh_activity(summary: ActivitySummary, cx: &App) {
    if let Some(tray) = cx.try_global::<NativeTray>() {
        tray.summary.set(summary);
        refresh_language(cx);
    }
}

// The status item is installed before Workspace loads the saved language.
// Refresh independently of workspace notifications, including while hidden.
pub fn refresh_language(cx: &App) {
    if let Some(tray) = cx.try_global::<NativeTray>() {
        (tray.update)(Labels::new(tray.summary.get(), cx));
    }
}

use crate::{HideWindow, Quit, ShowWindow, Workspace};
use gpui::{AnyWindowHandle, App, WeakEntity};

// Registered only by the main application. The Window menu remains available
// through the Dock even if the native status item could not be installed.
pub struct Resident {
    pub hide: fn(&mut App),
    pub native: bool,
}
impl gpui::Global for Resident {}

pub fn bind(
    handle: AnyWindowHandle,
    workspace: WeakEntity<Workspace>,
    events: Option<futures::channel::mpsc::UnboundedReceiver<TrayAction>>,
    cx: &mut App,
) {
    use futures::StreamExt;
    let route = std::rc::Rc::new(move |action: TrayAction, cx: &mut App| {
        let workspace = workspace.clone();
        // A menu action may bubble while GPUI has borrowed the window.
        cx.defer(move |cx| {
            if action == TrayAction::HideWindow {
                cx.hide();
                return;
            }
            cx.activate(true);
            let _ = handle.update(cx, |_, window, cx| {
                window.activate_window();
                let _ = workspace.update(cx, |ws, cx| ws.tray_action(action, window, cx));
            });
        });
    });
    let show = route.clone();
    cx.on_action(move |_: &ShowWindow, cx| show(TrayAction::ShowWindow, cx));
    cx.on_action(|_: &HideWindow, cx| cx.hide());
    let quit = route.clone();
    cx.on_action(move |_: &Quit, cx| quit(TrayAction::Quit, cx));
    if let Some(mut events) = events {
        cx.spawn(async move |cx| {
            while let Some(action) = events.next().await {
                cx.update(|cx| route(action, cx));
            }
        })
        .detach();
    }
}

pub const MENU_ACTIONS: [TrayAction; 3] = [
    TrayAction::ShowWindow,
    TrayAction::HideWindow,
    TrayAction::Quit,
];

// The official rounded tile already has antialiased transparent corners.
// Preserve its RGB and alpha at 16 points with two pixels per point.
fn icon_pixels() -> Result<image::RgbaImage, String> {
    image::load_from_memory_with_format(
        include_bytes!("../../../packaging/icon/png/tile-32.png"),
        image::ImageFormat::Png,
    )
    .map(|image| image.into_rgba8())
    .map_err(|e| e.to_string())
}
const ICON_SCALE: f64 = 2.0;

pub fn install_native(
    cx: &mut App,
) -> Result<futures::channel::mpsc::UnboundedReceiver<TrayAction>, String> {
    use futures::channel::mpsc::unbounded;
    use tray_icon::{
        Icon, TrayIconBuilder,
        menu::{Menu, MenuEvent, MenuItem},
    };
    let (tx, rx) = unbounded();
    let click_tx = tx.clone();
    let menu = Menu::new();
    let labels = Labels::new(ActivitySummary::default(), cx);
    let activity = MenuItem::new(labels.activity, false, None);
    let [show, hide, quit] = labels.actions.map(|label| MenuItem::new(label, true, None));
    menu.append(&activity).map_err(|e| e.to_string())?;
    menu.append(&show).map_err(|e| e.to_string())?;
    menu.append(&hide).map_err(|e| e.to_string())?;
    menu.append(&quit).map_err(|e| e.to_string())?;

    let show_id = show.id().clone();
    let hide_id = hide.id().clone();
    let quit_id = quit.id().clone();
    MenuEvent::set_event_handler(Some(std::sync::Arc::new(
        move |event: tray_icon::menu::MenuEvent| {
            let action = if *event.id() == show_id {
                TrayAction::ShowWindow
            } else if *event.id() == hide_id {
                TrayAction::HideWindow
            } else if *event.id() == quit_id {
                TrayAction::Quit
            } else {
                return;
            };
            let _ = tx.unbounded_send(action);
        },
    )));
    let pixels = icon_pixels()?;
    let (width, height) = pixels.dimensions();
    let icon = Icon::from_rgba_with_scale(pixels.into_raw(), width, height, ICON_SCALE)
        .map_err(|e| e.to_string())?;
    let tray = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .with_menu_on_right_click(true)
        .with_tooltip(labels.tooltip)
        .with_icon(icon)
        .build()
        .map_err(|e| e.to_string())?;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    use tray_icon::TrayIconEvent;
    let menu_enabled = Arc::new(AtomicBool::new(false));
    let click_mode = menu_enabled.clone();
    let id = tray.id().clone();
    TrayIconEvent::set_event_handler(Some(move |event| {
        if let TrayIconEvent::Click {
            id: source,
            button,
            button_state,
            ..
        } = event
            && source == id
            && show_on_click(click_mode.load(Ordering::Relaxed), button, button_state)
        {
            let _ = click_tx.unbounded_send(TrayAction::ShowWindow);
        }
    }));
    let click_tray = tray.clone();
    cx.set_global(NativeTray {
        left_click_menu: Box::new(move |menu| {
            menu_enabled.store(menu, Ordering::Relaxed);
            click_tray.set_show_menu_on_left_click(menu);
        }),
        summary: Cell::default(),
        update: Box::new(move |labels| {
            activity.set_text(labels.activity);
            let [show_text, hide_text, quit_text] = labels.actions;
            show.set_text(show_text);
            hide.set_text(hide_text);
            quit.set_text(quit_text);
            let _ = tray.set_tooltip(Some(labels.tooltip));
        }),
    });

    Ok(rx)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tray_only_shows_on_left_release_in_window_mode() {
        use tray_icon::{
            MouseButton::{Left, Right},
            MouseButtonState::{Down, Up},
        };
        for menu in [false, true] {
            assert_eq!(show_on_click(menu, Left, Up), !menu);
            assert!(!show_on_click(menu, Left, Down));
            assert!(!show_on_click(menu, Right, Down));
            assert!(!show_on_click(menu, Right, Up));
        }
    }

    #[test]
    fn official_icon_is_colored_transparent_and_retina_sized() {
        let pixels = icon_pixels().unwrap();
        assert_eq!(pixels.dimensions(), (32, 32));
        assert_eq!(32.0 / ICON_SCALE, 16.0);
        for (x, y) in [(0, 0), (31, 0), (0, 31), (31, 31)] {
            assert_eq!(pixels.get_pixel(x, y)[3], 0);
        }
        assert!(pixels.pixels().any(|p| p[3] == 255 && p[2] > p[0]));
        assert!(pixels.pixels().any(|p| (1..255).contains(&p[3])));
    }

    #[gpui::test]
    fn summary_contains_counts_only(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            crate::i18n::install_initial_language(crate::i18n::Language::English, cx);
            for (connections, transfers, expected) in [
                (0, 0, "No active work"),
                (1, 0, "1 connection"),
                (2, 0, "2 connections"),
                (2, 1, "2 connections, 1 transfer"),
                (1, 2, "1 connection, 2 transfers"),
                (0, 2, "0 connections, 2 transfers"),
            ] {
                assert_eq!(
                    ActivitySummary {
                        connections,
                        transfers
                    }
                    .label(cx),
                    format!("Activity: {expected}")
                );
            }
        });
    }

    #[gpui::test]
    fn language_refreshes_native_labels_without_activity_change(cx: &mut gpui::TestAppContext) {
        use crate::i18n::{Language, change_language_in_memory, install_initial_language};
        let output = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let capture = output.clone();
        cx.update(|cx| {
            cx.set_global(NativeTray {
                summary: Cell::default(),
                left_click_menu: Box::new(|_| {}),
                update: Box::new(move |labels| capture.borrow_mut().push(labels)),
            });
            install_initial_language(Language::English, cx);
            refresh_activity(
                ActivitySummary {
                    connections: 2,
                    transfers: 1,
                },
                cx,
            );
            change_language_in_memory(Language::SimplifiedChinese, cx);
            change_language_in_memory(Language::English, cx);
            change_language_in_memory(Language::SimplifiedChinese, cx);
            refresh_activity(ActivitySummary::default(), cx);
        });
        let rows = output.borrow();
        assert_eq!(rows[0].activity, "Activity: No active work");
        assert_eq!(rows[2].actions, ["显示窗口", "隐藏窗口", "退出"]);
        assert_eq!(rows[2].tooltip, "JettyTerm 菜单");
        assert_eq!(rows[2].activity, "活动：2 个连接，1 个传输任务");
        assert_eq!(rows[3].actions, ["Show Window", "Hide Window", "Quit"]);
        assert_eq!(rows[3].tooltip, "JettyTerm menu");
        assert_eq!(rows[3].activity, "Activity: 2 connections, 1 transfer");
        assert_eq!(rows[5].activity, "活动：暂无活动");
    }
    #[test]
    fn quit_is_only_destructive() {
        assert_eq!(
            MENU_ACTIONS,
            [
                TrayAction::ShowWindow,
                TrayAction::HideWindow,
                TrayAction::Quit
            ]
        );
    }
}
