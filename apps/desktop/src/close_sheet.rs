//! The text of the close confirmation (TERM-105 close guard; UI_SPEC §5 "close confirms with host name";
//! APP_REVIEW_R1 #14). Pure, so every wording is tested without a window: the sheet that is the last check before
//! a disconnect names the hosts it disconnects, their environment and how many sessions end.

use crate::workspace::{env_label, env_style, most_severe_env};

/// At most this many host lines; the rest are counted ("and 3 more"). Quitting with 100 tabs stays one sheet.
pub(crate) const MAX_HOST_LINES: usize = 6;

/// A remote connection a close ends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Remote {
    /// What the title calls it: the saved session's name, else the host.
    pub name: String,
    /// `user@host[:port]` (or the port / host the connection uses for serial and Telnet).
    pub address: String,
    /// The jump chain (`a,b`), nearest first, when there is one.
    pub jump: Option<String>,
}

/// One live (not exited) pane that the close ends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LivePane {
    /// `None`: a local shell.
    pub remote: Option<Remote>,
    /// The environment of *this pane's* session (`prod`, `staging`, ...), never the tab's aggregate.
    pub env: Option<String>,
}

/// What is being closed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Scope {
    Pane,
    /// One tab, with its title.
    Tab(String),
    /// Several tabs.
    Tabs(usize),
    /// Quitting the app.
    Quit,
}

/// One line of the host list: environment, `user@host`, jump chain, and how many of the closing panes use it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HostLine {
    pub env: Option<String>,
    pub address: String,
    pub jump: Option<String>,
    pub panes: usize,
}

impl HostLine {
    /// `user@host via a,b (2 panes)` as plain text (the sheet draws the same facts with the hop-chain component).
    #[cfg(test)]
    pub fn text(&self) -> String {
        let mut s = self.address.clone();
        if let Some(j) = &self.jump {
            s.push_str(" via ");
            s.push_str(j);
        }
        if self.panes > 1 {
            s.push_str(&format!(" ({} panes)", self.panes));
        }
        s
    }
}

/// The sheet's words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Sheet {
    pub title: String,
    pub body: String,
    /// Every distinct remote target, in pane order (empty for a local-only close).
    pub hosts: Vec<HostLine>,
    /// Host lines not shown (beyond [`MAX_HOST_LINES`]).
    pub more: usize,
    /// After the list: local shells closing too, and what stops.
    pub tail: String,
    /// A PROD session is among the live panes (filled PROD plate, red border and confirm button, no keyboard default).
    pub prod: bool,
    pub scope: Scope,
    pub remote_count: usize,
    pub local_count: usize,
    pub run_count: usize,
    pub sharing: Sharing,
    pub disconnect: bool,
    pub already_ended: bool,
    pub title_name: String,
    pub other_hosts: usize,
    pub environment: String,
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

fn scope_name(scope: &Scope) -> String {
    match scope {
        Scope::Pane => "this pane".into(),
        Scope::Tab(name) => name.clone(),
        Scope::Tabs(n) => format!("{n} tabs"),
        Scope::Quit => crate::about::NAME.into(),
    }
}

pub(crate) fn is_prod(env: Option<&str>) -> bool {
    env_style(env).is_some_and(|(col, _)| col == crate::theme::color::PROD)
}

/// What else rides on the connections a Disconnect ends (tab menu): it stops with them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Sharing {
    /// Panes of the tab whose Files panel is open on their connection.
    pub files: usize,
    /// Commander tabs over those connections, by title.
    pub commanders: Vec<String>,
    /// Transfers in flight on those connections (cancelled; partial files removed).
    pub transfers: usize,
    /// File operations in flight (delete, move, permissions …): they stop part-way.
    pub operations: usize,
    /// Running tunnels (only quitting stops them: they never stop with a tab; BUG-064).
    pub tunnels: usize,
}

impl Sharing {
    pub fn is_empty(&self) -> bool {
        self.files == 0
            && self.commanders.is_empty()
            && self.transfers == 0
            && self.operations == 0
            && self.tunnels == 0
    }

    /// "the Files panel, Commander “x” and 2 transfers in progress": what stops, in one phrase.
    pub(crate) fn phrase(&self) -> String {
        let mut parts = Vec::new();
        if self.files > 0 {
            parts.push(if self.files == 1 {
                "the Files panel".to_string()
            } else {
                format!("{} Files panels", self.files)
            });
        }
        for c in &self.commanders {
            parts.push(format!("the Commander tab \u{201c}{c}\u{201d}"));
        }
        if self.transfers > 0 {
            parts.push(format!(
                "{} in progress (cancelled, partial files removed)",
                plural(self.transfers, "transfer", "transfers")
            ));
        }
        if self.operations > 0 {
            parts.push(format!(
                "{} in progress (stops part-way)",
                plural(self.operations, "file operation", "file operations")
            ));
        }
        if self.tunnels > 0 {
            parts.push(format!(
                "{} (connections through {} drop)",
                plural(self.tunnels, "running tunnel", "running tunnels"),
                if self.tunnels == 1 { "it" } else { "them" }
            ));
        }
        match parts.len() {
            0 => String::new(),
            1 => parts.remove(0),
            n => {
                let last = parts.remove(n - 1);
                format!("{} and {last}", parts.join(", "))
            }
        }
    }
}

/// Strings presented by the confirmation view in the currently selected language.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LocalizedSheet {
    pub title: String,
    pub body: String,
    pub tail: String,
    pub button: String,
    pub hint: String,
}

impl Sheet {
    pub(crate) fn localized(&self, mut text: impl FnMut(&str) -> String) -> LocalizedSheet {
        let interpolate = |mut template: String, values: &[(&str, String)]| {
            for (key, value) in values {
                template = template.replace(key, value);
            }
            template
        };
        let count = |one: &str, many: &str, n: usize, text: &mut dyn FnMut(&str) -> String| {
            interpolate(
                text(if n == 1 { one } else { many }),
                &[("$count", n.to_string())],
            )
        };
        let env = self.environment.clone();
        let quitting = matches!(self.scope, Scope::Quit);
        let work_only = self.remote_count == 0 && self.local_count == 0;
        let title = if self.disconnect {
            interpolate(
                text("close-disconnect-title"),
                &[("$env", env), ("$name", self.title_name.clone())],
            )
        } else if quitting {
            interpolate(text("close-quit-title"), &[("$env", env)])
        } else if let Scope::Tabs(n) = self.scope {
            interpolate(
                text("close-tabs-title"),
                &[("$count", n.to_string()), ("$env", env)],
            )
        } else if self.other_hosts > 0 {
            interpolate(
                text(if self.other_hosts == 1 {
                    "close-one-other-host-title"
                } else {
                    "close-many-hosts-title"
                }),
                &[
                    ("$count", self.other_hosts.to_string()),
                    ("$env", env),
                    ("$name", self.title_name.clone()),
                ],
            )
        } else if self.remote_count == 0 && matches!(self.scope, Scope::Pane) {
            text("close-pane-title")
        } else {
            interpolate(
                text("close-session-title"),
                &[("$env", env), ("$name", self.title_name.clone())],
            )
        };

        let mut body = if self.disconnect {
            if self.already_ended {
                text("close-ended-body")
            } else {
                count(
                    "close-disconnect-one",
                    "close-disconnect-many",
                    self.remote_count,
                    &mut text,
                )
            }
        } else if quitting && work_only && self.run_count == 0 && !self.sharing.is_empty() {
            interpolate(
                text("close-quit-work-body"),
                &[("$items", self.sharing.phrase_localized(&mut text))],
            )
        } else if self.remote_count > 0 {
            count(
                "close-remote-one",
                "close-remote-many",
                self.remote_count,
                &mut text,
            )
        } else if self.local_count > 0 {
            count(
                "close-local-one",
                "close-local-many",
                self.local_count,
                &mut text,
            )
        } else {
            String::new()
        };

        let mut tail_parts = Vec::new();
        if !self.disconnect && self.remote_count > 0 {
            if self.local_count > 0 {
                tail_parts.push(count(
                    "close-local-shell-one",
                    "close-local-shell-many",
                    self.local_count,
                    &mut text,
                ));
            } else {
                tail_parts.push(text("close-running-host"));
            }
        }
        if self.run_count > 0 {
            let cancelled = count("close-run-one", "close-run-many", self.run_count, &mut text);
            if tail_parts.is_empty() {
                if !body.is_empty() {
                    body.push(' ');
                }
                body.push_str(&cancelled);
            } else {
                tail_parts.push(cancelled);
            }
        }
        if quitting && work_only && self.run_count == 0 && body.is_empty() {
            body = text("close-quit-idle");
        }
        if !self.sharing.is_empty()
            && (self.disconnect || quitting && (!work_only || self.run_count > 0))
        {
            let sharing = self.sharing.phrase_localized(&mut text);
            tail_parts.push(interpolate(
                text("close-also-stops"),
                &[("$items", sharing)],
            ));
        }
        let tail = tail_parts.join(" ");

        let button = if self.disconnect {
            text("close-button-disconnect")
        } else if quitting {
            text("close-button-quit")
        } else if self.remote_count > 0 {
            text("close-button-close-disconnect")
        } else {
            text("close-button-close")
        };
        let hint = if self.prod {
            text("close-keyboard-prod")
        } else {
            text("close-keyboard")
        };
        LocalizedSheet {
            title,
            body,
            tail,
            button,
            hint,
        }
    }
}

impl Sharing {
    fn phrase_localized(&self, text: &mut dyn FnMut(&str) -> String) -> String {
        let mut parts = Vec::new();
        if self.files > 0 {
            parts.push(interpolate_count(
                text,
                "close-files-one",
                "close-files-many",
                self.files,
            ));
        }
        for title in &self.commanders {
            parts.push(interpolate_value(text("close-commander"), "$name", title));
        }
        if self.transfers > 0 {
            parts.push(interpolate_count(
                text,
                "close-transfer-one",
                "close-transfer-many",
                self.transfers,
            ));
        }
        if self.operations > 0 {
            parts.push(interpolate_count(
                text,
                "close-operation-one",
                "close-operation-many",
                self.operations,
            ));
        }
        if self.tunnels > 0 {
            parts.push(interpolate_count(
                text,
                "close-tunnel-one",
                "close-tunnel-many",
                self.tunnels,
            ));
        }
        join_localized(
            parts,
            &text("close-list-separator"),
            &text("close-list-end"),
        )
    }
}

fn interpolate_value(template: String, key: &str, value: &str) -> String {
    template.replace(key, value)
}

fn interpolate_count(
    text: &mut dyn FnMut(&str) -> String,
    one: &str,
    many: &str,
    n: usize,
) -> String {
    interpolate_value(
        text(if n == 1 { one } else { many }),
        "$count",
        &n.to_string(),
    )
}

fn join_localized(mut parts: Vec<String>, separator: &str, ending: &str) -> String {
    match parts.len() {
        0 => String::new(),
        1 => parts.remove(0),
        _ => {
            let last = parts.pop().unwrap_or_default();
            let first = parts.join(separator);
            ending.replace("$first", &first).replace("$last", &last)
        }
    }
}

/// Whether a Disconnect asks first: when something else shares the connection (it would stop without warning),
/// always for PROD (UI_SPEC §5: the host is named before it is cut off), and whenever it ends more than one session.
/// Otherwise (one non-PROD session, nothing riding on it) it disconnects at once. That is the owner's trade
/// (TAB_MENU_R2 M2): a program running in that one session ends without a question, as a typed `exit` would; the tab,
/// its output and Reconnect stay.
pub(crate) fn disconnect_asks(live: &[LivePane], sharing: &Sharing) -> bool {
    !sharing.is_empty() || live.len() > 1 || live.iter().any(|p| is_prod(p.env.as_deref()))
}

/// The Disconnect confirmation (tab menu): the hosts it disconnects, that the tab stays, and exactly what else stops.
pub(crate) fn disconnect_sheet(tab: &str, live: &[LivePane], sharing: &Sharing) -> Sheet {
    let mut s = sheet(&Scope::Tab(tab.to_string()), live);
    // Same names, plates and host lines as Close; the verb and the consequences differ.
    s.title = s.title.replacen("Close", "Disconnect", 1);
    let n = live.iter().filter(|p| p.remote.is_some()).count();
    s.body = if n == 0 {
        "The session has already ended.".to_string()
    } else {
        format!(
            "{} will end, with anything still running in {}. The tab stays open with its output and Reconnect:",
            plural(n, "remote session", "remote sessions"),
            if n == 1 { "it" } else { "them" }
        )
    };
    let stops = sharing.phrase();
    s.tail = if stops.is_empty() {
        String::new()
    } else {
        format!("Also stops: {stops}.")
    };
    s.sharing = sharing.clone();
    s.remote_count = n;
    s.local_count = 0;
    s.disconnect = true;
    s.already_ended = n == 0;
    s
}

/// [`sheet`] for a close that also cancels `runs` running "Run on hosts" jobs (TAB_MENU_R1 S2: a bulk close must
/// say so, even when the run is the only live thing in it).
pub(crate) fn sheet_with_runs(scope: &Scope, live: &[LivePane], runs: usize) -> Sheet {
    if runs == 0 {
        return sheet(scope, live);
    }
    let cancelled = format!(
        "{} on hosts in progress {} cancelled.",
        plural(runs, "run", "runs"),
        if runs == 1 { "is" } else { "are" }
    );
    if live.is_empty() {
        let what = match scope {
            Scope::Pane => "this pane".to_string(),
            Scope::Tab(t) => format!("\u{201c}{t}\u{201d}"),
            Scope::Tabs(n) => format!("{n} tabs"),
            Scope::Quit => crate::about::NAME.to_string(),
        };
        return Sheet {
            title: format!("Close {what}?"),
            body: cancelled,
            hosts: Vec::new(),
            more: 0,
            tail: String::new(),
            prod: false,
            scope: scope.clone(),
            remote_count: 0,
            local_count: live.len(),
            run_count: runs,
            sharing: Sharing::default(),
            disconnect: false,
            already_ended: false,
            title_name: scope_name(scope),
            other_hosts: 0,
            environment: String::new(),
        };
    }
    let mut s = sheet(scope, live);
    if s.tail.is_empty() {
        s.body = format!("{} {cancelled}", s.body);
    } else {
        s.tail = format!("{} {cancelled}", s.tail);
    }
    s.run_count = runs;
    s
}

/// The Quit confirmation: [`sheet_with_runs`] plus what else quitting stops, the running tunnels, transfers and file
/// operations (BUG-064: they stopped without a question when nothing else was live). `work` alone makes Quit ask.
pub(crate) fn quit_sheet(live: &[LivePane], runs: usize, work: &Sharing) -> Sheet {
    let stops = work.phrase();
    if live.is_empty() && runs == 0 {
        return Sheet {
            title: "Quit JettyTerm?".to_string(),
            body: format!("Quitting stops {stops}."),
            hosts: Vec::new(),
            more: 0,
            tail: String::new(),
            prod: false,
            scope: Scope::Quit,
            remote_count: 0,
            local_count: 0,
            run_count: 0,
            sharing: work.clone(),
            disconnect: false,
            already_ended: false,
            title_name: crate::about::NAME.into(),
            other_hosts: 0,
            environment: String::new(),
        };
    }
    let mut s = sheet_with_runs(&Scope::Quit, live, runs);
    if !stops.is_empty() {
        let also = format!("Also stops: {stops}.");
        s.tail = if s.tail.is_empty() {
            also
        } else {
            format!("{} {also}", s.tail)
        };
    }
    s.scope = Scope::Quit;
    s.sharing = work.clone();
    s
}

/// Builds the confirmation for closing `scope`, which holds the live panes `live` (at least one; a close with
/// nothing live doesn't ask). A local-only close keeps the original wording; a close that disconnects remote
/// sessions names them.
pub(crate) fn sheet(scope: &Scope, live: &[LivePane]) -> Sheet {
    let prod = live.iter().any(|p| is_prod(p.env.as_deref()));
    let remotes: Vec<(&Remote, Option<&str>)> = live
        .iter()
        .filter_map(|p| p.remote.as_ref().map(|r| (r, p.env.as_deref())))
        .collect();
    let locals = live.len() - remotes.len();

    if remotes.is_empty() {
        let what = match scope {
            Scope::Pane => "this pane".to_string(),
            Scope::Tab(t) => format!("\u{201c}{t}\u{201d}"),
            Scope::Tabs(n) => format!("{n} tabs"),
            Scope::Quit => crate::about::NAME.to_string(),
        };
        return Sheet {
            title: format!("Close {what}?"),
            body: format!(
                "{} will be disconnected. Anything still running there stops.",
                plural(live.len(), "live session", "live sessions")
            ),
            hosts: Vec::new(),
            more: 0,
            tail: String::new(),
            prod,
            scope: scope.clone(),
            remote_count: 0,
            local_count: live.len(),
            run_count: 0,
            sharing: Sharing::default(),
            disconnect: false,
            already_ended: false,
            title_name: scope_name(scope),
            other_hosts: 0,
            environment: String::new(),
        };
    }

    // Distinct targets in pane order; two panes on one host are one line ("2 panes").
    let mut hosts: Vec<HostLine> = Vec::new();
    let mut names: Vec<&str> = Vec::new();
    for (r, env) in &remotes {
        if !names.contains(&r.name.as_str()) {
            names.push(&r.name);
        }
        match hosts
            .iter_mut()
            .find(|h| h.address == r.address && h.jump == r.jump && h.env.as_deref() == *env)
        {
            Some(h) => h.panes += 1,
            None => hosts.push(HostLine {
                env: env.map(str::to_string),
                address: r.address.clone(),
                jump: r.jump.clone(),
                panes: 1,
            }),
        }
    }
    let env = most_severe_env(remotes.iter().map(|(_, e)| e.map(str::to_string)))
        .map(|e| format!(" ({})", env_label(&e)))
        .unwrap_or_default();
    let named = match names.len() {
        1 => format!("\u{201c}{}\u{201d}", names[0]),
        n => format!(
            "\u{201c}{}\u{201d} and {}",
            names[0],
            plural(n - 1, "other host", "other hosts")
        ),
    };
    let title = match scope {
        Scope::Pane | Scope::Tab(_) => format!("Close {named}{env}?"),
        Scope::Tabs(n) => format!("Close {n} tabs{env}?"),
        Scope::Quit => format!("Close JettyTerm{env}?"),
    };
    let body = format!(
        "{} will be disconnected:",
        plural(remotes.len(), "live remote session", "live remote sessions")
    );
    // Bounded, but a PROD host is never folded into "and N more" (TAB_MENU_R1 M2: close confirms with host name):
    // when the list is cut, every PROD line is kept, first, and the other lines fill what is left.
    let more = if hosts.len() > MAX_HOST_LINES {
        let (mut keep, rest): (Vec<HostLine>, Vec<HostLine>) =
            hosts.into_iter().partition(|h| is_prod(h.env.as_deref()));
        let room = MAX_HOST_LINES.saturating_sub(keep.len());
        let more = rest.len().saturating_sub(room);
        keep.extend(rest.into_iter().take(room));
        hosts = keep;
        more
    } else {
        0
    };
    let tail = if locals > 0 {
        format!(
            "{} also {}. Anything still running stops.",
            plural(locals, "local shell", "local shells"),
            if locals == 1 { "closes" } else { "close" }
        )
    } else {
        "Anything still running there stops.".to_string()
    };
    Sheet {
        title,
        body,
        hosts,
        more,
        tail,
        prod,
        scope: scope.clone(),
        remote_count: remotes.len(),
        local_count: locals,
        run_count: 0,
        sharing: Sharing::default(),
        disconnect: false,
        already_ended: false,
        title_name: names
            .first()
            .copied()
            .map(str::to_owned)
            .unwrap_or_else(|| scope_name(scope)),
        other_hosts: names.len().saturating_sub(1),
        environment: env,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ssh(name: &str, address: &str, jump: Option<&str>, env: Option<&str>) -> LivePane {
        LivePane {
            remote: Some(Remote {
                name: name.into(),
                address: address.into(),
                jump: jump.map(str::to_string),
            }),
            env: env.map(str::to_string),
        }
    }

    fn local() -> LivePane {
        LivePane {
            remote: None,
            env: None,
        }
    }

    #[gpui::test]
    fn close_confirmation_changes_language_without_losing_session_details(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::i18n::{Language, change_language_in_memory, install_initial_language};

        let quit = quit_sheet(
            &[ssh(
                "database",
                "root@192.0.2.7",
                Some("bastion"),
                Some("prod"),
            )],
            0,
            &Sharing {
                transfers: 1,
                ..Sharing::default()
            },
        );
        cx.update(|app| install_initial_language(Language::English, app));
        let english = cx.update(|app| quit.localized(|key| crate::i18n::text(app, key, key)));
        assert!(english.title.contains("Quit JettyTerm"));
        assert!(english.body.contains("1 live remote session"));
        assert!(english.tail.contains("1 transfer"));
        assert_eq!(english.button, "Quit");

        cx.update(|app| change_language_in_memory(Language::SimplifiedChinese, app));
        let chinese = cx.update(|app| quit.localized(|key| crate::i18n::text(app, key, key)));
        assert!(chinese.title.contains("退出 JettyTerm"));
        assert!(chinese.body.contains("活动远程会话"));
        assert!(chinese.tail.contains("传输任务"));
        assert_eq!(chinese.button, "退出");
        assert!(chinese.hint.contains("PROD"));

        let disconnect = disconnect_sheet(
            "db",
            &[ssh("db", "root@192.0.2.7", None, None)],
            &Sharing {
                files: 1,
                operations: 2,
                ..Sharing::default()
            },
        );
        let localized =
            cx.update(|app| disconnect.localized(|key| crate::i18n::text(app, key, key)));
        assert!(localized.title.starts_with("断开“db”"));
        assert!(localized.body.contains("标签页及其输出会保留"));
        assert!(localized.tail.contains("文件面板"));
        assert!(localized.tail.contains("文件操作"));
        assert!(localized.tail.contains("和"));
        assert_eq!(localized.button, "断开连接");

        let many_sheet = sheet(
            &Scope::Pane,
            &[
                ssh("web-a", "ops@web-a", None, None),
                ssh("web-b", "ops@web-b", None, None),
            ],
        );
        let many = cx.update(|app| many_sheet.localized(|key| crate::i18n::text(app, key, key)));
        assert!(many.title.contains("其他 1 台主机"), "{}", many.title);
        assert!(many.body.contains("2 个活动远程会话"));

        cx.update(|app| {
            let render = |key: &str| crate::i18n::text(app, key, key);
            let name = "带”引号 and 7 tabs ($env)";
            let named = sheet(&Scope::Pane, &[ssh(name, "user@box", None, Some("prod"))]);
            assert!(named.localized(render).title.contains(name));

            let work = Sharing {
                tunnels: 1,
                ..Sharing::default()
            };
            let work_only = quit_sheet(&[], 0, &work).localized(render);
            assert!(work_only.body.contains("1 个隧道"));
            assert!(work_only.tail.is_empty());

            let run = sheet_with_runs(&Scope::Tabs(2), &[], 1).localized(render);
            assert_eq!(run.body, "将取消 1 个主机批量任务。");
            assert_eq!(run.button, "关闭");
        });
    }

    #[test]
    fn one_prod_pane_names_host_environment_and_address() {
        let s = sheet(
            &Scope::Pane,
            &[ssh("fw-edge-01", "admin@192.0.2.1", None, Some("prod"))],
        );
        assert_eq!(s.title, "Close \u{201c}fw-edge-01\u{201d} (PROD)?");
        assert_eq!(s.body, "1 live remote session will be disconnected:");
        assert_eq!(s.hosts.len(), 1);
        assert_eq!(s.hosts[0].text(), "admin@192.0.2.1");
        assert_eq!(s.hosts[0].env.as_deref(), Some("prod"));
        assert!(s.prod);
        assert_eq!(s.more, 0);
    }

    #[test]
    fn hop_chain_is_listed() {
        let s = sheet(
            &Scope::Tab("core".into()),
            &[ssh(
                "core-sw",
                "netops@10.0.0.2",
                Some("bastion,dmz-jump"),
                Some("staging"),
            )],
        );
        assert_eq!(s.title, "Close \u{201c}core-sw\u{201d} (STG)?");
        assert_eq!(s.hosts[0].text(), "netops@10.0.0.2 via bastion,dmz-jump");
        assert!(!s.prod);
    }

    #[test]
    fn mixed_split_names_every_host_and_the_most_severe_environment() {
        let s = sheet(
            &Scope::Tab("fw-edge-01".into()),
            &[
                ssh("lab-1", "root@lab-1", None, Some("lab")),
                ssh("fw-edge-01", "admin@192.0.2.1", None, Some("prod")),
                local(),
            ],
        );
        assert_eq!(
            s.title,
            "Close \u{201c}lab-1\u{201d} and 1 other host (PROD)?"
        );
        assert_eq!(s.body, "2 live remote sessions will be disconnected:");
        let lines: Vec<String> = s.hosts.iter().map(HostLine::text).collect();
        assert_eq!(lines, ["root@lab-1", "admin@192.0.2.1"]);
        // Each line keeps its own pane's environment, never the tab's.
        assert_eq!(s.hosts[0].env.as_deref(), Some("lab"));
        assert_eq!(s.hosts[1].env.as_deref(), Some("prod"));
        assert_eq!(
            s.tail,
            "1 local shell also closes. Anything still running stops."
        );
        assert!(s.prod);
    }

    #[test]
    fn two_panes_on_one_host_are_one_line_with_a_count() {
        let s = sheet(
            &Scope::Tab("db".into()),
            &[
                ssh("db", "pg@db1", None, Some("prod")),
                ssh("db", "pg@db1", None, Some("prod")),
            ],
        );
        assert_eq!(s.title, "Close \u{201c}db\u{201d} (PROD)?");
        assert_eq!(s.body, "2 live remote sessions will be disconnected:");
        assert_eq!(s.hosts.len(), 1);
        assert_eq!(s.hosts[0].text(), "pg@db1 (2 panes)");
    }

    #[test]
    fn unclassified_hosts_have_no_environment_suffix() {
        let s = sheet(&Scope::Pane, &[ssh("box", "me@box", None, None)]);
        assert_eq!(s.title, "Close \u{201c}box\u{201d}?");
        assert!(!s.prod);
    }

    /// BUG-064: quitting with only tunnels or transfers running asks too, and names them; with sessions as well, the
    /// usual sheet gets an "Also stops" line.
    #[test]
    fn quit_names_running_tunnels_and_transfers() {
        let work = Sharing {
            tunnels: 2,
            transfers: 1,
            ..Sharing::default()
        };
        assert!(!work.is_empty());
        assert!(
            !Sharing {
                tunnels: 1,
                ..Sharing::default()
            }
            .is_empty()
        );
        let s = quit_sheet(&[], 0, &work);
        assert_eq!(s.title, "Quit JettyTerm?");
        assert_eq!(
            s.body,
            "Quitting stops 1 transfer in progress (cancelled, partial files removed) and 2 running tunnels \
             (connections through them drop)."
        );
        assert!(!s.prod);
        let live = [ssh("db", "pg@db", None, Some("prod"))];
        let s = quit_sheet(&live, 0, &work);
        assert!(s.prod);
        assert!(s.title.starts_with("Close JettyTerm"), "{}", s.title);
        assert!(
            s.tail.ends_with(
                "Also stops: 1 transfer in progress (cancelled, partial files removed) and 2 running tunnels \
                 (connections through them drop)."
            ),
            "{}",
            s.tail
        );
        // Nothing else running: exactly the old sheet.
        assert_eq!(
            quit_sheet(&live, 0, &Sharing::default()),
            sheet_with_runs(&Scope::Quit, &live, 0)
        );
    }

    #[test]
    fn many_tabs_and_quit_are_bounded() {
        let live: Vec<LivePane> = (0..10)
            .map(|i| ssh(&format!("h{i}"), &format!("u@h{i}"), None, None))
            .collect();
        let s = sheet(&Scope::Tabs(10), &live);
        assert_eq!(s.title, "Close 10 tabs?");
        assert_eq!(s.hosts.len(), MAX_HOST_LINES);
        assert_eq!(s.more, 10 - MAX_HOST_LINES);
        let mut live = live;
        live.push(ssh("p", "u@p", None, Some("production")));
        let s = sheet(&Scope::Quit, &live);
        assert_eq!(s.title, "Close JettyTerm (PROD)?");
        assert!(s.prod);
        assert_eq!(s.body, "11 live remote sessions will be disconnected:");
    }

    #[test]
    fn disconnect_asks_only_when_something_shares_the_connection_or_prod() {
        let plain = [ssh("web", "u@web", None, None)];
        let prod = [ssh("db", "pg@db", None, Some("prod"))];
        let none = Sharing::default();
        assert!(!disconnect_asks(&plain, &none), "nothing shared: at once");
        assert!(
            disconnect_asks(&prod, &none),
            "PROD always names the host first"
        );
        let files = Sharing {
            files: 1,
            ..Sharing::default()
        };
        assert!(disconnect_asks(&plain, &files));
        let busy = Sharing {
            transfers: 2,
            ..Sharing::default()
        };
        assert!(disconnect_asks(&plain, &busy));
        let ops = Sharing {
            operations: 1,
            ..Sharing::default()
        };
        assert!(disconnect_asks(&plain, &ops), "a delete in flight is named");
        // A split tab with two live sessions always asks (R2 M2).
        let two = [ssh("a", "u@a", None, None), ssh("b", "u@b", None, None)];
        assert!(disconnect_asks(&two, &none));
    }

    #[test]
    fn disconnect_sheet_names_hosts_and_exactly_what_stops() {
        let sharing = Sharing {
            files: 1,
            commanders: vec!["Commander \u{b7} pg@db".into()],
            transfers: 2,
            operations: 0,
            tunnels: 0,
        };
        let s = disconnect_sheet("db", &[ssh("db", "pg@db", None, Some("prod"))], &sharing);
        assert_eq!(s.title, "Disconnect \u{201c}db\u{201d} (PROD)?");
        assert_eq!(
            s.body,
            "1 remote session will end, with anything still running in it. The tab stays open with its output \
             and Reconnect:"
        );
        assert_eq!(s.hosts[0].text(), "pg@db");
        assert_eq!(
            s.tail,
            "Also stops: the Files panel, the Commander tab \u{201c}Commander \u{b7} pg@db\u{201d} and 2 transfers \
             in progress (cancelled, partial files removed)."
        );
        assert!(s.prod);
        let s = disconnect_sheet(
            "web",
            &[ssh("web", "u@web", None, None)],
            &Sharing {
                transfers: 1,
                ..Sharing::default()
            },
        );
        assert_eq!(s.title, "Disconnect \u{201c}web\u{201d}?");
        assert!(s.tail.starts_with("Also stops: 1 transfer in progress"));
        let s = disconnect_sheet(
            "web",
            &[ssh("web", "u@web", None, None)],
            &Sharing {
                operations: 2,
                ..Sharing::default()
            },
        );
        assert_eq!(
            s.tail,
            "Also stops: 2 file operations in progress (stops part-way)."
        );
        assert_eq!(
            disconnect_sheet("web", &[], &Sharing::default()).body,
            "The session has already ended."
        );
    }

    #[test]
    fn a_prod_host_is_never_folded_into_more() {
        // Seven plain hosts first, then two PROD ones at positions 8 and 9.
        let mut live: Vec<LivePane> = (0..7)
            .map(|i| ssh(&format!("h{i}"), &format!("u@h{i}"), None, None))
            .collect();
        live.push(ssh("db", "pg@db-prod", None, Some("prod")));
        live.push(ssh("fw", "admin@fw-prod", None, Some("prod")));
        let s = sheet(&Scope::Tabs(9), &live);
        let lines: Vec<String> = s.hosts.iter().map(HostLine::text).collect();
        assert_eq!(lines.len(), MAX_HOST_LINES);
        assert_eq!(&lines[..2], ["pg@db-prod", "admin@fw-prod"]);
        assert_eq!(s.more, 9 - MAX_HOST_LINES);
        // More PROD hosts than lines: all of them are listed, nothing PROD is counted in "more".
        let live: Vec<LivePane> = (0..8)
            .map(|i| ssh(&format!("p{i}"), &format!("u@p{i}"), None, Some("prod")))
            .chain([ssh("x", "u@x", None, None)])
            .collect();
        let s = sheet(&Scope::Quit, &live);
        assert_eq!(s.hosts.len(), 8);
        assert!(s.hosts.iter().all(|h| is_prod(h.env.as_deref())));
        assert_eq!(s.more, 1);
    }

    #[test]
    fn a_running_run_on_hosts_is_named() {
        let s = sheet_with_runs(&Scope::Tabs(2), &[], 1);
        assert_eq!(s.title, "Close 2 tabs?");
        assert_eq!(s.body, "1 run on hosts in progress is cancelled.");
        let s = sheet_with_runs(&Scope::Tabs(3), &[ssh("a", "u@a", None, None)], 2);
        assert!(
            s.tail
                .ends_with("2 runs on hosts in progress are cancelled."),
            "{}",
            s.tail
        );
        let s = sheet_with_runs(&Scope::Tabs(3), &[local()], 1);
        assert!(
            s.body.ends_with("1 run on hosts in progress is cancelled."),
            "{}",
            s.body
        );
        assert_eq!(
            sheet_with_runs(&Scope::Pane, &[local()], 0),
            sheet(&Scope::Pane, &[local()])
        );
    }

    #[test]
    fn local_only_closes_keep_the_original_wording() {
        let s = sheet(&Scope::Pane, &[local()]);
        assert_eq!(s.title, "Close this pane?");
        assert_eq!(
            s.body,
            "1 live session will be disconnected. Anything still running there stops."
        );
        assert!(s.hosts.is_empty() && s.tail.is_empty());
        let s = sheet(&Scope::Tab("zsh".into()), &[local(), local()]);
        assert_eq!(s.title, "Close \u{201c}zsh\u{201d}?");
        assert!(s.body.starts_with("2 live sessions will be disconnected."));
        assert_eq!(sheet(&Scope::Tabs(3), &[local()]).title, "Close 3 tabs?");
        assert_eq!(sheet(&Scope::Quit, &[local()]).title, "Close JettyTerm?");
    }
}
