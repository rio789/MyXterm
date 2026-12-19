//! Collects a missing remote username before starting either SSH engine.

use crate::connect::{SshTarget, valid_user};
use crate::i18n::text;
use crate::secure_input::SecureInput;
use crate::text_input::TextInput;
use crate::theme::{c, color};
use crate::workspace::Workspace;
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, KeyDownEvent, Window, div,
    prelude::*, px,
};
use jettyterm_sessions::Entry;
use jettyterm_ssh::Secret;

pub(super) enum Action {
    Connect,
    Cancel,
}

pub(super) struct SshLogin {
    pub entry: Entry,
    pub target: SshTarget,
    username: Entity<TextInput>,
    password: Option<Entity<SecureInput>>,
    initial_password: Option<Secret>,
    error: Option<String>,
}

impl EventEmitter<Action> for SshLogin {}

impl SshLogin {
    pub fn new(
        entry: Entry,
        target: SshTarget,
        initial_password: Option<Secret>,
        cx: &mut Context<Self>,
    ) -> Self {
        let username = cx.new(|cx| TextInput::new("", "", cx).max_len(64));
        let password = (initial_password.is_none()
            && entry.credential.is_none()
            && target.identity_file.is_none()
            && (target.is_builtin() || cfg!(unix)))
        .then(|| cx.new(|cx| SecureInput::new("", cx)));
        Self {
            entry,
            target,
            username,
            password,
            initial_password,
            error: None,
        }
    }

    pub fn focus(&self, cx: &App) -> FocusHandle {
        self.username.focus_handle(cx)
    }

    pub fn fail(&mut self, error: String, cx: &mut Context<Self>) {
        self.error = Some(error);
        cx.notify();
    }

    pub fn take_login(&mut self, cx: &mut Context<Self>) -> Option<(String, Option<Secret>)> {
        let user = self.username.read(cx).text().trim().to_string();
        if !valid_user(&user) {
            self.fail(
                text(
                    cx,
                    "session-ssh-remote-username-required",
                    "Enter a valid remote SSH username.",
                ),
                cx,
            );
            return None;
        }
        if let Some(input) = self.password.as_ref()
            && let Some(problem) = input.read(cx).input_problem()
        {
            self.fail(crate::secure_input::problem_text(problem).to_string(), cx);
            return None;
        }
        let password = self.initial_password.take().or_else(|| {
            self.password
                .as_ref()
                .filter(|input| !input.read(cx).is_empty())
                .map(|input| input.update(cx, |input, cx| input.take_secret(cx)))
        });
        Some((user, password))
    }
}

impl Render for SshLogin {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let username = text(cx, "session-ssh-remote-username", "Remote username");
        let password = text(cx, "session-auth-password", "Password");
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .px_3()
            .child(
                div()
                    .w_full()
                    .max_w(px(460.0))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_4()
                    .rounded_md()
                    .border_1()
                    .border_color(c(color::BORDER))
                    .bg(c(color::SURFACE))
                    .text_color(c(color::TEXT))
                    .text_size(px(13.0))
                    .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                        if event.keystroke.key == "tab"
                            && let Some(password) = &this.password
                        {
                            let user = this.focus(cx);
                            let password = password.focus_handle(cx);
                            if user.is_focused(window) && !event.keystroke.modifiers.shift {
                                window.focus(&password, cx);
                                cx.stop_propagation();
                            } else if password.is_focused(window) && event.keystroke.modifiers.shift
                            {
                                window.focus(&user, cx);
                                cx.stop_propagation();
                            }
                            return;
                        }
                        let action = match event.keystroke.key.as_str() {
                            "enter" => Action::Connect,
                            "escape" => Action::Cancel,
                            _ => return,
                        };
                        cx.emit(action);
                        cx.stop_propagation();
                    }))
                    .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(format!(
                        "{} · {}",
                        text(cx, "session-ssh-sign-in", "SSH sign-in"),
                        self.target.label()
                    )))
                    .child(username)
                    .child(self.username.clone())
                    .when_some(self.password.clone(), |card, input| {
                        card.child(password).child(input).child(
                            div().text_color(c(color::TEXT_TERTIARY)).child(text(
                                cx,
                                "session-ssh-password-later",
                                "Leave blank to enter the password when the server asks for it.",
                            )),
                        )
                    })
                    .when_some(self.error.clone(), |card, error| {
                        card.child(div().text_color(c(color::ERROR)).child(error))
                    })
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(
                                Workspace::button(
                                    "ssh-login-connect",
                                    "plug",
                                    text(cx, "session-ssh-connect", "Connect"),
                                    true,
                                )
                                .on_click(cx.listener(|_, _, _, cx| cx.emit(Action::Connect))),
                            )
                            .child(
                                Workspace::button(
                                    "ssh-login-cancel",
                                    "",
                                    text(cx, "session-cancel", "Cancel"),
                                    false,
                                )
                                .on_click(cx.listener(|_, _, _, cx| cx.emit(Action::Cancel))),
                            ),
                    ),
            )
    }
}
