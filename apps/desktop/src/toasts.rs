//! Workspace notifications (APP-005), stacked from oldest to newest at the top right.
//! Each timed notification has one timer, and waits if hovered. Undo keeps its existing minimum lifetime.

use super::*;
use std::time::Duration;

/// How long a toast with an action stays (R1 §1.6).
const ACTION_TTL: Duration = Duration::from_secs(8);
/// While the pointer rests on a toast, its timer re-checks after this long.
const HOVER_RECHECK: Duration = Duration::from_secs(2);
pub(super) const TOAST_MAX: usize = 3;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum RdpToast {
    Offer(gpui::EntityId),
    Progress(gpui::EntityId),
    Paste(gpui::EntityId),
    #[cfg(target_os = "macos")]
    VncFiles(gpui::EntityId),
}

pub(crate) struct Toast {
    rdp: Option<RdpToast>,
    pub id: u64,
    pub text: String,
    pub level: ToastLevel,
    pub action: Option<ToastAction>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ToastLevel {
    Info,
    Success,
    Warning,
    Error,
}

impl ToastLevel {
    fn appearance(self) -> (&'static str, u32, &'static str, &'static str) {
        match self {
            Self::Info => ("info", color::ACCENT, "toast-level-info", "Information"),
            Self::Success => ("status-ok", color::OK, "toast-level-success", "Success"),
            Self::Warning => ("warning", color::WARN, "toast-level-warning", "Warning"),
            Self::Error => ("status-error", color::ERROR, "toast-level-error", "Error"),
        }
    }
}

/// The one action a toast can offer.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ToastAction {
    /// Undo the tree operation with this sequence number (only while it is still the latest one).
    Undo(u64),
}

/// Whether a banner text is a warning (stays a banner) rather than a confirmation (becomes a toast).
pub(crate) fn is_warning(text: &str) -> bool {
    let lower = text.to_lowercase();
    [
        "couldn't",
        "can't",
        "cannot",
        "failed",
        "error",
        "not saved",
        "refused",
        "denied",
        "invalid",
        "no ",
        "isn't",
        "doesn't",
        "won't",
    ]
    .iter()
    .any(|w| lower.contains(w))
}

impl Workspace {
    pub(crate) fn push_toast(&mut self, text: String, cx: &mut Context<Self>) {
        self.notify_user(ToastLevel::Success, text, cx);
    }

    pub(crate) fn notify_user(&mut self, level: ToastLevel, text: String, cx: &mut Context<Self>) {
        self.enqueue_toast(level, text, None, None, cx);
    }

    pub(crate) fn push_toast_with(
        &mut self,
        text: String,
        action: Option<ToastAction>,
        cx: &mut Context<Self>,
    ) {
        self.enqueue_toast(ToastLevel::Success, text, action, None, cx);
    }

    pub(super) fn clear_rdp_toast(&mut self, key: RdpToast, cx: &mut Context<Self>) {
        if let Some(t) = self.toasts.iter().find(|t| t.rdp == Some(key)) {
            self.dismiss_toast(t.id, cx);
        }
    }

    pub(super) fn clear_upload(&mut self, id: gpui::EntityId, cx: &mut Context<Self>) {
        self.clear_rdp_toast(RdpToast::Offer(id), cx);
        self.clear_rdp_toast(RdpToast::Progress(id), cx);
    }

    pub(super) fn upload_progress(
        &mut self,
        id: gpui::EntityId,
        text: &str,
        starting: bool,
        cx: &mut Context<Self>,
    ) {
        let key = RdpToast::Progress(id);
        if starting {
            self.clear_upload(id, cx);
            self.enqueue_toast(ToastLevel::Info, text.into(), None, Some(key), cx);
        } else if let Some(t) = self.toasts.iter_mut().find(|t| t.rdp == Some(key)) {
            // Respect manual dismissal. A later chunk must not recreate the notification.
            if t.text != text {
                text.clone_into(&mut t.text);
                cx.notify();
            }
        }
    }

    #[cfg(target_os = "macos")]
    pub(super) fn vnc_file_progress(
        &mut self,
        id: gpui::EntityId,
        text: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let key = RdpToast::VncFiles(id);
        match (
            self.toasts.iter_mut().find(|toast| toast.rdp == Some(key)),
            text,
        ) {
            (Some(toast), Some(text)) => {
                text.clone_into(&mut toast.text);
                cx.notify();
            }
            (None, Some(text)) => {
                self.enqueue_toast(ToastLevel::Info, text.into(), None, Some(key), cx)
            }
            (Some(_), None) => self.clear_rdp_toast(key, cx),
            (None, None) => {}
        }
    }

    pub(super) fn enqueue_toast(
        &mut self,
        level: ToastLevel,
        text: String,
        action: Option<ToastAction>,
        rdp: Option<RdpToast>,
        cx: &mut Context<Self>,
    ) {
        self.toast_seq += 1;
        let id = self.toast_seq;
        self.toasts.push(Toast {
            rdp,
            id,
            text,
            level,
            action,
        });
        if self.toasts.len() > TOAST_MAX {
            let oldest = self.toasts[0].id;
            self.dismiss_toast(oldest, cx);
        }
        let persistent = match rdp {
            Some(RdpToast::Progress(_)) => true,
            #[cfg(target_os = "macos")]
            Some(RdpToast::VncFiles(_)) => true,
            _ => false,
        };
        if self.toast_seconds != 0 && !persistent {
            let timeout = Duration::from_secs(u64::from(self.toast_seconds));
            let timeout = if action.is_some() {
                timeout.max(ACTION_TTL)
            } else {
                timeout
            };
            Self::expire_toast(id, timeout, cx);
        }
        cx.notify();
    }

    /// One one-shot timer per toast; a hovered toast re-arms it instead of disappearing under the pointer.
    fn expire_toast(id: u64, after: Duration, cx: &mut Context<Self>) {
        cx.spawn(async move |ws, cx| {
            cx.background_executor().timer(after).await;
            let _ = ws.update(cx, |ws, cx| {
                if ws.toast_hover == Some(id) {
                    Self::expire_toast(id, HOVER_RECHECK, cx);
                    return;
                }
                ws.dismiss_toast(id, cx);
            });
        })
        .detach();
    }

    fn dismiss_toast(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.toast_hover == Some(id) {
            self.toast_hover = None;
        }
        let before = self.toasts.len();
        self.toasts.retain(|t| t.id != id);
        if self.toasts.len() != before {
            cx.notify();
        }
    }

    fn run_toast_action(&mut self, id: u64, action: ToastAction, cx: &mut Context<Self>) {
        self.dismiss_toast(id, cx);
        match action {
            ToastAction::Undo(seq) => self.tree_undo(Some(seq), cx),
        }
        cx.notify();
    }

    pub(crate) fn toast_stack(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        if self.toasts.is_empty() {
            return None;
        }
        let close_label = crate::i18n::text(cx, "toast-close", "Dismiss notification");
        let mut stack = div()
            .id("toast-stack")
            .absolute()
            .right(px(16.0))
            .top(px(self.bar_height() + size::TAB_BAR + 10.0))
            .w(px(320.0))
            .max_w(gpui::relative(0.9))
            .max_h(gpui::relative(0.7))
            .overflow_y_scroll()
            .p_1()
            .flex()
            .flex_col()
            .gap_2()
            .items_end();
        for (index, t) in self.toasts.iter().enumerate() {
            let id = t.id;
            let action = t.action;
            let (glyph, tint, label_key, label) = t.level.appearance();
            let level = crate::i18n::text(cx, label_key, label);
            stack = stack.child(
                div()
                    .id(("toast", id as usize))
                    .debug_selector(move || format!("toast-row-{index}"))
                    .role(match t.level {
                        ToastLevel::Warning | ToastLevel::Error => gpui::Role::Alert,
                        _ => gpui::Role::Status,
                    })
                    .aria_label(format!("{level}: {}", t.text))
                    .w_full()
                    .flex_none()
                    .px_3()
                    .py(px(10.0))
                    .rounded(px(size::R_LG))
                    .bg(c(color::RAISED))
                    .border_1()
                    .border_color(c(color::BORDER))
                    .shadow(theme::elevation(2))
                    .occlude()
                    .on_hover(cx.listener(move |ws, hovered: &bool, _, _| {
                        if *hovered {
                            ws.toast_hover = Some(id);
                        } else if ws.toast_hover == Some(id) {
                            ws.toast_hover = None;
                        }
                    }))
                    .flex()
                    .items_start()
                    .gap_2()
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(color::TEXT))
                    .child(div().flex_none().pt_1().child(icon(glyph, 16.0, tint)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(c(tint))
                                    .child(level),
                            )
                            .child(t.text.clone()),
                    )
                    // The action is a plain click target, not a tab stop: a toast never takes focus.
                    .when_some(action, |d, action| {
                        d.child(
                            div()
                                .id(("toast-action", id as usize))
                                .h(px(22.0))
                                .px_2()
                                .flex()
                                .flex_none()
                                .items_center()
                                .rounded(px(size::R_SM))
                                .cursor_pointer()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(c(color::ACCENT))
                                .hover(|s| s.bg(c(color::HOVER)))
                                .on_click(cx.listener(move |ws, _, _, cx| {
                                    ws.run_toast_action(id, action, cx)
                                }))
                                .child(match action {
                                    ToastAction::Undo(_) => "Undo",
                                }),
                        )
                    })
                    .child(
                        focusable(div().id(("toast-close", id as usize)))
                            .debug_selector(move || format!("toast-close-{index}"))
                            .role(gpui::Role::Button)
                            .aria_label(close_label.clone())
                            .size(px(24.0))
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .rounded(px(size::R_SM))
                            .cursor_pointer()
                            .hover(|s| s.bg(c(color::HOVER)))
                            .on_click(cx.listener(move |ws, _, _, cx| {
                                ws.dismiss_toast(id, cx);
                            }))
                            .child(icon("close", 12.0, color::TEXT_TERTIARY)),
                    ),
            );
        }
        Some(stack)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::workspace::hosts_ui_tests::{in_profile, open};

    #[test]
    fn notifications_stack_dismiss_expire_and_persist_the_timeout() {
        in_profile("workspace::toasts::tests::notification_flow");
    }

    #[gpui::test]
    #[ignore = "runs in an isolated profile via notifications_stack_dismiss_expire_and_persist_the_timeout"]
    fn notification_flow(cx: &mut gpui::TestAppContext) {
        use crate::credentials_view::CredentialsEvent;

        let (ws, cx) = open(cx, 0);
        ws.update_in(cx, |ws, window, cx| ws.open_credentials(window, cx));
        ws.update(cx, |ws, cx| {
            ws.toasts.clear();
            ws.toast_seconds = 3;
            ws.save_settings();
            let Some(Tab::Credentials(view)) = ws.tabs.get(ws.active) else {
                panic!("credentials tab");
            };
            view.update(cx, |_, cx| {
                cx.emit(CredentialsEvent::Notification(
                    ToastLevel::Success,
                    "Saved sample".into(),
                ));
            });
        });
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_secs(1));
        ws.update(cx, |ws, cx| {
            ws.notify_user(ToastLevel::Warning, "Sample warning".into(), cx);
            ws.notify_user(ToastLevel::Error, "Sample error".into(), cx);
        });
        cx.run_until_parked();

        let levels =
            |ws: &Workspace, _: &App| ws.toasts.iter().map(|t| t.level).collect::<Vec<_>>();
        assert_eq!(
            ws.read_with(cx, levels),
            [ToastLevel::Success, ToastLevel::Warning, ToastLevel::Error]
        );
        if cfg!(debug_assertions) {
            let first = cx.debug_bounds("toast-row-0").expect("first message");
            let second = cx.debug_bounds("toast-row-1").expect("second message");
            let third = cx.debug_bounds("toast-row-2").expect("third message");
            assert!(first.origin.y < second.origin.y && second.origin.y < third.origin.y);
            assert!(first.origin.x > px(680.0) && first.origin.y < px(100.0));
            let close = cx.debug_bounds("toast-close-0").expect("dismiss button");
            cx.simulate_click(close.center(), gpui::Modifiers::none());
            cx.simulate_mouse_move(gpui::point(px(0.0), px(0.0)), None, gpui::Modifiers::none());
            cx.run_until_parked();
            assert_eq!(cx.debug_bounds("toast-row-0").unwrap().origin, first.origin);
            assert_eq!(
                cx.debug_bounds("toast-row-1").unwrap().origin,
                second.origin
            );
        } else {
            ws.update(cx, |ws, cx| ws.dismiss_toast(ws.toasts[0].id, cx));
        }
        assert_eq!(
            ws.read_with(cx, levels),
            [ToastLevel::Warning, ToastLevel::Error]
        );

        // The first card's timer must not remove either remaining card.
        cx.executor().advance_clock(Duration::from_secs(2));
        cx.run_until_parked();
        assert_eq!(
            ws.read_with(cx, levels),
            [ToastLevel::Warning, ToastLevel::Error]
        );
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        assert!(ws.read_with(cx, levels).is_empty());

        let path = jettyterm_sessions::data_dir()
            .unwrap()
            .join(jettyterm_paths::profile_db::FILE_NAME);
        assert_eq!(
            crate::app_settings::SettingsFile::open(path)
                .1
                .toast_seconds,
            3
        );
        ws.update(cx, |ws, cx| {
            ws.toast_seconds = 0;
            ws.notify_user(ToastLevel::Info, "Manual only".into(), cx);
        });
        cx.executor().advance_clock(Duration::from_secs(60));
        cx.run_until_parked();
        assert_eq!(ws.read_with(cx, levels), [ToastLevel::Info]);
    }

    #[test]
    fn confirmations_become_toasts_and_problems_stay_banners() {
        for ok in [
            "Saved \"rdp-via-db\".",
            "Moved to DC-East.",
            "Opened \"win-lab\" in Windows App.",
            "Updated \"x\".",
        ] {
            assert!(!is_warning(ok), "{ok}");
        }
        for warn in [
            "Couldn't save the session: disk full",
            "Can't open: no terminal",
            "Import failed: bad file",
            "Host key refused",
        ] {
            assert!(is_warning(warn), "{warn}");
        }
    }
}
