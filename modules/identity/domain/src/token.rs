use std::fmt;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use sha2::{Digest, Sha256};

/// A random secret handed to a client: a refresh token, or the token in an
/// email link. 256 bits from the operating system's generator (as for
/// `Uuid::now_v7`), written as 43 characters of URL-safe base64.
///
/// Only its [`TokenHash`] is stored, so the secret exists only in the
/// response or the email that delivers it. `Debug` never shows it.
#[derive(Clone, PartialEq, Eq)]
pub struct SecretToken(String);

impl SecretToken {
    pub fn generate() -> Self {
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes)
            .expect("the operating system's random number generator is available");
        Self(URL_SAFE_NO_PAD.encode(bytes))
    }

    pub fn hash(&self) -> TokenHash {
        TokenHash::of(&self.0)
    }

    /// Its hash as what an app gets, of `kind`.
    pub fn hash_of(&self, kind: AppTokenKind) -> TokenHash {
        TokenHash::of_app(kind, &self.0)
    }

    /// The secret itself, to hand to the client.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for SecretToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretToken(<redacted>)")
    }
}

/// What an app that a person connected exchanges for tokens
/// ([`ConnectedApp`](crate::ConnectedApp)).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppTokenKind {
    /// The code that it got as the person let it in.
    Code,
    /// The refresh token that came with its last access token.
    Refresh,
}

/// The SHA-256 hash of a [`SecretToken`]: what is stored and looked up.
///
/// A fast hash is enough here, unlike for passwords: the secret is random
/// and 256 bits long, so nobody can guess it from its hash.
///
/// What an app gets is hashed in another way than a person's own refresh
/// token ([`of_app`](Self::of_app)), though they are kept in one table. So
/// it is unknown wherever a person's own is asked for, at this release and
/// at those before apps: an app cannot sign the person out elsewhere with
/// it, nor turn it into a session that may do all that they may.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TokenHash([u8; 32]);

impl TokenHash {
    /// The hash of a token a client presented. Any string will do: one that
    /// was never issued matches nothing.
    pub fn of(token: &str) -> Self {
        Self(Sha256::digest(token.as_bytes()).into())
    }

    /// The hash of a token that an app presented as one of `kind`. No text
    /// has it as its [`of`](Self::of): it is of a byte that no text in
    /// UTF-8 holds, then of the kind, then of the token.
    pub fn of_app(kind: AppTokenKind, token: &str) -> Self {
        let kind = match kind {
            AppTokenKind::Code => 1,
            AppTokenKind::Refresh => 2,
        };
        let digest = Sha256::new()
            .chain_update([0xff, kind])
            .chain_update(token.as_bytes());
        Self(digest.finalize().into())
    }

    /// Rebuilds a stored hash. `None` unless `bytes` is 32 bytes long.
    pub fn from_slice(bytes: &[u8]) -> Option<Self> {
        bytes.try_into().ok().map(Self)
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_random_url_safe_and_found_by_their_hash() {
        let token = SecretToken::generate();

        assert_eq!(token.expose().len(), 43);
        assert!(
            token
                .expose()
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        );
        assert_ne!(token, SecretToken::generate());
        assert_eq!(token.hash(), TokenHash::of(token.expose()));
        assert_eq!(
            TokenHash::from_slice(token.hash().as_bytes()),
            Some(token.hash())
        );
        assert_eq!(TokenHash::from_slice(&[0; 31]), None);
        assert!(!format!("{token:?}").contains(token.expose()));
    }

    #[test]
    fn what_an_app_gets_is_found_only_as_what_it_is() {
        let token = SecretToken::generate();
        let own = token.hash();
        let code = token.hash_of(AppTokenKind::Code);
        let refresh = token.hash_of(AppTokenKind::Refresh);

        assert_eq!(code, TokenHash::of_app(AppTokenKind::Code, token.expose()));
        assert!(own != code && own != refresh && code != refresh);
        // Nor does a token that starts as the other's hash does find it.
        for start in ["\u{ff}\u{1}", "\u{1}", "\u{0}"] {
            let guess = format!("{start}{}", token.expose());
            assert!(TokenHash::of(&guess) != code);
        }
    }
}
