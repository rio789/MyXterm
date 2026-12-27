//! Opens SSH tabs on the built-in engine (SSH-013): target → [`jettyterm_sshterm::Target`], the saved session's
//! credential and its jump hosts' own credentials → [`SignIn`], one [`UiBroker`] per connection, and the app's vault
//! adapter (release, rejected marks, "Remember this password").

use crate::connect::{self, SshTarget};
use crate::terminal_view::{Identity, TerminalView};
use gpui::{App, Entity};
use jettyterm_sessions::{Entry, Kind};
use jettyterm_sshterm::{
    CredentialPlan, EngineLink, JumpCredential, NoteLevel, RememberSlot, SignIn, UiBroker, Vault,
};
use std::collections::HashSet;
use std::sync::{Arc, Mutex};

/// Credentials a server rejected in this app run (DES-005 B3: "marked rejected in memory"). The vault's own mark
/// lives on one `CredentialStore` value; the app opens the store per use, so the marks are kept here and applied to
/// every store opened for a release. One wrong stored password is therefore never sent again by any session sharing
/// it, by a reconnect or by a new tab, until it is rotated.
fn rejected() -> &'static Mutex<HashSet<String>> {
    static R: std::sync::OnceLock<Mutex<HashSet<String>>> = std::sync::OnceLock::new();
    R.get_or_init(Mutex::default)
}

/// A server refused the secret of `id`: it is not released again in this app run until it is rotated (no
/// automatic retry with a rejected secret).
pub fn mark_rejected(id: &str) {
    AppVault.mark_rejected(id);
}

/// Whether a server rejected the secret of `id` in this app run (shown on the Credentials page).
pub fn is_rejected(id: &str) -> bool {
    rejected()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .contains(id)
}

/// The user rotated or replaced the secret of `id`: it may be released again (also to keyboard-interactive).
pub fn clear_rejected(id: &str) {
    rejected()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .remove(id);
    jettyterm_sshterm::broker::clear_kbd_declined(id);
    #[cfg(unix)]
    jettyterm_sshterm::system::clear_incomplete(id);
}

/// Releases a stored credential for an encrypted destination, with the rejected marks.
/// Blocks on the OS store: call it off the UI thread.
pub fn release_to(
    id: &str,
    to: &jettyterm_vault::Destination<'_>,
) -> Result<jettyterm_vault::Release, jettyterm_vault::Error> {
    require_encrypted_destination(id, to)?;
    let store = opened_store()?;
    store.release_to(id, to)
}

fn require_encrypted_destination(
    id: &str,
    to: &jettyterm_vault::Destination<'_>,
) -> Result<(), jettyterm_vault::Error> {
    if to.encrypted {
        Ok(())
    } else {
        Err(jettyterm_vault::Error::Unavailable(format!(
            "Saved credential `{id}` requires an encrypted connection."
        )))
    }
}

pub(crate) fn opened_store() -> Result<crate::credentials_view::Store, jettyterm_vault::Error> {
    let mut store =
        crate::credentials_view::open_store().map_err(jettyterm_vault::Error::Unavailable)?;
    let marks: Vec<String> = rejected()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .iter()
        .cloned()
        .collect();
    for m in marks {
        store.mark_rejected(&m);
    }
    Ok(store)
}

/// The app's vault: the credential index next to the sessions file, backed by the OS keychain.
struct AppVault;

impl Vault for AppVault {
    fn release_ssh_key(
        &self,
        id: &str,
        to: &jettyterm_vault::Destination<'_>,
        user: &str,
    ) -> Result<jettyterm_vault::SshKeyMaterial, jettyterm_vault::Error> {
        opened_store()?.release_ssh_key(id, to, user)
    }

    fn release_to(
        &self,
        id: &str,
        to: &jettyterm_vault::Destination<'_>,
    ) -> Result<jettyterm_vault::Release, jettyterm_vault::Error> {
        require_encrypted_destination(id, to)?;
        let store = opened_store()?;
        jettyterm_sshterm::broker::release_stored_to(&store, id, to)
    }

    fn mark_rejected(&self, id: &str) {
        rejected()
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(id.to_string());
    }

    fn remember(
        &self,
        held: jettyterm_vault::remember::Held,
    ) -> Result<(String, String), jettyterm_vault::Error> {
        // Runs on the blocking pool (never the UI thread). Writes are serialized with the Credentials window's: each
        // one loads the index, adds one row and saves it.
        let _one_at_a_time = crate::vault_io::write_lock();
        let mut store =
            crate::credentials_view::open_store().map_err(jettyterm_vault::Error::Unavailable)?;
        let (id, label) = held.store(&mut store)?;
        if let Ok(c) = store.details(&id) {
            crate::vault_io::remember_details(&c);
        }
        Ok((id, label))
    }

    fn update(
        &self,
        held: jettyterm_vault::remember::HeldUpdate,
    ) -> Result<(String, String), jettyterm_vault::Error> {
        // On the blocking pool, serialized with every other credential write. Same credential id: every session
        // using it sends the new password from now on; its rejected mark (process-wide) goes with the old secret.
        let _one_at_a_time = crate::vault_io::write_lock();
        let mut store =
            crate::credentials_view::open_store().map_err(jettyterm_vault::Error::Unavailable)?;
        let (id, label) = held.store(&mut store)?;
        clear_rejected(&id);
        Ok((id, label))
    }

    fn store_name(&self) -> String {
        crate::credentials_view::store_name().to_string()
    }
}

/// The saved session's credential for an RDP tab: (id, label, its user name). No secret is read here. Credentials
/// whose secret lives in a password manager are not offered (not fetched at sign-in yet, VAULT_102_R1).
pub fn credential_label(entry: &Entry) -> Option<(String, String, Option<String>)> {
    let plan = plan_for(entry)?;
    if plan.external.is_some() {
        return None;
    }
    Some((plan.id, plan.label, plan.username))
}

/// Whether a credential's host list actually restricts where it may go: a list of only wildcards (`*`, `**`) is the
/// same as "any host" (SSH_PROXIES_R2 N1).
fn restricts_hosts(hosts: &[String]) -> bool {
    hosts.iter().any(|h| {
        let h = h.trim();
        !h.is_empty() && !h.chars().all(|c| c == '*')
    })
}

/// A proxy's stored credential, read before connecting (no secret): its plan and whether its host scope is set. The
/// keychain record's details come from [`crate::vault_io::cached`] (read off the UI thread before connecting).
fn proxy_credential(id: &str) -> Option<jettyterm_sshterm::ProxyCredential> {
    let store = crate::credentials_view::open_store().ok()?;
    let row = store.get(id)?.clone();
    let details = crate::vault_io::cached(id)?;
    Some(jettyterm_sshterm::ProxyCredential {
        scoped: restricts_hosts(&details.hosts),
        password: row.kind == jettyterm_vault::Kind::Password,
        plan: CredentialPlan {
            id: row.id,
            label: row.label,
            username: details.username.clone(),
            require_presence: row.require_presence,
            external: row.provider.or_else(|| details.source.map(|s| s.kind())),
        },
    })
}

/// The saved session's credential, read before connecting: index row plus the user name and source kind from the
/// keychain record. No secret is read here, and the keychain isn't touched: the record's details come from
/// [`crate::vault_io::cached`], read off the UI thread before the connection was opened (BUG-019). Not cached yet
/// (the read failed): the plan has no user name, and the vault re-reads the record at release anyway.
fn plan_for(entry: &Entry) -> Option<CredentialPlan> {
    let id = entry.credential.as_deref()?;
    let store = crate::credentials_view::open_store().ok();
    let Some(row) = store.as_ref().and_then(|s| s.get(id)).cloned() else {
        // Keep the binding on a missing index entry. Never fall through to unrelated default keys.
        return jettyterm_vault::is_ssh_key_id(id).then(|| CredentialPlan {
            id: id.to_owned(),
            label: "Unavailable SSH key".into(),
            username: None,
            require_presence: true,
            external: None,
        });
    };
    let details = crate::vault_io::cached(id);
    Some(CredentialPlan {
        id: row.id,
        label: row.label,
        username: details.as_ref().and_then(|d| d.username.clone()),
        require_presence: row.require_presence,
        external: row
            .provider
            .or_else(|| details.and_then(|d| d.source).map(|s| s.kind())),
    })
}

/// The saved SSH session that *is* this jump hop: same host (ASCII case-insensitive), port and login name. Its user
/// is the session's own or its credential's. Two or more
/// matching sessions are ambiguous: none is used (nothing is released, nothing remembered for that hop).
fn jump_session<'a>(
    hop: &jettyterm_sshterm::Hop,
    sessions: &'a [Entry],
) -> Option<(&'a Entry, Option<CredentialPlan>)> {
    let mut found = sessions
        .iter()
        .filter(|e| e.kind == Kind::Ssh && !e.id.is_empty())
        .filter(|e| e.host.trim().eq_ignore_ascii_case(&hop.host))
        .filter(|e| e.port.unwrap_or(22) == hop.port)
        .filter_map(|e| {
            let plan = plan_for(e);
            let user = e
                .user
                .clone()
                .or_else(|| plan.as_ref().and_then(|p| p.username.clone()));
            (user.as_deref() == Some(hop.user.as_str())).then_some((e, plan))
        });
    let first = found.next()?;
    found.next().is_none().then_some(first)
}

/// What a connection's sign-in may use: the session's credential for the target, each jump host's own credential
/// (from its own saved session, never the target's), the hops whose password may be remembered, and PROD.
fn sign_in(
    t: &mut jettyterm_sshterm::Target,
    entry: Option<&Entry>,
    plan: Option<CredentialPlan>,
    sessions: &[Entry],
    prod: bool,
    lookup: impl Fn(&Entry) -> Option<CredentialPlan>,
) -> Result<SignIn, String> {
    let mut s = SignIn {
        target: plan,
        prod,
        ..SignIn::default()
    };
    if let Some(e) = entry.filter(|e| !e.id.is_empty()) {
        s.remember.push(RememberSlot {
            host: t.hop.host.clone(),
            port: t.hop.port,
            user: t.hop.user.clone(),
            session: e.id.clone(),
        });
    }
    let refs = entry
        .map(|e| e.ssh.jump_refs.as_slice())
        .unwrap_or_default();
    if !refs.is_empty() && refs.len() != t.jumps.len() {
        return Err("jump hosts and session references do not match".into());
    }
    for (index, hop) in t.jumps.iter_mut().enumerate() {
        let (e, plan) = match refs.get(index) {
            Some(Some(id)) => {
                let e = sessions
                    .iter()
                    .find(|e| e.id == *id && e.kind == Kind::Ssh)
                    .ok_or("saved jump session no longer exists")?;
                // The broker also uses this flag to refuse cleartext proxy authentication.
                s.prod |= is_prod(Some(e));
                let plan = lookup(e);
                if e.credential.is_some() && plan.is_none() {
                    return Err(format!(
                        "jump session {} has an unavailable credential",
                        e.name
                    ));
                }
                let user = e
                    .user
                    .as_deref()
                    .or_else(|| plan.as_ref()?.username.as_deref());
                if !e.host.trim().eq_ignore_ascii_case(&hop.host)
                    || e.port.unwrap_or(22) != hop.port
                    || user != Some(hop.user.as_str())
                {
                    return Err("saved jump session changed before sign-in".into());
                }
                if e.credential
                    .as_deref()
                    .is_some_and(jettyterm_vault::is_ssh_key_id)
                {
                    hop.default_identity_files.clear();
                } else if let Some(path) = &e.identity_file {
                    hop.identity_files.push(connect::expand_home(path));
                }
                (e, plan)
            }
            Some(None) => continue,
            None => {
                let Some(found) = jump_session(hop, sessions) else {
                    continue;
                };
                found
            }
        };
        if entry.is_some_and(|t| t.id == e.id) {
            continue;
        }
        s.remember.push(RememberSlot {
            host: hop.host.clone(),
            port: hop.port,
            user: hop.user.clone(),
            session: e.id.clone(),
        });
        if let Some(plan) = plan {
            s.jumps.push(JumpCredential {
                host: hop.host.clone(),
                port: hop.port,
                user: hop.user.clone(),
                plan,
                prod: is_prod(Some(e)),
            });
        }
    }
    Ok(s)
}

fn apply_credential_username(target: &mut SshTarget, plan: Option<&CredentialPlan>) {
    if target
        .user
        .as_deref()
        .is_none_or(|user| user.trim().is_empty())
    {
        target.user = plan
            .and_then(|credential| credential.username.clone())
            .filter(|username| crate::connect::valid_user(username));
    }
}

pub(crate) fn credential_username(id: &str) -> Option<String> {
    crate::vault_io::cached(id)
        .and_then(|credential| credential.username)
        .filter(|username| crate::connect::valid_user(username))
}

pub(crate) const REMOTE_USERNAME_REQUIRED: &str =
    "Enter a remote SSH username in the session settings.";

pub(crate) fn require_saved_username(target: &SshTarget) -> Result<(), String> {
    if target
        .user
        .as_deref()
        .is_some_and(|user| !user.trim().is_empty())
    {
        Ok(())
    } else {
        Err(REMOTE_USERNAME_REQUIRED.into())
    }
}

fn is_prod(entry: Option<&Entry>) -> bool {
    entry
        .and_then(|e| e.primary_environment())
        .is_some_and(jettyterm_sessions::is_prod_env)
}

/// The system-OpenSSH engine's sign-in for one pane (VAULT-101): the askpass socket made before `ssh` starts, and
/// what its thread needs once `ssh` runs. See [`jettyterm_sshterm::system`].
#[cfg(unix)]
pub struct SystemPlan {
    sign_in: jettyterm_sshterm::system::SystemSignIn,
    probe: jettyterm_sshterm::system::OpenSsh,
    plan: SignIn,
    pub prod: bool,
    initial_password: Option<jettyterm_ssh::Secret>,
}

#[cfg(unix)]
impl SystemPlan {
    /// Starts answering for the pane's `ssh` (`pid`): the guard stops it, the requests drive the pane's cards.
    pub fn start(
        self,
        pid: u32,
    ) -> (
        jettyterm_sshterm::system::SystemGuard,
        tokio::sync::mpsc::Receiver<jettyterm_sshterm::Request>,
    ) {
        let vault: Arc<dyn Vault> = Arc::new(AppVault);
        self.sign_in.start_with_password(
            pid,
            self.probe,
            self.plan,
            Some(vault),
            self.initial_password,
        )
    }
}

/// MyXterm's own executable as recorded at startup (path, device, inode).
#[cfg(unix)]
fn startup_exe() -> &'static Option<(std::path::PathBuf, u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    static EXE: std::sync::OnceLock<Option<(std::path::PathBuf, u64, u64)>> =
        std::sync::OnceLock::new();
    EXE.get_or_init(|| {
        let p = std::env::current_exe().ok()?;
        let m = std::fs::metadata(&p).ok()?;
        Some((p, m.dev(), m.ino()))
    })
}

/// Records the executable now (call early in `main`): later checks compare against it.
#[cfg(unix)]
pub fn note_startup_exe() {
    let _ = startup_exe();
}

/// The askpass helper path, only while it is still the very file this process started from. ssh is forced to use
/// it, so a path that is gone or replaced (an update swapped the binary, an AppImage or portable copy was unmounted)
/// would leave ssh unable to ask anything: then the variables aren't set and ssh asks in the terminal as before
/// (REMEMBER_PW_R2 B3).
#[cfg(unix)]
fn askpass_helper() -> Option<std::path::PathBuf> {
    use std::os::unix::fs::MetadataExt;
    let (path, dev, ino) = startup_exe().as_ref()?;
    let m = std::fs::metadata(path).ok()?;
    (m.is_file() && m.dev() == *dev && m.ino() == *ino && m.mode() & 0o111 != 0)
        .then(|| path.clone())
}

/// Prepares "saved password" and "Remember this password" for a system-OpenSSH pane: adds the askpass variables to
/// `cmd` and returns the plan, or why it can't (no private control directory, no executable path, a target ssh
/// can't share): then ssh asks in the terminal as before, and the pane says so ([`unavailable_note`]). Reads the
/// credential index only (no secret); no process is started here.
#[cfg(unix)]
pub fn system_sign_in(
    target: &SshTarget,
    entry: Option<&Entry>,
    prod: bool,
    cmd: &mut jettyterm_terminal::Command,
) -> Result<SystemPlan, String> {
    system_sign_in_with_password(target, entry, prod, cmd, None)
}

#[cfg(unix)]
pub fn system_sign_in_with_password(
    target: &SshTarget,
    entry: Option<&Entry>,
    prod: bool,
    cmd: &mut jettyterm_terminal::Command,
    initial_password: Option<jettyterm_ssh::Secret>,
) -> Result<SystemPlan, String> {
    if entry.is_some() {
        require_saved_username(target)?;
    }
    let dir =
        connect::control_dir().ok_or("JettyTerm has no private folder for ssh's control socket")?;
    let remote = target
        .files_remote()
        .ok_or("this target's ssh options can't be shared with JettyTerm's sign-in helper")?;
    let helper = askpass_helper()
        .ok_or("JettyTerm's own program file changed or is no longer where it started (an update or an unmounted AppImage); restart JettyTerm")?;
    let sign_in = jettyterm_sshterm::system::SystemSignIn::bind(&dir)
        .map_err(|e| format!("the sign-in helper couldn't start: {e}"))?;
    cmd.env.extend(sign_in.env(&helper));
    let mut plan = SignIn {
        target: entry.and_then(plan_for),
        prod,
        ..SignIn::default()
    };
    if let Some(e) = entry.filter(|e| !e.id.is_empty()) {
        plan.remember.push(RememberSlot {
            host: target.host.clone(),
            port: target.port.unwrap_or(22),
            user: target.user.clone().unwrap_or_default(),
            session: e.id.clone(),
        });
    }
    Ok(SystemPlan {
        sign_in,
        probe: jettyterm_sshterm::system::OpenSsh {
            program: crate::platform::ssh_program(),
            options: remote.options,
            destination: remote.destination,
        },
        plan,
        prod,
        initial_password,
    })
}

/// The pane note when a system-OpenSSH tab of a saved session can't use stored passwords or "Remember this password"
/// (BUG-020): said once, in the pane, instead of a Remember box that would do nothing. `None` for a quick connection
/// (nothing to remember into) when it has no credential either.
pub fn unavailable_note(entry: Option<&Entry>, why: &str) -> Option<String> {
    let e = entry.filter(|e| !e.id.is_empty())?;
    Some(if e.credential.is_some() {
        format!(
            "The stored password isn't sent in this tab: {why}. ssh asks for it in the terminal. The built-in SSH engine (session editor, Advanced) can use stored passwords."
        )
    } else {
        format!(
            "\u{201c}Remember this password\u{201d} isn't available in this tab: {why}. ssh asks in the terminal. The built-in SSH engine (session editor, Advanced) can remember it."
        )
    })
}

/// Opens a built-in-engine SSH tab to `target`. `entry` is the saved session (for its credential), `sessions` the
/// saved sessions (for the jump hosts' own credentials), `prod` its environment. Connecting runs on the session's
/// own thread; this returns at once. The link is the pane's seat for its connection: the Files panel opens SFTP on
/// it once the shell is up (no second sign-in).
pub fn open(
    target: &SshTarget,
    entry: Option<&Entry>,
    sessions: &[Entry],
    prod: bool,
    cx: &mut App,
) -> Result<(Entity<TerminalView>, EngineLink), String> {
    open_with_password(target, entry, sessions, prod, None, cx)
}

/// Opens a built-in SSH tab with an optional one-time password supplied by the session editor.
pub fn open_with_password(
    target: &SshTarget,
    entry: Option<&Entry>,
    sessions: &[Entry],
    prod: bool,
    password: Option<jettyterm_ssh::Secret>,
    cx: &mut App,
) -> Result<(Entity<TerminalView>, EngineLink), String> {
    let link = EngineLink::default();
    let (target, spec, requests) = prepare_with_password(
        target,
        entry,
        sessions,
        (100, 30),
        link.clone(),
        password,
        cx,
    )?;
    let view = TerminalView::open_engine(spec, Identity::Ssh(target), requests, prod, cx)
        .map_err(|e| e.to_string())?;
    Ok((view, link))
}

/// A new built-in-engine connection to `target`, not yet started: the target with the credential's user name
/// filled in, the stream to run and the queue of its broker's sign-in requests. Used for a new tab and for a
/// reconnect (SSH-012), which therefore always gets a fresh broker: the sign-in runs again in the pane and a stored
/// credential is released under the usual rules. Nothing from an earlier connection is reused. `link` is the seat
/// the connection fills once the shell is up (the Files panel opens SFTP on it).
pub fn prepare(
    target: &SshTarget,
    entry: Option<&Entry>,
    sessions: &[Entry],
    size: (u16, u16),
    link: EngineLink,
    cx: &App,
) -> Result<
    (
        SshTarget,
        jettyterm_terminal::StreamSpec,
        tokio::sync::mpsc::Receiver<jettyterm_sshterm::Request>,
    ),
    String,
> {
    prepare_with_password(target, entry, sessions, size, link, None, cx)
}

fn prepare_with_password(
    target: &SshTarget,
    entry: Option<&Entry>,
    sessions: &[Entry],
    size: (u16, u16),
    link: EngineLink,
    password: Option<jettyterm_ssh::Secret>,
    cx: &App,
) -> Result<
    (
        SshTarget,
        jettyterm_terminal::StreamSpec,
        tokio::sync::mpsc::Receiver<jettyterm_sshterm::Request>,
    ),
    String,
> {
    let plan = entry.and_then(plan_for);
    let mut target = target.clone();
    // The credential's login name, decided before connecting (VAULT_SESSION_EDITOR_R1 §3.3).
    apply_credential_username(&mut target, plan.as_ref());
    if entry.is_some() {
        require_saved_username(&target)?;
    }
    // The fallback is still available for ad hoc addresses, including manually entered jumps.
    let mut t = target.builtin(connect::local_user().as_deref())?;
    if password.is_some() {
        t.hop.identity_files.clear();
        t.hop.default_identity_files.clear();
        t.auth_methods = jettyterm_ssh::AuthMethods {
            agent: false,
            key_files: false,
            password: true,
            keyboard_interactive: false,
        };
    }
    let vault: Arc<dyn Vault> = Arc::new(AppVault);
    let plan = sign_in(&mut t, entry, plan, sessions, is_prod(entry), plan_for)?;
    let (broker, requests) = match password {
        Some(password) => UiBroker::with_sign_in_and_password(&t, plan, Some(vault), password),
        None => UiBroker::with_sign_in(&t, plan, Some(vault)),
    };
    // Proxy sign-in with a stored credential goes through the broker's gates (SSH_PROXIES_R1 B6); any refusal stops
    // the connection here, before anything is sent.
    if let Some(p) = &target.options.proxy
        && let Some(id) = p.credential.as_deref()
        && let Some(jettyterm_ssh::Proxy::Server(server)) = t.proxy.as_mut()
    {
        let cred = proxy_credential(id).ok_or("the proxy's credential no longer exists")?;
        let auth = broker.proxy_auth(cred, p.username.as_deref(), server)?;
        server.auth = Some(auth);
    }
    if target.options.compression {
        broker.note(
            NoteLevel::Info,
            "Compression is set for this session; the built-in SSH engine doesn't use it.",
        );
    }
    let spec = stream_with_connection_messages(&t, broker, size, link, cx);
    Ok((target, spec, requests))
}

// Snapshot the app language when the connection starts. The connected line is written on the reader thread,
// before server output, and already written lines stay in the scrollback in their original language.
fn stream_with_connection_messages(
    target: &jettyterm_sshterm::Target,
    broker: Arc<UiBroker>,
    size: (u16, u16),
    link: EngineLink,
    cx: &App,
) -> jettyterm_terminal::StreamSpec {
    let tr = |key, fallback| crate::i18n::text(cx, key, fallback);
    let connecting = connecting_line(cx, &target.label());
    let connected = tr(
        "terminal-ssh-line-connected",
        "Connected to %target%%via% (%key%, %trust%); signed in with %method%.",
    );
    let short = tr("terminal-ssh-line-connected-short", "Connected.");
    let via = tr("terminal-ssh-line-jumps", " through %count% jump host(s)");
    let known = tr("terminal-ssh-line-known", "known host");
    let trusted = tr("terminal-ssh-line-trusted", "trusted on this connection");
    let password = tr("terminal-ssh-line-auth-password", "password");
    let publickey = tr("terminal-ssh-line-auth-publickey", "public key");
    let keyboard = tr(
        "terminal-ssh-line-auth-keyboard",
        "keyboard-interactive authentication",
    );
    let none = tr("terminal-ssh-line-auth-none", "no credentials");
    jettyterm_sshterm::stream_spec_with_banners(
        target,
        broker,
        size,
        link,
        connecting,
        move |conn| {
            let Some(hop) = conn.hops().last() else {
                return short;
            };
            let trust = if hop.host_key_status == jettyterm_ssh::HostKeyStatus::Known {
                &known
            } else {
                &trusted
            };
            let method = match hop.authenticated_with {
                "password" => &password,
                "publickey" => &publickey,
                "keyboard-interactive" => &keyboard,
                "none" => &none,
                method => method,
            };
            let via = if conn.hops().len() > 1 {
                via.replace("%count%", &(conn.hops().len() - 1).to_string())
            } else {
                String::new()
            };
            let key = format!(
                "{} {}",
                hop.host_key.algorithm(),
                hop.host_key.fingerprint()
            );
            let target = format!("{}@{}", hop.label.user, hop.label.host);
            fill_connection_line(
                &connected,
                [
                    ("target", &target),
                    ("via", &via),
                    ("key", &key),
                    ("trust", trust),
                    ("method", method),
                ],
            )
        },
    )
}

fn connecting_line(cx: &App, label: &str) -> String {
    crate::i18n::text(
        cx,
        "terminal-ssh-line-connecting",
        "Connecting to %target% (built-in SSH)…",
    )
    .replace("%target%", label)
}

// Substitute in a single pass so placeholders in a hostname or user name remain literal.
pub(crate) fn fill_connection_line<const N: usize>(
    template: &str,
    values: [(&str, &str); N],
) -> String {
    template
        .split('%')
        .enumerate()
        .map(|(i, part)| {
            if i % 2 == 0 {
                part
            } else {
                values
                    .iter()
                    .find(|(key, _)| *key == part)
                    .map_or(part, |(_, value)| *value)
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn ssh_connection_lines_use_the_app_language(cx: &mut gpui::TestAppContext) {
        use crate::i18n::{Language, change_language_in_memory, install_initial_language, text};
        cx.update(|cx| {
            install_initial_language(Language::SimplifiedChinese, cx);
            for (language, opening, ending) in [
                (Language::SimplifiedChinese, "正在连接到 alice@server.example（内置 SSH）…",
                 "已连接到 alice@server.example（经由 2 台跳板主机）（ssh-ed25519 SHA256:example，已知主机），登录方式：密码。"),
                (Language::English, "Connecting to alice@server.example (built-in SSH)…",
                 "Connected to alice@server.example through 2 jump host(s) (ssh-ed25519 SHA256:example, known host); signed in with password."),
            ] {
                change_language_in_memory(language, cx);
                let label = "alice@server.example";
                assert_eq!(connecting_line(cx, label), opening);
                let via = text(cx, "terminal-ssh-line-jumps", "").replace("%count%", "2");
                let trust = text(cx, "terminal-ssh-line-known", "");
                let method = text(cx, "terminal-ssh-line-auth-password", "");
                let template = text(cx, "terminal-ssh-line-connected", "");
                assert_eq!(fill_connection_line(&template, [
                    ("target", label), ("via", &via), ("key", "ssh-ed25519 SHA256:example"),
                    ("trust", &trust), ("method", &method),
                ]), ending);
            }
        });
    }

    #[gpui::test]
    fn built_in_saved_session_needs_a_remote_username(cx: &mut gpui::TestAppContext) {
        let entry = ssh("saved", "server.example", None, None);
        let target = connect::from_entry(&entry).unwrap();
        cx.update(|cx| {
            let result = prepare(
                &target,
                Some(&entry),
                &[],
                (100, 30),
                EngineLink::default(),
                cx,
            );
            assert!(matches!(result, Err(message) if message.contains("remote SSH username")));
        });
    }

    #[cfg(unix)]
    #[test]
    fn system_saved_session_requires_username_and_preserves_one_time_password() {
        use jettyterm_terminal::Command;
        let entry = ssh("saved", "server.example", None, None);
        let target = connect::from_entry(&entry).unwrap();
        let mut cmd = Command::default();
        assert!(
            system_sign_in_with_password(&target, Some(&entry), false, &mut cmd, None).is_err()
        );
        assert!(cmd.args.is_empty());

        let mut target = target;
        target.user = Some("remote-user".into());
        let mut cmd = target.command();
        let secret = jettyterm_ssh::Secret::new("once-only");
        let plan =
            system_sign_in_with_password(&target, Some(&entry), false, &mut cmd, Some(secret))
                .expect("configured remote user");
        assert!(plan.initial_password.is_some());
        assert!(!cmd.args.iter().any(|arg| arg.contains("once-only")));
        assert!(
            !cmd.env
                .iter()
                .any(|(key, value)| key.contains("once-only") || value.contains("once-only"))
        );
    }

    #[test]
    fn session_and_credential_usernames_precede_local_default() {
        let plan = CredentialPlan {
            id: "credential".into(),
            label: "Saved login".into(),
            username: Some("vault-user".into()),
            require_presence: false,
            external: None,
        };
        let mut target = SshTarget {
            host: "server.example".into(),
            ..SshTarget::default()
        };
        apply_credential_username(&mut target, Some(&plan));
        assert_eq!(target.user.as_deref(), Some("vault-user"));

        target.user = Some("session-user".into());
        apply_credential_username(&mut target, Some(&plan));
        assert_eq!(target.user.as_deref(), Some("session-user"));

        target.user = None;
        let plan = CredentialPlan {
            username: None,
            ..plan
        };
        apply_credential_username(&mut target, Some(&plan));
        assert_eq!(target.user, None);
    }

    #[test]
    fn desktop_release_refuses_cleartext_before_opening_the_keychain() {
        let mut destination = jettyterm_vault::Destination {
            host: "proxy.example",
            encrypted: false,
            prod: false,
            exact_scope: true,
        };
        assert!(matches!(
            AppVault.release_to("sample-proxy", &destination),
            Err(jettyterm_vault::Error::Unavailable(message)) if message.contains("encrypted connection")
        ));
        destination.encrypted = true;
        assert!(require_encrypted_destination("sample-proxy", &destination).is_ok());
    }

    fn ssh(id: &str, host: &str, user: Option<&str>, port: Option<u16>) -> Entry {
        Entry {
            id: id.into(),
            name: id.into(),
            host: host.into(),
            user: user.map(str::to_string),
            port,
            ..Entry::default()
        }
    }

    fn target(jumps: &[(&str, u16, &str)]) -> jettyterm_sshterm::Target {
        let mut t = jettyterm_sshterm::Target::new(
            jettyterm_sshterm::Hop::new("db1.lab", 22, "root"),
            vec!["/nonexistent".into()],
        );
        for (h, p, u) in jumps {
            t.jumps.push(jettyterm_sshterm::Hop::new(*h, *p, *u));
        }
        t
    }

    #[test]
    fn each_jump_hop_is_matched_to_its_own_saved_session_only() {
        let target_entry = ssh("t", "db1.lab", Some("root"), None);
        let sessions = vec![
            target_entry.clone(),
            // Same host, other user / other port: not this hop.
            ssh("j-other-user", "bastion.lab", Some("bob"), None),
            ssh("j-other-port", "bastion.lab", Some("ops"), Some(2222)),
            ssh("j", "BASTION.lab", Some("ops"), None),
        ];
        let mut t = target(&[("bastion.lab", 22, "ops")]);
        let s = sign_in(
            &mut t,
            Some(&target_entry),
            None,
            &sessions,
            false,
            plan_for,
        )
        .unwrap();
        let slots: Vec<(&str, &str)> = s
            .remember
            .iter()
            .map(|r| (r.session.as_str(), r.user.as_str()))
            .collect();
        assert_eq!(slots, vec![("t", "root"), ("j", "ops")]);
        // No credential on the jump session: nothing to release there (and the target's is never used for it).
        assert!(s.jumps.is_empty());
        assert!(!s.prod);

        // Two saved sessions that both match the hop: ambiguous, neither is used.
        let mut twice = sessions.clone();
        twice.push(ssh("j2", "bastion.lab", Some("ops"), Some(22)));
        let s = sign_in(&mut t, Some(&target_entry), None, &twice, false, plan_for).unwrap();
        assert_eq!(s.remember.len(), 1, "only the target's slot");
        assert!(s.jumps.is_empty());
    }

    #[test]
    fn references_bind_only_the_selected_hops_credential_key_and_remember_slot() {
        let mut db = ssh("db", "db1.lab", Some("root"), None);
        db.credential = Some("target-secret".into());
        db.ssh.jump_refs = vec![Some("edge".into()), None, Some("inner".into())];
        let mut edge = ssh("edge", "gw", Some("ops"), None);
        edge.credential = Some("edge-secret".into());
        edge.environment = Some("prod".into());
        edge.identity_file = Some("edge-key".into());
        let mut inner = ssh("inner", "inner", Some("admin"), Some(2200));
        inner.credential = Some("inner-secret".into());
        let sessions = [
            ssh("decoy", "gw", Some("ops"), None),
            ssh("manual", "manual", Some("ops"), None),
            edge,
            inner,
        ];
        let lookup = |e: &Entry| {
            Some(CredentialPlan {
                id: e.credential.clone()?,
                label: e.name.clone(),
                username: e.user.clone(),
                require_presence: false,
                external: None,
            })
        };
        let mut t = target(&[
            ("gw", 22, "ops"),
            ("manual", 22, "ops"),
            ("inner", 2200, "admin"),
        ]);
        let s = sign_in(&mut t, Some(&db), lookup(&db), &sessions, false, lookup).unwrap();
        assert_eq!(s.target.unwrap().id, "target-secret");
        assert_eq!(s.jumps.len(), 2);
        assert_eq!(s.jumps[0].plan.id, "edge-secret");
        assert!(s.jumps[0].prod);
        assert!(s.prod);
        assert_eq!(s.jumps[1].plan.id, "inner-secret");
        assert_eq!(
            s.remember
                .iter()
                .map(|r| r.session.as_str())
                .collect::<Vec<_>>(),
            ["db", "edge", "inner"]
        );
        assert_eq!(
            t.jumps[0].identity_files,
            vec![connect::expand_home("edge-key")]
        );
        assert!(t.jumps[1].identity_files.is_empty());
        assert!(t.jumps[2].identity_files.is_empty());
        assert!(sign_in(&mut t, Some(&db), None, &sessions, false, |_| None).is_err());
        t.jumps[0].host = "changed".into();
        assert!(sign_in(&mut t, Some(&db), None, &sessions, false, lookup).is_err());
    }

    #[test]
    fn a_quick_connection_has_no_remember_slot_for_the_target() {
        let mut t = target(&[]);
        let s = sign_in(&mut t, None, None, &[], true, plan_for).unwrap();
        assert!(s.remember.is_empty());
        assert!(s.prod);
    }

    /// VAULT-101: a system-OpenSSH pane's ssh gets the askpass variables (the helper is MyXterm itself, forced so
    /// the password prompt reaches the pane), and only a saved session gets a "Remember" slot.
    #[cfg(unix)]
    #[test]
    fn system_ssh_panes_get_the_askpass_helper_and_a_remember_slot_only_when_saved() {
        if connect::control_dir().is_none() {
            return; // no private control directory on this machine: ssh asks in the terminal, nothing to check
        }
        let t = SshTarget {
            user: Some("ops".into()),
            host: "db1.lab".into(),
            ..SshTarget::default()
        };
        let mut cmd = t.command();
        let plan = system_sign_in(&t, None, true, &mut cmd).expect("plan");
        let env: std::collections::HashMap<_, _> = cmd.env.iter().cloned().collect();
        assert_eq!(env["SSH_ASKPASS_REQUIRE"], "force");
        assert_eq!(
            std::path::Path::new(&env["SSH_ASKPASS"]),
            std::env::current_exe().unwrap()
        );
        assert_eq!(env["MYXTERM_ASKPASS_TOKEN"].len(), 64);
        assert!(std::path::Path::new(&env["MYXTERM_ASKPASS_SOCK"]).exists());
        assert!(plan.plan.remember.is_empty() && plan.plan.target.is_none() && plan.prod);
        // The probe asks the same control socket as the terminal.
        assert_eq!(plan.probe.destination, "ops@db1.lab");
        assert!(
            plan.probe
                .options
                .iter()
                .any(|o| o.starts_with("ControlPath="))
        );
        let sock = env["MYXTERM_ASKPASS_SOCK"].clone();
        drop(plan);
        assert!(
            !std::path::Path::new(&sock).exists(),
            "the socket goes with the plan"
        );

        let entry = ssh("sess-9", "db1.lab", Some("ops"), None);
        let mut cmd = t.command();
        let plan = system_sign_in(&t, Some(&entry), false, &mut cmd).expect("plan");
        assert_eq!(plan.plan.remember.len(), 1);
        assert_eq!(plan.plan.remember[0].session, "sess-9");
    }

    #[test]
    fn only_real_host_lists_count_as_a_scope() {
        let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(!super::restricts_hosts(&v(&[])));
        assert!(!super::restricts_hosts(&v(&["*"])));
        assert!(!super::restricts_hosts(&v(&[" ** ", ""])));
        assert!(super::restricts_hosts(&v(&["proxy.lab"])));
        assert!(super::restricts_hosts(&v(&["*", "*.corp.example"])));
    }
}
