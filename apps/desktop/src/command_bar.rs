//! The command bar (DES-006): one 34 px row across the top of the window, the same on every OS.
//!
//! Left to right: the macOS traffic lights (macOS) or the menu titles Session · Edit · View · Pane · Tools · Help
//! (Windows/Linux; macOS has them in the native menu bar), empty space that drags the window, the command search, the
//! pin button, and — only when the compositor wants client-side decorations
//! (GNOME Wayland) — minimize / maximize / close.
//!
//! Pinned, it is a layout row. Unpinned, it takes no space and appears as an overlay only on an explicit request
//! (☰ in the tab bar, the palette or the View menu): it never resizes a terminal and never takes focus on its own.
//! Split, multi-input, Files, and Find live at the right end of the tab bar.
//! Narrow windows never wrap, clip or ellipsise the command bar: [`fit`] drops the search text, then folds menu titles.

use super::*;
use crate::i18n::{revision, text};
use crate::palette::{command_label, menu_label};
use gpui::{CursorStyle, Decorations, ResizeEdge, SharedString};

/// Element ids of the menu titles (and of their rows in the folded ☰ list), in `palette::MENUS` order.
pub(super) const MENU_IDS: [&str; 6] = [
    "mb-session",
    "mb-edit",
    "mb-view",
    "mb-pane",
    "mb-tools",
    "mb-help",
];

/// A bar button: a command from the shared table (`palette::commands`) with a short label and its group.
struct Btn {
    cmd: &'static str,
    id: &'static str,
    label: &'static str,
    label_key: &'static str,
    group: usize,
}

impl Btn {
    fn label(&self, cx: &App) -> String {
        text(cx, self.label_key, self.label)
    }
}

const BUTTONS: [Btn; 5] = [
    Btn {
        cmd: "a-split-r",
        id: "cb-split",
        label: "Split right",
        label_key: "menus-bar-split",
        group: 0,
    },
    Btn {
        cmd: "a-split-d",
        id: "cb-split-down",
        label: "Split down",
        label_key: "menus-bar-split-down",
        group: 0,
    },
    Btn {
        cmd: "a-multi",
        id: "cb-multi",
        label: "Multi-input",
        label_key: "menus-command-a-multi",
        group: 0,
    },
    Btn {
        cmd: "a-files",
        id: "cb-files",
        label: "Files",
        label_key: "menus-bar-files",
        group: 1,
    },
    Btn {
        cmd: "a-find",
        id: "cb-find",
        label: "Find",
        label_key: "menus-bar-find",
        group: 1,
    },
];
const GROUPS: usize = 2;

const NAV_BUTTONS: [Btn; 7] = [
    Btn {
        cmd: "a-new",
        id: "nav-new",
        label: "New session",
        label_key: "navigation-new-session",
        group: 0,
    },
    Btn {
        cmd: "a-palette",
        id: "nav-search",
        label: "Search",
        label_key: "navigation-search",
        group: 0,
    },
    Btn {
        cmd: "a-local",
        id: "nav-local",
        label: "Local terminal",
        label_key: "navigation-local-terminal",
        group: 0,
    },
    Btn {
        cmd: "a-tunnels",
        id: "nav-tunnels",
        label: "Tunnels",
        label_key: "navigation-tunnels",
        group: 0,
    },
    Btn {
        cmd: "a-nettools",
        id: "nav-network",
        label: "Network",
        label_key: "navigation-network",
        group: 0,
    },
    Btn {
        cmd: "a-creds",
        id: "nav-credentials",
        label: "Credentials",
        label_key: "navigation-credentials",
        group: 0,
    },
    Btn {
        cmd: "a-compare",
        id: "nav-compare",
        label: "Compare",
        label_key: "menus-command-a-compare",
        group: 0,
    },
];

const NAV_BOTTOM_BUTTONS: [Btn; 3] = [
    Btn {
        cmd: "a-settings",
        id: "nav-settings",
        label: "Settings",
        label_key: "navigation-settings",
        group: 0,
    },
    Btn {
        cmd: "a-about",
        id: "nav-about",
        label: "About",
        label_key: "navigation-about",
        group: 0,
    },
    Btn {
        cmd: "a-sidebar",
        id: "nav-sidebar",
        label: "Hide sessions sidebar",
        label_key: "navigation-hide-sidebar",
        group: 0,
    },
];

fn next_theme_choice(choice: crate::app_settings::ThemeChoice) -> crate::app_settings::ThemeChoice {
    use crate::app_settings::ThemeChoice;
    match choice {
        ThemeChoice::System => ThemeChoice::Dark,
        ThemeChoice::Dark => ThemeChoice::Light,
        ThemeChoice::Light => ThemeChoice::HighContrast,
        ThemeChoice::HighContrast => ThemeChoice::System,
    }
}

/// APP_REVIEW_R1 #7: the field names its scope; the tooltip adds "or type user@host to connect".
const SEARCH_LABEL: &str = "Search tabs, hosts or commands";
const SEARCH_LABEL_KEY: &str = "menus-bar-search";
/// Fixed sizes (logical px) used both to render and to decide what fits.
const PAD: f32 = 8.0; // row padding at each end
const ICON_BTN: f32 = 30.0; // icon-only button (16 px icon + padding)
const LABEL_GAP: f32 = 6.0; // icon → label
const SEP: f32 = 17.0; // group separator: 1 px line, 8 px margin each side (R3 C3)
const ROW_GAP: f32 = 2.0; // flex gap between the bar's items
const MENU_PAD: f32 = 16.0; // horizontal padding of a menu title
const CAPTION_BTN: f32 = 40.0; // a drawn window control
const MIN_DRAG: f32 = 48.0; // empty space always left for dragging the window
const SEARCH_W: f32 = 220.0; // the search field's minimum width with its text (DES-007 R2 #11)
const SEARCH_PAD: f32 = 7.0; // the field's horizontal padding
const SEARCH_ICON: f32 = 14.0;
/// The shortcut keycaps at the field's right end (16 px caps, 2 px apart): "⌘ K" or "Ctrl ⇧ K".
const SEARCH_CAPS: f32 = if crate::platform::IS_MAC { 34.0 } else { 70.0 };

/// Width of the search field showing its text and shortcut, so neither is ever clipped.
fn search_field_w(text_w: f32) -> f32 {
    (2.0 * SEARCH_PAD + SEARCH_ICON + LABEL_GAP + text_w + LABEL_GAP + SEARCH_CAPS).max(SEARCH_W)
}

/// Measured text widths (UI font), cached for the current language and language pack.
pub(super) struct Metrics {
    revision: u64,
    buttons: [f32; BUTTONS.len()],
    menus: [f32; 6],
    search: f32,
}

/// What fits in the bar at a given width.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Fit {
    pub search_text: bool,
    /// Labels shown, per group.
    pub labels: [bool; GROUPS],
    /// Menu titles folded into ☰ (Windows/Linux only).
    pub menus_folded: bool,
    /// Buttons shown; the rest are in the "»" menu.
    pub visible: usize,
}

/// Inputs of [`fit`], so it can be tested without a window.
pub(crate) struct FitInput<'a> {
    pub avail: f32,
    /// Fixed width on the left (traffic lights on macOS, 0 elsewhere).
    pub lead: f32,
    /// Width of the menu titles, or `None` when there are none (macOS).
    pub menus: Option<f32>,
    pub label_w: &'a [f32],
    pub groups: &'a [usize],
    pub search_text_w: f32,
    /// Pin button, drawn window controls: always shown.
    pub trailing: f32,
    pub labels_on: bool,
}

/// Decides what the bar shows at `avail` px: drop the search text, then labels group by group from the right, then
/// fold the menu titles, then move buttons into "»" from the right. Never wraps or clips.
pub(crate) fn fit(i: &FitInput) -> Fit {
    let n = i.label_w.len();
    let mut f = Fit {
        search_text: true,
        labels: [i.labels_on; GROUPS],
        menus_folded: false,
        visible: n,
    };
    let width = |f: &Fit| -> f32 {
        let mut w = PAD * 2.0 + i.lead + i.trailing + MIN_DRAG;
        w += match (i.menus, f.menus_folded) {
            (None, _) => 0.0,
            (Some(_), true) => ICON_BTN,
            (Some(m), false) => m,
        };
        for b in 0..f.visible {
            w += ICON_BTN;
            if f.labels[i.groups[b]] {
                w += LABEL_GAP + i.label_w[b];
            }
            if b > 0 && i.groups[b] != i.groups[b - 1] {
                w += SEP;
            }
        }
        if f.visible < n {
            w += ICON_BTN; // »
        }
        w += if f.search_text {
            search_field_w(i.search_text_w)
        } else {
            ICON_BTN
        };
        w
    };
    if width(&f) <= i.avail {
        return f;
    }
    f.search_text = false;
    for g in (0..GROUPS).rev() {
        if width(&f) <= i.avail {
            return f;
        }
        f.labels[g] = false;
    }
    if width(&f) <= i.avail {
        return f;
    }
    if i.menus.is_some() {
        f.menus_folded = true;
    }
    while f.visible > 0 && width(&f) > i.avail {
        f.visible -= 1;
    }
    f
}

/// Why the Files button is greyed (and the menus' / palette's reason for the same command).
pub(crate) const FILES_NEEDS_SSH: &str = "Select an SSH pane to open its files";

/// The Files button's state (APP_REVIEW_R1 #11): enabled and naming the bound target when the focused pane is an
/// SSH pane; greyed with the reason otherwise. An open panel can always be closed, so the button stays enabled
/// while the dock shows even without an SSH pane. `target`: the focused pane's `user@host` (and hop chain) and
/// whether it is PROD (UI_SPEC §5: PROD is named wherever the target is).
fn files_button(
    target: Option<(&str, bool)>,
    dock_open: bool,
    keys: &str,
    cx: &App,
) -> (bool, String) {
    let needs_ssh = || text(cx, "menus-bar-files-needs-ssh", FILES_NEEDS_SSH);
    match (target, dock_open) {
        (Some((label, prod)), _) => {
            let label = format!("{label}{}", if prod { " (PROD)" } else { "" });
            let tip =
                text(cx, "menus-bar-files-target", "Files for $target").replace("$target", &label);
            (true, format!("{tip}  {keys}"))
        }
        (None, true) => (
            true,
            format!(
                "{} {}  {keys}",
                text(cx, "menus-bar-files-hide", "Hide the Files panel."),
                needs_ssh()
            ),
        ),
        (None, false) => (false, needs_ssh()),
    }
}

fn multi_input_tip(active: bool, receiving: usize, panes: usize, keys: &str, cx: &App) -> String {
    let tip = if active {
        text(
            cx,
            "menus-bar-multi-on",
            "Multi-input is on: typing goes to $receiving of $panes panes in this tab. Click to turn off.",
        )
        .replace("$receiving", &receiving.to_string())
        .replace("$panes", &panes.to_string())
    } else {
        text(
            cx,
            "menus-bar-multi-off",
            "Multi-input: type in every pane of this tab (PROD panes left out)",
        )
    };
    format!("{tip}  {keys}")
}

fn blocked_toolbar_tip(label: &str, why: &str, cx: &App) -> String {
    let reason = match why {
        "This tab is not connected" => {
            text(cx, "menus-bar-needs-connected", "this tab is not connected")
        }
        "Needs a terminal tab" => text(cx, "menus-bar-needs-terminal", "needs a terminal tab"),
        "Needs a split terminal tab (two panes or more)" => text(
            cx,
            "menus-bar-needs-split",
            "needs a split terminal tab (two panes or more)",
        ),
        _ => why.to_owned(),
    };
    text(cx, "menus-bar-blocked-tip", "$label: $reason")
        .replace("$reason", &reason)
        .replace("$label", label)
}

impl Workspace {
    /// The vertical rail keeps frequent session and tool commands within reach.
    pub(super) fn navigation_rail(
        &mut self,
        full_width_status: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let cmds = crate::palette::commands();
        let rail_width = self.navigation_rail_width();
        let item_height = if self.navigation_labels { 50.0 } else { 40.0 };
        let item_gap = if self.navigation_labels { 4.0 } else { 2.0 };
        let mut rail = div()
            .id("navigation-rail")
            .debug_selector(|| "navigation-rail".into())
            .w(px(rail_width))
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(item_gap))
            // Reserve the same space above the buttons when the command bar hides or overlays the rail.
            .pt(px(10.0))
            .when(self.sidebar_open, |d| {
                d.pt(px(10.0 + size::COMMAND_BAR - self.bar_height()))
            })
            .pb(px(10.0))
            .bg(c(color::SURFACE))
            .border_r_1()
            .border_color(c(color::SEPARATOR))
            .on_any_mouse_down(cx.listener(|ws, ev: &gpui::MouseDownEvent, _, cx| {
                if ev.button == MouseButton::Right {
                    ws.open_menu(MenuTarget::Navigation, ev.position, cx);
                    cx.stop_propagation();
                }
            }));

        for (index, button) in NAV_BUTTONS
            .iter()
            .chain(NAV_BOTTOM_BUTTONS.iter())
            .enumerate()
        {
            if index == NAV_BUTTONS.len() {
                rail = rail.child(div().flex_1().min_h_0());
                let choice = self.theme_choice;
                let (theme_icon, theme_label) = match choice {
                    crate::app_settings::ThemeChoice::System => ("monitor", "System"),
                    crate::app_settings::ThemeChoice::Dark => ("moon", "Dark"),
                    crate::app_settings::ThemeChoice::Light => ("sun", "Light"),
                    crate::app_settings::ThemeChoice::HighContrast => ("contrast", "High contrast"),
                };
                let theme_label = text(
                    cx,
                    match choice {
                        crate::app_settings::ThemeChoice::System => "menus-theme-system",
                        crate::app_settings::ThemeChoice::Dark => "menus-theme-dark",
                        crate::app_settings::ThemeChoice::Light => "menus-theme-light",
                        crate::app_settings::ThemeChoice::HighContrast => {
                            "menus-theme-high-contrast"
                        }
                    },
                    theme_label,
                );
                let tip = format!("{}: {}", text(cx, "navigation-theme", "Theme"), theme_label);
                rail = rail.child(
                    focusable(div().id("nav-theme").debug_selector(|| "nav-theme".into()))
                        .w(px(rail_width - 8.0))
                        .h(px(item_height))
                        .flex_none()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(px(4.0))
                        .rounded(px(size::R_MD))
                        .text_size(px(10.0))
                        .text_color(c(color::TEXT_SECONDARY))
                        .cursor_pointer()
                        .hover(|s| s.bg(c(color::HOVER)).text_color(c(color::TEXT)))
                        .tooltip(crate::files_panel::tip(tip, &[]))
                        .child(icon(theme_icon, 18.0, color::TEXT_SECONDARY))
                        .when(self.navigation_labels, |item| {
                            item.child(div().w_full().text_center().child(theme_label))
                        })
                        .on_click(cx.listener(|ws, _, window, cx| {
                            ws.set_theme_choice(next_theme_choice(ws.theme_choice), window, cx);
                        })),
                );
            }
            let Some(cmd) = cmds.iter().find(|cmd| cmd.id == button.cmd) else {
                continue;
            };
            let blocked = self.command_blocked(button.cmd, cx);
            let enabled = blocked.is_none();
            let label = if button.cmd == "a-sidebar" {
                text(
                    cx,
                    if self.sidebar_open {
                        "navigation-hide-sidebar"
                    } else {
                        "navigation-show-sidebar"
                    },
                    if self.sidebar_open {
                        "Hide sessions sidebar"
                    } else {
                        "Show sessions sidebar"
                    },
                )
            } else {
                button.label(cx)
            };
            let tip: SharedString = match blocked {
                Some(reason) => format!("{label}: {}", reason.to_lowercase()).into(),
                None if button.cmd == "a-connect" => format!(
                    "{label}: user@host, an ssh command, or a saved name  {}",
                    crate::platform::key("⌘K", "Ctrl+Shift+K")
                )
                .into(),
                None if !cmd.shortcut.is_empty() => format!("{label}  {}", cmd.shortcut).into(),
                None => label.clone().into(),
            };
            let action = cmd.action;
            let selector = button.id;
            let active = (button.cmd == "a-sidebar" && self.sidebar_open)
                || (button.cmd == "a-compare" && self.show_comparison_history());
            let fg = if !enabled {
                color::TEXT_TERTIARY
            } else if active {
                color::ACCENT
            } else {
                color::TEXT_SECONDARY
            };
            let item = focusable(
                div()
                    .id(button.id)
                    .debug_selector(move || selector.to_string()),
            )
            .w(px(rail_width - 8.0))
            .h(px(item_height))
            .flex_none()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(4.0))
            .rounded(px(size::R_MD))
            .text_size(px(10.0))
            .text_color(c(fg))
            .when(active, |d| d.bg(c(color::HOVER)))
            .when(!enabled, |d| d.opacity(0.45))
            .when(enabled, |d| {
                d.cursor_pointer()
                    .hover(|s| s.bg(c(color::HOVER)).text_color(c(color::TEXT)))
                    .on_click(cx.listener(move |ws, _, window, cx| {
                        ws.refocus_active(window, cx);
                        window.dispatch_action(action(), cx);
                        cx.notify();
                    }))
            })
            .tooltip(crate::files_panel::tip(tip, &[]))
            .child(icon(cmd.icon, 18.0, fg))
            .when(self.navigation_labels, |item| {
                item.child(div().w_full().text_center().child(label))
            });
            rail = rail.child(item);
        }

        // Only the topmost row spans the window above the rail.
        let column = div()
            .w(px(rail_width))
            .h_full()
            .flex_none()
            .flex()
            .flex_col();
        if self.sidebar_open {
            return column.child(rail);
        }
        let extension = || {
            div()
                .w_full()
                .flex_none()
                .bg(c(color::APP))
                .border_color(c(color::SEPARATOR))
        };
        column
            .when(!self.bar_pinned, |d| {
                d.child(extension().h(px(size::TAB_BAR)).border_b_1())
            })
            .child(rail)
            .when(!full_width_status, |d| {
                d.child(extension().h(px(size::STATUS_BAR)).border_t_1())
            })
    }

    /// The focused pane's SSH target as shown to the user (`user@host[:port]`, plus `via jump`), and whether that
    /// pane is PROD; `None` when the active tab isn't a terminal or its focused pane isn't SSH.
    pub(super) fn focused_ssh_target(&self, cx: &App) -> Option<(String, bool)> {
        let Some(Tab::Terminal(t)) = self.tabs.get(self.active) else {
            return None;
        };
        let pane = t.pane();
        match pane.view.read(cx).identity() {
            Identity::Ssh(target) => {
                let mut label = target.label();
                if let Some(jump) = &target.jump {
                    let via = text(cx, "menus-bar-ssh-via", "via $jump").replace("$jump", jump);
                    label.push(' ');
                    label.push_str(&via);
                }
                Some((label, self.pane_is_prod(pane)))
            }
            _ => None,
        }
    }
    /// Height of the pinned bar (0 when unpinned).
    pub(super) fn bar_height(&self) -> f32 {
        if self.bar_pinned {
            size::COMMAND_BAR
        } else {
            0.0
        }
    }

    /// Left padding the top row of the sidebar / tab bar needs for the macOS traffic lights: none while the bar
    /// (which then holds them) is pinned.
    pub(super) fn top_inset(&self) -> f32 {
        if crate::platform::IS_MAC && !self.bar_pinned {
            TRAFFIC_LIGHTS_W
        } else {
            0.0
        }
    }

    pub(super) fn title_brand() -> gpui::Div {
        div()
            .debug_selector(|| "window-title-brand".into())
            .flex()
            .flex_none()
            .items_center()
            .gap(px(6.0))
            .child(
                gpui::img(crate::assets::APP_ICON)
                    .size(px(20.0))
                    .flex_none(),
            )
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_size(px(size::UI_SECONDARY))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(c(color::TEXT_SECONDARY))
                    .child(crate::about::NAME),
            )
    }

    fn metrics(&mut self, window: &Window, cx: &App) -> &Metrics {
        let revision = revision(cx);
        if self
            .bar_metrics
            .as_ref()
            .is_some_and(|m| m.revision != revision)
        {
            self.bar_metrics = None;
        }
        self.bar_metrics.get_or_insert_with(|| {
            let measure = |t: &str, font_size: f32| -> f32 {
                let mut font = gpui::font(theme::UI_FONT);
                font.weight = FontWeight::NORMAL;
                let run = gpui::TextRun {
                    len: t.len(),
                    font,
                    color: c(color::TEXT),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let line = window.text_system().shape_line(
                    t.to_string().into(),
                    px(font_size),
                    &[run],
                    None,
                );
                // Round up and add a pixel: never cut the last glyph.
                f32::from(line.width).ceil() + 1.0
            };
            Metrics {
                revision,
                buttons: std::array::from_fn(|i| measure(&BUTTONS[i].label(cx), size::UI_TEXT)),
                menus: std::array::from_fn(|i| {
                    measure(
                        &menu_label(crate::palette::MENUS[i], cx),
                        size::UI_SECONDARY,
                    )
                }),
                search: measure(
                    &text(cx, SEARCH_LABEL_KEY, SEARCH_LABEL),
                    size::UI_SECONDARY,
                ),
            }
        })
    }

    fn csd(window: &Window) -> bool {
        matches!(window.window_decorations(), Decorations::Client { .. })
    }

    fn titlebar_drag_area(cx: &Context<Self>) -> gpui::Div {
        div()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|ws, event: &MouseDownEvent, _, _| {
                    ws.window_drag_start = Some(event.position);
                }),
            )
            .on_mouse_down_out(cx.listener(|ws, _, _, _| {
                ws.window_drag_start = None;
            }))
            .capture_any_mouse_up(cx.listener(|ws, event: &gpui::MouseUpEvent, _, _| {
                if event.button == MouseButton::Left {
                    ws.window_drag_start = None;
                }
            }))
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|ws, _, _, _| ws.window_drag_start = None),
            )
            .on_mouse_move(cx.listener(|ws, event: &gpui::MouseMoveEvent, window, cx| {
                if !event.dragging() || cx.has_active_drag() || window.is_fullscreen() {
                    ws.window_drag_start = None;
                } else if let Some(start) = ws.window_drag_start
                    && (event.position - start).magnitude() > 4.0
                {
                    ws.window_drag_start = None;
                    window.start_window_move();
                }
            }))
    }

    /// The command bar row. `overlay`: drawn over the window top while unpinned (peek).
    pub(super) fn command_bar(
        &mut self,
        overlay: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mac = crate::platform::IS_MAC;
        let show_brand = mac && !overlay;
        let csd = Self::csd(window);
        let avail = f32::from(window.viewport_size().width);
        let m = self.metrics(window, cx);
        let menu_w: f32 = m.menus.iter().map(|w| w + MENU_PAD).sum();
        let search_w = m.search;
        let controls = if csd { self.caption_count(window) } else { 0 };
        let f = fit(&FitInput {
            avail,
            lead: if mac { TRAFFIC_LIGHTS_W } else { 0.0 }
                + if show_brand {
                    TITLE_BRAND_W + ROW_GAP
                } else {
                    0.0
                },
            menus: (!mac).then_some(menu_w),
            label_w: &[],
            groups: &[],
            search_text_w: search_w,
            trailing: ICON_BTN + controls as f32 * CAPTION_BTN,
            labels_on: false,
        });

        let cmds = crate::palette::commands();
        let find = |id: &str| cmds.iter().find(|c| c.id == id);
        let mut row = div()
            .id(if overlay {
                "command-bar-peek"
            } else {
                "command-bar"
            })
            .h(px(size::COMMAND_BAR))
            .flex_none()
            .w_full()
            .px(px(PAD))
            .flex()
            .items_center()
            .gap(px(ROW_GAP))
            .bg(c(color::APP))
            .border_b_1()
            .border_color(c(color::SEPARATOR))
            .text_size(px(size::UI_SECONDARY))
            .when(overlay, |d| {
                d.absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .shadow(theme::elevation(2))
                    .occlude()
                    .on_mouse_down_out(cx.listener(|ws, _, _, cx| {
                        if ws.menu.is_none() {
                            ws.bar_peek = false;
                            cx.notify();
                        }
                    }))
            })
            .when(mac, |d| d.child(div().w(px(TRAFFIC_LIGHTS_W)).flex_none()))
            .when(show_brand, |d| {
                d.child(Self::title_brand().w(px(TITLE_BRAND_W)))
            });

        // Menu titles (Windows/Linux).
        if !mac {
            if f.menus_folded {
                row = row.child(
                    Self::bar_icon_button("mb-fold", "menu", text(cx, "menus-bar-menus", "Menus"))
                        .on_click(cx.listener(|ws, ev: &gpui::ClickEvent, _, cx| {
                            ws.open_menu(MenuTarget::Menus, menu_anchor(ev), cx)
                        })),
                );
            } else {
                for (i, name) in crate::palette::MENUS.iter().enumerate() {
                    let open = matches!(self.menu.as_ref().map(|m| &m.target), Some(MenuTarget::Menu(j)) if *j == i);
                    row = row.child(
                        focusable(div().id(MENU_IDS[i]))
                            .h(px(26.0))
                            .px(px(MENU_PAD / 2.0))
                            .flex()
                            .flex_none()
                            .items_center()
                            .rounded(px(size::R_MD))
                            .cursor_pointer()
                            // R3 M1 / DES-007 §5.2: 12/400 secondary; open = HOVER, never the accent fill.
                            .text_size(px(size::UI_SECONDARY))
                            .font_weight(FontWeight::NORMAL)
                            .text_color(c(color::TEXT_SECONDARY))
                            .when(open, |d| d.bg(c(color::HOVER)).text_color(c(color::TEXT)))
                            .hover(|s| s.bg(c(color::HOVER)).text_color(c(color::TEXT)))
                            .child(menu_label(name, cx))
                            .on_click(cx.listener(move |ws, ev: &gpui::ClickEvent, _, cx| {
                                ws.open_menu(MenuTarget::Menu(i), menu_anchor(ev), cx)
                            })),
                    );
                }
            }
            row = row.child(Self::bar_sep());
        }

        // Empty space: drags the window; double-click zooms (macOS title-bar setting) or maximizes (Linux).
        row = row.child(
            Self::titlebar_drag_area(cx)
                .id("cb-drag")
                .flex_1()
                .min_w(px(MIN_DRAG))
                .h_full()
                .on_click(|ev: &gpui::ClickEvent, window, _| {
                    if ev.click_count() == 2 {
                        if crate::platform::IS_MAC {
                            window.titlebar_double_click();
                        } else {
                            window.zoom_window();
                        }
                    }
                }),
        );

        // Pin / unpin.
        let pin_tip = if self.bar_pinned {
            text(
                cx,
                "menus-bar-unpin",
                "Unpin the command bar (☰ in the tab bar brings it back)",
            )
        } else {
            text(cx, "menus-bar-pin", "Pin the command bar")
        };
        row = row.child(Self::bar_icon_button("cb-pin", "pin", pin_tip).on_click(
            cx.listener(|_, _, window, cx| window.dispatch_action(Box::new(ToggleCommandBar), cx)),
        ));

        if csd {
            row = row.child(self.caption_controls(window, cx));
        }
        row
    }

    /// The tab bar's right end holds the moved command buttons and any unpinned window controls.
    fn tab_label_widths(&mut self, window: &Window, cx: &App) -> [f32; BUTTONS.len()] {
        if self.bar_labels && f32::from(window.viewport_size().width) >= 1200.0 {
            self.metrics(window, cx)
                .buttons
                .map(|width| width + LABEL_GAP)
        } else {
            [0.0; BUTTONS.len()]
        }
    }

    pub(super) fn tab_bar_tail_w(&mut self, window: &Window, cx: &App) -> f32 {
        let labels_w: f32 = self.tab_label_widths(window, cx).iter().sum();
        let mut w = BUTTONS.len() as f32 * (ICON_BTN - 2.0)
            + labels_w
            + SEP
            + BUTTONS.len() as f32 * ROW_GAP
            + 8.0
            + 4.0;
        if !self.bar_pinned {
            w += ICON_BTN;
            if Self::csd(window) {
                w += self.caption_count(window) as f32 * CAPTION_BTN;
            }
        }
        w
    }

    pub(super) fn tab_bar_commands(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let widths = self.tab_label_widths(window, cx);
        let cmds = crate::palette::commands();
        let term = match self.tabs.get(self.active) {
            Some(Tab::Terminal(t)) => Some(t),
            _ => None,
        };
        let panes = term.map_or(0, |t| t.panes.len());
        let receiving = term.map_or(0, |t| {
            t.panes.iter().filter(|p| self.pane_receives(t, p)).count()
        });
        let broadcast = term.is_some_and(|t| t.broadcast);
        let focused_label = term.map(|t| t.pane().view.read(cx).title().to_string());
        let focused_prod = term.is_some_and(|t| self.pane_is_prod(t.pane()));
        let mut row = div().flex().flex_none().items_center().gap(px(ROW_GAP));
        for (i, b) in BUTTONS.iter().enumerate() {
            if i > 0 && BUTTONS[i - 1].group != b.group {
                row = row.child(Self::bar_sep());
            }
            let Some(cmd) = cmds.iter().find(|cmd| cmd.id == b.cmd) else {
                continue;
            };
            let blocked = self.command_blocked(b.cmd, cx);
            let dock_open = b.cmd == "a-files" && self.dock_visible(cx);
            let files = (b.cmd == "a-files").then(|| {
                if self.active_vnc().is_some() {
                    let label = text(cx, "vnc-sftp-files", "SSH Files");
                    return (true, format!("{label}  {}", cmd.shortcut));
                }
                let target = self.focused_ssh_target(cx);
                files_button(
                    target.as_ref().map(|(label, prod)| (label.as_str(), *prod)),
                    dock_open,
                    cmd.shortcut,
                    cx,
                )
            });
            let enabled = files
                .as_ref()
                .map_or(blocked.is_none(), |(enabled, _)| *enabled);
            let multi_on = b.cmd == "a-multi" && broadcast;
            let active = dock_open;
            let label = b.label(cx);
            let tip = match (b.cmd, blocked) {
                ("a-files", _) => files.map(|(_, tip)| tip).unwrap_or_default(),
                (_, Some(why)) => blocked_toolbar_tip(&label, why, cx),
                ("a-split-r" | "a-split-d", _) => match &focused_label {
                    Some(name) => format!(
                        "{label} · {}{}  {}",
                        text(cx, "menus-bar-split-target", "New connection to $name")
                            .replace("$name", name),
                        if focused_prod { " (PROD)" } else { "" },
                        cmd.shortcut
                    ),
                    None => format!("{label}  {}", cmd.shortcut),
                },
                ("a-multi", _) => multi_input_tip(multi_on, receiving, panes, cmd.shortcut, cx),
                _ => format!("{}  {}", command_label(cmd, cx), cmd.shortcut),
            };
            let fg = if !enabled {
                color::TEXT_TERTIARY
            } else if multi_on {
                color::ON_FILL
            } else if active {
                color::ACCENT
            } else {
                color::TEXT_SECONDARY
            };
            let action = cmd.action;
            let id = b.id;
            row = row.child(
                focusable(div().id(b.id).debug_selector(move || id.to_string()))
                    .h(px(28.0))
                    .w(px(ICON_BTN - 2.0 + widths[i]))
                    .text_size(px(size::UI_TEXT))
                    .whitespace_nowrap()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(LABEL_GAP))
                    .rounded(px(size::R_MD))
                    .text_color(c(fg))
                    .when(!enabled, |d| d.opacity(0.45))
                    .when(multi_on, |d| d.bg(c(color::BROADCAST)))
                    .when(active, |d| d.bg(c(color::SELECTED)))
                    .when(enabled, |d| {
                        d.cursor_pointer()
                            .when(!multi_on && !active, |d| {
                                d.hover(|s| s.bg(c(color::HOVER)).text_color(c(color::TEXT)))
                            })
                            .on_click(cx.listener(move |ws, _, window, cx| {
                                ws.bar_peek = false;
                                ws.refocus_active(window, cx);
                                window.dispatch_action(action(), cx);
                                cx.notify();
                            }))
                    })
                    .tooltip(crate::files_panel::tip(tip, &[]))
                    .child(icon(cmd.icon, 16.0, fg))
                    .when(widths[i] > 0.0, |d| d.child(label)),
            );
        }
        row
    }

    pub(super) fn tab_bar_tail(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let unpinned = !self.bar_pinned;
        let tab_bar_is_title_bar = unpinned && (crate::platform::IS_MAC || Self::csd(window));
        div()
            .flex_1()
            .min_w(px(self.tab_bar_tail_w(window, cx)))
            .h_full()
            // A tab dropped on the strip's empty end goes last (a drop outside the strip does nothing).
            .drag_over::<super::tab_menu_view::DraggedTab>(|style, _, _, _| {
                style.border_l_2().border_color(c(color::ACCENT))
            })
            .on_drop(
                cx.listener(|ws, d: &super::tab_menu_view::DraggedTab, _, cx| {
                    let n = ws.tabs.len();
                    ws.drop_tab(d, n, cx);
                }),
            )
            // The strip's empty area: New local terminal / New session… / Connect… (TAB_MENU_R1).
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|ws, ev: &MouseDownEvent, window, cx| {
                    ws.open_tab_menu(MenuTarget::Strip, ev.position, false, window, cx);
                }),
            )
            .flex()
            .items_center()
            .justify_end()
            .gap(px(ROW_GAP))
            .pr_1()
            .when(tab_bar_is_title_bar, |d| {
                // The exposed tab bar doubles as the title bar. Keep interactive controls outside the window gesture.
                d.child(
                    Self::titlebar_drag_area(cx)
                        .id("tab-bar-blank")
                        .debug_selector(|| "tab-bar-blank".into())
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .on_click(|ev, window, _| {
                            if ev.click_count() == 2 && !window.is_fullscreen() {
                                window.zoom_window();
                            }
                        }),
                )
            })
            .child(self.tab_bar_commands(window, cx))
            .when(unpinned, |d| {
                d.child(
                    Self::bar_icon_button(
                        "tb-show-bar",
                        "menu",
                        text(cx, "menus-bar-show", "Menus and commands"),
                    )
                    .when(self.bar_peek, |d| d.bg(c(color::SELECTED)))
                    .on_click(cx.listener(|_, _, window, cx| {
                        window.dispatch_action(Box::new(ShowCommandBar), cx)
                    })),
                )
                .when(Self::csd(window), |d| {
                    d.child(self.caption_controls(window, cx))
                })
            })
    }

    fn caption_count(&self, window: &Window) -> usize {
        let wc = window.window_controls();
        1 + usize::from(wc.minimize) + usize::from(wc.maximize)
    }

    /// Minimize / maximize / close, drawn only when the compositor asked for client-side decorations.
    fn caption_controls(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let wc = window.window_controls();
        let maximized = window.is_maximized();
        let btn = |id: &'static str, icon_name: &'static str, tip: &'static str, danger: bool| {
            focusable(div().id(id))
                .w(px(CAPTION_BTN))
                .h(px(26.0))
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .rounded(px(size::R_MD))
                .cursor_pointer()
                .hover(move |s| s.bg(c(if danger { color::PROD } else { color::HOVER })))
                .tooltip(crate::files_panel::tip(tip, &[]))
                .child(icon(icon_name, 14.0, color::TEXT_SECONDARY))
        };
        div()
            .flex()
            .flex_none()
            .items_center()
            .ml_1()
            .when(wc.minimize, |d| {
                d.child(
                    btn("wc-min", "minus", "Minimize", false)
                        .on_click(|_, window, _| window.minimize_window()),
                )
            })
            .when(wc.maximize, |d| {
                d.child(
                    btn(
                        "wc-max",
                        "maximize",
                        if maximized { "Restore" } else { "Maximize" },
                        false,
                    )
                    .on_click(|_, window, _| window.zoom_window()),
                )
            })
            .child(
                // Match the native titlebar close before considering Quit.
                btn("wc-close", "close", "Close", true).on_click(cx.listener(
                    |ws, _, window, cx| {
                        if !ws.hide_on_close(cx) && ws.request_quit(window, cx) {
                            cx.quit();
                        }
                    },
                )),
            )
    }

    /// Invisible 5 px handles on the window edges for resizing, only with client-side decorations.
    pub(super) fn csd_resize_edges(&self, window: &Window) -> Option<impl IntoElement + use<>> {
        if !Self::csd(window) || window.is_maximized() {
            return None;
        }
        const E: f32 = 5.0;
        let edge = |id: &'static str, e: ResizeEdge, cursor: CursorStyle| {
            div().id(id).absolute().cursor(cursor).on_mouse_down(
                MouseButton::Left,
                move |_, window, cx| {
                    cx.stop_propagation();
                    window.start_window_resize(e);
                },
            )
        };
        Some(
            div()
                .absolute()
                .inset_0()
                .child(
                    edge("rz-t", ResizeEdge::Top, CursorStyle::ResizeUpDown)
                        .top_0()
                        .left(px(E))
                        .right(px(E))
                        .h(px(E)),
                )
                .child(
                    edge("rz-b", ResizeEdge::Bottom, CursorStyle::ResizeUpDown)
                        .bottom_0()
                        .left(px(E))
                        .right(px(E))
                        .h(px(E)),
                )
                .child(
                    edge("rz-l", ResizeEdge::Left, CursorStyle::ResizeLeftRight)
                        .left_0()
                        .top(px(E))
                        .bottom(px(E))
                        .w(px(E)),
                )
                .child(
                    edge("rz-r", ResizeEdge::Right, CursorStyle::ResizeLeftRight)
                        .right_0()
                        .top(px(E))
                        .bottom(px(E))
                        .w(px(E)),
                )
                .child(
                    edge(
                        "rz-tl",
                        ResizeEdge::TopLeft,
                        CursorStyle::ResizeUpLeftDownRight,
                    )
                    .top_0()
                    .left_0()
                    .size(px(E)),
                )
                .child(
                    edge(
                        "rz-tr",
                        ResizeEdge::TopRight,
                        CursorStyle::ResizeUpRightDownLeft,
                    )
                    .top_0()
                    .right_0()
                    .size(px(E)),
                )
                .child(
                    edge(
                        "rz-bl",
                        ResizeEdge::BottomLeft,
                        CursorStyle::ResizeUpRightDownLeft,
                    )
                    .bottom_0()
                    .left_0()
                    .size(px(E)),
                )
                .child(
                    edge(
                        "rz-br",
                        ResizeEdge::BottomRight,
                        CursorStyle::ResizeUpLeftDownRight,
                    )
                    .bottom_0()
                    .right_0()
                    .size(px(E)),
                ),
        )
    }

    fn bar_icon_button(
        id: &'static str,
        icon_name: &'static str,
        tip: String,
    ) -> gpui::Stateful<gpui::Div> {
        focusable(div().id(id))
            .w(px(ICON_BTN))
            .h(px(26.0))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .rounded(px(size::R_MD))
            .cursor_pointer()
            .hover(|s| s.bg(c(color::HOVER)))
            .tooltip(crate::files_panel::tip(tip, &[]))
            .child(icon(icon_name, 16.0, color::TEXT_SECONDARY))
    }

    fn bar_sep() -> impl IntoElement {
        // R3 C3: in BORDER (SEPARATOR vanished on APP), 8 px clear each side: the row's 2 px gap + 6 px margin.
        div()
            .w(px(1.0))
            .h(px(16.0))
            .mx(px((SEP - 1.0) / 2.0 - ROW_GAP))
            .flex_none()
            .bg(c(color::BORDER))
    }
}

/// Where a menu opens: under the element for a keyboard click, under the pointer for a mouse click.
fn menu_anchor(ev: &gpui::ClickEvent) -> gpui::Point<gpui::Pixels> {
    match ev {
        gpui::ClickEvent::Keyboard(k) => k.bounds.bottom_left(),
        _ => gpui::point(ev.position().x - px(10.0), px(size::COMMAND_BAR)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_button_cycles_through_all_choices() {
        use crate::app_settings::ThemeChoice as T;
        assert_eq!(next_theme_choice(T::System), T::Dark);
        assert_eq!(next_theme_choice(T::Dark), T::Light);
        assert_eq!(next_theme_choice(T::Light), T::HighContrast);
        assert_eq!(next_theme_choice(T::HighContrast), T::System);
    }

    fn input(avail: f32, menus: Option<f32>) -> (Vec<f32>, Vec<usize>, f32, Option<f32>) {
        let labels: Vec<f32> = BUTTONS.iter().map(|b| b.label.len() as f32 * 7.0).collect();
        let groups: Vec<usize> = BUTTONS.iter().map(|b| b.group).collect();
        (labels, groups, avail, menus)
    }

    fn run(avail: f32, menus: Option<f32>, labels_on: bool) -> Fit {
        let (l, g, avail, menus) = input(avail, menus);
        fit(&FitInput {
            avail,
            lead: if menus.is_none() {
                TRAFFIC_LIGHTS_W
            } else {
                0.0
            },
            menus,
            label_w: &l,
            groups: &g,
            search_text_w: 100.0,
            trailing: ICON_BTN,
            labels_on,
        })
    }

    #[test]
    fn wide_windows_show_everything() {
        let f = run(2400.0, Some(300.0), true);
        assert_eq!(
            f,
            Fit {
                search_text: true,
                labels: [true; GROUPS],
                menus_folded: false,
                visible: BUTTONS.len()
            }
        );
    }

    #[test]
    fn narrowing_drops_search_text_then_labels_from_the_right_then_menus_then_buttons() {
        let mut last = run(4000.0, Some(300.0), true);
        let rank = |f: &Fit| {
            (
                f.search_text as u32,
                f.labels.iter().filter(|l| **l).count() as u32,
                (!f.menus_folded) as u32,
                f.visible as u32,
            )
        };
        for w in (300..4000).rev().step_by(10) {
            let f = run(w as f32, Some(300.0), true);
            assert!(rank(&f) <= rank(&last), "{w}: {f:?} after {last:?}");
            // Labels always drop from the right: a group never shows a label when a group to its left lost it.
            for g in 1..GROUPS {
                assert!(!f.labels[g] || f.labels[g - 1], "{w}: {f:?}");
            }
            if f.visible < BUTTONS.len() {
                assert!(
                    f.menus_folded && !f.search_text && f.labels == [false; GROUPS],
                    "{w}: {f:?}"
                );
            }
            last = f;
        }
    }

    #[test]
    fn labels_off_is_honoured_at_any_width() {
        assert_eq!(run(4000.0, None, false).labels, [false; GROUPS]);
    }

    #[test]
    fn at_the_minimum_window_width_something_always_fits() {
        // 480 px is the minimum window width; the bar must still offer the menus (☰) and the palette.
        let f = run(480.0, Some(300.0), true);
        assert!(f.menus_folded);
        let f = run(480.0, None, true);
        assert!(!f.search_text);
    }

    #[test]
    fn search_field_names_its_scope_and_fits_text_and_shortcut() {
        assert_eq!(SEARCH_LABEL, "Search tabs, hosts or commands");
        assert_eq!(search_field_w(10.0), SEARCH_W);
        // A long label widens the field: padding, icon, text and keycaps all inside it.
        let w = search_field_w(200.0);
        assert!(w >= 2.0 * SEARCH_PAD + SEARCH_ICON + 200.0 + SEARCH_CAPS + 2.0 * LABEL_GAP);
    }

    #[gpui::test]
    fn toolbar_tooltips_in_english(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            crate::i18n::install_initial_language(crate::i18n::Language::English, cx);
            let (on, tip) = files_button(Some(("admin@192.0.2.1", false)), false, "⌘⇧L", cx);
            assert!(on);
            assert_eq!(tip, "Files for admin@192.0.2.1  ⌘⇧L");
            let (on, tip) = files_button(Some(("admin@fw via bastion", true)), true, "⌘⇧L", cx);
            assert!(on);
            assert_eq!(tip, "Files for admin@fw via bastion (PROD)  ⌘⇧L");
            let (on, tip) = files_button(None, false, "⌘⇧L", cx);
            assert!(!on);
            assert_eq!(tip, "Select an SSH pane to open its files");
            // An open panel can always be closed.
            let (on, tip) = files_button(None, true, "⌘⇧L", cx);
            assert!(on);
            assert!(tip.starts_with("Hide the Files panel. Select an SSH pane"));
            assert_eq!(
                multi_input_tip(false, 0, 3, "⌘I", cx),
                "Multi-input: type in every pane of this tab (PROD panes left out)  ⌘I"
            );
            assert_eq!(
                multi_input_tip(true, 2, 3, "⌘I", cx),
                "Multi-input is on: typing goes to 2 of 3 panes in this tab. Click to turn off.  ⌘I"
            );
        });
    }

    #[gpui::test]
    fn toolbar_tooltips_in_simplified_chinese(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            crate::i18n::install_initial_language(crate::i18n::Language::SimplifiedChinese, cx);
            assert_eq!(
                files_button(Some(("admin@fw （经由 bastion）", true)), true, "⌘⇧L", cx),
                (
                    true,
                    "admin@fw （经由 bastion） (PROD) 的文件  ⌘⇧L".to_owned()
                )
            );
            assert_eq!(
                files_button(None, false, "⌘⇧L", cx),
                (false, "请选择 SSH 窗格以打开其文件".to_owned())
            );
            assert_eq!(
                files_button(None, true, "⌘⇧L", cx),
                (
                    true,
                    "隐藏文件面板。 请选择 SSH 窗格以打开其文件  ⌘⇧L".to_owned()
                )
            );
            assert_eq!(
                multi_input_tip(false, 0, 3, "⌘I", cx),
                "多窗格输入：将输入发送到本标签页的所有窗格（PROD 窗格除外）  ⌘I"
            );
            assert_eq!(
                multi_input_tip(true, 2, 3, "⌘I", cx),
                "多窗格输入已开启。本标签页共 3 个窗格，其中 2 个接收输入。点击关闭。  ⌘I"
            );
            for (label, reason, expected) in [
                ("查找", "Needs a terminal tab", "查找：需要终端标签页"),
                (
                    "左右拆分",
                    "This tab is not connected",
                    "左右拆分：此标签页尚未连接",
                ),
                (
                    "多窗格输入",
                    "Needs a split terminal tab (two panes or more)",
                    "多窗格输入：需要至少有两个窗格的终端标签页",
                ),
            ] {
                assert_eq!(blocked_toolbar_tip(label, reason, cx), expected);
            }
        });
    }

    #[test]
    fn every_button_is_a_known_command_and_ids_are_unique() {
        let cmds = crate::palette::commands();
        let mut ids: Vec<&str> = BUTTONS.iter().map(|b| b.id).collect();
        ids.extend(NAV_BUTTONS.iter().map(|b| b.id));
        ids.extend(NAV_BOTTOM_BUTTONS.iter().map(|b| b.id));
        ids.extend(MENU_IDS);
        let n = ids.len();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), n);
        for b in &BUTTONS {
            assert!(
                cmds.iter().any(|c| c.id == b.cmd),
                "{} is not in the command table",
                b.cmd
            );
        }
        for b in NAV_BUTTONS.iter().chain(NAV_BOTTOM_BUTTONS.iter()) {
            assert!(
                cmds.iter().any(|c| c.id == b.cmd),
                "{} is not in the command table",
                b.cmd
            );
        }
        assert_eq!(
            NAV_BUTTONS.iter().map(|b| b.cmd).collect::<Vec<_>>(),
            [
                "a-new",
                "a-palette",
                "a-local",
                "a-tunnels",
                "a-nettools",
                "a-creds",
                "a-compare",
            ]
        );
        assert_eq!(BUTTONS.len(), 5);
        for (button, command, icon) in [
            (&BUTTONS[0], "a-split-r", "split-right"),
            (&BUTTONS[1], "a-split-d", "split-down"),
        ] {
            assert_eq!(button.cmd, command);
            assert_eq!(cmds.iter().find(|c| c.id == command).unwrap().icon, icon);
        }
    }
}
