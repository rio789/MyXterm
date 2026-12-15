//! The transport-neutral auth broker interface (SSH-013, VAULT_SESSION_EDITOR_R1 §6, SSH_ENGINE_R1 M2).
//!
//! Credentials come from [`Broker::prompt`] or [`Broker::ssh_key`]. Every prompt names the hop it is for (jump hop or
//! target, host, port, user) and carries that hop's verified host key, so a broker can enforce "a stored secret goes only
//! to its scoped host, never to a jump hop" ([`Prompt::may_release_stored_secret`]). Server-chosen text
//! (keyboard-interactive name, instructions and prompts, the banner) arrives sanitised and wrapped in [`Unverified`].
//!
//! Policy enforced by the engine, whatever the broker does:
//! - each prompt kind is asked at most once per hop per connection (a passphrase once per key file), unless the broker opts
//!   into a retry through [`Broker::allow_retry`], and never more than [`MAX_ATTEMPTS`] times;
//! - a rejected password (or passphrase, or keyboard-interactive answer) is never re-sent automatically;
//! - an answer is used only for the hop and kind it was asked for, then dropped (zeroized on our side);
//! - [`Answer::Cancel`] aborts the whole connection attempt and no further secret is sent. (The user name and public-key
//!   offers made before the prompt have already gone out; they are not secrets.)
//! - a prompt whose future is dropped (the connect was cancelled, the card destroyed) counts as Cancel.

use crate::known_hosts::HostKey;
use std::fmt;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use zeroize::Zeroizing;

/// Hard cap on attempts per kind per hop, even when the broker opts into retries.
pub const MAX_ATTEMPTS: u32 = 3;
/// At most this many questions in one keyboard-interactive round; more fails the round (M4).
pub const MAX_KBD_PROMPTS: usize = 8;

/// Which hop of a connection something refers to. UIs should render the fields, not `Display`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct HopLabel {
    /// 0-based position in the chain; the target is `count - 1`.
    pub index: usize,
    /// Total number of hops, jump hosts plus the target.
    pub count: usize,
    pub host: String,
    pub port: u16,
    pub user: String,
}

impl HopLabel {
    pub fn is_target(&self) -> bool {
        self.index + 1 == self.count
    }
}

impl fmt::Display for HopLabel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_target() {
            write!(f, "target ")?;
        } else {
            write!(f, "jump {}/{} ", self.index + 1, self.count - 1)?;
        }
        write!(f, "{}@{}:{}", self.user, self.host, self.port)
    }
}

/// How a hop's host key was trusted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostKeyStatus {
    /// Found in known_hosts.
    Known,
    /// Not in known_hosts; the broker accepted it for this connection. Not persisted: call [`crate::KnownHosts::add`].
    AcceptedFirstUse,
}

/// Bidi controls, zero-width characters and other invisible format characters a server could use to fake layout.
fn is_invisible_format(c: char) -> bool {
    matches!(c,
        '\u{00AD}' | '\u{061C}' | '\u{180E}'
        | '\u{200B}'..='\u{200F}'
        | '\u{202A}'..='\u{202E}'
        | '\u{2060}'..='\u{2064}'
        | '\u{2066}'..='\u{2069}'
        | '\u{FEFF}'
        | '\u{FFF9}'..='\u{FFFB}')
}

/// Text chosen by the server. It may imitate anything (another host's password prompt, a MyXterm message), so the UI must
/// show it under a fixed "Text from server (not verified)" label and a broker must never match stored secrets against it.
///
/// Sanitised on construction: control characters (except newline and tab where lines are allowed), bidi overrides and
/// isolates, zero-width and other invisible format characters are removed; length and line count are capped.
#[derive(Clone, PartialEq, Eq)]
pub struct Unverified(String);

impl Unverified {
    /// Upper bound on server text we keep, so a hostile server cannot make us hold megabytes.
    pub const MAX_LEN: usize = 1024;
    /// Upper bound on lines in multi-line server text (instructions, banner).
    pub const MAX_LINES: usize = 24;

    /// Multi-line text (instructions, banner).
    pub(crate) fn new(text: &str) -> Unverified {
        Self::build(text, true, Self::MAX_LEN)
    }

    /// Single-line text (a prompt): newlines become spaces.
    pub(crate) fn line(text: &str) -> Unverified {
        Self::build(text, false, Self::MAX_LEN)
    }

    pub(crate) fn banner(text: &str, max_len: usize) -> Unverified {
        Self::build(text, true, max_len)
    }

    fn build(text: &str, multiline: bool, max_len: usize) -> Unverified {
        let mut s = String::with_capacity(text.len().min(max_len));
        let mut lines = 1usize;
        for c in text.chars() {
            if is_invisible_format(c) {
                continue;
            }
            let c = match c {
                '\n' if multiline => {
                    lines += 1;
                    if lines > Self::MAX_LINES {
                        break;
                    }
                    '\n'
                }
                '\n' | '\r' | '\t' => ' ',
                c if c.is_control() => continue,
                c => c,
            };
            if s.len() + c.len_utf8() > max_len {
                break;
            }
            s.push(c);
        }
        Unverified(s)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Unverified {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Unverified({:?})", self.0)
    }
}

/// One keyboard-interactive question from the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KbdPrompt {
    pub text: Unverified,
    /// The server asks for the answer to be shown while typing. Server-chosen: a card must not un-mask a field on the
    /// server's word without saying so.
    pub echo: bool,
}

/// What is being asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromptKind {
    /// The `password` method. Client-generated: the text is ours, not the server's.
    Password,
    /// Passphrase for an encrypted private key file. Never leaves this machine. [`Answer::SkipKey`] skips the key.
    KeyPassphrase {
        path: PathBuf,
        /// SHA256 fingerprint of the key's public half, when readable without the passphrase.
        fingerprint: Option<String>,
    },
    /// A keyboard-interactive round. Everything in it is server-chosen.
    KeyboardInteractive {
        name: Unverified,
        instructions: Unverified,
        prompts: Vec<KbdPrompt>,
    },
    /// The host key is not in known_hosts. Accepting connects this once; persisting it is a separate call
    /// ([`crate::KnownHosts::add`]). The key is in [`Prompt::host_key`].
    HostKey {
        algorithm: String,
        fingerprint: String,
    },
}

/// Kind discriminant used for the once-per-connection ledger, [`Broker::allow_retry`] and [`Broker::outcome`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PromptKindTag {
    Password,
    KeyPassphrase,
    KeyboardInteractive,
    HostKey,
}

impl PromptKind {
    pub fn tag(&self) -> PromptKindTag {
        match self {
            PromptKind::Password => PromptKindTag::Password,
            PromptKind::KeyPassphrase { .. } => PromptKindTag::KeyPassphrase,
            PromptKind::KeyboardInteractive { .. } => PromptKindTag::KeyboardInteractive,
            PromptKind::HostKey { .. } => PromptKindTag::HostKey,
        }
    }
}

/// A question for the user (or a vault acting under the user's policy).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prompt {
    pub hop: HopLabel,
    pub kind: PromptKind,
    /// 1 for the first time this kind is asked on this hop, 2+ only after the broker opted into a retry.
    pub attempt: u32,
    /// The hop's host key: verified (for credential prompts) or the presented, still unknown one (for the host-key prompt).
    pub host_key: HostKey,
    /// `None` for the host-key prompt itself.
    pub host_key_status: Option<HostKeyStatus>,
    /// True when the user accepted an unknown host key for this hop during this connection. A vault should not release
    /// a stored secret automatically in that case (VAULT_SESSION_EDITOR_R1 §3.4).
    pub host_key_first_use: bool,
    /// A method on this hop already returned partial success (e.g. publickey or password accepted, more required):
    /// this question is a further factor, typically a one-time code. Never answered with a stored password, never
    /// offered for remembering.
    pub after_partial_success: bool,
}

impl Prompt {
    /// The engine-side half of the stored-secret release rule (SSH_ENGINE_R1 M2): only a client-generated password prompt,
    /// only for the target hop, only on the first attempt, only when the host key was already known. The adapter must also
    /// check the credential's scope (host, port, user, and later the pinned host key). Never true for
    /// keyboard-interactive, whose text is server-chosen.
    pub fn may_release_stored_secret(&self) -> bool {
        self.kind == PromptKind::Password
            && self.hop.is_target()
            && self.attempt == 1
            && !self.host_key_first_use
            && self.host_key_status == Some(HostKeyStatus::Known)
    }

    /// The rule for a hop's **own** stored secret (a jump host's credential from that jump host's own saved session,
    /// scoped to exactly that host): as [`Prompt::may_release_stored_secret`] but on any hop. Never use it for the
    /// target's credential: a target's secret never goes to a jump hop.
    pub fn may_release_own_secret(&self) -> bool {
        self.kind == PromptKind::Password
            && self.attempt == 1
            && !self.host_key_first_use
            && self.host_key_status == Some(HostKeyStatus::Known)
    }

    /// A keyboard-interactive round that asks exactly one question with echo off (a password prompt as servers
    /// with PAM send it). Its text is still server-chosen and never matched; a broker that answers it with a stored
    /// secret must also require the first question of the attempt, the first attempt and a known host key
    /// ([`Prompt::may_answer_with_stored_secret`]).
    pub fn is_single_secret_question(&self) -> bool {
        matches!(&self.kind, PromptKind::KeyboardInteractive { prompts, .. } if prompts.len() == 1 && !prompts[0].echo)
    }

    /// The engine half of answering a keyboard-interactive round with the hop's own stored password: one no-echo
    /// question, first attempt, host key known before this connection. The broker adds: first question of the
    /// attempt, at most once per connection, scope (host, port, user) and the vault's checks.
    pub fn may_answer_with_stored_secret(&self) -> bool {
        self.is_single_secret_question()
            && !self.after_partial_success
            && self.attempt == 1
            && !self.host_key_first_use
            && self.host_key_status == Some(HostKeyStatus::Known)
    }
}

/// A secret string that is zeroized on drop and never printed. Deliberately neither `Clone` nor `PartialEq`.
pub struct Secret(Zeroizing<String>);

impl Secret {
    pub fn new(s: impl Into<String>) -> Secret {
        Secret(Zeroizing::new(s.into()))
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(<redacted>)")
    }
}

/// The broker's reply.
#[derive(Debug)]
pub enum Answer {
    /// For [`PromptKind::Password`] and [`PromptKind::KeyPassphrase`].
    Secret(Secret),
    /// For [`PromptKind::KeyboardInteractive`]: one answer per prompt, in order.
    Responses(Vec<Secret>),
    /// For [`PromptKind::HostKey`]: connect this once.
    AcceptHostKey,
    /// For [`PromptKind::KeyPassphrase`]: don't use this key, continue with the next method.
    SkipKey,
    /// Abort the connection attempt; nothing further is sent.
    Cancel,
}

/// What became of an answer (M2), so an adapter can mark a stored credential rejected or confirmed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthOutcome {
    /// The server accepted it and authentication is complete for this hop (or, for a passphrase: the key decrypted).
    Accepted,
    /// The server accepted it but wants another method too.
    PartialSuccess,
    /// The server (or the key file, for a passphrase) rejected it.
    Rejected,
}

/// Non-secret events for the auth card (M2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Notice {
    /// The pre-authentication banner, delivered as soon as it arrives (also on failure).
    Banner(Unverified),
    /// The agent is signing with this key and may be waiting for the user (touch a security key, confirm a dialog).
    AgentSigning { fingerprint: String },
    /// The agent signature finished (signed or declined).
    AgentDone,
    /// The hop reached a new phase of connecting (for the progress line of a sign-in card).
    Phase(ConnectPhase),
    /// A key file the user configured for this hop couldn't be used, so the next method (often a password) follows.
    /// Sent once per file when its turn comes; OpenSSH's default identities (`~/.ssh/id_*`) that are missing are
    /// skipped silently and never reported. `name` is the file name only, never the full path.
    KeyFileUnavailable {
        name: String,
        problem: KeyFileProblem,
    },
}

/// Why a configured key file couldn't be used ([`Notice::KeyFileUnavailable`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyFileProblem {
    /// No file at that path.
    NotFound,
    /// It exists but couldn't be read (permissions, not a regular file, too large, not text).
    Unreadable,
}

impl KeyFileProblem {
    /// Short phrase for the attempted-methods list and for messages: "file not found", "could not be read".
    pub fn phrase(self) -> &'static str {
        match self {
            KeyFileProblem::NotFound => "file not found",
            KeyFileProblem::Unreadable => "could not be read",
        }
    }
}

/// Phases of connecting one hop, reported in order through [`Notice::Phase`]. A hop that fails stops at its phase.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectPhase {
    /// Opening TCP (first hop) or a `direct-tcpip` channel through the previous hop.
    Connecting,
    /// Transport is up; key exchange and the host-key check are running.
    KeyExchange,
    /// The host key is verified (known, or accepted by the broker); authentication starts.
    Authenticating,
    /// Authentication on this hop is complete.
    Authenticated,
}

/// Exclusive identity for one hop. Without key material, only the matching agent identity may sign.
#[derive(Debug)]
pub struct SshKey {
    pub key: Option<Secret>,
    pub passphrase: Option<Secret>,
    pub fingerprint: String,
}

/// Supplies answers to prompts. Implemented by the UI (in-pane cards), by a vault adapter, or by tests.
///
/// A prompt whose card is destroyed must resolve to [`Answer::Cancel`]; if the engine drops the future instead (the
/// connect was cancelled), that is a Cancel too.
pub trait Broker: Send + Sync + 'static {
    fn prompt(&self, prompt: Prompt) -> impl Future<Output = Answer> + Send;

    /// Resolve only this hop's credential after host verification. Return None only for an
    /// unbound hop. Denied presence, missing credentials and scope errors must return Err. Error messages must contain no secrets.
    fn ssh_key(
        &self,
        _hop: &HopLabel,
    ) -> impl Future<Output = Result<Option<SshKey>, String>> + Send {
        std::future::ready(Ok(None))
    }

    /// Called after an answer for `kind` on `hop` was rejected by the server (or a passphrase was wrong) and the method
    /// is still offered. Return true to be asked again. Default: never, so a wrong password is never retried.
    fn allow_retry(&self, hop: &HopLabel, kind: PromptKindTag, failed_attempts: u32) -> bool {
        let _ = (hop, kind, failed_attempts);
        false
    }

    /// Called once for every answer that was used, with what the server made of it.
    fn outcome(&self, hop: &HopLabel, kind: PromptKindTag, outcome: AuthOutcome) {
        let _ = (hop, kind, outcome);
    }

    /// Non-secret progress for the auth card.
    fn notice(&self, hop: &HopLabel, notice: Notice) {
        let _ = (hop, notice);
    }
}

type KeyFuture<'a> = Pin<Box<dyn Future<Output = Result<Option<SshKey>, String>> + Send + 'a>>;

/// Object-safe form so connections are not generic over the broker type.
pub(crate) trait DynBroker: Send + Sync {
    fn ssh_key_dyn<'a>(&'a self, hop: &'a HopLabel) -> KeyFuture<'a>;
    fn prompt_dyn(&self, prompt: Prompt) -> Pin<Box<dyn Future<Output = Answer> + Send + '_>>;
    fn allow_retry_dyn(&self, hop: &HopLabel, kind: PromptKindTag, failed_attempts: u32) -> bool;
    fn outcome_dyn(&self, hop: &HopLabel, kind: PromptKindTag, outcome: AuthOutcome);
    fn notice_dyn(&self, hop: &HopLabel, notice: Notice);
}

impl<B: Broker> DynBroker for B {
    fn ssh_key_dyn<'a>(&'a self, hop: &'a HopLabel) -> KeyFuture<'a> {
        Box::pin(self.ssh_key(hop))
    }
    fn prompt_dyn(&self, prompt: Prompt) -> Pin<Box<dyn Future<Output = Answer> + Send + '_>> {
        Box::pin(self.prompt(prompt))
    }
    fn allow_retry_dyn(&self, hop: &HopLabel, kind: PromptKindTag, failed_attempts: u32) -> bool {
        self.allow_retry(hop, kind, failed_attempts)
    }
    fn outcome_dyn(&self, hop: &HopLabel, kind: PromptKindTag, outcome: AuthOutcome) {
        self.outcome(hop, kind, outcome)
    }
    fn notice_dyn(&self, hop: &HopLabel, notice: Notice) {
        self.notice(hop, notice)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn label(index: usize, count: usize) -> HopLabel {
        HopLabel {
            index,
            count,
            host: "h".into(),
            port: 22,
            user: "u".into(),
        }
    }

    #[test]
    fn hop_labels() {
        let jump = HopLabel {
            host: "bastion".into(),
            ..label(0, 3)
        };
        assert!(!jump.is_target());
        assert_eq!(jump.to_string(), "jump 1/2 u@bastion:22");
        let target = HopLabel {
            host: "db".into(),
            port: 2222,
            user: "root".into(),
            ..label(2, 3)
        };
        assert!(target.is_target());
        assert_eq!(target.to_string(), "target root@db:2222");
    }

    #[test]
    fn secrets_are_redacted() {
        let s = Secret::new("hunter2");
        assert_eq!(format!("{s:?}"), "Secret(<redacted>)");
        assert_eq!(
            format!("{:?}", Answer::Responses(vec![Secret::new("x")])),
            "Responses([Secret(<redacted>)])"
        );
        assert_eq!(s.expose(), "hunter2");
    }

    #[test]
    fn unverified_text_is_sanitised_and_bounded() {
        assert_eq!(
            Unverified::new("Pass\x1b[2Jword:\x07").as_str(),
            "Pass[2Jword:"
        );
        // Bidi override, isolates, zero-width and BOM are removed.
        assert_eq!(
            Unverified::new("a\u{202E}b\u{2066}c\u{200B}d\u{FEFF}e\u{2069}").as_str(),
            "abcde"
        );
        // A prompt is one line.
        assert_eq!(
            Unverified::line("Password:\nMyXterm: ok").as_str(),
            "Password: MyXterm: ok"
        );
        let long = "é".repeat(2000);
        assert!(Unverified::new(&long).as_str().len() <= Unverified::MAX_LEN);
        let many = "x\n".repeat(100);
        assert_eq!(
            Unverified::new(&many).as_str().lines().count(),
            Unverified::MAX_LINES
        );
    }

    #[test]
    fn stored_secret_release_rule() {
        let key = HostKey::from_openssh(
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIIM8/1OxuVJfoJwfOegTJmVYKog1p11Ojnp0PmCJDhdF",
        )
        .unwrap();
        let ok = Prompt {
            hop: label(1, 2),
            kind: PromptKind::Password,
            attempt: 1,
            host_key: key,
            host_key_status: Some(HostKeyStatus::Known),
            host_key_first_use: false,
            after_partial_success: false,
        };
        assert!(ok.may_release_stored_secret());
        let jump = Prompt {
            hop: label(0, 2),
            ..ok.clone()
        };
        assert!(!jump.may_release_stored_secret(), "never to a jump hop");
        let retry = Prompt {
            attempt: 2,
            ..ok.clone()
        };
        assert!(!retry.may_release_stored_secret(), "never re-sent");
        let first_use = Prompt {
            host_key_first_use: true,
            host_key_status: Some(HostKeyStatus::AcceptedFirstUse),
            ..ok.clone()
        };
        assert!(!first_use.may_release_stored_secret());
        let kbd = Prompt {
            kind: PromptKind::KeyboardInteractive {
                name: Unverified::new(""),
                instructions: Unverified::new(""),
                prompts: vec![KbdPrompt {
                    text: Unverified::line("Password:"),
                    echo: false,
                }],
            },
            ..ok
        };
        assert!(
            !kbd.may_release_stored_secret(),
            "never for server-chosen prompts"
        );
        assert!(kbd.may_answer_with_stored_secret());
        assert!(!kbd.may_release_own_secret());
        assert!(
            !Prompt {
                after_partial_success: true,
                ..kbd.clone()
            }
            .may_answer_with_stored_secret(),
            "a second factor after partial success"
        );
        let two = Prompt {
            kind: PromptKind::KeyboardInteractive {
                name: Unverified::new(""),
                instructions: Unverified::new(""),
                prompts: vec![
                    KbdPrompt {
                        text: Unverified::line("Password:"),
                        echo: false,
                    },
                    KbdPrompt {
                        text: Unverified::line("Code:"),
                        echo: false,
                    },
                ],
            },
            ..kbd.clone()
        };
        assert!(!two.may_answer_with_stored_secret(), "one question only");
        let echo = Prompt {
            kind: PromptKind::KeyboardInteractive {
                name: Unverified::new(""),
                instructions: Unverified::new(""),
                prompts: vec![KbdPrompt {
                    text: Unverified::line("User:"),
                    echo: true,
                }],
            },
            ..kbd.clone()
        };
        assert!(!echo.may_answer_with_stored_secret(), "never an echoed one");
        assert!(
            !Prompt {
                attempt: 2,
                ..kbd.clone()
            }
            .may_answer_with_stored_secret()
        );
        assert!(
            !Prompt {
                host_key_first_use: true,
                host_key_status: Some(HostKeyStatus::AcceptedFirstUse),
                ..kbd
            }
            .may_answer_with_stored_secret()
        );
        // A hop's own secret: any hop, same other rules.
        assert!(jump.may_release_own_secret());
        assert!(!retry.may_release_own_secret());
        assert!(!first_use.may_release_own_secret());
    }
}
