//! An app that a person let into their account, and the code that starts
//! its session.

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use kernel::{TimeDelta, Timestamp};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::{
    AppAddress, AppName, AppTokenKind, IdentityError, RefreshToken, ReturnAddress, SecretToken,
    SessionId,
};

/// What a [`CodeChallenge`] was made from, which the app shows as it
/// exchanges its code: whoever else has seen the code has not seen this.
/// The app's OAuth `code_verifier` (RFC 7636), checked for its form alone.
fn is_verifier(verifier: &str) -> bool {
    (43..=128).contains(&verifier.len())
        && verifier
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-._~".contains(&byte))
}

/// The SHA-256 of a secret that the app made up and keeps until it
/// exchanges its code: the app's OAuth `code_challenge`, by the method
/// `S256`, the only one taken here (RFC 7636).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CodeChallenge([u8; 32]);

impl CodeChallenge {
    /// The challenge, from the 43 characters of URL-safe base64 that an app
    /// sends.
    pub fn parse(challenge: &str) -> Result<Self, IdentityError> {
        URL_SAFE_NO_PAD
            .decode(challenge)
            .ok()
            .and_then(|bytes| Self::from_slice(&bytes))
            .ok_or(IdentityError::InvalidAppRequest(
                "`code_challenge` must be the SHA-256 of the code verifier, in base64url",
            ))
    }

    /// Rebuilds a stored challenge. `None` unless `bytes` is 32 bytes long.
    pub fn from_slice(bytes: &[u8]) -> Option<Self> {
        bytes.try_into().ok().map(Self)
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// Whether it was made from `verifier`.
    pub fn is_met_by(&self, verifier: &str) -> bool {
        is_verifier(verifier) && Sha256::digest(verifier.as_bytes()).as_slice() == self.0
    }
}

/// What an app asks a person for, once it is checked: to act for them at
/// `resource`, and to be told so at `return_address`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Connection {
    pub address: AppAddress,
    /// What the app calls itself, if people can read it.
    pub name: Option<AppName>,
    /// The one thing that the app's tokens are for, by its address: its
    /// OAuth `resource` (RFC 8707).
    pub resource: String,
    pub return_address: ReturnAddress,
    pub challenge: CodeChallenge,
}

/// An app that a person let into their account, from when they did until
/// they disconnect it, or it goes unused for as long as a session may.
///
/// It is a session of the person's own, whose id it has: a chain of refresh
/// tokens, each of which works once ([`RefreshToken`]), which starts with
/// the code that the app got as they let it in. So whatever ends a person's
/// sessions ends it too, such as a new password, and whatever deletes their
/// tokens deletes its.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectedApp {
    id: SessionId,
    user_id: Uuid,
    address: String,
    name: Option<String>,
    resource: String,
    return_address: String,
    challenge: CodeChallenge,
    connected_at: Timestamp,
    last_used_at: Option<Timestamp>,
    expires_at: Timestamp,
}

/// A [`ConnectedApp`] as it is stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredConnectedApp {
    pub id: SessionId,
    pub user_id: Uuid,
    pub address: String,
    pub name: Option<String>,
    pub resource: String,
    pub return_address: String,
    pub challenge: CodeChallenge,
    pub connected_at: Timestamp,
    pub last_used_at: Option<Timestamp>,
    pub expires_at: Timestamp,
}

impl ConnectedApp {
    /// How long the app has to exchange its code: it does so at once.
    pub const CODE_LIFETIME: TimeDelta = TimeDelta::seconds(60);

    /// The user lets the app in at `now`. Returns the connection, the code,
    /// to hand over once, and the code as it is stored: the first token of
    /// the connection's session.
    pub fn connect(
        user_id: Uuid,
        asked: Connection,
        now: Timestamp,
    ) -> (Self, SecretToken, RefreshToken) {
        let id = SessionId::new();
        let code = SecretToken::generate();
        let stored = RefreshToken::issue(
            code.hash_of(AppTokenKind::Code),
            id,
            user_id,
            now,
            Self::CODE_LIFETIME,
        );
        let app = Self {
            id,
            user_id,
            address: asked.address.as_str().to_owned(),
            name: asked.name.map(|name| name.as_str().to_owned()),
            resource: asked.resource,
            return_address: asked.return_address.as_str().to_owned(),
            challenge: asked.challenge,
            connected_at: now,
            last_used_at: None,
            expires_at: stored.expires_at(),
        };
        (app, code, stored)
    }

    /// Rebuilds a stored connection. For repository adapters only.
    pub fn restore(stored: StoredConnectedApp) -> Self {
        Self {
            id: stored.id,
            user_id: stored.user_id,
            address: stored.address,
            name: stored.name,
            resource: stored.resource,
            return_address: stored.return_address,
            challenge: stored.challenge,
            connected_at: stored.connected_at,
            last_used_at: stored.last_used_at,
            expires_at: stored.expires_at,
        }
    }

    /// Records that the app got `token`, the next of its session: it was
    /// used then, and goes on until that token expires.
    pub fn renew(&mut self, token: &RefreshToken) {
        self.last_used_at = Some(token.issued_at());
        self.expires_at = token.expires_at();
    }

    /// The connection's id: its session's.
    pub fn id(&self) -> SessionId {
        self.id
    }

    /// Whose account it is connected to.
    pub fn user_id(&self) -> Uuid {
        self.user_id
    }

    /// The app's address, as [`AppAddress`] read it.
    pub fn address(&self) -> &str {
        &self.address
    }

    /// Whom people know the app as: the host of its address.
    pub fn host(&self) -> &str {
        crate::app_address::host_of(&self.address)
    }

    /// What the app called itself as it was let in. Nothing proves it.
    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    /// The one thing that its tokens are for.
    pub fn resource(&self) -> &str {
        &self.resource
    }

    /// Where the code went.
    pub fn return_address(&self) -> &str {
        &self.return_address
    }

    /// The host of [`return_address`](Self::return_address), and its port if
    /// it has one, for the person to read.
    pub fn returns_to(&self) -> &str {
        crate::app_address::host_of(&self.return_address)
    }

    pub fn challenge(&self) -> &CodeChallenge {
        &self.challenge
    }

    pub fn connected_at(&self) -> Timestamp {
        self.connected_at
    }

    /// When it last got a token. `None` until it has exchanged its code.
    pub fn last_used_at(&self) -> Option<Timestamp> {
        self.last_used_at
    }

    /// When it ends, unless it gets another token before.
    pub fn expires_at(&self) -> Timestamp {
        self.expires_at
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TokenHash;

    /// The example of RFC 7636, appendix B.
    const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
    const CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";

    fn asked() -> Connection {
        Connection {
            address: AppAddress::parse("https://claude.ai/oauth/client").unwrap(),
            name: AppName::parse("Claude"),
            resource: "https://api.example.com/mcp".to_owned(),
            return_address: ReturnAddress::parse("https://claude.ai/callback").unwrap(),
            challenge: CodeChallenge::parse(CHALLENGE).unwrap(),
        }
    }

    #[test]
    fn only_the_verifier_that_made_it_meets_a_challenge() {
        let challenge = CodeChallenge::parse(CHALLENGE).unwrap();

        assert!(challenge.is_met_by(VERIFIER));
        assert_eq!(
            CodeChallenge::from_slice(challenge.as_bytes()),
            Some(challenge)
        );
        assert_eq!(CodeChallenge::from_slice(&[0; 31]), None);
        for other in [
            "",
            CHALLENGE,
            VERIFIER.split_at(1).1,
            &VERIFIER.to_lowercase(),
            &format!("{VERIFIER} "),
        ] {
            assert!(!challenge.is_met_by(other), "{other:?}");
        }
        for refused in [
            "",
            "plain",
            CHALLENGE.split_at(1).1,
            &format!("{CHALLENGE}="),
            &format!("{CHALLENGE}A"),
            // The same bytes, written in another way.
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cN",
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw+cM",
        ] {
            assert!(CodeChallenge::parse(refused).is_err(), "{refused:?}");
        }
    }

    #[test]
    fn a_verifier_must_be_long_enough_that_nobody_guesses_it() {
        let made_from = |verifier: &str| CodeChallenge(Sha256::digest(verifier).into());

        for verifier in ["a".repeat(43), "~._-".repeat(32)] {
            assert!(made_from(&verifier).is_met_by(&verifier), "{verifier}");
        }
        for verifier in [
            String::new(),
            "a".repeat(42),
            "a".repeat(129),
            format!("{}+", "a".repeat(43)),
        ] {
            assert!(!made_from(&verifier).is_met_by(&verifier), "{verifier}");
        }
    }

    #[test]
    fn an_app_is_connected_with_a_code_that_works_for_a_minute() {
        let now = Timestamp::parse_from_rfc3339("2026-12-26T01:00:00Z").unwrap();
        let user = Uuid::now_v7();

        let (mut app, code, stored) = ConnectedApp::connect(user, asked(), now);

        assert_eq!((app.user_id(), stored.user_id()), (user, user));
        assert_eq!(app.id(), stored.session_id());
        assert_eq!((app.host(), app.returns_to()), ("claude.ai", "claude.ai"));
        assert_eq!(app.name(), Some("Claude"));
        assert_eq!(app.connected_at(), now);
        assert_eq!(app.last_used_at(), None);
        assert_eq!(stored.expires_at(), now + TimeDelta::seconds(60));
        assert_eq!(app.expires_at(), stored.expires_at());
        assert_eq!(
            stored.hash(),
            &TokenHash::of_app(AppTokenKind::Code, code.expose())
        );

        let later = now + TimeDelta::seconds(5);
        let next = RefreshToken::issue(
            SecretToken::generate().hash_of(AppTokenKind::Refresh),
            app.id(),
            user,
            later,
            TimeDelta::days(30),
        );
        app.renew(&next);
        assert_eq!(app.last_used_at(), Some(later));
        assert_eq!(app.expires_at(), later + TimeDelta::days(30));
        assert_eq!(app.connected_at(), now);
    }

    mod properties {
        use proptest::prelude::*;
        use proptest::string::string_regex;

        use super::*;

        proptest! {
            #[test]
            fn a_challenge_is_written_in_one_way(
                text in prop_oneof![
                    string_regex("[a-zA-Z0-9_-]{42}[a-zA-Z0-9_-]").unwrap(),
                    string_regex("[a-zA-Z0-9_+/=-]{40,46}").unwrap(),
                    any::<String>(),
                ],
                bytes in any::<[u8; 32]>(),
            ) {
                if let Ok(challenge) = CodeChallenge::parse(&text) {
                    prop_assert_eq!(URL_SAFE_NO_PAD.encode(challenge.as_bytes()), text);
                }
                let challenge = CodeChallenge(bytes);
                let written = URL_SAFE_NO_PAD.encode(bytes);
                prop_assert_eq!(CodeChallenge::parse(&written).ok(), Some(challenge));
            }
        }
    }
}
