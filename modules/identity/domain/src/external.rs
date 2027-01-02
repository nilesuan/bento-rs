//! Signing in with an identity provider, over OpenID Connect: Firebase,
//! Auth0, Amazon Cognito, Microsoft Entra ID, Okta, Keycloak and others.
//!
//! The provider keeps the accounts and signs the tokens. A user it signs
//! in gets an account here the first time they call, which other modules
//! know them by, linked to their [`ExternalIdentity`].

use kernel::Timestamp;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::UnmetClaim;

/// A user of an identity provider: who the provider is, and who the user
/// is there.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ExternalIdentity {
    /// The provider, as its tokens name it (`iss`), such as
    /// `https://securetoken.google.com/<project>`.
    pub issuer: String,
    /// The user, as the provider names them (`sub`, or the claim the
    /// server is told to read instead). It never changes for a given user.
    pub subject: String,
}

impl ExternalIdentity {
    /// The id of the account made for this identity the first time it
    /// calls.
    ///
    /// It is derived from the identity, so that requests racing to make
    /// the account agree on it: the first 16 bytes of a SHA-256 hash, as a
    /// version-8 UUID.
    pub fn account_id(&self) -> Uuid {
        let mut hash = Sha256::new();
        hash.update(b"external-identity/v1\0");
        // The issuer's length first, so that no two identities hash the
        // same bytes.
        hash.update((self.issuer.len() as u64).to_be_bytes());
        hash.update(self.issuer.as_bytes());
        hash.update(self.subject.as_bytes());
        let digest = hash.finalize();
        let bytes = digest
            .first_chunk()
            .expect("a SHA-256 digest is 32 bytes long");
        uuid::Builder::from_custom_bytes(*bytes).into_uuid()
    }
}

/// What an identity provider's token says, once its signature, issuer and
/// audience have been checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalClaims {
    pub identity: ExternalIdentity,
    /// The user's email address, if the token carries one.
    pub email: Option<String>,
    /// Whether the provider has confirmed the address (`email_verified`),
    /// or `None` if the token does not say. A claim that says neither yes
    /// nor no is `Some(false)`.
    pub email_verified: Option<bool>,
    pub name: Option<String>,
    pub expires_at: Timestamp,
    /// Whether the token has the claim that whoever runs the server asks for
    /// ([`RequiredClaim`](crate::RequiredClaim)): `Ok` too where they ask
    /// for none. It lets nobody in otherwise.
    pub required_claim: Result<(), UnmetClaim>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity(issuer: &str, subject: &str) -> ExternalIdentity {
        ExternalIdentity {
            issuer: issuer.to_owned(),
            subject: subject.to_owned(),
        }
    }

    #[test]
    fn an_identity_always_gets_the_same_account_id() {
        let ada = identity("https://issuer.example", "ada");

        assert_eq!(ada.account_id(), ada.clone().account_id());
        assert_eq!(ada.account_id().get_version_num(), 8);
    }

    #[test]
    fn different_identities_get_different_account_ids() {
        let ids = [
            identity("https://issuer.example", "ada"),
            identity("https://issuer.example", "bob"),
            identity("https://other.example", "ada"),
            // The same bytes, split differently.
            identity("https://issuer.examplea", "da"),
        ]
        .map(|identity| identity.account_id());

        for (i, id) in ids.iter().enumerate() {
            assert!(!ids[i + 1..].contains(id), "{id} is repeated");
        }
    }
}
