use super::*;
use gpui::EntityInputHandler;
use gpui_component::input::{Input, InputEvent, InputState};
use jettyterm_files::EDITOR_MAX_BYTES;

pub(super) struct RegexSearch {
    pattern: Entity<InputState>,
    replacement: Entity<InputState>,
}

impl RegexSearch {
    pub(super) fn render(&self, can_edit: bool, cx: &Context<RemoteEditor>) -> impl IntoElement {
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .px_2()
            .py_1()
            .child(div().w(px(220.)).child(Input::new(&self.pattern)))
            .child(button(
                "remote-regex-next",
                "Find next",
                true,
                cx,
                |e, w, cx| e.run_regex(false, w, cx),
            ))
            .child(
                div()
                    .w(px(180.))
                    .child(Input::new(&self.replacement).disabled(!can_edit)),
            )
            .child(button(
                "remote-regex-replace-all",
                "Replace all",
                can_edit,
                cx,
                |e, w, cx| e.run_regex(true, w, cx),
            ))
            .child(button(
                "remote-goto-cancel",
                "Cancel",
                true,
                cx,
                |e, w, cx| e.toggle_regex(w, cx),
            ))
    }
}

impl RemoteEditor {
    pub(super) fn toggle_regex(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.regex.take().is_some() {
            self.focus_handle(cx).focus(window, cx);
        } else {
            self.state.update(cx, |state, cx| state.close_search(cx));
            let label = tr(cx, "remote-regex-pattern", "Regular expression");
            let pattern = cx.new(|cx| InputState::new(window, cx).placeholder(label));
            let label = tr(cx, "remote-regex-replacement", "Replacement text");
            let replacement = cx.new(|cx| InputState::new(window, cx).placeholder(label));
            cx.subscribe_in(
                &pattern,
                window,
                |editor, _, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::PressEnter { .. }) {
                        editor.run_regex(false, window, cx);
                    }
                },
            )
            .detach();
            pattern.focus_handle(cx).focus(window, cx);
            self.regex = Some(RegexSearch {
                pattern,
                replacement,
            });
        }
        cx.notify();
    }

    fn run_regex(&mut self, replace: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(search) = &self.regex else { return };
        if replace
            && (self.busy()
                || self
                    .format
                    .is_none_or(|format| format.ending == Ending::Mixed))
        {
            return;
        }
        let pattern = search.pattern.read(cx).value();
        if pattern.is_empty() {
            return;
        }
        let rx = match regex::RegexBuilder::new(&pattern)
            .size_limit(256 * 1024)
            .build()
        {
            Ok(rx) => rx,
            Err(err) => {
                self.status = EditorStatus::Diagnostic(err.to_string());
                cx.notify();
                return;
            }
        };
        let source = self.buffer(cx).to_string();
        let replacement = if replace {
            Some(search.replacement.read(cx).value())
        } else {
            None
        };
        let mut result = String::new();
        if let Some(replacement) = replacement {
            let mut tail = 0;
            for found in rx.find_iter(&source) {
                let untouched = &source[tail..found.start()];
                if result.len() + untouched.len() + replacement.len() > EDITOR_MAX_BYTES {
                    self.regex_too_large(cx);
                    return;
                }
                result.push_str(untouched);
                result.push_str(&replacement);
                tail = found.end();
            }
            if tail == 0 && !rx.is_match(&source) {
                self.regex_no_match(cx);
                return;
            }
            result.push_str(&source[tail..]);
            if self
                .format
                .is_some_and(|format| format.encode(&result).len() > EDITOR_MAX_BYTES)
            {
                self.regex_too_large(cx);
                return;
            }
            self.state.update(cx, |state, cx| {
                state.select_all(window, cx);
                state.replace_text_in_range(None, &result, window, cx);
            });
        } else {
            let selected = self.state.read(cx).selected_range();
            let mut candidates = rx.find_iter(&source);
            let found = candidates
                .find(|found| found.start() >= selected.end && found.range() != selected)
                .or_else(|| rx.find(&source));
            if let Some(found) = found {
                self.state
                    .update(cx, |state, cx| state.set_selected_range(found.range(), cx));
            } else {
                self.regex_no_match(cx);
            }
        }
        cx.notify();
    }

    #[cfg(test)]
    pub(super) fn test_regex_interaction(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.toggle_regex(window, cx);
        let search = self.regex.as_ref().unwrap();
        search
            .pattern
            .update(cx, |s, cx| s.set_value(r"al[p-z]+ine", window, cx));
        search
            .replacement
            .update(cx, |s, cx| s.set_value("debian", window, cx));
        self.run_regex(false, window, cx);
        assert_eq!(self.state.read(cx).selected_range(), 7..13);
        self.run_regex(true, window, cx);
        assert_eq!(self.buffer(cx).to_string(), "image: debian\n");
        assert!(self.dirty(cx));
        self.toggle_regex(window, cx);
    }

    fn regex_too_large(&mut self, cx: &mut Context<Self>) {
        self.status = EditorStatus::RegexTooLarge;
        cx.notify();
    }

    fn regex_no_match(&mut self, cx: &mut Context<Self>) {
        self.status = EditorStatus::RegexNoMatch;
        cx.notify();
    }
}
