//! Low-level, experimental GSS-API adapter for Apple RFB security type 35.
//!
//! This module deliberately handles only GSS context tokens and protected messages. It does not
//! define the surrounding RFB framing or the target service principal name. GSS calls are
//! synchronous and may contact a KDC, so callers must run them outside an async executor thread.

pub mod apple_rsa;
pub mod apple_srp;

use std::fmt;
use std::ops::Deref;

use cross_krb5::{ClientCtx, InitiateFlags, K5Ctx, PendingClientCtx, Step};
use zeroize::Zeroizing;

/// Bound both peer-controlled GSS input and generated tokens before returning them to a caller.
pub const MAX_TOKEN_SIZE: usize = 1 << 20;

/// Opaque output from one GSS context-establishment step.
#[derive(PartialEq, Eq)]
pub struct TokenStep {
    /// Token to send unchanged to the peer. `None` means this step has no output token.
    pub output_token: Option<Zeroizing<Vec<u8>>>,
    /// True only after the GSS context has been established.
    pub complete: bool,
}

impl fmt::Debug for TokenStep {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TokenStep")
            .field("output_token", &self.output_token.as_ref().map(|t| t.len()))
            .field("complete", &self.complete)
            .finish()
    }
}

/// Errors intentionally omit native GSS diagnostics, which can contain identity details.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GssError {
    InvalidTarget,
    InvalidState,
    TokenTooLarge,
    ContextEstablishment,
    MessageProtection,
}

impl fmt::Display for GssError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidTarget => "invalid GSS target principal",
            Self::InvalidState => "GSS operation is invalid in the current state",
            Self::TokenTooLarge => "GSS token exceeds the configured size limit",
            Self::ContextEstablishment => "GSS context establishment failed",
            Self::MessageProtection => "GSS message protection failed",
        })
    }
}

impl std::error::Error for GssError {}

enum State {
    New,
    Pending(PendingClientCtx),
    Established(ClientCtx),
    Failed,
}

/// Client-side GSS context using the current operating-system Kerberos credentials.
///
/// Constructing this value is lazy. `start` performs credential acquisition and creates the first
/// token. No password is accepted or retained by this adapter. `target_principal` is an
/// application-supplied GSS service principal and is not inferred or validated against Apple
/// Screen Sharing deployments here.
pub struct GssClient {
    target_principal: String,
    state: State,
}

impl GssClient {
    /// Creates an inert client. Credential acquisition starts only when [`Self::start`] is called.
    pub fn new(target_principal: impl Into<String>) -> Result<Self, GssError> {
        let target_principal = target_principal.into();
        if target_principal.is_empty()
            || target_principal.len() > 4096
            || target_principal.chars().any(char::is_control)
        {
            return Err(GssError::InvalidTarget);
        }
        Ok(Self {
            target_principal,
            state: State::New,
        })
    }

    /// Acquires the current user's OS Kerberos credential and returns the initial opaque token.
    ///
    /// The secure `InitiateFlags::empty()` defaults require mutual authentication and
    /// confidentiality. This call is synchronous and can perform credential or KDC work.
    pub fn start(&mut self) -> Result<Zeroizing<Vec<u8>>, GssError> {
        if !matches!(&self.state, State::New) {
            return Err(GssError::InvalidState);
        }
        self.state = State::Failed;
        let (pending, token) =
            ClientCtx::new(InitiateFlags::empty(), None, &self.target_principal, None)
                .map_err(|_| GssError::ContextEstablishment)?;
        let token = token.deref();
        if token.len() > MAX_TOKEN_SIZE {
            return Err(GssError::TokenTooLarge);
        }
        self.state = State::Pending(pending);
        Ok(Zeroizing::new(token.to_vec()))
    }

    /// Supplies one opaque peer token and advances context negotiation by one GSS step.
    pub fn step(&mut self, input_token: &[u8]) -> Result<TokenStep, GssError> {
        if input_token.len() > MAX_TOKEN_SIZE {
            self.state = State::Failed;
            return Err(GssError::TokenTooLarge);
        }
        let state = std::mem::replace(&mut self.state, State::Failed);
        let pending = match state {
            State::Pending(pending) => pending,
            state => {
                self.state = state;
                return Err(GssError::InvalidState);
            }
        };

        match pending.step(input_token) {
            Ok(Step::Continue((pending, token))) => {
                let token = token.deref();
                if token.len() > MAX_TOKEN_SIZE {
                    return Err(GssError::TokenTooLarge);
                }
                self.state = State::Pending(pending);
                Ok(TokenStep {
                    output_token: Some(Zeroizing::new(token.to_vec())),
                    complete: false,
                })
            }
            Ok(Step::Finished((context, token))) => {
                let output_token = token.map(|token| Zeroizing::new(token.deref().to_vec()));
                if output_token
                    .as_ref()
                    .is_some_and(|token| token.len() > MAX_TOKEN_SIZE)
                {
                    return Err(GssError::TokenTooLarge);
                }
                self.state = State::Established(context);
                Ok(TokenStep {
                    output_token,
                    complete: true,
                })
            }
            Err(_) => Err(GssError::ContextEstablishment),
        }
    }

    /// Reports whether mutual authentication and context establishment completed.
    pub fn is_complete(&self) -> bool {
        matches!(&self.state, State::Established(_))
    }

    /// Wraps a message with GSS confidentiality and integrity protection.
    pub fn wrap(&mut self, plaintext: &[u8]) -> Result<Zeroizing<Vec<u8>>, GssError> {
        if plaintext.len() > MAX_TOKEN_SIZE {
            self.state = State::Failed;
            return Err(GssError::TokenTooLarge);
        }
        let wrapped = match &mut self.state {
            State::Established(context) => context.wrap(true, plaintext),
            _ => return Err(GssError::InvalidState),
        };
        let wrapped = match wrapped {
            Ok(wrapped) => wrapped,
            Err(_) => {
                self.state = State::Failed;
                return Err(GssError::MessageProtection);
            }
        };
        if wrapped.deref().len() > MAX_TOKEN_SIZE {
            self.state = State::Failed;
            return Err(GssError::TokenTooLarge);
        }
        Ok(Zeroizing::new(wrapped.deref().to_vec()))
    }

    /// Unwraps a peer message, verifying GSS integrity before returning plaintext.
    pub fn unwrap(&mut self, wrapped: &[u8]) -> Result<Zeroizing<Vec<u8>>, GssError> {
        if wrapped.len() > MAX_TOKEN_SIZE {
            self.state = State::Failed;
            return Err(GssError::TokenTooLarge);
        }
        let plaintext = match &mut self.state {
            State::Established(context) => context.unwrap(wrapped),
            _ => return Err(GssError::InvalidState),
        };
        let plaintext = match plaintext {
            Ok(plaintext) => plaintext,
            Err(_) => {
                self.state = State::Failed;
                return Err(GssError::MessageProtection);
            }
        };
        if plaintext.deref().len() > MAX_TOKEN_SIZE {
            self.state = State::Failed;
            return Err(GssError::TokenTooLarge);
        }
        Ok(Zeroizing::new(plaintext.deref().to_vec()))
    }
}

#[cfg(test)]
mod tests {
    use super::{GssClient, GssError, MAX_TOKEN_SIZE, TokenStep};
    use zeroize::Zeroizing;

    #[test]
    fn construction_is_lazy_and_protected_operations_require_a_context() {
        let mut client = GssClient::new("vnc/host.example@EXAMPLE.COM").unwrap();

        assert!(!client.is_complete());
        assert_eq!(client.wrap(b"key"), Err(GssError::InvalidState));
        assert_eq!(client.unwrap(b"token"), Err(GssError::InvalidState));
        assert_eq!(client.step(b"peer token"), Err(GssError::InvalidState));
    }

    #[test]
    fn invalid_or_unbounded_target_principals_are_rejected() {
        assert_eq!(GssClient::new("").err(), Some(GssError::InvalidTarget));
        assert_eq!(
            GssClient::new("vnc/host\n@EXAMPLE.COM").err(),
            Some(GssError::InvalidTarget)
        );
        assert_eq!(
            GssClient::new("x".repeat(4097)).err(),
            Some(GssError::InvalidTarget)
        );
    }

    #[test]
    fn oversized_peer_tokens_fail_closed_before_gss_processing() {
        let mut client = GssClient::new("vnc/host@EXAMPLE.COM").unwrap();
        let token = vec![0; MAX_TOKEN_SIZE + 1];

        assert_eq!(client.step(&token), Err(GssError::TokenTooLarge));
        assert_eq!(client.start(), Err(GssError::InvalidState));
        assert!(!client.is_complete());
    }

    #[test]
    fn token_debug_output_never_contains_token_bytes() {
        let token = TokenStep {
            output_token: Some(Zeroizing::new(vec![0xa5; 16])),
            complete: false,
        };

        let debug = format!("{token:?}");
        assert!(debug.contains("16"));
        assert!(!debug.contains("165"));
        assert!(!debug.contains("["));
    }
}
