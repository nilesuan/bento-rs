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

/// The SHA-256 hash of a [`SecretToken`]: what is stored and looked up.
///
/// A fast hash is enough here, unlike for passwords: the secret is random
/// and 256 bits long, so nobody can guess it from its hash.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TokenHash([u8; 32]);

impl TokenHash {
    /// The hash of a token a client presented. Any string will do: one that
    /// was never issued matches nothing.
    pub fn of(token: &str) -> Self {
        Self(Sha256::digest(token.as_bytes()).into())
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
}
