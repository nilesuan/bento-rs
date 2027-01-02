//! What a sender and this server share, and what is signed with it.

use std::fmt;

use base64::{Engine, engine::general_purpose::STANDARD};
use hmac::{Hmac, KeyInit, Mac, digest::CtOutput};
use sha2::Sha256;

use super::check::Signature;

type HmacSha256 = Hmac<Sha256>;

/// A secret that a sender signs with, or sends. Whoever has it can send
/// anything as that sender.
#[derive(Clone)]
pub struct Secret(Vec<u8>);

impl Secret {
    /// The fewest characters that a secret may have, or bytes where it is
    /// base64: 192 random bits, as Standard Webhooks asks for.
    pub const FEWEST: usize = 24;
    /// What a secret of [Standard Webhooks](super::Check::StandardWebhooks)
    /// begins with.
    pub const PREFIX: &'static str = "whsec_";

    /// The secret that `text` is, as most senders use it.
    pub fn new(text: &str) -> Result<Self, SecretError> {
        if text.chars().count() < Self::FEWEST {
            return Err(SecretError::TooShort);
        }
        Ok(Self(text.as_bytes().to_vec()))
    }

    /// The secret that `text` writes in base64, after `whsec_`.
    pub fn standard(text: &str) -> Result<Self, SecretError> {
        let encoded = text
            .strip_prefix(Self::PREFIX)
            .ok_or(SecretError::NoPrefix)?;
        let bytes = STANDARD
            .decode(encoded)
            .map_err(|_| SecretError::NotBase64)?;
        Self::of_bytes(bytes)
    }

    /// The secret that `bytes` are, for a sender that writes it in a way of
    /// its own.
    pub fn of_bytes(bytes: Vec<u8>) -> Result<Self, SecretError> {
        if bytes.len() < Self::FEWEST {
            return Err(SecretError::TooShort);
        }
        Ok(Self(bytes))
    }

    /// The HMAC-SHA256 of `parts`, one after the other, with this secret.
    pub fn sign(&self, parts: &[&[u8]]) -> Signature {
        self.code(parts).into_bytes().into()
    }

    /// Whether `signature` is what [`sign`](Self::sign) gives for `parts`.
    /// How long this takes tells nothing of how much of it fits.
    pub fn signed(&self, parts: &[&[u8]], signature: &[u8]) -> bool {
        signature
            .try_into()
            .is_ok_and(|signature| self.signed_one_of(parts, &[signature]))
    }

    /// The same, for any of `signatures`. However many there are, `parts` are
    /// read once.
    pub(super) fn signed_one_of(&self, parts: &[&[u8]], signatures: &[Signature]) -> bool {
        let expected = self.code(parts);
        signatures
            .iter()
            .any(|&signature| CtOutput::new(signature.into()) == expected)
    }

    /// Whether `given` is this secret, for a sender that sends it. How long
    /// this takes tells nothing of how much of it fits.
    pub fn is(&self, given: &str) -> bool {
        // Codes of the two are compared, which have one length whatever
        // `given` has.
        self.code(&[given.as_bytes()]) == self.code(&[&self.0])
    }

    fn code(&self, parts: &[&[u8]]) -> CtOutput<HmacSha256> {
        let mut mac = HmacSha256::new_from_slice(&self.0).expect("a key of any length");
        for part in parts {
            mac.update(part);
        }
        mac.finalize()
    }
}

/// By hand: whatever prints it would give it away.
impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(<redacted>)")
    }
}

/// Why a text cannot be a webhook's secret. It never quotes the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretError {
    TooShort,
    NoPrefix,
    NotBase64,
}

impl fmt::Display for SecretError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::TooShort => {
                "a secret has 24 characters at least, or 24 bytes where it is written in base64"
            }
            Self::NoPrefix => "a secret of Standard Webhooks begins with whsec_",
            Self::NotBase64 => "what follows whsec_ in a secret of Standard Webhooks is base64",
        })
    }
}

impl std::error::Error for SecretError {}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::*;

    /// 96 characters, made anew each time, so that no secret is in the code.
    fn random() -> String {
        std::iter::repeat_with(|| Uuid::now_v7().simple().to_string())
            .take(3)
            .collect()
    }

    fn standard(bytes: &str) -> String {
        format!("whsec_{}", STANDARD.encode(bytes))
    }

    #[test]
    fn a_secret_has_24_characters_at_least() {
        let text = random();
        let first = |many| text.split_at(many).0;

        assert_eq!(Secret::new(first(23)).err(), Some(SecretError::TooShort));
        assert!(Secret::new(first(24)).is_ok());
        let short = Secret::standard(&standard(first(23)));
        assert_eq!(short.err(), Some(SecretError::TooShort));
        assert!(Secret::standard(&standard(first(24))).is_ok());
        for (wrong, why) in [
            (text.clone(), SecretError::NoPrefix),
            (standard(&text).to_uppercase(), SecretError::NoPrefix),
            (format!("{}!", standard(&text)), SecretError::NotBase64),
            (standard(""), SecretError::TooShort),
        ] {
            assert_eq!(Secret::standard(&wrong).err(), Some(why));
        }
    }

    #[test]
    fn a_secret_of_standard_webhooks_is_what_its_text_writes() {
        let text = random();

        let read = Secret::standard(&standard(&text)).expect("a secret");

        let signature = Secret::new(&text).expect("a secret").sign(&[b"one"]);
        assert!(read.signed(&[b"one"], &signature));
    }

    #[test]
    fn only_the_same_secret_and_the_same_text_have_a_signature() {
        let secret = Secret::new(&random()).expect("a secret");
        let other = Secret::new(&random()).expect("a secret");
        let signature = secret.sign(&[b"one", b"two"]);

        assert!(secret.signed(&[b"onetwo"], &signature));
        assert!(!secret.signed(&[b"onetw0"], &signature));
        assert!(!other.signed(&[b"onetwo"], &signature));
        assert!(!secret.signed(&[b"onetwo"], &signature[..31]));
        assert!(!secret.signed(&[b"onetwo"], &[]));
        assert!(secret.signed_one_of(&[b"onetwo"], &[[0; 32], signature]));
        assert!(!secret.signed_one_of(&[b"onetwo"], &[[0; 32]]));
        assert!(!secret.signed_one_of(&[b"onetwo"], &[]));
    }

    #[test]
    fn a_secret_that_is_sent_is_that_secret_or_not() {
        let text = random();
        let secret = Secret::new(&text).expect("a secret");

        assert!(secret.is(&text));
        for wrong in [text.split_at(1).1, text.split_at(95).0, &random(), ""] {
            assert!(!secret.is(wrong));
        }
    }

    #[test]
    fn a_secret_never_shows() {
        let secret = Secret::new(&random()).expect("a secret");

        assert_eq!(format!("{secret:?}"), "Secret(<redacted>)");
    }
}
