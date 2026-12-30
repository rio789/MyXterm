//! Settings > Hosts > Manage tags (discussion #86): environment names are ordinary editable labels. Each label has a
//! name, a colour and a "production-like" switch that gives its sessions every PROD
//! guard.
//!
//! Every change is validated, committed to the profile database and only then installed, so what is on
//! disk, what is drawn and what is enforced never disagree. A change that takes the PROD guards away from sessions
//! that use the label (switching production-like off, deleting a production-like label, importing over it) waits
//! for a second press within [`ARM`] that names how many sessions it affects.

use super::*;
use crate::i18n::text as tr;
use jettyterm_sessions::env_labels::{self, EnvColour, EnvLabel, EnvLabels};
use std::time::{Duration, Instant};

/// How long a guarded change stays armed after its first press.
const ARM: Duration = Duration::from_secs(5);

/// The editor's own state (the labels themselves are the installed ones).
#[derive(Default)]
pub(crate) struct EnvLabelsState {
    pub name: Option<Entity<TextInput>>,
    rename: Option<(String, Entity<TextInput>)>,
    pub colour: Option<EnvColour>,
    pub production_like: bool,
    pub production_help_open: bool,
    /// The last outcome: (text, is an error).
    pub notice: Option<(String, bool)>,
    /// A change waiting for its confirming second press: (what it is, when it was armed).
    pub armed: Option<(String, Instant)>,
}

/// Whether two tags name the same label (trimmed, case ignored).
fn same(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

/// The sessions a change of `name` would take PROD guards from: those tagged with it.
pub(crate) fn usage(entries: &[Entry], name: &str) -> usize {
    entries
        .iter()
        .filter(|e| e.tag_names().iter().any(|t| same(t, name)))
        .count()
}

/// The labels whose PROD guards `next` would take away from sessions that use them, compared with `now`.
pub(crate) fn guards_lost(now: &EnvLabels, next: &EnvLabels) -> Vec<String> {
    now.labels()
        .iter()
        .filter(|l| l.production_like && !next.is_production_like(&l.name))
        .map(|l| l.name.clone())
        .collect()
}

/// The confirmation line for a change that drops PROD guards from `n` sessions labelled `names`.
pub(crate) fn arm_text(names: &[String], n: usize) -> String {
    let what = names
        .iter()
        .map(|n| format!("\u{201c}{n}\u{201d}"))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "{n} session{} labelled {what} would lose the PROD guards. Press again within {} s to confirm.",
        if n == 1 { "" } else { "s" },
        ARM.as_secs()
    )
}

fn tag_error(cx: &App, e: env_labels::LabelError) -> String {
    use env_labels::LabelError::*;
    match e {
        Empty => tr(cx, "tags-empty", "Enter a tag name"),
        TooLong => tr(cx, "tags-long", "Tag name too long"),
        BadCharacter(c) => format!("{} {c}", tr(cx, "tags-char", "Invalid character")),
        Duplicate(n) => format!("{} {n}", tr(cx, "tags-duplicate", "Tag already exists")),
        TooMany => tr(cx, "tags-limit", "Too many tags"),
        File(reason) => reason,
    }
}
impl Workspace {
    /// Creates the name field the first time Settings opens.
    pub(super) fn env_labels_init(&mut self, cx: &mut Context<Self>) {
        if self.envl.name.is_some() {
            return;
        }
        let hint = tr(cx, "tags-hint", "New tag, e.g. QA");
        let input = cx.new(|cx| {
            TextInput::new(&hint, "", cx)
                .first_line_paste()
                .max_len(env_labels::MAX_NAME)
        });
        self._subs.push(
            cx.subscribe(&input, |_, _, _: &crate::text_input::InputEvent, cx| {
                cx.notify()
            }),
        );
        self.envl.name = Some(input);
    }

    fn env_entries(&self) -> Vec<Entry> {
        self.store
            .as_ref()
            .map(|s| s.entries().to_vec())
            .unwrap_or_default()
    }

    /// Writes `next` and installs it; on failure nothing changes. A change that drops PROD guards from sessions in
    /// use goes through only on its second press (`key` names the change).
    fn env_labels_commit(
        &mut self,
        key: String,
        next: EnvLabels,
        done: String,
        binding: Option<(&str, Option<&str>)>,
        cx: &mut Context<Self>,
    ) -> bool {
        let now = env_labels::installed();
        let mut lost = guards_lost(&now, &next);
        if let Some((old, Some(new))) = binding
            && next.is_production_like(new)
        {
            lost.retain(|name| !same(old, name));
        }
        let key = format!("{key:?} {binding:?} {}", next.to_toml());
        let entries = self.env_entries();
        let affected = entries
            .iter()
            .filter(|entry| {
                let tags = entry.tag_names();
                tags.iter()
                    .any(|tag| lost.iter().any(|name| same(name, tag)))
                    && !tags.iter().any(|tag| {
                        jettyterm_sessions::is_prod_alias(tag) || next.is_production_like(tag)
                    })
            })
            .count();
        if affected > 0 {
            let armed = self
                .envl
                .armed
                .as_ref()
                .is_some_and(|(k, at)| *k == key && at.elapsed() <= ARM);
            if !armed {
                self.envl.armed = Some((key, Instant::now()));
                self.envl.notice = Some((
                    tr(cx, "tags-warning", &arm_text(&lost, affected))
                        .replace("%count%", &affected.to_string())
                        .replace("%names%", &lost.join(", ")),
                    true,
                ));
                cx.notify();
                return false;
            }
        }
        self.envl.armed = None;
        let save = |labels: &EnvLabels| {
            jettyterm_sessions::data_writable()?;
            let path = env_labels::path().ok_or_else(|| tr(cx, "tags-path", "No data folder"))?;
            labels.save(&path, &now).map_err(|e| e.to_string())
        };
        let changed = binding.is_none() || *now != next;
        let result = if changed { save(&next) } else { Ok(()) };
        match result {
            Ok(()) => {
                if let Some((old, new)) = binding {
                    if let Err(err) = self.replace_session_tag(old, new, cx) {
                        let mut message = err;
                        if changed
                            && let Err(e) = env_labels::path()
                                .ok_or_else(|| tr(cx, "tags-path", "No data folder"))
                                .and_then(|path| now.save(&path, &next).map_err(|e| e.to_string()))
                        {
                            message.push_str(&format!(
                                " · {} {e}",
                                tr(cx, "tags-rollback", "Could not restore tag definitions")
                            ));
                            env_labels::install(next);
                            self.sync_safety(cx);
                            cx.refresh_windows();
                        }
                        self.envl.notice = Some((message, true));
                        cx.notify();
                        return false;
                    }
                    self.envl.rename = None;
                }
                if changed {
                    env_labels::install(next);
                }
                self.envl.notice = Some((done, false));
                // Plates, bands and guards everywhere follow at once; open panes re-read their PROD state (BUG-072).
                self.sync_safety(cx);
                cx.refresh_windows();
                true
            }
            Err(e) => {
                self.envl.notice = Some((
                    format!("{} {e}", tr(cx, "tags-error", "Could not save tags")),
                    true,
                ));
                cx.notify();
                false
            }
        }
    }

    fn env_label_add(&mut self, cx: &mut Context<Self>) {
        let Some(input) = self.envl.name.clone() else {
            return;
        };
        let name = input.read(cx).text();
        let colour = self.envl.colour.unwrap_or(EnvColour::Blue);
        let mut next = (*env_labels::installed()).clone();
        let label = EnvLabel {
            name,
            colour,
            production_like: self.envl.production_like,
        };
        if let Err(e) = next.add(label) {
            self.envl.notice = Some((tag_error(cx, e), true));
            cx.notify();
            return;
        }
        let added = next
            .labels()
            .last()
            .map(|l| l.name.clone())
            .unwrap_or_default();
        let done = tr(cx, "tags-saved", "Saved %name%").replace("%name%", &added);
        if self.env_labels_commit(format!("add {added}"), next, done, None, cx) {
            input.update(cx, |i, cx| i.set_text("", cx));
            self.envl.production_like = false;
        }
    }

    fn env_label_change(
        &mut self,
        name: String,
        change: impl FnOnce(&mut EnvLabel),
        cx: &mut Context<Self>,
    ) {
        let mut next = (*env_labels::installed()).clone();
        let mut l = next.get(&name).cloned().unwrap_or_else(|| EnvLabel {
            name: name.clone(),
            colour: EnvColour::Blue,
            production_like: false,
        });
        change(&mut l);
        let result = if next.get(&name).is_some() {
            next.update(&name, l)
        } else {
            next.add(l)
        };
        if let Err(e) = result {
            self.envl.notice = Some((tag_error(cx, e), true));
            cx.notify();
            return;
        }
        self.env_labels_commit(
            format!("change {name}"),
            next,
            tr(cx, "tags-saved", "Saved %name%").replace("%name%", &name),
            None,
            cx,
        );
    }

    fn env_label_move(&mut self, name: &str, offset: isize, cx: &mut Context<Self>) {
        let mut names = self.all_tag_names();
        let Some(from) = names.iter().position(|tag| same(tag, name)) else {
            return;
        };
        let Some(to) = from
            .checked_add_signed(offset)
            .filter(|&to| to < names.len())
        else {
            return;
        };
        names.swap(from, to);
        let mut next = (*env_labels::installed()).clone();
        next.set_display_order(&names);
        self.env_labels_commit(
            format!("move {name}"),
            next,
            tr(cx, "tags-order-saved", "Tag order saved"),
            None,
            cx,
        );
    }

    fn env_label_rename(&mut self, cx: &mut Context<Self>) {
        let Some((old, input)) = self.envl.rename.clone() else {
            return;
        };
        let mut next = (*env_labels::installed()).clone();
        let result = env_labels::check_name(&input.read(cx).text()).and_then(|new| {
            if !same(&old, &new)
                && (next.get(&new).is_some()
                    || self.session_tag_names().iter().any(|n| same(n, &new)))
            {
                return Err(env_labels::LabelError::Duplicate(new));
            }
            if let Some(mut label) = next.get(&old).cloned() {
                label.name = new.clone();
                next.update(&old, label)?;
            }
            Ok(new)
        });
        match result {
            Ok(new) => {
                next.replace_display_name(&old, Some(&new));
                self.env_labels_commit(
                    "rename".into(),
                    next,
                    tr(cx, "tags-saved", "Saved %name%").replace("%name%", &new),
                    Some((&old, Some(&new))),
                    cx,
                );
            }
            Err(e) => {
                self.envl.notice = Some((tag_error(cx, e), true));
                cx.notify();
            }
        }
    }

    fn env_label_delete(&mut self, name: String, cx: &mut Context<Self>) {
        let mut next = (*env_labels::installed()).clone();
        next.remove(&name);
        next.replace_display_name(&name, None);
        self.env_labels_commit(
            "delete".into(),
            next,
            tr(cx, "tags-deleted", "Deleted %name%").replace("%name%", &name),
            Some((&name, None)),
            cx,
        );
    }

    fn env_labels_export(&mut self, cx: &mut Context<Self>) {
        let mut labels = (*env_labels::installed()).clone();
        for name in self.session_tag_names() {
            let production_like = jettyterm_sessions::is_prod_env(&name);
            if let Err(err) = labels.add(EnvLabel {
                name,
                colour: EnvColour::Blue,
                production_like,
            }) {
                self.envl.notice = Some((tag_error(cx, err), true));
                cx.notify();
                return;
            }
        }
        let body = labels.to_toml();
        let dir = crate::platform::home_dir().unwrap_or_else(std::env::temp_dir);
        let rx = cx.prompt_for_new_path(&dir, Some("jettyterm-environment-labels.toml"));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = rx.await else { return };
            let result = jettyterm_paths::store::write_atomic(&path, body.as_bytes(), false);
            let _ = this.update(cx, |ws, cx| {
                let msg = match result {
                    Ok(()) => (
                        format!(
                            "{} {}",
                            tr(cx, "tags-exported", "Exported to"),
                            path.display()
                        ),
                        false,
                    ),
                    Err(e) => (
                        format!(
                            "{} {}: {e}",
                            tr(cx, "tags-export-error", "Could not export"),
                            path.display()
                        ),
                        true,
                    ),
                };
                ws.envl.notice = Some(msg);
                cx.notify();
            });
        })
        .detach();
    }

    fn env_labels_import(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Import labels".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let read = EnvLabels::import_toml(&path);
            let _ = this.update(cx, |ws, cx| ws.env_labels_merge(path, read, cx));
        })
        .detach();
    }

    /// An imported file: merged by name (same name replaced, new ones added), all or nothing.
    fn env_labels_merge(
        &mut self,
        path: std::path::PathBuf,
        read: Result<EnvLabels, env_labels::LabelError>,
        cx: &mut Context<Self>,
    ) {
        let imported = match read {
            Ok(l) if l.is_empty() => {
                self.envl.notice = Some((
                    format!(
                        "{} {}",
                        tr(cx, "tags-no-data", "No tags in"),
                        path.display()
                    ),
                    true,
                ));
                cx.notify();
                return;
            }
            Ok(l) => l,
            Err(e) => {
                self.envl.notice = Some((
                    format!(
                        "{} {}: {}",
                        tr(cx, "tags-import-error", "Could not import"),
                        path.display(),
                        tag_error(cx, e)
                    ),
                    true,
                ));
                cx.notify();
                return;
            }
        };
        let mut next = (*env_labels::installed()).clone();
        match next.merge(&imported) {
            Ok((added, replaced)) => {
                let done = tr(cx, "tags-imported", "Added %added%, updated %updated%")
                    .replace("%added%", &added.to_string())
                    .replace("%updated%", &replaced.to_string());
                self.env_labels_commit(format!("import {}", path.display()), next, done, None, cx);
            }
            Err(e) => {
                self.envl.notice = Some((
                    format!(
                        "{} {}: {}",
                        tr(cx, "tags-import-error", "Could not import"),
                        path.display(),
                        tag_error(cx, e)
                    ),
                    true,
                ));
                cx.notify();
            }
        }
    }

    /// A small on/off switch for one label (the settings rows' switch takes no captures).
    fn env_switch(
        id: impl Into<gpui::ElementId>,
        on: bool,
        enabled: bool,
        cx: &mut Context<Self>,
        toggle: impl Fn(&mut Workspace, &mut Context<Workspace>) + 'static,
    ) -> gpui::Stateful<gpui::Div> {
        let mut switch = focusable(div().id(id))
            .w(px(36.0))
            .h(px(20.0))
            .flex_none()
            .rounded_full()
            .p(px(2.0))
            .flex()
            .when(on, |d| d.justify_end().bg(c(color::ACCENT_FILL)))
            .when(!on, |d| {
                d.bg(c(color::HOVER))
                    .border_1()
                    .border_color(c(color::CONTROL_BORDER))
            })
            .child(
                div()
                    .size(px(if on { 16.0 } else { 14.0 }))
                    .rounded_full()
                    .bg(c(if on {
                        color::ON_ACCENT
                    } else {
                        color::TEXT_SECONDARY
                    })),
            );
        if enabled {
            switch = switch
                .cursor_pointer()
                .on_click(cx.listener(move |ws, _, _, cx| toggle(ws, cx)));
        }
        switch
    }

    fn env_move_button(
        name: &str,
        direction: &'static str,
        offset: isize,
        title: String,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let name = name.to_owned();
        let id = format!("envl-{direction}-{name}");
        div()
            .id(gpui::SharedString::from(id.clone()))
            .debug_selector(move || id)
            .size(px(24.0))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(size::R_SM))
            .child(icon(
                direction,
                14.0,
                if enabled {
                    color::TEXT_SECONDARY
                } else {
                    color::TEXT_TERTIARY
                },
            ))
            .when(!enabled, |d| d.opacity(0.45))
            .when(enabled, |d| {
                focusable(d)
                    .cursor_pointer()
                    .hover(|d| d.bg(c(color::HOVER)))
                    .tooltip(crate::files_panel::tip(title, &[]))
                    .on_click(cx.listener(move |ws, _, _, cx| ws.env_label_move(&name, offset, cx)))
            })
    }

    /// The colour swatches; `pick` gets the chosen colour.
    fn env_swatches(
        id: &str,
        current: Option<EnvColour>,
        enabled: bool,
        cx: &mut Context<Self>,
        pick: impl Fn(&mut Workspace, EnvColour, &mut Context<Workspace>) + Clone + 'static,
    ) -> gpui::Div {
        let mut row = div().flex().items_center().gap(px(6.0));
        for colour in EnvColour::ALL {
            let on = Some(colour) == current;
            let pick = pick.clone();
            let mut swatch =
                focusable(div().id(gpui::SharedString::from(format!("{id}-{}", colour.name()))))
                    .size(px(20.0))
                    .flex_none()
                    .rounded_full()
                    .bg(c(label_role(colour)))
                    // The chosen one has a ring in the text colour (not colour alone: UI_SPEC §17).
                    .when(on, |d| d.border_2().border_color(c(color::TEXT)));
            if enabled {
                swatch = swatch
                    .cursor_pointer()
                    .on_click(cx.listener(move |ws, _, _, cx| pick(ws, colour, cx)));
            }
            row = row.child(swatch.tooltip(crate::files_panel::tip(
                tr(
                    cx,
                    &format!("tags-{}", colour.name().to_lowercase()),
                    colour.name(),
                ),
                &[],
            )));
        }
        row
    }

    /// The card under the Hosts settings.
    pub(super) fn env_labels_card(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let labels = env_labels::installed();
        let entries = self.env_entries();
        let mut card = div()
            .rounded(px(size::R_LG))
            .bg(c(color::SURFACE))
            .border_1()
            .border_color(c(color::BORDER))
            .shadow(theme::elevation(1))
            .flex()
            .flex_col();
        let row = || {
            div()
                .px_4()
                .py_3()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_3()
                .border_b_1()
                .border_color(c(color::SEPARATOR))
        };
        // The add row.
        let colour = self.envl.colour.unwrap_or(EnvColour::Blue);
        let prod = self.envl.production_like;
        let prod_help_open = self.envl.production_help_open;
        card = card.child(
            row()
                .children(
                    self.envl
                        .name
                        .clone()
                        .map(|i| div().w(px(220.0)).flex_none().child(i)),
                )
                .child(Self::env_swatches(
                    "envl-new",
                    Some(colour),
                    true,
                    cx,
                    |ws, colour, cx| {
                        ws.envl.colour = Some(colour);
                        cx.notify();
                    },
                ))
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(Self::env_switch("envl-new-prod", prod, true, cx, |ws, cx| {
                            ws.envl.production_like = !ws.envl.production_like;
                            cx.notify();
                        }))
                        .child(div().text_color(c(color::TEXT_SECONDARY)).child(tr(
                            cx,
                            "tags-prod",
                            "Production",
                        )))
                        .child({
                            let mut trigger = div()
                                .relative()
                                .flex()
                                .items_center()
                                .child(
                                    focusable(div().id("envl-prod-help"))
                                        .size(px(22.0))
                                        .flex()
                                        .flex_none()
                                        .items_center()
                                        .justify_center()
                                        .rounded(px(size::R_SM))
                                        .cursor_pointer()
                                        .hover(|d| d.bg(c(color::HOVER)))
                                        .tooltip(crate::files_panel::tip(
                                            tr(cx, "tags-prod-help-title", "Production safeguards"),
                                            &[],
                                        ))
                                        .on_click(cx.listener(|ws, _, _, cx| {
                                            ws.envl.production_help_open =
                                                !ws.envl.production_help_open;
                                            cx.notify();
                                            cx.stop_propagation();
                                        }))
                                        .child(icon("info", 14.0, color::TEXT_SECONDARY)),
                                );
                            if prod_help_open {
                                trigger = trigger.child(gpui::deferred(
                                    div()
                                        .id("envl-prod-help-popover")
                                        .absolute()
                                        .top(px(26.0))
                                        .left(px(0.0))
                                        .w(px(360.0))
                                        .p_3()
                                        .flex()
                                        .flex_col()
                                        .gap_2()
                                        .rounded(px(size::R_MD))
                                        .border_1()
                                        .border_color(c(color::BORDER))
                                        .bg(c(color::RAISED))
                                        .shadow(theme::elevation(2))
                                        .text_size(px(size::UI_SECONDARY))
                                        .text_color(c(color::TEXT_SECONDARY))
                                        .on_click(|_, _, cx| cx.stop_propagation())
                                        .child(
                                            div()
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(c(color::TEXT))
                                                .child(tr(
                                                    cx,
                                                    "tags-prod-help-title",
                                                    "Production safeguards",
                                                )),
                                        )
                                        .child(tr(
                                            cx,
                                            "tags-prod-help-paste",
                                            "Multi-line or hidden-character pastes need confirmation. Mouse paste is disabled.",
                                        ))
                                        .child(tr(
                                            cx,
                                            "tags-prod-help-reconnect",
                                            "Reconnect needs a second confirmation. Reconnect All skips production sessions.",
                                        ))
                                        .child(tr(
                                            cx,
                                            "tags-prod-help-files",
                                            "File changes involving production sessions need confirmation.",
                                        ))
                                        .child(tr(
                                            cx,
                                            "tags-prod-help-limits",
                                            "Typed terminal commands are not blocked. Closing a live session warns that remote tasks may stop.",
                                        )),
                                ).priority(10));
                            }
                            trigger
                        })
                )
                .child(
                    Self::button_kind(
                        "envl-add",
                        "plus",
                        tr(cx, "tags-add", "Add"),
                        ButtonKind::Primary,
                    )
                    .on_click(cx.listener(|ws, _, _, cx| ws.env_label_add(cx))),
                ),
        );
        if env_labels::failed_closed() {
            card = card.child(row().child(div().text_color(c(color::PROD_TEXT)).child(tr(
                cx,
                "tags-failed",
                "Cannot load environment labels. All tags receive PROD guards until repaired.",
            ))));
        }
        let names = self.all_tag_names();
        for (i, name) in names.iter().enumerate() {
            let n = usage(&entries, name);
            let label = labels.get(name);
            let defined = label.is_some();
            let edit = name.clone();
            let (n1, n2, n3) = (name.clone(), name.clone(), name.clone());
            let prod = label.is_some_and(|l| l.production_like);
            let fixed_prod = jettyterm_sessions::is_prod_alias(name);
            let colour_editable = !fixed_prod && !prod;
            card = card.child(
                row()
                    .child(
                        div()
                            .w(px(150.0))
                            .flex_none()
                            .overflow_hidden()
                            .child(name.clone()),
                    )
                    .child(Self::env_swatches(
                        &format!("envl-{i}"),
                        label.map(|l| l.colour),
                        colour_editable || !defined,
                        cx,
                        move |ws, colour, cx| {
                            ws.env_label_change(n1.clone(), |l| l.colour = colour, cx)
                        },
                    ))
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(Self::env_switch(
                                ("envl-prod", i),
                                prod,
                                !fixed_prod,
                                cx,
                                move |ws, cx| {
                                    ws.env_label_change(
                                        n2.clone(),
                                        |l| {
                                            l.production_like = !l.production_like;
                                            if !l.production_like && l.colour == EnvColour::Red {
                                                l.colour = EnvColour::Slate;
                                            }
                                        },
                                        cx,
                                    )
                                },
                            ))
                            .child(div().text_color(c(color::TEXT_SECONDARY)).child(tr(
                                cx,
                                "tags-prod",
                                "Production",
                            ))),
                    )
                    .child(div().text_color(c(color::TEXT_SECONDARY)).child(
                        if n == 0 && !defined {
                            tr(cx, "tags-group", "Legacy group")
                        } else {
                            tr(cx, "tags-usage", "Sessions %count%")
                                .replace("%count%", &n.to_string())
                        },
                    ))
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .child(Self::env_move_button(
                                name,
                                "arrow-up",
                                -1,
                                tr(cx, "tags-move-up", "Move up"),
                                i > 0,
                                cx,
                            ))
                            .child(Self::env_move_button(
                                name,
                                "arrow-down",
                                1,
                                tr(cx, "tags-move-down", "Move down"),
                                i + 1 < names.len(),
                                cx,
                            )),
                    )
                    .child(
                        Self::button_kind(
                            ("envl-edit", i),
                            "",
                            tr(cx, "tags-rename", "Rename"),
                            ButtonKind::Ghost,
                        )
                        .on_click(cx.listener(move |ws, _, window, cx| {
                            let input = cx.new(|cx| {
                                TextInput::new("", &edit, cx)
                                    .first_line_paste()
                                    .max_len(env_labels::MAX_NAME)
                            });
                            window.focus(&input.focus_handle(cx), cx);
                            ws.envl.rename = Some((edit.clone(), input));
                            cx.notify();
                        })),
                    )
                    .child(
                        Self::button_kind(
                            ("envl-del", i),
                            "",
                            tr(cx, "tags-delete", "Delete"),
                            ButtonKind::Ghost,
                        )
                        .on_click(
                            cx.listener(move |ws, _, _, cx| ws.env_label_delete(n3.clone(), cx)),
                        ),
                    ),
            );
            if let Some((old, input)) = &self.envl.rename
                && old == name
            {
                card = card.child(
                    row()
                        .child(div().w(px(220.)).child(input.clone()))
                        .child(
                            Self::button_kind(
                                "envl-save",
                                "",
                                tr(cx, "tags-save", "Save"),
                                ButtonKind::Primary,
                            )
                            .on_click(cx.listener(|ws, _, _, cx| ws.env_label_rename(cx))),
                        )
                        .child(
                            Self::button_kind(
                                "envl-cancel",
                                "",
                                tr(cx, "tags-cancel", "Cancel"),
                                ButtonKind::Ghost,
                            )
                            .on_click(cx.listener(|ws, _, _, cx| {
                                ws.envl.rename = None;
                                cx.notify();
                            })),
                        ),
                );
            }
        }
        if names.is_empty() {
            card = card.child(
                row().child(div().text_color(c(color::TEXT_SECONDARY)).child(tr(
                    cx,
                    "tags-none",
                    "No tags yet",
                ))),
            );
        }
        let mut footer = div()
            .px_4()
            .py_3()
            .flex()
            .items_center()
            .gap_3()
            .child(
                Self::button_kind(
                    "envl-import",
                    "",
                    tr(cx, "tags-import", "Import…"),
                    ButtonKind::Secondary,
                )
                .on_click(cx.listener(|ws, _, _, cx| ws.env_labels_import(cx))),
            )
            .child(
                Self::button_kind(
                    "envl-export",
                    "",
                    tr(cx, "tags-export", "Export…"),
                    ButtonKind::Secondary,
                )
                .on_click(cx.listener(|ws, _, _, cx| ws.env_labels_export(cx))),
            );
        if let Some((text, err)) = &self.envl.notice {
            footer = footer.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_color(c(if *err {
                        color::PROD_TEXT
                    } else {
                        color::TEXT_SECONDARY
                    }))
                    .child(text.clone()),
            );
        }
        card.child(footer).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn label(name: &str, production_like: bool) -> EnvLabel {
        EnvLabel {
            name: name.into(),
            colour: EnvColour::Slate,
            production_like,
        }
    }

    #[test]
    fn a_change_that_drops_prod_guards_names_the_labels_and_the_sessions() {
        let now = EnvLabels::new(vec![
            label("QA", false),
            label("Acme DR", true),
            label("DR2", true),
        ])
        .unwrap();
        // Switching one off, deleting another: both lose guards; adding or keeping doesn't.
        let mut next = now.clone();
        next.update("acme dr", label("Acme DR", false)).unwrap();
        next.remove("DR2");
        next.add(label("New", true)).unwrap();
        assert_eq!(
            guards_lost(&now, &next),
            vec!["Acme DR".to_string(), "DR2".to_string()]
        );
        assert!(guards_lost(&next, &now).is_empty() || guards_lost(&next, &now) == vec!["New"]);
        assert!(guards_lost(&now, &now).is_empty());

        let mut a = jettyterm_sessions::entry("a", "h1", None, None);
        a.environment = Some(" acme dr ".into());
        let mut b = jettyterm_sessions::entry("b", "h2", None, None);
        b.environment = Some("ACME DR".into());
        a.folder.push("Acme DR".into());
        let mut c = jettyterm_sessions::entry("c", "h3", None, None);
        c.tags.push("QA".into());
        c.folder.push("Legacy".into());
        assert_eq!(usage(std::slice::from_ref(&c), "qa"), 1);
        assert_eq!(usage(std::slice::from_ref(&c), "legacy"), 0);
        assert_eq!(usage(&[a, b, c], "Acme DR"), 2);
        let t = arm_text(&["Acme DR".into()], 2);
        assert!(
            t.starts_with(
                "2 sessions labelled \u{201c}Acme DR\u{201d} would lose the PROD guards."
            ),
            "{t}"
        );
        assert!(arm_text(&["X".into()], 1).starts_with("1 session labelled"));
    }
}
