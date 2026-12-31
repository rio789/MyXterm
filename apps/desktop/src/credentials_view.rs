//! Credentials tool tab: MyXterm's answer to MobaXterm's password manager.
//!
//! Named credentials (a login name plus a password or key passphrase) are shared by many sessions; rotating one
//! updates every session that uses it. The OS store protects the device key for encrypted SQLite records. The scope is stored with the secret. Listing never reads the
//! keychain. Explicit local display is available for system-stored login passwords.
//!
//! VAULT-102: a credential's secret may instead live in 1Password, Bitwarden or KeePassXC. The form then takes a
//! reference (encrypted with the scope) and offers Test, which fetches once off the UI thread and
//! reports only the length; the value is wiped at once.

use crate::assets::icon;
use crate::i18n::{revision, text};
use crate::secure_input::SecureInput;
use crate::text_input::TextInput;
use crate::theme::{c, color, size};
use crate::workspace::toasts::ToastLevel;
use crate::workspace::{Workspace, keycap, plate};
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, KeyDownEvent, Task,
    Window, div, prelude::*, px,
};
use jettyterm_vault::credentials::{Credential, CredentialStore, Kind};
use jettyterm_vault::external::{
    self, BitwardenField, Cancel, ExecIdentity, ExternalRef, FetchOptions, OwnedUnlockPrompt,
    ProviderKind, TrustProblem,
};
use jettyterm_vault::{Error as VaultError, Secret, SecretStore};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;

pub(crate) type Store = CredentialStore<Box<dyn SecretStore>>;

/// Keep status messages live across a language switch, even after an operation has finished.
enum Message {
    Raw(String),
    Localized {
        key: &'static str,
        fallback: &'static str,
        values: Vec<(&'static str, Message)>,
    },
}

macro_rules! message {
    ($key:literal, $fallback:expr $(, $token:literal => $value:expr)* $(,)?) => {
        Message::Localized {
            key: concat!("credentials-", $key),
            fallback: $fallback,
            values: vec![$(($token, Message::from($value))),*],
        }
    };
}

impl From<String> for Message {
    fn from(value: String) -> Self {
        Self::Raw(value)
    }
}

impl From<&str> for Message {
    fn from(value: &str) -> Self {
        Self::Raw(value.to_owned())
    }
}

impl Message {
    fn render(&self, cx: &App) -> String {
        let (key, fallback, values) = match self {
            Self::Raw(value) => return value.clone(),
            Self::Localized {
                key,
                fallback,
                values,
            } => (key, fallback, values),
        };
        let template = text(cx, key, fallback);
        if values.is_empty() {
            return template;
        }
        let mut result = String::new();
        let mut rest = template.as_str();
        // Only scan the template: a name, path or diagnostic can contain literal tokens.
        while let Some((offset, token, value)) = values
            .iter()
            .filter_map(|(token, value)| rest.find(*token).map(|offset| (offset, token, value)))
            .min_by_key(|(offset, _, _)| *offset)
        {
            result.push_str(&rest[..offset]);
            result.push_str(&value.render(cx));
            rest = &rest[offset + token.len()..];
        }
        result.push_str(rest);
        result
    }
}

/// Reports credential changes and operation results to the workspace.
pub enum CredentialsEvent {
    Changed,
    Notification(ToastLevel, String),
}

fn notify(level: ToastLevel, msg: Message, cx: &mut Context<CredentialsView>) {
    cx.emit(CredentialsEvent::Notification(level, msg.render(cx)));
}

enum FormMode {
    Add,
    Edit { id: String },
}

/// Reference fields for the external sources (only the chosen provider's are shown).
struct ExternalFields {
    op_ref: Entity<TextInput>,
    bw_id: Entity<TextInput>,
    kp_db: Entity<TextInput>,
    kp_entry: Entity<TextInput>,
    /// KeePassXC database password for Test only: handed to keepassxc-cli's stdin once, never stored.
    kp_password: Entity<SecureInput>,
}

enum TestState {
    Idle,
    /// The program that would run, shown for confirmation before its first run (or again after it changed).
    Confirm {
        found: Box<ExecIdentity>,
        previous: Option<Box<ExecIdentity>>,
    },
    Running,
    Done(Result<Message, TestError>),
}

/// A failed Test: MyXterm's own message, the program involved, and what the CLI printed (kept apart, F15).
struct TestError {
    message: Message,
    program: Option<String>,
    cli_text: Option<String>,
}

impl TestError {
    fn plain(message: impl Into<Message>) -> TestError {
        TestError {
            message: message.into(),
            program: None,
            cli_text: None,
        }
    }

    fn from_vault(e: &VaultError, program: Option<&ExecIdentity>) -> TestError {
        TestError {
            message: vault_test_message(e),
            program: program.map(|i| i.executed.display().to_string()),
            cli_text: e.cli_text(),
        }
    }
}

fn vault_test_message(error: &VaultError) -> Message {
    match error {
        VaultError::Locked { provider, .. } => match provider {
            ProviderKind::OnePassword => message!(
                "locked-op",
                "1Password is locked or not signed in. Unlock the 1Password app and turn on Settings > Developer > Integrate with 1Password CLI."
            ),
            ProviderKind::Bitwarden => message!(
                "locked-bw",
                "Bitwarden is locked or not logged in. Run `bw unlock` in a terminal and start JettyTerm from that shell; JettyTerm never asks for your Bitwarden master password."
            ),
            ProviderKind::KeePassXc => message!(
                "locked-kp",
                "KeePassXC needs the database password, and no password prompt is available here."
            ),
        },
        VaultError::Provider {
            provider, problem, ..
        } => {
            use external::Problem;
            let cli = provider.cli_name();
            match problem {
                Problem::Exit(code) => {
                    let status = match code {
                        Some(code) => {
                            message!("test-exit", "%cli% exited with status %code%.", "%cli%" => cli, "%code%" => code.to_string())
                        }
                        None => message!("test-stopped", "%cli% was stopped.", "%cli%" => cli),
                    };
                    let hint = match provider {
                        ProviderKind::OnePassword => message!(
                            "test-exit-op",
                            "If 1Password is locked or CLI integration is off, unlock the 1Password app and turn on Settings > Developer > Integrate with 1Password CLI. Also check the reference."
                        ),
                        ProviderKind::Bitwarden => message!(
                            "test-exit-bw",
                            "Check the item id (`bw list items --search <name>`)."
                        ),
                        ProviderKind::KeePassXc => message!(
                            "test-exit-kp",
                            "Check the database password and entry path. A database that requires a key file or hardware key is not supported yet."
                        ),
                    };
                    message!("test-exit-hint", "%status% %hint%", "%status%" => status, "%hint%" => hint)
                }
                Problem::TooLarge => {
                    message!("test-output-too-large", "%cli% printed more than %size% bytes; that isn't a password, nothing was used.", "%cli%" => cli, "%size%" => external::MAX_STDOUT.to_string())
                }
                Problem::Empty => {
                    message!("test-empty", "%cli% returned an empty value.", "%cli%" => cli)
                }
                Problem::BadValue => {
                    message!("test-bad-value", "%cli% returned a value with a line break or control character. A password must be one line; nothing was used.", "%cli%" => cli)
                }
                Problem::TooLong => {
                    message!("test-value-too-long", "%cli% returned a value too long for a password.", "%cli%" => cli)
                }
                Problem::Start => {
                    message!("test-start-failed", "%cli% could not be started.", "%cli%" => cli)
                }
                Problem::UnsupportedOs => providers_unsupported(),
                Problem::Busy => {
                    message!("test-busy", "Too many requests are already waiting for %cli%.", "%cli%" => cli)
                }
                Problem::Internal => {
                    message!("test-internal", "Internal error while running %cli%.", "%cli%" => cli)
                }
            }
        }
        VaultError::Cancelled => message!("test-no-send", "Cancelled; nothing was sent."),
        VaultError::Timeout(detail) => {
            message!("test-timeout", "The password manager took too long to respond. %error%", "%error%" => detail.as_str())
        }
        VaultError::NotInstalled(detail) => {
            message!("test-not-installed", "The password manager CLI was not found. %error%", "%error%" => detail.as_str())
        }
        VaultError::Unsupported => message!(
            "test-no-store",
            "This platform has no system keychain to protect the master key."
        ),
        VaultError::Untrusted(reason) => match &reason.problem {
            TrustProblem::NotConfirmed | TrustProblem::Changed => {
                message!("test-not-trusted", "The program was not run. Review and confirm it in Credentials. %error%", "%error%" => error.to_string())
            }
            TrustProblem::Missing => {
                message!("test-trusted-missing", "The confirmed program is no longer available. JettyTerm did not run it or search for a replacement. %error%", "%error%" => error.to_string())
            }
            TrustProblem::Unsafe(detail) => {
                message!("test-unsafe", "%cli% was not run because it could not be trusted: %error%", "%cli%" => reason.provider.cli_name(), "%error%" => detail.as_str())
            }
        },
        VaultError::Invalid(detail) => {
            message!("invalid-data", "Invalid credential data: %error%", "%error%" => detail.as_str())
        }
        _ => {
            message!("test-failed", "Credential test failed: %error%", "%error%" => error.to_string())
        }
    }
}

fn operation_error(detail: String) -> Message {
    if detail == crate::vault_io::LOST {
        message!("operation-lost", crate::vault_io::LOST)
    } else {
        detail.into()
    }
}

/// What a confirmed program receives, for the confirmation card.
fn receives(kind: ProviderKind) -> Message {
    match kind {
        ProviderKind::OnePassword => message!(
            "receives-op",
            "It will be able to read your 1Password vaults through the 1Password app's authorization."
        ),
        ProviderKind::Bitwarden => message!(
            "receives-bw",
            "It will receive your Bitwarden session key (BW_SESSION), which unlocks your whole vault."
        ),
        ProviderKind::KeePassXc => message!(
            "receives-kp",
            "It will receive the master password of the database you test with."
        ),
    }
}

fn executable_owner(identity: &ExecIdentity) -> Message {
    match (identity.owner_uid, &identity.owner_name) {
        (Some(0), _) => "root".into(),
        (Some(_), Some(name)) => message!("owner-you", "you (%name%)", "%name%" => name.as_str()),
        (Some(uid), None) => message!("owner-uid", "uid %id%", "%id%" => uid.to_string()),
        (None, _) => message!("owner-unchecked", "not checked on this OS"),
    }
}

struct ImportedKey {
    bytes: Secret,
    algorithm: String,
    fingerprint: String,
    encrypted: bool,
}

fn read_key(path: PathBuf) -> Option<ImportedKey> {
    use jettyterm_ssh::keys::{MAX_KEY_FILE_BYTES, read_small_file};
    let mut buffer = read_small_file(&path, MAX_KEY_FILE_BYTES).ok()?;
    let bytes = Secret::new(std::mem::take(&mut *buffer));
    inspect_key(bytes)
}

fn inspect_key(bytes: Secret) -> Option<ImportedKey> {
    if bytes.len() as u64 > jettyterm_ssh::keys::MAX_KEY_FILE_BYTES {
        return None;
    }
    let info = jettyterm_ssh::inspect_private_key(bytes.expose(), None).ok()?;
    Some(ImportedKey {
        bytes,
        algorithm: info.algorithm,
        fingerprint: info.fingerprint,
        encrypted: info.encrypted,
    })
}

pub(crate) fn key_area(cx: &App, loaded: bool, path: &str) -> gpui::Stateful<gpui::Div> {
    let hint = text(
        cx,
        "credentials-key-paste",
        "Paste a private key or drop a key file",
    );
    let (first, second) = if loaded {
        (
            "••••••••••••••••••••••••••••••••".to_owned(),
            text(
                cx,
                "credentials-key-loaded",
                "Private key loaded · Delete to clear",
            ),
        )
    } else if !path.is_empty() {
        (path.to_owned(), hint.clone())
    } else {
        (
            "-----BEGIN OPENSSH PRIVATE KEY-----".to_owned(),
            hint.clone(),
        )
    };
    crate::workspace::focusable(div().id("key-content"))
        .aria_label(hint)
        .w_full()
        .min_h(px(64.))
        .flex_none()
        .flex()
        .flex_col()
        .gap_1()
        .px_3()
        .py_2()
        .bg(c(color::APP))
        .border_1()
        .border_color(c(color::CONTROL_BORDER))
        .rounded(px(size::R_MD))
        .focus(|s| s.border_color(c(color::ACCENT)))
        .cursor_text()
        .drag_over::<gpui::ExternalPaths>(|s, _, _, _| s.border_color(c(color::ACCENT)))
        .text_size(px(size::UI_SECONDARY))
        .text_color(c(color::TEXT_SECONDARY))
        .child(div().font_family("monospace").truncate().child(first))
        .child(second)
}

pub(crate) fn key_block(area: impl IntoElement, pick: impl IntoElement) -> gpui::Div {
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap_2()
        .child(area)
        .child(div().flex().child(pick))
}

pub(crate) fn upload_link(cx: &App) -> gpui::Stateful<gpui::Div> {
    crate::workspace::focusable(div().id("pick-key"))
        .flex()
        .items_center()
        .gap_1()
        .cursor_pointer()
        .text_color(c(color::ACCENT))
        .child(icon("upload", 13., color::ACCENT))
        .child(text(cx, "credentials-key-upload", "Upload key file"))
}

pub(crate) fn key_clipboard(ev: &KeyDownEvent, cx: &mut App) -> Option<Secret> {
    match ev.keystroke.key.as_str() {
        "delete" | "backspace" => Some(Secret::new(Vec::new())),
        "v" if ev.keystroke.modifiers.secondary(cx) => {
            let value = zeroize::Zeroizing::new(cx.read_from_clipboard()?.text()?);
            Some(Secret::from_slice(value.as_bytes()))
        }
        _ => None,
    }
}

/// Called on the vault worker after an explicit request to remember an encrypted key.
pub(crate) fn store_session_key(
    path: PathBuf,
    pasted: Option<Secret>,
    label: String,
    username: Option<String>,
    passphrase: Secret,
) -> Result<String, String> {
    let key = match pasted {
        Some(bytes) => inspect_key(bytes),
        None => read_key(path),
    }
    .ok_or_else(|| "Invalid private key".to_owned())?;
    let passphrase = (!passphrase.expose().is_empty()).then_some(passphrase);
    jettyterm_ssh::verify_private_key(key.bytes.expose(), passphrase.as_ref().map(|p| p.expose()))?;
    let credential = Credential {
        id: String::new(),
        label,
        username,
        kind: Kind::SshPrivateKey,
        hosts: Vec::new(),
        require_presence: false,
        source: None,
        allow_unencrypted: false,
    };
    let material = jettyterm_vault::SshKeyMaterial {
        key: Some(key.bytes),
        passphrase,
        algorithm: key.algorithm,
        fingerprint: key.fingerprint,
        provider: None,
    };
    let _guard = crate::vault_io::write_lock();
    let mut store = open_store()?;
    let id = store
        .add_ssh_key(credential, material)
        .map_err(|e| e.to_string())?;
    let _ = crate::vault_io::read_details_blocking(std::slice::from_ref(&id));
    Ok(id)
}

// Canonical OpenSSH SHA256 fingerprints encode 32 bytes without base64 padding.
fn agent_fingerprint(value: &str) -> Option<String> {
    let value = value.trim();
    let digest = value.strip_prefix("SHA256:")?;
    (digest.len() == 43
        && digest
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/'))
        && b"AEIMQUYcgkosw048".contains(&digest.as_bytes()[42]))
    .then(|| value.to_owned())
}

struct Form {
    imported: Option<ImportedKey>,
    key_task: Option<Task<()>>,
    fingerprint: Entity<TextInput>,
    remember: bool,
    mode: FormMode,
    label: Entity<TextInput>,
    username: Entity<TextInput>,
    secret: Entity<SecureInput>,
    kind: Kind,
    presence: bool,
    /// `None` = encrypted locally; else the password manager that holds the secret.
    source: Option<ProviderKind>,
    ext: ExternalFields,
    test: TestState,
    /// Show the separate "what the CLI printed" block of a failed Test.
    show_cli: bool,
    test_cancel: Option<Cancel>,
    _test: Option<Task<()>>,
    error: Option<Message>,
    /// Focus handles of the form's chips, checkboxes and buttons (its text fields have their own), made on first use.
    stops: RefCell<Vec<(CredStop, FocusHandle)>>,
}

/// One Tab stop of the credential form. The order is explicit ([`cred_tab_order`]): text and secret fields are not
/// GPUI tab stops, so GPUI's window-wide `focus_next` skipped them and Tab never reached the password or a
/// password manager's fields (BUG-077).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum CredStop {
    Name,
    Kind(Kind),
    Source(Option<ProviderKind>),
    LoginName,
    KeyContent,
    PickKey,
    Fingerprint,
    Remember,
    RevealKeyPassword,
    Secret,
    OpRef,
    BwId,
    KpDb,
    KpEntry,
    KpPassword,
    Test,
    CancelTest,
    Trust,
    DontRun,
    CliText,
    Presence,
    Cancel,
    Save,
}

/// Which controls the Test row shows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum TestShape {
    /// Test (before a test, or after one ended).
    Ready,
    /// Cancel test.
    Running,
    /// Trust and test, Don't run it.
    Confirm,
}

/// What [`cred_tab_order`] needs to know about the form as it is now.
#[derive(Clone, Copy, Debug)]
struct CredShape {
    encrypted_key: bool,
    unencrypted_key: bool,
    adding: bool,
    kind: Kind,
    source: Option<ProviderKind>,
    test: TestShape,
    /// A failed Test left "What the CLI printed" to open.
    cli_text: bool,
}

/// The credential form's Tab order: every control it draws, in visual order (name, type, source, login name, optional
/// host scope, the secret or the password manager's fields and Test, checkboxes, Cancel, Save).
/// Tab wraps from the last stop to the first.
fn cred_tab_order(s: &CredShape) -> Vec<CredStop> {
    let mut v = vec![CredStop::Name];
    if s.adding {
        v.extend([
            CredStop::Kind(Kind::Password),
            CredStop::Kind(Kind::SshPrivateKey),
            CredStop::Source(None),
            CredStop::Source(Some(ProviderKind::OnePassword)),
            CredStop::Source(Some(ProviderKind::Bitwarden)),
            CredStop::Source(Some(ProviderKind::KeePassXc)),
        ]);
    }
    if s.adding || s.kind == Kind::Password {
        v.push(CredStop::LoginName);
    }
    match s.source.filter(|_| s.adding) {
        Some(_) if s.kind == Kind::SshPrivateKey => v.push(CredStop::Fingerprint),
        None if s.kind == Kind::SshPrivateKey => {
            v.extend([CredStop::KeyContent, CredStop::PickKey]);
            if !s.unencrypted_key {
                v.extend([CredStop::Secret, CredStop::RevealKeyPassword]);
            }
            if s.encrypted_key {
                v.push(CredStop::Remember);
            }
        }
        None => v.push(CredStop::Secret),
        Some(k) => {
            match k {
                ProviderKind::OnePassword => v.push(CredStop::OpRef),
                ProviderKind::Bitwarden => v.push(CredStop::BwId),
                ProviderKind::KeePassXc => {
                    v.extend([CredStop::KpDb, CredStop::KpEntry, CredStop::KpPassword])
                }
            }
            match s.test {
                TestShape::Ready => v.push(CredStop::Test),
                TestShape::Running => v.push(CredStop::CancelTest),
                TestShape::Confirm => v.extend([CredStop::Trust, CredStop::DontRun]),
            }
            if s.cli_text {
                v.push(CredStop::CliText);
            }
        }
    }
    if s.adding {
        v.push(CredStop::Presence);
    }
    v.extend([CredStop::Cancel, CredStop::Save]);
    v
}

impl Form {
    fn reset_source(&mut self, cx: &mut Context<CredentialsView>) {
        self.key_task = None;
        self.imported = None;
        self.remember = false;
        self.fingerprint.update(cx, |t, cx| t.set_text("", cx));
        for field in [&self.secret, &self.ext.kp_password].into_iter() {
            field.update(cx, |t, cx| t.clear(cx));
        }
        if let Some(c) = self.test_cancel.take() {
            c.cancel();
        }
        self.test = TestState::Idle;
        self._test = None;
        self.error = None;
    }

    fn shape(&self) -> CredShape {
        CredShape {
            encrypted_key: self.imported.as_ref().is_some_and(|key| key.encrypted),
            unencrypted_key: self.imported.as_ref().is_some_and(|key| !key.encrypted),
            adding: matches!(self.mode, FormMode::Add),
            kind: self.kind,
            source: self.source,
            test: match self.test {
                TestState::Running => TestShape::Running,
                TestState::Confirm { .. } => TestShape::Confirm,
                TestState::Idle | TestState::Done(_) => TestShape::Ready,
            },
            cli_text: matches!(&self.test, TestState::Done(Err(e)) if e.cli_text.is_some()),
        }
    }

    /// The focus handle of `stop`: a field's own, or one the form keeps for a chip, checkbox or button.
    fn stop_handle(&self, stop: CredStop, cx: &App) -> FocusHandle {
        match stop {
            CredStop::Fingerprint => self.fingerprint.focus_handle(cx),
            CredStop::Name => self.label.focus_handle(cx),
            CredStop::LoginName => self.username.focus_handle(cx),
            CredStop::Secret => self.secret.focus_handle(cx),
            CredStop::OpRef => self.ext.op_ref.focus_handle(cx),
            CredStop::BwId => self.ext.bw_id.focus_handle(cx),
            CredStop::KpDb => self.ext.kp_db.focus_handle(cx),
            CredStop::KpEntry => self.ext.kp_entry.focus_handle(cx),
            CredStop::KpPassword => self.ext.kp_password.focus_handle(cx),
            _ => {
                let mut stops = self.stops.borrow_mut();
                if let Some((_, h)) = stops.iter().find(|(s, _)| *s == stop) {
                    return h.clone();
                }
                let h = cx.focus_handle().tab_stop(true);
                stops.push((stop, h.clone()));
                h
            }
        }
    }

    /// Whether the keyboard is in one of the form's text or secret fields.
    fn field_focused(&self, window: &Window, cx: &App) -> bool {
        [
            &self.fingerprint.focus_handle(cx),
            &self.label.focus_handle(cx),
            &self.username.focus_handle(cx),
            &self.ext.op_ref.focus_handle(cx),
            &self.ext.bw_id.focus_handle(cx),
            &self.ext.kp_db.focus_handle(cx),
            &self.ext.kp_entry.focus_handle(cx),
        ]
        .iter()
        .any(|h| h.is_focused(window))
            || [&self.secret, &self.ext.kp_password]
                .into_iter()
                .any(|e| e.focus_handle(cx).is_focused(window))
    }

    fn refresh_placeholders(&self, cx: &mut Context<CredentialsView>) {
        let fields = [
            (
                &self.label,
                text(
                    cx,
                    "credentials-placeholder-name",
                    "e.g. Lab admin, Core switches (RADIUS)",
                ),
            ),
            (
                &self.username,
                text(cx, "credentials-placeholder-login", "username"),
            ),
            (
                &self.ext.bw_id,
                text(
                    cx,
                    "credentials-placeholder-bw",
                    "item id (UUID) from `bw list items --search <name>`",
                ),
            ),
            (&self.ext.kp_db, kdbx_placeholder(cx)),
            (
                &self.ext.kp_entry,
                text(
                    cx,
                    "credentials-placeholder-entry",
                    "entry path in the database, e.g. Network/core-switch",
                ),
            ),
        ];
        for (field, placeholder) in fields {
            field.update(cx, |input, cx| {
                if input.set_placeholder(&placeholder) {
                    cx.notify();
                }
            });
        }

        let (key, fallback) = match self.mode {
            FormMode::Add if self.kind == Kind::SshPrivateKey => (
                "credentials-key-optional",
                "Leave blank to enter at connection time",
            ),
            FormMode::Add => ("credentials-placeholder-secret", "Enter password"),
            FormMode::Edit { .. } if self.kind == Kind::KeyPassphrase => (
                "credentials-keep-passphrase",
                "Leave blank to keep the current passphrase",
            ),
            FormMode::Edit { .. } => (
                "credentials-keep-password",
                "Leave blank to keep the current password",
            ),
        };
        self.secret.update(cx, |input, cx| {
            input.reserve_reveal_space(self.kind == Kind::SshPrivateKey, cx)
        });
        for (field, placeholder) in [
            (&self.secret, text(cx, key, fallback)),
            (
                &self.ext.kp_password,
                text(
                    cx,
                    "credentials-placeholder-kp-password",
                    "only for Test: used once, never stored",
                ),
            ),
        ] {
            field.update(cx, |input, cx| {
                if input.set_placeholder(placeholder) {
                    cx.notify();
                }
            });
        }
    }

    /// Stops a running Test and wipes every secret field.
    fn discard(self, cx: &mut Context<CredentialsView>) {
        if let Some(c) = &self.test_cancel {
            c.cancel();
        }
        for f in [&self.secret, &self.ext.kp_password].into_iter() {
            f.update(cx, |t, cx| t.clear(cx));
        }
    }

    /// The reference typed for the chosen provider, validated (a KeePassXC database must exist).
    fn external_ref(&self, cx: &App) -> Result<Option<ExternalRef>, Message> {
        let text = |e: &Entity<TextInput>| e.read(cx).text().trim().to_string();
        let r = match self.source {
            None => return Ok(None),
            Some(ProviderKind::OnePassword) => ExternalRef::OnePassword {
                item_ref: text(&self.ext.op_ref),
            },
            Some(ProviderKind::Bitwarden) => ExternalRef::Bitwarden {
                item_id: text(&self.ext.bw_id),
                field: BitwardenField::Password,
            },
            Some(ProviderKind::KeePassXc) => ExternalRef::KeePassXc {
                database_path: PathBuf::from(expand_home(&text(&self.ext.kp_db))),
                entry_path: text(&self.ext.kp_entry),
            },
        };
        r.validate().map_err(|error| match (&r, &error) {
            (ExternalRef::OnePassword { .. }, VaultError::Invalid(_)) => message!(
                "reference-invalid-op",
                "Enter a 1Password reference like op://vault/item/field, with no control characters and at most 512 characters."
            ),
            (ExternalRef::Bitwarden { .. }, VaultError::Invalid(_)) => message!(
                "reference-invalid-bw",
                "Enter a Bitwarden item UUID, such as 0b2c5f3e-1a2b-4c3d-9e8f-0123456789ab. Use `bw list items` to find it."
            ),
            (ExternalRef::KeePassXc { database_path, .. }, VaultError::Invalid(_)) => {
                if r.validate_syntax().is_ok() {
                    let name = database_path.file_name().unwrap_or_default().to_string_lossy();
                    message!("reference-missing-kp", "The KeePassXC database %name% doesn't exist or isn't a file.", "%name%" => name.as_ref())
                } else {
                    message!("reference-invalid-kp", "Enter an absolute path to a .kdbx database and an entry path such as Network/core-switch. The entry must not start with a hyphen or contain control characters.")
                }
            }
            _ => vault_test_message(&error),
        })?;
        Ok(Some(r))
    }
}

/// `~/x` → the home directory joined with `x` (the user typed a path, not a shell word: nothing else is expanded).
fn expand_home(p: &str) -> String {
    match (p.strip_prefix("~/").or(p.strip_prefix("~\\")), dirs_home()) {
        (Some(rest), Some(home)) => home.join(rest).to_string_lossy().into_owned(),
        _ => p.to_string(),
    }
}

fn dirs_home() -> Option<PathBuf> {
    crate::platform::home_dir()
}

/// One line about how each provider unlocks, shown under the source chips.
fn provider_note(kind: ProviderKind, cx: &App) -> String {
    if !external::SUPPORTED {
        return providers_unsupported().render(cx);
    }
    match kind {
        ProviderKind::OnePassword => message!(
            "provider-op",
            "Read with the 1Password CLI (op) when a session connects. Turn on Settings > Developer > Integrate with 1Password CLI; the 1Password app asks for Touch ID / Windows Hello. JettyTerm never sees your 1Password password."
        ),
        ProviderKind::Bitwarden => {
            message!("provider-bw", "Read with the Bitwarden CLI (bw). Run `bw unlock` in a terminal and start JettyTerm from that shell; JettyTerm never asks for your master password. %status%", "%status%" =>
            if external::launch_session_present() {
                message!("provider-bw-unlocked", "An unlocked session (BW_SESSION) was present when JettyTerm started; only bw receives it.")
            } else {
                message!("provider-bw-locked", "No BW_SESSION when JettyTerm started, so Bitwarden counts as locked.")
            })
        }
        ProviderKind::KeePassXc => message!(
            "provider-kp",
            "Read with keepassxc-cli. The database password is asked each time it's needed, goes straight to keepassxc-cli and is never stored. Databases that need a key file or hardware key aren't supported yet."
        ),
    }
    .render(cx)
}

fn providers_unsupported() -> Message {
    message!(
        "providers-unsupported",
        "Password managers as credential sources are not available on Windows yet: JettyTerm can't yet stop a CLI together with the helpers it starts there."
    )
}

fn kdbx_placeholder(cx: &App) -> String {
    if cfg!(windows) {
        text(
            cx,
            "credentials-placeholder-kp-win",
            r"e.g. C:\Users\you\Documents\Passwords.kdbx",
        )
    } else if cfg!(target_os = "macos") {
        text(
            cx,
            "credentials-placeholder-kp-mac",
            "e.g. ~/Documents/Passwords.kdbx (absolute path or ~/)",
        )
    } else {
        text(
            cx,
            "credentials-placeholder-kp-unix",
            "e.g. ~/Passwords.kdbx (absolute path or ~/)",
        )
    }
}

enum PasswordDisplay {
    Loading,
    Visible(Secret),
}

enum StoreProgress {
    Inline(Message),
    ReadingDetails { slow: bool },
}

pub struct CredentialsView {
    /// The page's scroll position and scrollbar (BUG-110).
    pub(crate) scroll: crate::page_scroll::PageScroll,
    card_columns: u16,
    store: Result<Store, String>,
    /// credential id → number of saved sessions that reference it.
    usage: HashMap<String, usize>,
    form: Option<Form>,
    form_locale_revision: Option<u64>,
    confirm_delete: Option<String>,
    password_display: Option<(String, PasswordDisplay)>,
    password_display_task: Option<Task<()>>,
    /// A secret-store operation is running on the vault thread (BUG-019). Store actions wait while it is set.
    busy: Option<StoreProgress>,
    _job: Option<Task<()>>,
    /// Linux without a Secret Service provider: why nothing can be stored (never a plaintext fallback).
    keyring_problem: Option<String>,
    focus: FocusHandle,
    _probe: Option<Task<()>>,
}

impl EventEmitter<CredentialsEvent> for CredentialsView {}

impl Focusable for CredentialsView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// Opens the profile's credential index, backed by this platform's secret store.
pub fn open_store() -> Result<Store, String> {
    // Demo mode (screenshots, UI tests): a throw-away index and an in-memory secret store, so the real
    // keychain is never touched. The memory store lives for the whole process.
    if std::env::var_os("MYXTERM_DEMO").is_some() {
        use std::sync::{Arc, OnceLock};
        static DEMO: OnceLock<Arc<jettyterm_vault::MemoryStore>> = OnceLock::new();
        let mem = DEMO
            .get_or_init(|| Arc::new(jettyterm_vault::MemoryStore::default()))
            .clone();
        let path = std::env::temp_dir()
            .join(format!("jettyterm-demo-{}", std::process::id()))
            .join(jettyterm_sessions::PROFILE_DB_FILE);
        return CredentialStore::load(path, Box::new(mem) as Box<dyn SecretStore>)
            .map_err(|e| e.to_string());
    }
    jettyterm_vault::open_device_store().map_err(|e| e.to_string())
}

/// Ids and labels for pickers (never touches the keychain).
pub fn labels() -> Vec<(String, String)> {
    open_store()
        .map(|s| {
            s.list()
                .iter()
                .map(|e| (e.id.clone(), e.label.clone()))
                .collect()
        })
        .unwrap_or_default()
}

impl CredentialsView {
    pub fn new(usage: HashMap<String, usize>, cx: &mut Context<Self>) -> CredentialsView {
        // Linux: ask the session bus for a Secret Service provider off the UI thread, so a desktop without one gets
        // a clear message before anyone types a password (macOS and Windows always have their store).
        let probe =
            (cfg!(target_os = "linux") && std::env::var_os("MYXTERM_DEMO").is_none()).then(|| {
                let work = cx
                    .background_executor()
                    .spawn(async { jettyterm_vault::probe_platform_store() });
                cx.spawn(async move |this, cx| {
                    let r = work.await;
                    let _ = this.update(cx, |v, cx| {
                        v.keyring_problem = r.err().map(|e| e.to_string());
                        cx.notify();
                    });
                })
            });
        CredentialsView {
            scroll: crate::page_scroll::PageScroll::new(),
            card_columns: 1,
            store: open_store(),
            usage,
            form: None,
            form_locale_revision: None,
            confirm_delete: None,
            password_display: None,
            password_display_task: None,
            busy: None,
            _job: None,
            keyring_problem: None,
            focus: cx.focus_handle(),
            _probe: probe,
        }
    }

    /// The "used by N sessions" count of credential `id`, as the tab shows it.
    #[cfg(test)]
    pub(crate) fn used_by(&self, id: &str) -> usize {
        self.usage.get(id).copied().unwrap_or(0)
    }

    /// Re-reads the index (a credential was added elsewhere, e.g. "Remember this password") and the usage counts.
    pub fn reload(&mut self, usage: HashMap<String, usize>, cx: &mut Context<Self>) {
        self.store = open_store();
        self.usage = usage;
        cx.notify();
    }

    /// Runs `job` with a freshly opened store on the vault thread, never on the UI thread (BUG-019: RC1 froze in
    /// `SecItemAdd`). While it runs, the store's buttons wait. Editing shows a status only after
    /// [`crate::vault_io::STORE_TIMEOUT`], when the job keeps waiting. `done`
    /// gets the outcome on the UI thread, after the index was re-read. One job at a time; writes are serialized with
    /// "Remember this password". Nothing falls back to another store (ADR-0008).
    fn store_job<T: Send + 'static>(
        &mut self,
        busy: StoreProgress,
        job: impl FnOnce(&mut Store) -> Result<T, String> + Send + 'static,
        done: impl FnOnce(&mut Self, Result<T, String>, &mut Window, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy.is_some() {
            return;
        }
        let reading_details = matches!(busy, StoreProgress::ReadingDetails { .. });
        self.busy = Some(busy);
        let rx = crate::vault_io::spawn(move || {
            let _one_at_a_time = crate::vault_io::write_lock();
            let mut store = open_store()?;
            job(&mut store)
        });
        self._job = Some(cx.spawn_in(window, async move |this, cx| {
            let timer = cx
                .background_executor()
                .timer(crate::vault_io::STORE_TIMEOUT);
            let result = match crate::vault_io::first_or_late(rx, timer).await {
                crate::vault_io::Waited::Done(r) => r,
                crate::vault_io::Waited::Late(rx) => {
                    let _ = this.update(cx, |v, cx| {
                        v.busy = Some(if reading_details {
                            StoreProgress::ReadingDetails { slow: true }
                        } else {
                            StoreProgress::Inline(slow_store_message())
                        });
                        cx.notify();
                    });
                    rx.await.ok()
                }
            };
            let result = result.unwrap_or_else(|| Err(crate::vault_io::LOST.to_string()));
            let _ = this.update_in(cx, |v, window, cx| {
                v.busy = None;
                v._job = None;
                // Another write may have changed the index too (a remembered password): re-read it, keeping the
                // confirmed password-manager programs.
                v.reload_index();
                done(v, result, window, cx);
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Re-reads the index (no keychain access), keeping this view's providers (confirmed programs).
    fn reload_index(&mut self) {
        let providers = self.store.as_ref().ok().map(|s| s.providers().clone());
        self.store = open_store().map(|s| match providers {
            Some(p) => s.with_providers(p),
            None => s,
        });
    }

    /// Whether a secret-store operation is running (the form's Save and the rows' buttons wait).
    fn is_busy(&self) -> bool {
        self.busy.is_some()
    }

    pub fn set_usage(&mut self, usage: HashMap<String, usize>, cx: &mut Context<Self>) {
        self.usage = usage;
        cx.notify();
    }

    fn field(mono: bool, cx: &mut Context<Self>) -> Entity<TextInput> {
        cx.new(|cx| {
            let t = TextInput::new("", "", cx).max_len(256);
            if mono { t.mono() } else { t }
        })
    }

    /// A password or passphrase field: a wiped fixed buffer, never a `String` (BUG-074).
    fn secret_field(cx: &mut Context<Self>) -> Entity<SecureInput> {
        cx.new(|cx| SecureInput::new("", cx))
    }

    fn external_fields(cx: &mut Context<Self>) -> ExternalFields {
        let wide = |placeholder: &str, max: usize, cx: &mut Context<Self>| {
            cx.new(|cx| {
                TextInput::new(placeholder, "", cx)
                    .mono()
                    .first_line_paste()
                    .max_len(max)
            })
        };
        ExternalFields {
            op_ref: wide("op://vault/item/password", 512, cx),
            bw_id: wide("", 36, cx),
            kp_db: wide("", 1024, cx),
            kp_entry: wide("", 512, cx),
            kp_password: Self::secret_field(cx),
        }
    }

    fn open_add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_busy() {
            self.open_form(None, window, cx);
        }
    }

    fn open_form(
        &mut self,
        credential: Option<Credential>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (mode, kind, label, username) = match credential {
            Some(c) => (
                FormMode::Edit { id: c.id },
                c.kind,
                c.label,
                c.username.unwrap_or_default(),
            ),
            None => (FormMode::Add, Kind::Password, String::new(), String::new()),
        };
        let form = Form {
            imported: None,
            key_task: None,
            remember: false,
            fingerprint: cx.new(|cx| {
                TextInput::new("SHA256:…", "", cx)
                    .mono()
                    .first_line_paste()
                    .max_len(256)
            }),
            mode,
            label: Self::field(false, cx),
            username: Self::field(true, cx),
            secret: Self::secret_field(cx),
            kind,
            presence: false,
            source: None,
            ext: Self::external_fields(cx),
            test: TestState::Idle,
            show_cli: false,
            test_cancel: None,
            _test: None,
            error: None,
            stops: RefCell::default(),
        };
        form.label
            .update(cx, |input, cx| input.set_text(&label, cx));
        form.username
            .update(cx, |input, cx| input.set_text(&username, cx));
        if let Some(old) = self.form.take() {
            old.discard(cx);
        }
        window.focus(&form.label.focus_handle(cx), cx);
        self.form = Some(form);
        self.form_locale_revision = None;
        cx.notify();
    }

    fn open_edit(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_busy() || self.form.is_some() || self.password_display.is_some() {
            return;
        }
        self.store_job(
            StoreProgress::ReadingDetails { slow: false },
            move |s| s.details(&id).map_err(|e| e.to_string()),
            |view, result, window, cx| match result {
                Ok(credential) => view.open_form(Some(credential), window, cx),
                Err(error) => notify(
                    ToastLevel::Error,
                    message!("read-details-failed", "Could not read credential details: %error%", "%error%" => operation_error(error)),
                    cx,
                ),
            },
            window,
            cx,
        );
    }

    /// The credential fields shared by both storage choices (name, type, login and presence).
    fn credential_from(form: &Form, cx: &App) -> Result<Credential, Message> {
        let text = |e: &Entity<TextInput>| e.read(cx).text().trim().to_string();
        let label = text(&form.label);
        if label.is_empty() {
            return Err(message!("name-required", "Give the credential a name."));
        }
        let username = text(&form.username);
        if username.is_empty() {
            return Err(message!("username-required", "Enter a user name."));
        }
        Ok(Credential {
            id: String::new(),
            label,
            username: Some(username),
            kind: form.kind,
            hosts: Vec::new(),
            require_presence: form.presence,
            source: None,
            allow_unencrypted: false,
        })
    }

    /// Saves a credential whose secret lives in a password manager (nothing is fetched here).
    fn submit_external(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.form.as_mut() else {
            return;
        };
        let cred = match Self::credential_from(form, cx).and_then(|mut cred| {
            cred.source = form.external_ref(cx)?;
            Ok(cred)
        }) {
            Ok(c) => c,
            Err(e) => {
                form.error = Some(e);
                cx.notify();
                return;
            }
        };
        form.error = None;
        let provider = cred.source.as_ref().map(ExternalRef::kind);
        let label = cred.label.clone();
        self.store_job(
            StoreProgress::Inline(message!("saving-reference", "Saving “%label%”…", "%label%" => label.as_str())),
            move |store| {
                let id = store.add_external(cred).map_err(|e| e.to_string())?;
                if let Ok(c) = store.details(&id) {
                    crate::vault_io::remember_details(&c);
                }
                Ok(())
            },
            move |v, r, window, cx| match r {
                Ok(()) => {
                    if let Some(f) = v.form.take() {
                        f.discard(cx);
                    }
                    notify(ToastLevel::Success, message!("saved-reference", "Saved “%label%”. The secret stays in %provider% and is fetched only when a session connects.", "%label%" => label, "%provider%" =>
                        provider.map_or_else(|| message!("provider-generic", "the password manager"), |p| p.name().into())), cx);
                    cx.emit(CredentialsEvent::Changed);
                    window.focus(&v.focus, cx);
                }
                Err(e) => v.fail_form(message!("save-failed", "Not saved: %error%.", "%error%" => operation_error(e)), cx),
            },
            window,
            cx,
        );
    }

    /// A failed save: shown on the form if it is still open, otherwise sent to the workspace.
    fn fail_form(&mut self, msg: Message, cx: &mut Context<Self>) {
        match self.form.as_mut() {
            Some(f) => f.error = Some(msg),
            None => notify(ToastLevel::Error, msg, cx),
        }
    }

    /// Test: is the program the confirmed one, is it installed, does fetching work? Nothing runs before the user
    /// has confirmed the program (path and owner). The run is queued on the provider's worker thread; the result
    /// says only that a value was received (DES-005 §8.1: never the value or its length).
    fn run_test(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.form.as_mut() else {
            return;
        };
        let Ok(store) = self.store.as_ref() else {
            return;
        };
        if matches!(form.test, TestState::Running) {
            return;
        }
        form.show_cli = false;
        if !external::SUPPORTED {
            form.test = TestState::Done(Err(TestError::plain(providers_unsupported())));
            cx.notify();
            return;
        }
        let r = match form.external_ref(cx) {
            Ok(Some(r)) => r,
            Ok(None) => return,
            Err(e) => {
                form.test = TestState::Done(Err(TestError::plain(e)));
                cx.notify();
                return;
            }
        };
        if r.kind() == ProviderKind::KeePassXc && form.ext.kp_password.read(cx).is_empty() {
            form.test = TestState::Done(Err(TestError::plain(message!(
                "test-password-required",
                "Enter the database password to test."
            ))));
            cx.notify();
            return;
        }
        let kind = r.kind();
        // The confirmed program lives in the OS store: read it on the vault thread (BUG-019), into the same providers
        // this view's store uses.
        let providers = store.providers().clone();
        form.test = TestState::Running;
        let rx = crate::vault_io::spawn(move || {
            open_store().map(|s| s.with_providers(providers).provider_status(kind))
        });
        form._test = Some(cx.spawn(async move |this, cx| {
            let status = rx
                .await
                .unwrap_or_else(|_| Err(crate::vault_io::LOST.to_string()));
            let _ = this.update(cx, |v, cx| {
                if let Some(f) = v.form.as_mut() {
                    f.test = TestState::Idle;
                    f._test = None;
                }
                match status {
                    Ok(status) => v.after_provider_status(r, status, cx),
                    Err(e) => {
                        if let Some(f) = v.form.as_mut() {
                            f.test = TestState::Done(Err(TestError::plain(operation_error(e))));
                        }
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn after_provider_status(
        &mut self,
        r: ExternalRef,
        status: Result<ExecIdentity, VaultError>,
        cx: &mut Context<Self>,
    ) {
        let Some(form) = self.form.as_mut() else {
            return;
        };
        match status {
            Ok(_) => self.start_test(r, cx),
            Err(VaultError::Untrusted(u))
                if matches!(
                    u.problem,
                    TrustProblem::NotConfirmed | TrustProblem::Changed
                ) && u.found.is_some() =>
            {
                let u = *u;
                form.test = TestState::Confirm {
                    found: Box::new(u.found.expect("checked")),
                    previous: u.confirmed.map(Box::new),
                };
                cx.notify();
            }
            Err(e) => {
                let shown = match &e {
                    VaultError::Untrusted(u) => u.found.clone().or(u.confirmed.clone()),
                    _ => None,
                };
                form.test = TestState::Done(Err(TestError::from_vault(&e, shown.as_ref())));
                cx.notify();
            }
        }
    }

    /// The user confirmed the program on the card: remember it (OS keychain) and run the Test.
    fn confirm_and_test(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.form.as_mut() else {
            return;
        };
        let Ok(store) = self.store.as_ref() else {
            return;
        };
        let TestState::Confirm { found, .. } = &form.test else {
            return;
        };
        let found = (**found).clone();
        // Remembered in the OS store: written on the vault thread (BUG-019), into the same providers this view's
        // store uses.
        let providers = store.providers().clone();
        form.test = TestState::Running;
        let f2 = found.clone();
        let rx = crate::vault_io::spawn(move || {
            let _one_at_a_time = crate::vault_io::write_lock();
            open_store().and_then(|s| {
                s.with_providers(providers)
                    .confirm_provider(&f2)
                    .map_err(|e| e.to_string())
            })
        });
        form._test = Some(cx.spawn(async move |this, cx| {
            let r = rx
                .await
                .unwrap_or_else(|_| Err(crate::vault_io::LOST.to_string()));
            let _ = this.update(cx, |v, cx| {
                if let Some(f) = v.form.as_mut() {
                    f._test = None;
                    match r {
                        Ok(()) => {
                            f.test = TestState::Idle;
                            v.test_after_confirm(cx);
                        }
                        Err(e) => {
                            f.test = TestState::Done(Err(TestError {
                                message: operation_error(e),
                                program: Some(found.executed.display().to_string()),
                                cli_text: None,
                            }))
                        }
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn test_after_confirm(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.form.as_mut() else {
            return;
        };
        match form.external_ref(cx) {
            Ok(Some(r)) => self.start_test(r, cx),
            Ok(None) => {}
            Err(e) => {
                if let Some(f) = self.form.as_mut() {
                    f.test = TestState::Done(Err(TestError::plain(e)));
                }
                cx.notify();
            }
        }
    }

    fn start_test(&mut self, r: ExternalRef, cx: &mut Context<Self>) {
        let Some(form) = self.form.as_mut() else {
            return;
        };
        let Ok(store) = self.store.as_ref() else {
            return;
        };
        let program = store.providers().get(r.kind()).confirmed();
        // The KeePassXC password is taken out of the field now: one use, then wiped.
        let pw = form.ext.kp_password.update(cx, |t, cx| {
            t.take_with(cx, |s| Secret::from_slice(s.as_bytes()))
        });
        let unlock: Option<OwnedUnlockPrompt> = (r.kind() == ProviderKind::KeePassXc
            && !pw.is_empty())
        .then(|| {
            let once = std::sync::Mutex::new(Some(pw));
            Box::new(move |_: ProviderKind, _: &str| once.lock().ok()?.take()) as OwnedUnlockPrompt
        });
        let cancel = Cancel::new();
        let handle = store.fetch_queue().test(
            r,
            FetchOptions {
                timeout: external::DEFAULT_TIMEOUT,
                cancel: cancel.clone(),
                unlock,
            },
        );
        form.test_cancel = Some(cancel);
        form.test = TestState::Running;
        // The worker thread wakes this task when done: no UI-thread or shared-pool blocking.
        form._test = Some(cx.spawn(async move |this, cx| {
            let result = handle
                .result()
                .await
                .map(|rep| {
                    message!("test-ok", "OK, a secret was received. %cli% %version% at %path% (owner %owner%).",
                        "%cli%" => rep.version.identity.provider.cli_name(),
                        "%version%" => rep.version.version,
                        "%path%" => rep.version.identity.executed.display().to_string(),
                        "%owner%" => executable_owner(&rep.version.identity))
                })
                .map_err(|e| TestError::from_vault(&e, program.as_ref()));
            let _ = this.update(cx, |this, cx| {
                if let Some(f) = this.form.as_mut() {
                    f.test = TestState::Done(result);
                    f.test_cancel = None;
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn cancel_test(&mut self, cx: &mut Context<Self>) {
        if let Some(f) = self.form.as_mut() {
            if let Some(c) = f.test_cancel.take() {
                c.cancel();
            }
            f._test = None;
            f.test = TestState::Done(Err(TestError::plain(message!(
                "test-cancelled",
                "Test cancelled. If the password manager still shows a prompt, dismiss it: the request was abandoned."
            ))));
        }
        cx.notify();
    }

    fn pick_key(&mut self, cx: &mut Context<Self>) {
        let Some(f) = self.form.as_mut() else { return };
        let rx = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        f.key_task = Some(cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let _ = this.update(cx, |v, cx| v.import_key(&paths, cx));
        }));
    }

    fn import_key(&mut self, paths: &[PathBuf], cx: &mut Context<Self>) {
        let Some(f) = self.form.as_mut() else { return };
        if f.kind != Kind::SshPrivateKey || f.source.is_some() {
            return;
        }
        f.key_task = None;
        f.error = None;
        f.remember = false;
        if f.imported.take().is_some() {
            f.secret.update(cx, |input, cx| input.clear(cx));
        }
        cx.notify();
        let [path] = paths else {
            f.error = Some(message!("key-single", "Choose one private key file."));
            return;
        };
        let path = path.clone();
        let load = cx.background_spawn(async move { read_key(path) });
        f.key_task = Some(cx.spawn(async move |this, cx| {
            let result = load.await;
            let _ = this.update(cx, |v, cx| {
                if let Some(f) = v.form.as_mut() {
                    f.imported = result;
                    if f.imported.as_ref().is_some_and(|key| !key.encrypted) {
                        f.secret.update(cx, |input, cx| input.clear(cx));
                    }
                    f.error = f.imported.is_none().then(|| {
                        message!(
                            "key-invalid",
                            "Cannot read this key. Choose a supported SSH private key up to 64 KiB."
                        )
                    });
                    cx.notify();
                }
            });
        }));
    }

    fn submit_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use jettyterm_vault::SshKeyMaterial;
        let Some(f) = self.form.as_mut() else { return };
        let prepared = Self::credential_from(f, cx).and_then(|cred| {
            let material = if let Some(provider) = f.source {
                let fingerprint = agent_fingerprint(f.fingerprint.read(cx).text().as_ref())
                    .ok_or_else(|| {
                        message!(
                            "key-bad-fingerprint",
                            "Enter a complete SHA256 fingerprint from ssh-add -l."
                        )
                    })?;
                SshKeyMaterial {
                    key: None,
                    passphrase: None,
                    fingerprint,
                    algorithm: "agent".into(),
                    provider: Some(provider),
                }
            } else {
                let key = f
                    .imported
                    .as_ref()
                    .ok_or_else(|| message!("key-single", "Choose one private key file."))?;
                if let Some(why) = f.secret.read(cx).input_problem() {
                    return Err(again_text(why));
                }
                let passphrase = f.secret.update(cx, |t, cx| {
                    t.take_with(cx, |p| {
                        (!p.is_empty()).then(|| Secret::from_slice(p.as_bytes()))
                    })
                });
                if f.remember && passphrase.is_none() {
                    return Err(message!(
                        "key-missing-pass",
                        "Enter the passphrase to remember it."
                    ));
                }
                SshKeyMaterial {
                    key: Some(Secret::from_slice(key.bytes.expose())),
                    passphrase,
                    fingerprint: key.fingerprint.clone(),
                    algorithm: key.algorithm.clone(),
                    provider: None,
                }
            };
            Ok((cred, material))
        });
        let (cred, mut material) = match prepared {
            Ok(pair) => pair,
            Err(e) => {
                f.error = Some(e);
                cx.notify();
                return;
            }
        };
        f.error = None;
        let remember = f.remember;
        let label = cred.label.clone();
        self.store_job(
            StoreProgress::Inline(
                message!("saving-reference","Saving “%label%”…","%label%" => label.as_str()),
            ),
            move |store| {
                if let (Some(key), Some(pass)) = (&material.key, &material.passphrase)
                    && jettyterm_ssh::verify_private_key(key.expose(), Some(pass.expose())).is_err()
                {
                    return Ok(false);
                }
                if !remember {
                    material.passphrase = None;
                }
                let id = store
                    .add_ssh_key(cred, material)
                    .map_err(|e| e.to_string())?;
                if let Ok(c) = store.details(&id) {
                    crate::vault_io::remember_details(&c);
                }
                Ok(true)
            },
            move |v, r, window, cx| match r {
                Ok(false) => v.fail_form(
                    message!(
                        "key-bad-pass",
                        "Incorrect passphrase or invalid private key."
                    ),
                    cx,
                ),
                Ok(true) => v.saved(
                    Ok(()),
                    message!("key-saved","Saved SSH credential “%label%”.","%label%" => label),
                    None,
                    window,
                    cx,
                ),
                Err(e) => v.fail_form(
                    message!("save-failed","Not saved: %error%.","%error%" => operation_error(e)),
                    cx,
                ),
            },
            window,
            cx,
        );
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.form.as_mut() else {
            return;
        };
        if matches!(form.mode, FormMode::Add)
            && let Err(why) = index_writable()
        {
            form.error = Some(
                message!("index-read-only", "The credential list cannot be written: %error%", "%error%" => why),
            );
            cx.notify();
            return;
        }
        if matches!(form.mode, FormMode::Add) && form.kind == Kind::SshPrivateKey {
            if self.busy.is_none() && self.store.is_ok() {
                self.submit_key(window, cx);
            }
            return;
        }
        if matches!(form.mode, FormMode::Add) && form.source.is_some() {
            return self.submit_external(window, cx);
        }
        if self.busy.is_some() || self.store.is_err() {
            return;
        }
        let label = form.label.read(cx).text().trim().to_owned();
        if matches!(form.mode, FormMode::Edit { .. }) && label.is_empty() {
            form.error = Some(message!("name-required", "Give the credential a name."));
            window.focus(&form.label.focus_handle(cx), cx);
            cx.notify();
            return;
        }
        // Validate before clearing the inputs. The password leaves the field as a zeroizing secret.
        let password = form.secret.read(cx);
        let has_secret = !password.is_empty();
        let verdict = if let Some(problem) = password.input_problem() {
            Err(problem)
        } else if !has_secret && matches!(form.mode, FormMode::Add) {
            Err(crate::secure_input::Again::Empty)
        } else {
            Ok(())
        };
        let secret = form.secret.update(cx, |t, cx| {
            t.take_with(cx, |s| Secret::from_slice(s.as_bytes()))
        });
        if let Err(why) = verdict {
            // Nothing is written; the keyboard stays in the form, on the first secret field.
            form.error = Some(again_text(why));
            window.focus(&form.secret.focus_handle(cx), cx);
            cx.notify();
            return;
        }
        form.error = None;
        match form.mode {
            FormMode::Add => {
                let cred = match Self::credential_from(form, cx) {
                    Ok(c) => c,
                    Err(e) => {
                        form.error = Some(e);
                        cx.notify();
                        return;
                    }
                };
                let label = cred.label.clone();
                self.store_job(
                    StoreProgress::Inline(message!("saving-local", "Saving “%label%” in %store%…", "%label%" => label.as_str(), "%store%" => localized_store())),
                    move |s| {
                        let id = s.add(cred, &secret).map_err(|e| e.to_string())?;
                        if let Ok(c) = s.details(&id) {
                            crate::vault_io::remember_details(&c);
                        }
                        Ok(())
                    },
                    move |v, r, window, cx| {
                        v.saved(
                            r,
                            message!("saved-local", "Saved “%label%” in %store%.", "%label%" => label, "%store%" => localized_store()),
                            None,
                            window,
                            cx,
                        )
                    },
                    window,
                    cx,
                );
            }
            FormMode::Edit { ref id } => {
                let username = form.username.read(cx).text().trim().to_owned();
                let rotated = has_secret.then(|| id.clone());
                let id = id.clone();
                let saved_label = label.clone();
                self.store_job(
                    StoreProgress::Inline(message!("saving-edit", "Saving changes to “%label%”…", "%label%" => label.as_str())),
                    move |s| {
                        let mut credential = s.details(&id).map_err(|e| e.to_string())?;
                        credential.label = label;
                        if credential.kind == Kind::Password {
                            credential.username = (!username.is_empty()).then_some(username);
                        }
                        s.update_with_secret(&id, credential.clone(), has_secret.then_some(&secret))
                            .map_err(|e| e.to_string())?;
                        crate::vault_io::remember_details(&credential);
                        Ok(())
                    },
                    move |v, r, window, cx| {
                        v.saved(
                            r,
                            message!("saved-edit", "Updated “%label%”.", "%label%" => saved_label),
                            rotated,
                            window,
                            cx,
                        )
                    },
                    window,
                    cx,
                );
            }
        }
        cx.notify();
    }

    /// The outcome of Save: close the form and say where it went, or keep the form open with why it failed (its
    /// secret fields were already wiped; type them again). `rotated`: a new secret may be released again (it was
    /// rejected only as the old value).
    fn saved(
        &mut self,
        r: Result<(), String>,
        msg: Message,
        rotated: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match r {
            Ok(()) => {
                if let Some(id) = rotated {
                    crate::ssh_tab::clear_rejected(&id);
                }
                if let Some(f) = self.form.take() {
                    f.discard(cx);
                }
                notify(ToastLevel::Success, msg, cx);
                cx.emit(CredentialsEvent::Changed);
                window.focus(&self.focus, cx);
            }
            Err(e) => self.fail_form(
                message!("save-retry", "Not saved: %error%. Nothing was written anywhere else; type the secret again to retry.", "%error%" => operation_error(e)),
                cx,
            ),
        }
    }

    fn delete(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_busy() {
            return;
        }
        if self.confirm_delete.as_deref() != Some(id) {
            self.confirm_delete = Some(id.to_string());
            cx.notify();
            return;
        }
        self.confirm_delete = None;
        let label = self
            .store
            .as_ref()
            .ok()
            .and_then(|s| s.get(id))
            .map_or_else(|| id.to_string(), |r| r.label.clone());
        let id = id.to_string();
        self.store_job(
            StoreProgress::Inline(message!("deleting", "Removing “%label%” from %store%…", "%label%" => label.as_str(), "%store%" => localized_store())),
            move |s| {
                let gone = s.delete(&id).map_err(|e| e.to_string())?;
                crate::vault_io::forget_details(&id);
                Ok(gone)
            },
            move |_, r, _, cx| {
                match r {
                    Ok(true) => {
                        notify(ToastLevel::Success, message!("deleted", "Forgot “%label%”: the secret was removed from %store%. Sessions that used it ask for the password again.", "%label%" => label, "%store%" => localized_store()), cx)
                    }
                    Ok(false) => notify(ToastLevel::Info, message!("already-deleted", "Already gone."), cx),
                    Err(e) => {
                        notify(ToastLevel::Error, message!("delete-failed", "Couldn't forget “%label%”: %error%", "%label%" => label, "%error%" => operation_error(e)), cx)
                    }
                }
                cx.emit(CredentialsEvent::Changed);
            },
            window,
            cx,
        );
    }

    fn show_password(
        &mut self,
        id: String,
        label: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.password_display.is_some() || self.form.is_some() || self.busy.is_some() {
            return;
        }
        self.password_display = Some((label, PasswordDisplay::Loading));
        window.focus(&self.focus, cx);
        let read = crate::vault_io::spawn(move || {
            let store = open_store().ok()?;
            let password = store.password_for_display(&id).ok()?;
            std::str::from_utf8(password.expose()).ok()?;
            Some(password)
        });
        self.password_display_task = Some(cx.spawn_in(window, async move |this, cx| {
            let password = read.await.ok().flatten();
            let shown = this
                .update(cx, |view, cx| {
                    let Some((_, state)) = view.password_display.as_mut() else {
                        return false;
                    };
                    if let Some(password) = password {
                        *state = PasswordDisplay::Visible(password);
                        cx.notify();
                        true
                    } else {
                        view.clear_password_display(cx);
                        notify(
                            ToastLevel::Error,
                            message!("show-password-failed", "Could not read the saved password."),
                            cx,
                        );
                        false
                    }
                })
                .unwrap_or(false);
            if shown {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(15))
                    .await;
                let _ = this.update(cx, |view, cx| view.clear_password_display(cx));
            }
        }));
        cx.notify();
    }

    pub(crate) fn clear_password_display(&mut self, cx: &mut Context<Self>) {
        if self.password_display.take().is_some() {
            self.password_display_task = None;
            cx.notify();
        }
    }

    fn password_dialog(
        &self,
        label: &str,
        state: &PasswordDisplay,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let title = text(cx, "credentials-show-password", "Show password");
        let value = match state {
            PasswordDisplay::Loading => {
                text(cx, "credentials-reading-password", "Reading password…")
            }
            PasswordDisplay::Visible(secret) => std::str::from_utf8(secret.expose())
                .unwrap_or_default()
                .to_owned(),
        };
        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(crate::theme::scrim())
            .occlude()
            .child(
                div()
                    .id("credential-password-dialog")
                    .track_focus(&self.focus)
                    .role(gpui::Role::Dialog)
                    .aria_label(title.clone())
                    .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                        if matches!(ev.keystroke.key.as_str(), "escape" | "enter") {
                            this.clear_password_display(cx);
                            cx.stop_propagation();
                        }
                    }))
                    .w(px(480.0))
                    .max_w(gpui::relative(0.92))
                    .max_h(gpui::relative(0.9))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .p_4()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(c(color::SEPARATOR))
                    .bg(c(color::SURFACE))
                    .text_color(c(color::TEXT))
                    .shadow(crate::theme::elevation(3))
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                    .child(
                        div()
                            .text_color(c(color::TEXT_SECONDARY))
                            .child(label.to_owned()),
                    )
                    .child(
                        div()
                            .id("credential-password-value")
                            .overflow_x_scroll()
                            .p_2()
                            .bg(c(color::TERMINAL))
                            .child(value),
                    )
                    .child(
                        div().flex().justify_end().child(
                            Workspace::button(
                                "cred-hide-password",
                                "eye-off",
                                text(cx, "credentials-hide-password", "Hide password"),
                                false,
                            )
                            .on_click(
                                cx.listener(|this, _, _, cx| this.clear_password_display(cx)),
                            ),
                        ),
                    ),
            )
    }

    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.form.as_ref() else {
            return;
        };
        // On a focused chip, checkbox or button GPUI clicks it on key-up; the key-down must not also submit.
        let on_control = !form.field_focused(window, cx)
            && cred_tab_order(&form.shape())
                .into_iter()
                .any(|s| form.stop_handle(s, cx).is_focused(window));
        let m = &ev.keystroke.modifiers;
        match ev.keystroke.key.as_str() {
            "escape" => {
                if let Some(f) = self.form.take() {
                    f.discard(cx);
                }
                window.focus(&self.focus, cx);
            }
            "enter" if !on_control => self.submit(window, cx),
            // Inside a field the app's Tab binding is off, so the key arrives here (BUG-077).
            "tab" if !(m.control || m.alt || m.platform) => {
                self.move_form_focus(!m.shift, window, cx)
            }
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// Tab (`forward`) / Shift+Tab: the next stop of [`cred_tab_order`], wrapping within the form (BUG-077).
    fn move_form_focus(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.form.as_ref() else {
            return;
        };
        let order = cred_tab_order(&form.shape());
        let at = order
            .iter()
            .position(|s| form.stop_handle(*s, cx).is_focused(window));
        let Some(next) = crate::session_editor::step(order.len(), at, forward).map(|i| order[i])
        else {
            return;
        };
        window.focus(&form.stop_handle(next, cx), cx);
    }

    /// The Test row: button, status, the confirmation card and the separate CLI text.
    fn test_view(&self, form: &Form, k: ProviderKind, cx: &mut Context<Self>) -> gpui::AnyElement {
        let caption = |text: String, col: u32| {
            div()
                .text_size(px(size::CAPTION))
                .text_color(c(col))
                .child(text)
        };
        let running = matches!(form.test, TestState::Running);
        let mut col = div().flex().flex_col().gap_2();
        let mut line = div().flex().items_center().gap_3();
        line = if running {
            line.child(
                Workspace::button(
                    "cred-test-cancel",
                    "close",
                    text(cx, "credentials-cancel-test", "Cancel test"),
                    false,
                )
                .track_focus(&form.stop_handle(CredStop::CancelTest, cx))
                .h(px(28.0))
                .on_click(cx.listener(|this, _, _, cx| this.cancel_test(cx))),
            )
        } else if !matches!(form.test, TestState::Confirm { .. }) {
            line.child(
                Workspace::button(
                    "cred-test",
                    "bolt",
                    text(cx, "credentials-test", "Test"),
                    false,
                )
                .track_focus(&form.stop_handle(CredStop::Test, cx))
                .h(px(28.0))
                .on_click(cx.listener(|this, _, _, cx| this.run_test(cx))),
            )
        } else {
            line
        };
        let (status_color, status): (u32, String) = match &form.test {
            TestState::Idle => (
                color::TEXT_TERTIARY,
                text(cx, "credentials-test-idle", "Shows which program will run, then fetches the secret once. The value is never shown."),
            ),
            TestState::Confirm { .. } => (color::WARN, message!("test-confirm", "Confirm the %provider% program first.", "%provider%" => k.name()).render(cx)),
            TestState::Running => (
                color::TEXT_SECONDARY,
                message!("test-running", "Testing… %provider% may ask you to confirm.", "%provider%" => k.name()).render(cx),
            ),
            TestState::Done(Ok(m)) => (color::OK, m.render(cx)),
            TestState::Done(Err(e)) => (color::ERROR, e.message.render(cx)),
        };
        line = line.child(
            div()
                .flex_1()
                .min_w_0()
                .child(caption(status, status_color)),
        );
        col = col.child(line);
        match &form.test {
            TestState::Confirm { found, previous } => {
                let kv = |key: String, value: String| {
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            div()
                                .w(px(80.0))
                                .flex_none()
                                .text_color(c(color::TEXT_TERTIARY))
                                .child(key),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .font_family(crate::theme::MONO_FONT)
                                .text_color(c(color::TEXT))
                                .child(value),
                        )
                };
                let headline = if previous.is_some() {
                    message!("confirm-changed", "This %provider% program changed since you confirmed it. Run it?", "%provider%" => k.name()).render(cx)
                } else {
                    message!("confirm-run", "Run this program for %provider%?", "%provider%" => k.name()).render(cx)
                };
                let mut card = div()
                    .p_3()
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(c(color::WARN))
                    .bg(c(color::SURFACE))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .text_size(px(size::UI_SECONDARY))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c(color::TEXT))
                            .child(headline),
                    )
                    .child(kv(text(cx, "credentials-exec-program", "Program"), found.canonical.display().to_string()))
                    .when(found.found_at != found.canonical, |d| {
                        d.child(kv(
                            text(cx, "credentials-exec-found-at", "Found at"),
                            message!("exec-location", "%path% (%location%)", "%path%" => found.found_at.display().to_string(), "%location%" =>
                                if found.standard_dir {
                                    message!("exec-standard-dir", "standard install folder")
                                } else {
                                    message!("exec-path-dir", "on PATH")
                                }).render(cx),
                        ))
                    })
                    .child(kv(text(cx, "credentials-exec-owner", "Owner"), executable_owner(found).render(cx)));
                if let Some(prev) = previous {
                    card = card.child(kv(
                        text(cx, "credentials-exec-previous", "Was"),
                        message!("exec-file-size", "%path% (%size% bytes)", "%path%" => prev.canonical.display().to_string(), "%size%" => prev.size.to_string()).render(cx),
                    ));
                }
                card = card
                    .child(caption(
                        message!("confirm-security", "%receives% Only confirm a program you installed yourself. JettyTerm remembers this choice in %store% and asks again if the file changes.", "%receives%" => receives(k), "%store%" => localized_store()).render(cx),
                        color::TEXT_SECONDARY,
                    ))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .pt_1()
                            .child(
                                Workspace::button("cred-trust", "check", text(cx, "credentials-trust", "Trust and test"), true)
                                    .track_focus(&form.stop_handle(CredStop::Trust, cx))
                                    .h(px(28.0))
                                    .on_click(cx.listener(|this, _, _, cx| this.confirm_and_test(cx))),
                            )
                            .child(
                                Workspace::button("cred-trust-cancel", "close", text(cx, "credentials-do-not-run", "Don't run it"), false)
                                    .track_focus(&form.stop_handle(CredStop::DontRun, cx))
                                    .h(px(28.0))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(f) = this.form.as_mut() {
                                            f.test = TestState::Idle;
                                        }
                                        cx.notify();
                                    })),
                            ),
                    );
                col = col.child(card);
            }
            TestState::Done(Err(e)) => {
                if let Some(p) = &e.program {
                    col = col.child(caption(
                        message!("test-program", "Program: %path%", "%path%" => p.as_str())
                            .render(cx),
                        color::TEXT_TERTIARY,
                    ));
                }
                if let Some(t) = &e.cli_text {
                    let open = form.show_cli;
                    col = col.child(
                        crate::workspace::focusable(div().id("cred-cli-text"))
                            .track_focus(&form.stop_handle(CredStop::CliText, cx))
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(f) = this.form.as_mut() {
                                    f.show_cli = !f.show_cli;
                                }
                                cx.notify();
                            }))
                            .child(caption(
                                if open {
                                    text(
                                        cx,
                                        "credentials-cli-open",
                                        "▾ What the CLI printed (untrusted text, not from JettyTerm)",
                                    )
                                } else {
                                    text(cx, "credentials-cli-closed", "▸ What the CLI printed")
                                },
                                color::TEXT_TERTIARY,
                            )),
                    );
                    if open {
                        col = col.child(
                            div()
                                .p_2()
                                .rounded(px(size::R_SM))
                                .bg(c(color::SURFACE))
                                .font_family(crate::theme::MONO_FONT)
                                .text_size(px(size::CAPTION))
                                .text_color(c(color::TEXT_SECONDARY))
                                .child(t.clone()),
                        );
                    }
                }
            }
            _ => {}
        }
        col.into_any_element()
    }

    fn form_view(&self, form: &Form, cx: &mut Context<Self>) -> gpui::AnyElement {
        let (title, adding) = match &form.mode {
            FormMode::Add => (text(cx, "credentials-new", "New credential"), true),
            FormMode::Edit { .. } => (text(cx, "credentials-edit-title", "Edit credential"), false),
        };
        let row = |label: String, control: gpui::AnyElement| {
            div()
                .flex()
                .when(adding, |d| d.items_center().gap_3().min_h(px(32.0)))
                .when(!adding, |d| d.flex_col().gap_1())
                .child(
                    div()
                        .flex_none()
                        .text_color(c(color::TEXT_SECONDARY))
                        .when(adding, |d| d.w(px(150.0)))
                        .when(!adding, |d| {
                            d.text_size(px(size::UI_SECONDARY))
                                .font_weight(FontWeight::MEDIUM)
                        })
                        .child(label),
                )
                .child(div().min_w_0().when(adding, |d| d.flex_1()).child(control))
        };
        // Every chip, checkbox and button has the form's own stop handle, so Tab follows `cred_tab_order` (BUG-077).
        let kind_chip = |k: Kind, id: &'static str, cx: &mut Context<Self>| {
            let on = form.kind == k;
            crate::workspace::focusable(div().id(id))
                .track_focus(&form.stop_handle(CredStop::Kind(k), cx))
                .h(px(26.0))
                .px_2()
                .flex()
                .items_center()
                .rounded(px(size::R_MD))
                .cursor_pointer()
                .border_1()
                .border_color(c(if on {
                    color::ACCENT
                } else {
                    color::SEPARATOR_STRONG
                }))
                .when(on, |d| d.bg(c(color::SELECTED)))
                .hover(|s| s.bg(c(color::HOVER)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(f) = this.form.as_mut()
                        && f.kind != k
                    {
                        f.reset_source(cx);
                        f.kind = k;
                        this.form_locale_revision = None;
                    }
                    cx.notify();
                }))
                .child(match k {
                    Kind::Password => text(cx, "credentials-login-password", "Login password"),
                    Kind::SshPrivateKey => text(cx, "credentials-ssh-key", "SSH private key"),
                    Kind::KeyPassphrase => text(cx, "credentials-key-passphrase", "Key passphrase"),
                })
        };
        let source_chip = |src: Option<ProviderKind>, id: &'static str, cx: &mut Context<Self>| {
            let on = form.source == src;
            crate::workspace::focusable(div().id(id))
                .track_focus(&form.stop_handle(CredStop::Source(src), cx))
                .h(px(26.0))
                .px_2()
                .flex()
                .items_center()
                .gap_1()
                .rounded(px(size::R_MD))
                .cursor_pointer()
                .border_1()
                .border_color(c(if on {
                    color::ACCENT
                } else {
                    color::SEPARATOR_STRONG
                }))
                .when(on, |d| d.bg(c(color::SELECTED)))
                .hover(|s| s.bg(c(color::HOVER)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(f) = this.form.as_mut()
                        && f.source != src
                    {
                        f.reset_source(cx);
                        f.source = src;
                    }
                    cx.notify();
                }))
                .child(icon(
                    if src.is_none() { "lock" } else { "link" },
                    12.0,
                    if on {
                        color::ACCENT
                    } else {
                        color::TEXT_TERTIARY
                    },
                ))
                .child(src.map_or_else(
                    || text(cx, "credentials-system-source", "Encrypted on this device"),
                    |kind| kind.name().to_owned(),
                ))
        };
        let mut d = div()
            .on_key_down(cx.listener(Self::on_key))
            // Tab / Shift+Tab on a chip, checkbox or button arrive as the workspace's FocusNextControl /
            // FocusPrevControl, which would walk the whole window: the form takes them and keeps its own order.
            .on_action(
                cx.listener(|this, _: &crate::FocusNextControl, window, cx| {
                    this.move_form_focus(true, window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::FocusPrevControl, window, cx| {
                    this.move_form_focus(false, window, cx)
                }),
            )
            .p_4()
            .rounded(px(8.0))
            .bg(c(color::RAISED))
            .border_1()
            .border_color(c(color::BORDER))
            .flex()
            .flex_col()
            .gap_2()
            .when(!adding, |d| d.p_5().gap_3())
            .child(
                div()
                    .text_size(px(if adding { 14.0 } else { 16.0 }))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c(color::TEXT))
                    .child(title),
            )
            .child(row(
                if adding {
                    text(cx, "credentials-name", "Name")
                } else {
                    text(cx, "credentials-display-name", "Display name")
                },
                form.label.clone().into_any_element(),
            ));
        if adding {
            d = d
                .child(row(
                    text(cx, "credentials-type", "Type"),
                    div()
                        .flex()
                        .gap_2()
                        .child(kind_chip(Kind::Password, "Login password", cx))
                        .child(kind_chip(Kind::SshPrivateKey, "SSH private key", cx))
                        .into_any_element(),
                ))
                .child(row(
                    text(cx, "credentials-source", "Secret comes from"),
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .child(source_chip(None, "Encrypted on this device", cx))
                        .child(source_chip(
                            Some(ProviderKind::OnePassword),
                            "1Password",
                            cx,
                        ))
                        .child(source_chip(Some(ProviderKind::Bitwarden), "Bitwarden", cx))
                        .child(source_chip(Some(ProviderKind::KeePassXc), "KeePassXC", cx))
                        .into_any_element(),
                ))
                .when_some(
                    form.source.filter(|_| form.kind != Kind::SshPrivateKey),
                    |d, k| {
                        d.child(row(
                            String::new(),
                            div()
                                .text_size(px(size::CAPTION))
                                .text_color(c(color::TEXT_TERTIARY))
                                .child(provider_note(k, cx))
                                .into_any_element(),
                        ))
                    },
                );
        }
        if adding || form.kind == Kind::Password {
            d = d.child(row(
                text(cx, "credentials-username", "Username"),
                form.username.clone().into_any_element(),
            ));
        }
        match form.source.filter(|_| adding) {
            Some(_) if form.kind == Kind::SshPrivateKey => {
                d = d.child(row(text(cx,"credentials-key-fingerprint","Agent fingerprint"),form.fingerprint.clone().into_any_element()))
                    .child(row(String::new(),div().text_size(px(size::CAPTION)).text_color(c(color::TEXT_SECONDARY))
                        .child(text(cx,"credentials-key-agent","Enable the manager’s SSH Agent and paste the SHA256 fingerprint from ssh-add -l. Only the reference is saved.")).into_any_element()));
            }
            None if form.kind == Kind::SshPrivateKey => {
                let area=key_area(cx,form.imported.is_some(),"")
                    .track_focus(&form.stop_handle(CredStop::KeyContent,cx))
                    .on_drop(cx.listener(|v, paths:&gpui::ExternalPaths,_,cx|v.import_key(paths.paths(),cx)))
                    .on_key_down(cx.listener(|v,ev,_,cx|{
                        let Some(bytes)=key_clipboard(ev,cx) else{return};
                        cx.stop_propagation();
                        if let Some(f)=v.form.as_mut(){
                            f.key_task=None;
                            f.remember=false;
                            f.secret.update(cx,|p,cx|p.clear(cx));
                            let clear=bytes.expose().is_empty();
                            f.imported=inspect_key(bytes);
                            f.error=(!clear && f.imported.is_none()).then(||message!("key-invalid","Cannot read this key. Choose a supported SSH private key up to 64 KiB."));
                            cx.notify();
                        }
                    }));
                let pick = upload_link(cx)
                    .track_focus(&form.stop_handle(CredStop::PickKey, cx))
                    .on_click(cx.listener(|v, _, _, cx| v.pick_key(cx)));
                d = d.child(row(
                    text(cx, "credentials-key-content", "Private key content"),
                    key_block(area, pick).into_any_element(),
                ));
                if let Some(key) = &form.imported {
                    let state = if key.encrypted {
                        text(cx, "credentials-key-locked", "Encrypted")
                    } else {
                        text(cx, "credentials-key-open", "Unencrypted")
                    };
                    d = d.child(row(
                        format!("{} · {}", key.algorithm, state),
                        div().child(key.fingerprint.clone()).into_any_element(),
                    ));
                }
                if !form.shape().unencrypted_key {
                    let reveal = form.secret.read(cx).is_revealed();
                    let label = if reveal {
                        text(
                            cx,
                            "credentials-hide-key-password",
                            "Hide private key password",
                        )
                    } else {
                        text(
                            cx,
                            "credentials-show-key-password",
                            "Show private key password",
                        )
                    };
                    let toggle = crate::workspace::focusable(div().id("reveal-key-password"))
                        .track_focus(&form.stop_handle(CredStop::RevealKeyPassword, cx))
                        .role(gpui::Role::Button)
                        .aria_label(label)
                        .cursor_pointer()
                        .flex_none()
                        .size(px(26.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(size::R_MD))
                        .hover(|s| s.bg(c(color::HOVER)))
                        .child(icon(
                            if reveal { "eye-off" } else { "eye" },
                            16.,
                            color::TEXT_SECONDARY,
                        ))
                        // Keep the field focused so a second mouse click can hide the password.
                        .on_mouse_down(gpui::MouseButton::Left, |_, window, _| {
                            window.prevent_default();
                        })
                        .on_click(cx.listener(|v, _, window, cx| {
                            if let Some(f) = &v.form {
                                f.secret
                                    .update(cx, |input, cx| input.toggle_reveal(window, cx));
                            }
                        }));
                    d = d.child(row(
                        text(
                            cx,
                            "credentials-private-key-password",
                            "Private key password",
                        ),
                        div()
                            .relative()
                            .w_full()
                            .child(form.secret.clone())
                            .child(div().absolute().right(px(2.)).top(px(2.)).child(toggle))
                            .into_any_element(),
                    ));
                }
                if form.shape().encrypted_key {
                    d = d.child(row(
                        String::new(),
                        crate::workspace::focusable(div().id("remember-key"))
                            .track_focus(&form.stop_handle(CredStop::Remember, cx))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .size(px(16.))
                                    .border_1()
                                    .rounded(px(size::R_SM))
                                    .border_color(c(color::CONTROL_BORDER))
                                    .when(form.remember, |d| {
                                        d.bg(c(color::ACCENT)).child(icon(
                                            "check",
                                            12.,
                                            color::ON_FILL,
                                        ))
                                    }),
                            )
                            .child(text(
                                cx,
                                "credentials-key-remember",
                                "Remember passphrase separately in the system store",
                            ))
                            .on_click(cx.listener(|v, _, _, cx| {
                                if let Some(f) = v.form.as_mut() {
                                    f.remember = !f.remember;
                                }
                                cx.notify();
                            }))
                            .into_any_element(),
                    ));
                }
            }
            None => {
                let label = if form.kind == Kind::KeyPassphrase {
                    text(cx, "credentials-key-passphrase", "Key passphrase")
                } else {
                    text(cx, "credentials-password", "Password")
                };
                d = d.child(row(label, form.secret.clone().into_any_element()));
            }
            Some(k) => {
                d = match k {
                    ProviderKind::OnePassword => d.child(row(
                        text(cx, "credentials-reference", "Secret reference"),
                        form.ext.op_ref.clone().into_any_element(),
                    )),
                    ProviderKind::Bitwarden => d.child(row(
                        text(cx, "credentials-item-id", "Item id"),
                        form.ext.bw_id.clone().into_any_element(),
                    )),
                    ProviderKind::KeePassXc => d
                        .child(row(
                            text(cx, "credentials-database", "Database"),
                            form.ext.kp_db.clone().into_any_element(),
                        ))
                        .child(row(
                            text(cx, "credentials-entry", "Entry"),
                            form.ext.kp_entry.clone().into_any_element(),
                        ))
                        .child(row(
                            text(cx, "credentials-database-password", "Database password"),
                            form.ext.kp_password.clone().into_any_element(),
                        )),
                };
                d = d.child(row(String::new(), self.test_view(form, k, cx)));
            }
        }
        if adding {
            let on = form.presence;
            d = d.child(row(
                String::new(),
                crate::workspace::focusable(div().id("presence"))
                    .track_focus(&form.stop_handle(CredStop::Presence, cx))
                    .flex()
                    .items_center()
                    .gap_2()
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(f) = this.form.as_mut() {
                            f.presence = !f.presence;
                        }
                        cx.notify();
                    }))
                    .child(
                        div()
                            .size(px(16.0))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(size::R_SM))
                            .border_1()
                            .border_color(c(if on { color::ACCENT } else { color::CONTROL_BORDER }))
                            .when(on, |d| d.bg(c(color::ACCENT)).child(icon("check", 12.0, color::ON_FILL))),
                    )
                    .child(div().flex_1().min_w_0().child(
                        text(cx, "credentials-presence", "Ask me to confirm before each use (Touch ID / system prompt, coming with the sign-in broker)"),
                    ))
                    .into_any_element(),
            ));
        }
        d.when_some(form.error.as_ref(), |d, e| {
            d.child(div().text_color(c(color::ERROR)).child(e.render(cx)))
        })
        .child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .pt_1()
                .when(!adding, |d| {
                    d.flex_wrap()
                        .justify_end()
                        .pt_3()
                        .border_t_1()
                        .border_color(c(color::BORDER))
                })
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .items_center()
                        .gap_1()
                        .text_size(px(size::CAPTION))
                        .text_color(c(color::TEXT_TERTIARY))
                        .child(keycap("↩"))
                        .child(
                            div()
                                .mr_2()
                                .child(text(cx, "credentials-hint-save", "save")),
                        )
                        .child(keycap("esc"))
                        .child(if adding && form.source.is_some() {
                            text(
                                cx,
                                "credentials-hint-cancel-reference",
                                "cancel · only the reference is saved, never the secret",
                            )
                        } else {
                            text(cx, "credentials-hint-cancel-local", "cancel")
                        }),
                )
                .child(
                    Workspace::button(
                        "cred-cancel",
                        if adding { "close" } else { "" },
                        text(cx, "credentials-cancel", "Cancel"),
                        false,
                    )
                    .track_focus(&form.stop_handle(CredStop::Cancel, cx))
                    .on_click(cx.listener(|this, _, window, cx| {
                        if let Some(f) = this.form.take() {
                            f.discard(cx);
                        }
                        window.focus(&this.focus, cx);
                        cx.notify();
                    })),
                )
                .child(
                    Workspace::button(
                        "cred-save",
                        if adding { "lock" } else { "" },
                        if self.is_busy() {
                            text(cx, "credentials-saving-button", "Saving…")
                        } else if !adding {
                            text(cx, "credentials-save-edit", "Save")
                        } else if form.source.is_some() {
                            text(cx, "credentials-save-reference-button", "Save reference")
                        } else {
                            text(cx, "credentials-save-system", "Save to system store")
                        },
                        true,
                    )
                    .track_focus(&form.stop_handle(CredStop::Save, cx))
                    .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
                ),
        )
        .into_any_element()
    }
}

/// What the credential form says when Save is refused ([`crate::secure_input::check_again`]).
fn again_text(why: crate::secure_input::Again) -> Message {
    match why {
        crate::secure_input::Again::Empty => {
            message!("secret-required", "Enter the password or passphrase.")
        }
        crate::secure_input::Again::Mismatch => message!(
            "secret-mismatch",
            "The two entries don't match. Type them again."
        ),
        crate::secure_input::Again::Composing => {
            message!("secret-composing", crate::secure_input::COMPOSING_TEXT)
        }
        crate::secure_input::Again::Dropped => {
            message!("secret-dropped", crate::secure_input::DROPPED_TEXT)
        }
    }
}

/// The secret store's name, capitalised for a label of its own.
pub(crate) fn store_name_title() -> String {
    let n = store_name();
    let mut c = n.chars();
    c.next()
        .map(|f| f.to_uppercase().chain(c).collect())
        .unwrap_or_default()
}

/// Adding a credential writes the index next to the sessions file: refused while that folder is read-only.
fn index_writable() -> Result<(), String> {
    if std::env::var_os("MYXTERM_DEMO").is_some() {
        return Ok(());
    }
    jettyterm_sessions::data_writable()
}

pub(crate) fn store_name() -> &'static str {
    if std::env::var_os("MYXTERM_DEMO").is_some() {
        "demo memory store (discarded on quit)"
    } else if cfg!(target_os = "macos") {
        "macOS Keychain"
    } else if cfg!(windows) {
        "Windows Credential Manager"
    } else {
        "system keyring (Secret Service)"
    }
}

pub(crate) fn localized_store_name(cx: &App) -> String {
    localized_store().render(cx)
}

fn localized_store() -> Message {
    if std::env::var_os("MYXTERM_DEMO").is_some() {
        message!("store-demo", "the demo memory store (discarded on quit)")
    } else if cfg!(target_os = "macos") {
        message!("store-macos", "the macOS Keychain")
    } else if cfg!(windows) {
        message!("store-windows", "the Windows Credential Manager")
    } else {
        message!("store-linux", "the system keyring (Secret Service)")
    }
}

fn slow_store_message() -> Message {
    let store = localized_store();
    let seconds = crate::vault_io::STORE_TIMEOUT.as_secs().to_string();
    let waiting = message!("store-waiting", "%store% hasn't answered after %seconds% seconds.", "%store%" => store, "%seconds%" => seconds);
    let following = message!(
        "store-keeps-waiting",
        "JettyTerm keeps waiting and shows the result here; nothing is saved anywhere else."
    );
    let hint = if cfg!(target_os = "macos") {
        Some(message!(
            "store-wait-macos",
            "If macOS is showing a keychain dialog (it can open behind other windows), answer it."
        ))
    } else if cfg!(target_os = "linux") {
        Some(message!(
            "store-wait-linux",
            "If your keyring is asking to be unlocked, answer it."
        ))
    } else {
        None
    };
    match hint {
        Some(hint) => {
            message!("store-slow-hint", "%waiting% %hint% %following%", "%waiting%" => waiting, "%hint%" => hint, "%following%" => following)
        }
        None => {
            message!("store-slow", "%waiting% %following%", "%waiting%" => waiting, "%following%" => following)
        }
    }
}

fn credential_summary(
    kind: Kind,
    provider: Option<ProviderKind>,
    used: usize,
    rejected: bool,
) -> Message {
    let kind = match kind {
        Kind::Password => message!("summary-password", "login password"),
        Kind::SshPrivateKey => message!("ssh-key", "SSH private key"),
        Kind::KeyPassphrase => message!("summary-passphrase", "key passphrase"),
    };
    let kind = match provider {
        Some(provider) => {
            message!("summary-provider", "%kind% from %provider%", "%kind%" => kind, "%provider%" => provider.name())
        }
        None => kind,
    };
    let usage = if used == 1 {
        message!("summary-one", "used by %count% session", "%count%" => used.to_string())
    } else {
        message!("summary-many", "used by %count% sessions", "%count%" => used.to_string())
    };
    let summary = message!("summary", "%kind% · %usage%", "%kind%" => kind, "%usage%" => usage);
    if rejected {
        message!("summary-rejected", "%summary% · a server rejected it: not sent again until you change it", "%summary%" => summary)
    } else {
        summary
    }
}

impl Render for CredentialsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        const CARD_GAP: f32 = 12.0;
        const CARD_MIN_WIDTH: f32 = 300.0;
        let locale_revision = revision(cx);
        if self.form_locale_revision != Some(locale_revision)
            && let Some(form) = &self.form
        {
            form.refresh_placeholders(cx);
            self.form_locale_revision = Some(locale_revision);
        }
        let header = div()
            .flex()
            .items_start()
            .gap_4()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(20.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c(color::TEXT))
                            .child(text(cx, "menus-command-a-creds", "Credentials")),
                    )
                    .child(
                        div()
                            .text_size(px(size::UI_SECONDARY))
                            .text_color(c(color::TEXT_TERTIARY))
                            .child(message!("intro", "Named logins shared by many sessions. Secrets are kept only in %store% or in your password manager (1Password, Bitwarden, KeePassXC). System-stored login passwords can be shown temporarily.", "%store%" => localized_store()).render(cx)),
                    )
                    // APP-101: the list travels with a portable folder, the keychain secrets don't.
                    .when(jettyterm_paths::is_portable(), |d| {
                        d.child(
                            div()
                                .id("cred-portable-note")
                                .pt_1()
                                .flex()
                                .items_start()
                                .gap_2()
                                .text_size(px(size::UI_SECONDARY))
                                .text_color(c(color::WARN))
                                .child(
                                    div()
                                        .flex_none()
                                        .child(crate::workspace::plate(text(cx, "credentials-portable-badge", "PORTABLE"), color::LOCAL, false)),
                                )
                                // Wraps in a narrow window instead of being cut off (Linux lab finding 2026-11-29).
                                .child(div().flex_1().min_w_0().child(text(cx, "credentials-portable-note", crate::about::PORTABLE_PASSWORDS))),
                        )
                    }),
            )
            .when(
                self.store.as_ref().is_ok_and(|st| !st.list().is_empty()),
                |d| {
                d.child(
                    Workspace::button("cred-add", "plus", text(cx, "credentials-new", "New credential"), true)
                        .on_click(cx.listener(|this, _, window, cx| this.open_add(window, cx))),
                )
            });

        let mut body = div().flex_1().flex().flex_col().gap_3();
        if let Some(p) = &self.keyring_problem {
            body = body.child(
                div()
                    .px_3()
                    .py_2()
                    .rounded(px(6.0))
                    .bg(c(color::SURFACE))
                    .border_1()
                    .border_color(c(color::WARN))
                    .text_color(c(color::WARN))
                    .child(message!("keyring-problem", "Passwords can't be stored on this computer right now: %error%.", "%error%" => p.as_str()).render(cx)),
            );
        }
        if let Some(StoreProgress::Inline(b)) = &self.busy {
            let b = b.render(cx);
            // The secret-store operation in progress (BUG-019): the window stays usable meanwhile.
            body = body.child(
                div()
                    .id("cred-busy")
                    .role(gpui::Role::Status)
                    .aria_label(b.clone())
                    .px_3()
                    .py_2()
                    .rounded(px(6.0))
                    .bg(c(color::SURFACE))
                    .text_color(c(color::TEXT_SECONDARY))
                    .child(b),
            );
        }
        match &self.store {
            Err(e) => {
                body = body.child(
                    div()
                        .p_4()
                        .rounded(px(8.0))
                        .bg(c(color::SURFACE))
                        .text_color(c(color::WARN))
                        .child(message!("store-unavailable", "The credential store isn't available: %error%. Passwords are never written to a plain file instead.", "%error%" => e.as_str()).render(cx)),
                )
            }
            Ok(store) if store.list().is_empty() => {
                // DES-007 §5.12: the empty state carries the action itself (the header button hides meanwhile).
                body = body.child(Workspace::empty_state(
                    "lock",
                    text(cx, "credentials-empty", "No saved credentials yet"),
                    text(cx, "credentials-empty-hint", "Create one, then pick it in a session's Basic settings. One change updates every session that uses it."),
                    Workspace::button("cred-add-empty", "plus", text(cx, "credentials-new", "New credential"), true)
                                    .on_click(cx.listener(|this, _, window, cx| this.open_add(window, cx))),
                ))
            }
            Ok(store) => {
                let columns = self.card_columns;
                let view = cx.weak_entity();
                // Measure the grid itself so the sidebar and Files dock also affect its column count.
                let mut cards = div()
                    .relative()
                    .w_full()
                    .flex_none()
                    .grid()
                    .grid_cols(columns)
                    .gap(px(CARD_GAP))
                    .child(
                        gpui::canvas(
                            move |bounds, _, cx| {
                                let width = f32::from(bounds.size.width);
                                let next = ((width + CARD_GAP) / (CARD_MIN_WIDTH + CARD_GAP))
                                    .floor()
                                    .max(1.0) as u16;
                                if next != columns {
                                    let view = view.clone();
                                    cx.defer(move |cx| {
                                        let _ = view.update(cx, |view, cx| {
                                            view.card_columns = next;
                                            cx.notify();
                                        });
                                    });
                                }
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0(),
                    );
                let light = crate::theme::theme() == crate::theme::Theme::Light;
                for (i, e) in store.list().iter().enumerate() {
                    let used = self.usage.get(&e.id).copied().unwrap_or(0);
                    let rejected = crate::ssh_tab::is_rejected(&e.id);
                    let confirming = self.confirm_delete.as_deref() == Some(e.id.as_str());
                    let edit_id = e.id.clone();
                    let delete_id = e.id.clone();
                    let local = e.provider.is_none();
                    let actions = div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .when(local && e.kind == Kind::Password, |d| {
                            let id = e.id.clone();
                            let label = e.label.clone();
                            d.child(
                                Workspace::button(
                                    "cred-show-password",
                                    "eye",
                                    text(cx, "credentials-show-password", "Show password"),
                                    false,
                                )
                                .px_2()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.show_password(id.clone(), label.clone(), window, cx);
                                })),
                            )
                        })
                        .when(local && e.kind != Kind::SshPrivateKey, |d| {
                            d.child(
                                Workspace::button(
                                    "cred-edit",
                                    "edit",
                                    text(cx, "credentials-edit", "Edit"),
                                    false,
                                )
                                .px_2()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.open_edit(edit_id.clone(), window, cx)
                                })),
                            )
                        })
                        .child(
                            Workspace::button(
                                "cred-del",
                                "close",
                                if confirming {
                                    if used > 0 {
                                        text(cx, "credentials-forget-in-use", "Forget, used by sessions?")
                                    } else {
                                        text(cx, "credentials-forget-confirm", "Click to forget")
                                    }
                                } else {
                                    text(cx, "credentials-forget", "Forget")
                                },
                                false,
                            )
                            .px_2()
                            .ml_auto()
                            .when(confirming, |d| d.text_color(c(color::ERROR)))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.delete(&delete_id, window, cx)
                            })),
                        );
                    cards = cards.child(
                        div()
                            .id(("cred", i))
                            .debug_selector(move || format!("credential-card-{i}"))
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .justify_between()
                            .gap_3()
                            .p_4()
                            .rounded(px(size::R_LG))
                            .bg(c(if light { color::RAISED } else { color::SURFACE }))
                            .border_1()
                            .border_color(if light { gpui::transparent_black() } else { c(color::BORDER) })
                            .shadow(crate::theme::elevation(1))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_3()
                                    .child(
                                        div()
                                            .size(px(32.0))
                                            .flex_none()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .rounded(px(size::R_MD))
                                            .bg(c(color::HOVER))
                                            .child(icon(
                                                if e.kind == Kind::Password { "key" } else { "lock" },
                                                18.0,
                                                color::TEXT_SECONDARY,
                                            )),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .child(
                                                div()
                                                    .id("cred-label")
                                                    .truncate()
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .tooltip(crate::files_panel::tip(e.label.clone(), &[]))
                                                    .child(e.label.clone()),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(size::CAPTION))
                                                    .text_color(c(color::TEXT_TERTIARY))
                                                    .child(credential_summary(e.kind, e.provider, used, rejected).render(cx)),
                                            )
                                            .when(e.require_presence || rejected, |d| {
                                                d.child(
                                                    div().flex().flex_wrap().gap_1().pt_1()
                                                        .when(e.require_presence, |d| d.child(plate(
                                                            text(cx, "credentials-badge-confirm", "CONFIRM"),
                                                            color::ACCENT,
                                                            false,
                                                        )))
                                                        .when(rejected, |d| d.child(plate(
                                                            text(cx, "credentials-badge-rejected", "REJECTED"),
                                                            color::ERROR,
                                                            false,
                                                        ))),
                                                )
                                            }),
                                    ),
                            )
                            .child(actions),
                    );
                }
                body = body.child(cards);
            }
        }

        let page = div()
            .id("credentials")
            .track_focus(&self.focus)
            .size_full()
            .overflow_y_scroll()
            .bg(c(color::TERMINAL))
            .text_size(px(size::UI_TEXT))
            .text_color(c(color::TEXT))
            .flex()
            .justify_center()
            .items_start() // BUG-098: the page keeps its own height, so it scrolls
            .child(
                div()
                    .w_full()
                    .px_6()
                    .py_6()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(header)
                    .child(body),
            );
        // BUG-110: the scroll position and the scrollbar.
        let page = div()
            .size_full()
            .relative()
            .child(self.scroll.wrap(page))
            .when(
                matches!(
                    self.busy,
                    Some(StoreProgress::ReadingDetails { slow: true })
                ),
                |d| {
                    let status = slow_store_message().render(cx);
                    d.child(
                        div()
                            .id("cred-reading-slow")
                            .debug_selector(|| "cred-reading-slow".into())
                            .role(gpui::Role::Status)
                            .aria_label(status.clone())
                            .absolute()
                            .bottom_4()
                            .right_6()
                            .max_w(gpui::relative(0.85))
                            .px_3()
                            .py_2()
                            .rounded(px(size::R_MD))
                            .border_1()
                            .border_color(c(color::BORDER))
                            .bg(c(color::RAISED))
                            .text_size(px(size::UI_SECONDARY))
                            .text_color(c(color::TEXT_SECONDARY))
                            .shadow(crate::theme::elevation(1))
                            .child(status),
                    )
                },
            );
        if let Some((label, state)) = &self.password_display {
            page.child(self.password_dialog(label, state, cx))
        } else if let Some(form) = &self.form {
            let (title, width) = match &form.mode {
                FormMode::Add => (text(cx, "credentials-new", "New credential"), 900.0),
                FormMode::Edit { .. } => {
                    (text(cx, "credentials-edit-title", "Edit credential"), 440.0)
                }
            };
            page.child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(crate::theme::scrim())
                    .occlude()
                    .child(
                        div()
                            .id("credential-form-dialog")
                            .debug_selector(|| "credential-form-dialog".into())
                            .track_focus(&self.focus)
                            .role(gpui::Role::Dialog)
                            .aria_label(title)
                            .w(px(width))
                            .max_w(gpui::relative(0.92))
                            .max_h(gpui::relative(0.9))
                            .overflow_y_scroll()
                            .rounded(px(size::R_LG))
                            .shadow(crate::theme::elevation(3))
                            .child(self.form_view(form, cx)),
                    ),
            )
        } else {
            page
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn open_form_updates_placeholders_and_keeps_input_and_status(cx: &mut gpui::TestAppContext) {
        use crate::i18n::{Language, change_language_in_memory, install_initial_language};

        cx.update(|app| install_initial_language(Language::English, app));
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut view = CredentialsView {
                scroll: crate::page_scroll::PageScroll::new(),
                card_columns: 1,
                store: Err("test store".into()),
                usage: HashMap::new(),
                form: None,
                form_locale_revision: None,
                confirm_delete: None,
                password_display: None,
                password_display_task: None,
                busy: None,
                _job: None,
                keyring_problem: None,
                focus: cx.focus_handle(),
                _probe: None,
            };
            view.open_add(window, cx);
            view.form.as_mut().unwrap().error = Some(message!(
                "change-failed",
                "Couldn't change “%label%”: %error%",
                "%label%" => "Lab %error%",
                "%error%" => "raw %label%"
            ));
            view
        });
        cx.run_until_parked();
        let label = view.read_with(cx, |view, _| view.form.as_ref().unwrap().label.clone());
        label.update(cx, |input, cx| input.set_text("Lab %error%", cx));

        for (language, placeholder, secret_placeholder, status) in [
            (
                Language::English,
                "e.g. Lab admin, Core switches (RADIUS)",
                "Enter password",
                "Couldn't change “Lab %error%”: raw %label%",
            ),
            (
                Language::SimplifiedChinese,
                "例如：服务器登录",
                "请输入密码",
                "无法更改“Lab %error%”：raw %label%",
            ),
        ] {
            cx.update(|_, app| change_language_in_memory(language, app));
            cx.refresh().expect("refresh the credentials view");
            cx.run_until_parked();
            view.read_with(cx, |view, app| {
                let input = label.read(app);
                assert_eq!(input.placeholder(), placeholder);
                assert_eq!(input.text(), "Lab %error%");
                let secret = view.form.as_ref().unwrap().secret.read(app);
                assert_eq!(secret.placeholder(), secret_placeholder);
                assert_eq!(
                    view.form
                        .as_ref()
                        .unwrap()
                        .error
                        .as_ref()
                        .unwrap()
                        .render(app),
                    status
                );
            });
        }
    }

    #[gpui::test]
    fn credential_cards_wrap_and_edit_starts_with_an_empty_password(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let secrets = Box::new(jettyterm_vault::MemoryStore::new()) as Box<dyn SecretStore>;
        let mut store = CredentialStore::load(dir.path().join("test.db"), secrets).unwrap();
        let mut credential = Credential::new("Lab login", Kind::Password);
        credential.username = Some("ops".into());
        let id = store
            .add(credential, &Secret::from_slice(b"fixture"))
            .unwrap();
        for i in 1..6 {
            let credential = Credential::new(&format!("Login {i}"), Kind::Password);
            store
                .add(credential, &Secret::from_slice(b"fixture"))
                .unwrap();
        }
        let credential = store.details(&id).unwrap();

        cx.update(|app| crate::i18n::install_initial_language(crate::i18n::Language::English, app));
        let (view, cx) = cx.add_window_view(|_, cx| CredentialsView {
            scroll: crate::page_scroll::PageScroll::new(),
            card_columns: 1,
            store: Ok(store),
            usage: HashMap::new(),
            form: None,
            form_locale_revision: None,
            confirm_delete: None,
            password_display: None,
            password_display_task: None,
            busy: None,
            _job: None,
            keyring_problem: None,
            focus: cx.focus_handle(),
            _probe: None,
        });
        cx.simulate_resize(gpui::size(px(1660.0), px(700.0)));
        cx.run_until_parked();
        let first = cx.debug_bounds("credential-card-0").unwrap();
        let second = cx.debug_bounds("credential-card-1").unwrap();
        let fifth = cx.debug_bounds("credential-card-4").unwrap();
        let sixth = cx.debug_bounds("credential-card-5").unwrap();
        assert_eq!(first.top(), fifth.top());
        assert_eq!(second.left() - first.right(), px(12.0));
        assert_eq!(sixth.top() - first.bottom(), px(12.0));
        assert_eq!(sixth.left(), first.left());
        assert_eq!(sixth.size.width, first.size.width);
        assert_eq!(fifth.right(), px(1636.0));

        cx.simulate_resize(gpui::size(px(400.0), px(700.0)));
        cx.run_until_parked();
        let first = cx.debug_bounds("credential-card-0").unwrap();
        let second = cx.debug_bounds("credential-card-1").unwrap();
        assert_eq!(first.left(), second.left());
        assert_eq!(second.top() - first.bottom(), px(12.0));
        assert_eq!(first.right(), px(376.0));

        let scroll = view.read_with(cx, |view, _| view.scroll.handle.clone());
        let offset = gpui::point(px(0.0), px(-40.0));
        assert!(scroll.max_offset().y >= -offset.y);
        scroll.set_offset(offset);
        view.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        let background_card = cx.debug_bounds("credential-card-1").unwrap();

        for slow in [false, true] {
            view.update(cx, |view, cx| {
                view.busy = Some(StoreProgress::ReadingDetails { slow });
                cx.notify();
            });
            cx.run_until_parked();
            assert_eq!(cx.debug_bounds("cred-reading-slow").is_some(), slow);
            assert_eq!(cx.debug_bounds("credential-card-1"), Some(background_card));
            assert_eq!(scroll.offset(), offset);
        }

        view.update_in(cx, |view, window, cx| {
            view.busy = None;
            view.open_form(Some(credential.clone()), window, cx);
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("cred-reading-slow").is_none());
        assert_eq!(cx.debug_bounds("credential-card-1"), Some(background_card));
        assert_eq!(scroll.offset(), offset);
        let dialog = cx.debug_bounds("credential-form-dialog").unwrap();
        assert_eq!(dialog.size.width, px(368.0));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(cx.debug_bounds("credential-form-dialog").is_none());
        assert_eq!(cx.debug_bounds("credential-card-1"), Some(background_card));
        assert_eq!(scroll.offset(), offset);

        view.update_in(cx, |view, window, cx| {
            view.open_form(Some(credential), window, cx);
        });
        cx.simulate_resize(gpui::size(px(1660.0), px(700.0)));
        cx.run_until_parked();
        let dialog = cx.debug_bounds("credential-form-dialog").unwrap();
        assert_eq!(dialog.size.width, px(440.0));
        view.read_with(cx, |view, app| {
            let form = view.form.as_ref().unwrap();
            assert_eq!(form.label.read(app).text(), "Lab login");
            assert_eq!(form.username.read(app).text(), "ops");
            assert!(form.secret.read(app).is_empty());
        });
    }

    #[test]
    fn importing_a_private_key_shows_metadata_and_rejects_other_files() {
        use jettyterm_ssh::keys::{KeyGenRequest, KeyType, MAX_KEY_FILE_BYTES, generate_key};

        let dir = tempfile::tempdir().unwrap();
        let generated = generate_key(&KeyGenRequest {
            key_type: KeyType::Ed25519,
            dir: dir.path().to_path_buf(),
            name: "import-test".into(),
            comment: String::new(),
            passphrase: Some(zeroize::Zeroizing::new("fixture passphrase".into())),
        })
        .unwrap();
        let key = read_key(generated.private_path).unwrap();
        assert_eq!(key.algorithm, "ssh-ed25519");
        assert_eq!(key.fingerprint, generated.info.sha256);
        assert!(key.encrypted);
        assert!(read_key(generated.public_path).is_none());
        assert!(read_key(dir.path().to_path_buf()).is_none());

        let oversized = dir.path().join("oversized");
        std::fs::File::create(&oversized)
            .unwrap()
            .set_len(MAX_KEY_FILE_BYTES + 1)
            .unwrap();
        assert!(read_key(oversized).is_none());
    }

    #[test]
    fn ssh_fingerprints_are_canonical() {
        let good = format!("SHA256:{}", "A".repeat(43));
        assert_eq!(agent_fingerprint(&format!(" {good}\n")), Some(good.clone()));
        for bad in [
            "".to_string(),
            good[..49].to_string(),
            format!("{good}="),
            good.replace("SHA256:", "MD5:"),
            format!("{}B", &good[..49]),
        ] {
            assert!(agent_fingerprint(&bad).is_none());
        }
    }

    #[test]
    fn local_key_tabs_include_the_private_key_password_and_agents_skip_it() {
        let mut shape = CredShape {
            kind: Kind::SshPrivateKey,
            ..adding(None)
        };
        let local = cred_tab_order(&shape);
        assert_eq!(
            tab_from(&local, CredStop::LoginName, true),
            CredStop::KeyContent
        );
        assert_eq!(tab_from(&local, CredStop::PickKey, true), CredStop::Secret);
        assert_eq!(
            tab_from(&local, CredStop::Secret, true),
            CredStop::RevealKeyPassword
        );
        assert_eq!(
            tab_from(&local, CredStop::RevealKeyPassword, true),
            CredStop::Presence
        );
        shape.unencrypted_key = true;
        let unencrypted = cred_tab_order(&shape);
        assert_eq!(
            tab_from(&unencrypted, CredStop::PickKey, true),
            CredStop::Presence
        );
        shape.unencrypted_key = false;
        shape.encrypted_key = true;
        let locked = cred_tab_order(&shape);
        assert_eq!(tab_from(&locked, CredStop::PickKey, true), CredStop::Secret);
        assert_eq!(
            tab_from(&locked, CredStop::RevealKeyPassword, true),
            CredStop::Remember
        );
        for provider in [
            ProviderKind::OnePassword,
            ProviderKind::Bitwarden,
            ProviderKind::KeePassXc,
        ] {
            shape.source = Some(provider);
            let agent = cred_tab_order(&shape);
            assert_eq!(
                tab_from(&agent, CredStop::LoginName, true),
                CredStop::Fingerprint
            );
            assert_eq!(
                tab_from(&agent, CredStop::Fingerprint, true),
                CredStop::Presence
            );
            assert_eq!(tab_from(&agent, CredStop::Presence, true), CredStop::Cancel);
        }
    }

    fn adding(source: Option<ProviderKind>) -> CredShape {
        CredShape {
            encrypted_key: false,
            unencrypted_key: false,
            adding: true,
            kind: Kind::Password,
            source,
            test: TestShape::Ready,
            cli_text: false,
        }
    }

    /// The stop Tab (`forward`) or Shift+Tab reaches from `from`, as `move_form_focus` picks it.
    fn tab_from(order: &[CredStop], from: CredStop, forward: bool) -> CredStop {
        let at = order.iter().position(|s| *s == from);
        order[crate::session_editor::step(order.len(), at, forward).unwrap()]
    }

    /// REG-131 / BUG-077 (Windows QA): text and secret fields were not GPUI tab stops, so Tab in the credential form
    /// skipped the password and a password manager's fields. Tab and Shift+Tab now walk every control in visual
    /// order and wrap.
    #[test]
    fn tab_walks_the_credential_form() {
        let order = cred_tab_order(&adding(None));
        assert_eq!(
            tab_from(&order, CredStop::LoginName, true),
            CredStop::Secret
        );
        assert_eq!(tab_from(&order, CredStop::Secret, true), CredStop::Presence);
        assert_eq!(
            tab_from(&order, CredStop::Presence, false),
            CredStop::Secret
        );
        assert_eq!(tab_from(&order, CredStop::Cancel, true), CredStop::Save);
        assert_eq!(tab_from(&order, CredStop::Save, true), CredStop::Name);
        assert_eq!(tab_from(&order, CredStop::Name, false), CredStop::Save);
        assert_eq!(
            tab_from(&order, CredStop::Name, true),
            CredStop::Kind(Kind::Password)
        );
        assert_eq!(tab_from(&order, CredStop::Presence, true), CredStop::Cancel);
        assert!(!order.contains(&CredStop::Kind(Kind::KeyPassphrase)));
        let edit = cred_tab_order(&CredShape {
            adding: false,
            ..adding(None)
        });
        assert_eq!(
            edit,
            [
                CredStop::Name,
                CredStop::LoginName,
                CredStop::Secret,
                CredStop::Cancel,
                CredStop::Save
            ]
        );
    }

    /// With a password manager as the source its reference fields and Test take the secret's place.
    #[test]
    fn tab_reaches_the_password_manager_fields() {
        let kp = cred_tab_order(&adding(Some(ProviderKind::KeePassXc)));
        assert!(!kp.contains(&CredStop::Secret));
        assert_eq!(tab_from(&kp, CredStop::LoginName, true), CredStop::KpDb);
        assert_eq!(tab_from(&kp, CredStop::KpDb, true), CredStop::KpEntry);
        assert_eq!(tab_from(&kp, CredStop::KpEntry, true), CredStop::KpPassword);
        assert_eq!(tab_from(&kp, CredStop::KpPassword, true), CredStop::Test);
        let op = cred_tab_order(&adding(Some(ProviderKind::OnePassword)));
        assert_eq!(tab_from(&op, CredStop::LoginName, true), CredStop::OpRef);
        assert_eq!(tab_from(&op, CredStop::LoginName, true), CredStop::OpRef);
        assert_eq!(tab_from(&op, CredStop::OpRef, true), CredStop::Test);
        let bw = cred_tab_order(&CredShape {
            test: TestShape::Confirm,
            ..adding(Some(ProviderKind::Bitwarden))
        });
        assert_eq!(tab_from(&bw, CredStop::LoginName, true), CredStop::BwId);
        assert_eq!(tab_from(&bw, CredStop::LoginName, true), CredStop::BwId);
        assert_eq!(tab_from(&bw, CredStop::BwId, true), CredStop::Trust);
        assert_eq!(tab_from(&bw, CredStop::Trust, true), CredStop::DontRun);
        let running = cred_tab_order(&CredShape {
            test: TestShape::Running,
            ..adding(Some(ProviderKind::Bitwarden))
        });
        assert_eq!(
            tab_from(&running, CredStop::BwId, true),
            CredStop::CancelTest
        );
        let failed = cred_tab_order(&CredShape {
            cli_text: true,
            ..adding(Some(ProviderKind::Bitwarden))
        });
        assert_eq!(tab_from(&failed, CredStop::Test, true), CredStop::CliText);
    }

    /// New credentials require a user name before any store job can start.
    #[test]
    fn new_credential_requires_a_username() {
        let src = include_str!("credentials_view.rs");
        let code = src.split("#[cfg(test)]\nmod tests").next().unwrap_or(src);
        let from = &code[code.find("fn credential_from").unwrap()..];
        let from = &from[..from.find("\n    }").unwrap()];
        let required = from.find("if username.is_empty()").unwrap();
        let saved = from.find("username: Some(username)").unwrap();
        assert!(required < saved);
        assert!(from.contains(r#"message!("username-required""#));
    }

    /// Invalid input must be refused before the credential store is called.
    #[test]
    fn save_refuses_invalid_password_before_any_store_job() {
        use crate::secure_input::Again;
        assert!(matches!(
            again_text(Again::Empty),
            Message::Localized {
                key: "credentials-secret-required",
                ..
            }
        ));
        let src = include_str!("credentials_view.rs");
        let code = src.split("#[cfg(test)]\nmod tests").next().unwrap_or(src);
        let submit = &code[code.find("fn submit(&mut self").unwrap()..];
        let submit = &submit[..submit.find("\n    }\n").unwrap()];
        let check = submit
            .find("password.input_problem()")
            .expect("the shared rule");
        let refused = submit.find("if let Err(why) = verdict").expect("refusal");
        let focus = submit[refused..]
            .find("window.focus(&form.secret.focus_handle(cx), cx);")
            .expect("focus back in the form");
        let ret = submit[refused..].find("return;").expect("returns");
        assert!(focus < ret, "focus is set before returning");
        let job = submit.find("self.store_job(").expect("a store job");
        assert!(check < refused && refused < job, "refused before any write");
    }

    /// The wiring: Tab in a field reaches `on_key` and Tab on a control arrives as FocusNextControl /
    /// FocusPrevControl; both go through `move_form_focus`. Nothing uses GPUI's window-wide `focus_next`, and Enter
    /// on a focused control clicks it instead of also submitting.
    #[test]
    fn credential_tab_goes_through_the_explicit_order() {
        let src = include_str!("credentials_view.rs");
        let code = src.split("#[cfg(test)]\nmod tests").next().unwrap_or(src);
        let flat: String = code.split_whitespace().collect();
        assert!(!code.contains("window.focus_next("));
        assert!(!code.contains("window.focus_prev("));
        let key = &code[code.find("fn on_key(").unwrap()..];
        let key = &key[..key.find("\n    }\n").unwrap()];
        assert!(key.contains("self.move_form_focus(!m.shift, window, cx)"));
        assert!(key.contains("\"enter\" if !on_control => self.submit(window, cx)"));
        assert!(flat.contains(
            "_:&crate::FocusNextControl,window,cx|{this.move_form_focus(true,window,cx)"
        ));
        assert!(flat.contains(
            "_:&crate::FocusPrevControl,window,cx|{this.move_form_focus(false,window,cx)"
        ));
        let mv = &code[code.find("fn move_form_focus(").unwrap()..];
        let mv = &mv[..mv.find("\n    }\n").unwrap()];
        assert!(mv.contains("cred_tab_order(&form.shape())"));
        // Every control that isn't a field tracks its stop handle.
        for stop in [
            "Kind(k)",
            "Source(src)",
            "Test",
            "CancelTest",
            "Trust",
            "DontRun",
            "CliText",
            "Presence",
            "Cancel",
            "Save",
        ] {
            assert!(
                flat.contains(&format!("form.stop_handle(CredStop::{stop},cx)")),
                "{stop} has no stop handle"
            );
        }
    }
}
