use std::path::{Path, PathBuf};

use gpui::{
    App, AppContext as _, Context, Entity, Focusable, InteractiveElement as _, IntoElement,
    ParentElement as _, PromptLevel, Render, Styled as _, Window, div, prelude::FluentBuilder as _,
    px,
};
use gpui_component::{
    ActiveTheme as _, Disableable as _, Sizable as _,
    button::Button,
    input::{EditorState, Rope},
};
use jettyterm_editor_ui::{
    self as ui, EDITOR_MAX_BYTES, Ending, Format,
    local_file::{self, LocalRevision},
};

gpui::actions!(editor_engine, [Open, Save, Find, Replace, Close, Quit]);

struct Document {
    path: PathBuf,
    revision: LocalRevision,
    format: Format,
    saved: Rope,
}

struct OpenedDocument {
    document: Document,
    text: String,
    language: &'static str,
}

impl OpenedDocument {
    fn read(path: PathBuf) -> Result<Self, String> {
        let (bytes, revision) = local_file::read(&path).map_err(|error| error.to_string())?;
        let (text, format) = Format::decode(&bytes).map_err(str::to_owned)?;
        let dir = path.parent().unwrap_or_else(|| Path::new(""));
        let name = path.file_name().unwrap_or_default();
        let language = ui::language(&dir.to_string_lossy(), &name.to_string_lossy());
        Ok(Self {
            document: Document {
                path,
                revision,
                format,
                saved: Rope::from_str(&text),
            },
            text,
            language,
        })
    }
}

enum Next {
    Open(PathBuf),
    Close,
    Quit,
}

pub struct EditorWindow {
    state: Entity<EditorState>,
    document: Option<Document>,
    busy: bool,
    status: String,
    observation: gpui::Subscription,
}

impl EditorWindow {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = cx.new(|cx| ui::new_state("text", window, cx));
        let observation = Self::observe(&state, window, cx);
        window.focus(&state.focus_handle(cx), cx);
        let this = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            this.update(cx, |view, cx| {
                if !view.busy && !view.dirty(cx) {
                    true
                } else {
                    view.request(Next::Close, window, cx);
                    false
                }
            })
            .unwrap_or(true)
        });
        Self {
            state,
            document: None,
            busy: false,
            status: String::new(),
            observation,
        }
    }

    fn observe(
        state: &Entity<EditorState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Subscription {
        cx.observe_in(state, window, |view, _, window, cx| {
            view.update_title(window, cx);
            cx.notify();
        })
    }

    fn update_title(&self, window: &mut Window, cx: &App) {
        if let Some(doc) = &self.document {
            let mark = if self.dirty(cx) { " •" } else { "" };
            let name = doc.path.file_name().unwrap_or_default().to_string_lossy();
            window.set_window_title(&format!("{name}{mark} — {}", super::APP_NAME));
        }
    }

    pub fn receive(
        &mut self,
        request: Result<PathBuf, &'static str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match request {
            Ok(path) => self.request(Next::Open(path), window, cx),
            Err(error) => {
                self.status = error.to_owned();
                cx.notify();
            }
        }
    }

    pub fn quit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.request(Next::Quit, window, cx);
    }

    fn dirty(&self, cx: &App) -> bool {
        self.document
            .as_ref()
            .is_some_and(|doc| self.state.read(cx).text() != &doc.saved)
    }

    fn editable(&self) -> bool {
        self.document
            .as_ref()
            .is_some_and(|doc| doc.format.ending != Ending::Mixed)
    }

    pub fn choose(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.busy = true;
        cx.notify();
        let picker = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            let selection = picker.await;
            let _ = this.update_in(cx, |view, window, cx| {
                view.busy = false;
                match selection {
                    Ok(Ok(Some(paths))) => {
                        if let Some(path) = paths.into_iter().next() {
                            view.request(Next::Open(path), window, cx);
                        }
                    }
                    Ok(Err(error)) => view.status = error.to_string(),
                    _ => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn request(&mut self, next: Next, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            self.status = "Finish the current file operation or dialog and try again.".into();
            cx.notify();
            return;
        }
        if !self.dirty(cx) {
            self.proceed(next, window, cx);
            return;
        }

        self.busy = true;
        cx.notify();
        let answer = window.prompt(
            PromptLevel::Warning,
            "Save changes before continuing?",
            Some("Unsaved edits will be lost if you discard them."),
            &[
                gpui::PromptButton::ok("Save"),
                gpui::PromptButton::cancel("Cancel"),
                gpui::PromptButton::new("Discard"),
            ],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let answer = answer.await.ok();
            let _ = this.update_in(cx, |view, window, cx| {
                view.busy = false;
                match answer {
                    Some(0) => view.save(Some(next), window, cx),
                    Some(2) => view.proceed(next, window, cx),
                    _ => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn proceed(&mut self, next: Next, window: &mut Window, cx: &mut Context<Self>) {
        match next {
            Next::Open(path) => self.read(path, window, cx),
            Next::Close => window.remove_window(),
            Next::Quit => super::approved_quit(cx),
        }
    }

    fn read(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.busy = true;
        self.status = "Opening…".into();
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = blocking::unblock(move || OpenedDocument::read(path)).await;
            let _ = this.update_in(cx, |view, window, cx| {
                view.busy = false;
                match result {
                    Ok(opened) => view.install(opened, window, cx),
                    Err(error) => view.status = format!("Could not open file. {error}"),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn install(&mut self, opened: OpenedDocument, window: &mut Window, cx: &mut Context<Self>) {
        let OpenedDocument {
            document,
            text,
            language,
        } = opened;
        self.state = cx.new(|cx| ui::new_state(language, window, cx));
        self.state
            .update(cx, |state, cx| state.set_value(text, window, cx));
        self.observation = Self::observe(&self.state, window, cx);
        self.status = if document.format.ending == Ending::Mixed {
            "Read-only because the file uses mixed line endings.".into()
        } else {
            String::new()
        };
        self.document = Some(document);
        window.focus(&self.state.focus_handle(cx), cx);
        self.update_title(window, cx);
    }

    fn save(&mut self, next: Option<Next>, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || !self.editable() || !self.dirty(cx) {
            return;
        }
        let Some(doc) = &self.document else { return };
        let saved = self.state.read(cx).text().clone();
        let path = doc.path.clone();
        let revision = doc.revision.clone();
        let format = doc.format;
        self.busy = true;
        self.status = "Saving…".into();
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = blocking::unblock(move || {
                let bytes = format.encode(&saved.to_string());
                if bytes.len() > EDITOR_MAX_BYTES {
                    return Err(local_file::LocalError::TooLarge);
                }
                local_file::save(&path, &bytes, &revision).map(|revision| (saved, revision))
            })
            .await;
            let _ = this.update_in(cx, |view, window, cx| {
                view.busy = false;
                match result {
                    Ok((saved, revision)) => {
                        let doc = view
                            .document
                            .as_mut()
                            .expect("document remains open while saving");
                        doc.saved = saved;
                        doc.revision = revision;
                        view.status = "Saved".into();
                        view.update_title(window, cx);
                        if let Some(next) = next {
                            // Recheck the buffer in case an input event arrived before the busy
                            // state was rendered. The snapshot on disk might predate that edit.
                            view.request(next, window, cx);
                        }
                    }
                    Err(error) => view.status = format!("Could not save file. {error}"),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn search(&mut self, replace: bool, cx: &mut Context<Self>) {
        if !self.busy && self.document.is_some() && (!replace || self.editable()) {
            self.state
                .update(cx, |state, cx| state.open_search(replace, cx));
        }
    }
}

impl Render for EditorWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let disabled = self.busy || self.document.is_none();
        let read_only = self.busy || !self.editable();
        let save_disabled = read_only || !self.dirty(cx);
        let foreground = cx.theme().foreground;
        let background = cx.theme().background;
        let border = cx.theme().border;
        let muted = cx.theme().muted_foreground;
        let path = self
            .document
            .as_ref()
            .map(|doc| doc.path.display().to_string());
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(background)
            .text_color(foreground)
            .on_action(cx.listener(|view, _: &Open, window, cx| view.choose(window, cx)))
            .on_action(cx.listener(|view, _: &Save, window, cx| view.save(None, window, cx)))
            .on_action(cx.listener(|view, _: &Find, _, cx| view.search(false, cx)))
            .on_action(cx.listener(|view, _: &Replace, _, cx| view.search(true, cx)))
            .on_action(
                cx.listener(|view, _: &Close, window, cx| view.request(Next::Close, window, cx)),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .items_center()
                    .px_3()
                    .py_2()
                    .border_b_1()
                    .border_color(border)
                    .child(
                        Button::new("open")
                            .small()
                            .outline()
                            .label("Open…")
                            .disabled(self.busy)
                            .on_click(cx.listener(|view, _, window, cx| view.choose(window, cx))),
                    )
                    .child(
                        Button::new("save")
                            .small()
                            .outline()
                            .label("Save")
                            .disabled(save_disabled)
                            .on_click(
                                cx.listener(|view, _, window, cx| view.save(None, window, cx)),
                            ),
                    )
                    .child(
                        Button::new("find")
                            .small()
                            .outline()
                            .label("Find")
                            .disabled(disabled)
                            .on_click(cx.listener(|view, _, _, cx| view.search(false, cx))),
                    )
                    .child(
                        Button::new("replace")
                            .small()
                            .outline()
                            .label("Replace")
                            .disabled(read_only)
                            .on_click(cx.listener(|view, _, _, cx| view.search(true, cx))),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_hidden()
                    .relative()
                    .child(ui::editor(&self.state, 14., read_only))
                    .when(self.document.is_none(), |view| {
                        // Keep the field mounted so menu and keyboard actions have a focus path.
                        view.child(
                            div()
                                .absolute()
                                .top(px(24.))
                                .left(px(32.))
                                .text_color(muted)
                                .child("Open a local text file to start editing."),
                        )
                    }),
            )
            .child(
                div()
                    .border_t_1()
                    .border_color(border)
                    .px_3()
                    .py_1()
                    .text_sm()
                    .text_color(muted)
                    .when(!self.status.is_empty(), |view| {
                        view.child(self.status.clone())
                    })
                    .when_some(path, |view, path| view.child(div().truncate().child(path))),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};
    use std::{
        fs,
        time::{Duration, Instant},
    };

    struct Harness {
        editor: Entity<EditorWindow>,
        root: Entity<gpui_component::Root>,
    }

    impl Render for Harness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.root.clone()
        }
    }

    fn setup(cx: &mut TestAppContext) -> (Entity<EditorWindow>, &mut VisualTestContext) {
        cx.executor().allow_parking();
        cx.update(|cx| ui::init(cx));
        let (harness, cx) = cx.add_window_view(|window, cx| {
            let editor = cx.new(|cx| EditorWindow::new(window, cx));
            let root = cx.new(|cx| gpui_component::Root::new(editor.clone(), window, cx));
            Harness { editor, root }
        });
        (harness.read_with(cx, |h, _| h.editor.clone()), cx)
    }

    fn wait_for_io(editor: &Entity<EditorWindow>, cx: &mut VisualTestContext) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            cx.run_until_parked();
            if !editor.read_with(cx, |view, _| view.busy) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "Timed out waiting for local file I/O"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn edit(editor: &Entity<EditorWindow>, text: &str, cx: &mut VisualTestContext) {
        editor.update_in(cx, |view, window, cx| {
            view.state
                .update(cx, |state, cx| state.set_value(text, window, cx));
        });
    }

    #[gpui::test]
    fn find_replace_and_save_preserve_bom_and_line_endings(cx: &mut TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("settings.yaml");
        fs::write(&path, b"\xef\xbb\xbfimage: alpine\r\n").unwrap();
        let (editor, cx) = setup(cx);
        editor.update_in(cx, |view, window, cx| {
            view.receive(Ok(path.clone()), window, cx)
        });
        wait_for_io(&editor, cx);
        editor.update_in(cx, |view, window, cx| {
            assert_eq!(view.state.read(cx).language_name().as_ref(), "yaml");
            assert!(!view.dirty(cx));
            view.search(false, cx);
            view.search(true, cx);
            view.state.update(cx, |state, cx| {
                state.set_search_query("alpine", false, cx);
                assert!(state.replace_current_search_match("debian", window, cx));
            });
            assert!(view.dirty(cx));
            view.save(None, window, cx);
        });
        wait_for_io(&editor, cx);
        assert_eq!(fs::read(&path).unwrap(), b"\xef\xbb\xbfimage: debian\r\n");
        assert!(!editor.read_with(cx, |view, cx| view.dirty(cx)));
    }

    #[gpui::test]
    fn close_cancel_and_conflicting_save_keep_the_draft_then_discard_closes(
        cx: &mut TestAppContext,
    ) {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("notes.txt");
        fs::write(&path, "original").unwrap();
        let (editor, cx) = setup(cx);
        editor.update_in(cx, |view, window, cx| {
            view.receive(Ok(path.clone()), window, cx)
        });
        wait_for_io(&editor, cx);
        edit(&editor, "draft", cx);
        assert!(!cx.simulate_close());
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer("Cancel");
        wait_for_io(&editor, cx);
        assert_eq!(fs::read_to_string(&path).unwrap(), "original");

        fs::write(&path, "external edit").unwrap();
        assert!(!cx.simulate_close());
        cx.simulate_prompt_answer("Save");
        wait_for_io(&editor, cx);
        editor.read_with(cx, |view, cx| {
            assert!(view.status.contains("changed on disk"), "{}", view.status);
            assert_eq!(view.state.read(cx).text().to_string(), "draft");
            assert!(view.dirty(cx));
        });
        assert_eq!(fs::read_to_string(&path).unwrap(), "external edit");

        assert!(!cx.simulate_close());
        cx.simulate_prompt_answer("Discard");
        cx.run_until_parked();
        assert_eq!(fs::read_to_string(&path).unwrap(), "external edit");
    }

    #[gpui::test]
    fn a_failed_replacement_open_preserves_the_previous_draft(cx: &mut TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("notes.txt");
        let bad = folder.path().join("binary.bin");
        fs::write(&path, "original").unwrap();
        fs::write(&bad, b"\0").unwrap();
        let (editor, cx) = setup(cx);
        editor.update_in(cx, |view, window, cx| {
            view.receive(Ok(path.clone()), window, cx)
        });
        wait_for_io(&editor, cx);
        edit(&editor, "draft", cx);
        editor.update_in(cx, |view, window, cx| view.receive(Ok(bad), window, cx));
        cx.simulate_prompt_answer("Discard");
        wait_for_io(&editor, cx);
        editor.read_with(cx, |view, cx| {
            assert!(view.status.contains("Binary file"));
            assert_eq!(view.document.as_ref().unwrap().path, path);
            assert_eq!(view.state.read(cx).text().to_string(), "draft");
        });
        assert_eq!(fs::read_to_string(path).unwrap(), "original");
    }

    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn quit_requires_approval_and_grants_native_termination_once(cx: &mut TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("notes.txt");
        fs::write(&path, "original").unwrap();
        let (editor, cx) = setup(cx);
        editor.update_in(cx, |view, window, cx| {
            view.receive(Ok(path.clone()), window, cx)
        });
        wait_for_io(&editor, cx);
        edit(&editor, "draft", cx);

        editor.update_in(cx, |view, window, cx| view.quit(window, cx));
        assert!(!crate::macos::take_approval());
        cx.simulate_prompt_answer("Cancel");
        wait_for_io(&editor, cx);
        assert!(!crate::macos::take_approval());

        editor.update_in(cx, |view, window, cx| view.quit(window, cx));
        cx.simulate_prompt_answer("Save");
        wait_for_io(&editor, cx);
        assert_eq!(fs::read_to_string(path).unwrap(), "draft");
        assert!(crate::macos::take_approval());
        assert!(!crate::macos::take_approval());
    }
}
