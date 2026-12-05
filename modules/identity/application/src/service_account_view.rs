use std::fmt;

use chrono::{DateTime, Utc};
use identity_domain::{ClientSecret, ServiceAccount};
use uuid::Uuid;

/// A service account, as the use cases return it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceAccountView {
    /// Also its OAuth client id.
    pub id: Uuid,
    pub name: String,
    pub description: String,
    pub created_at: DateTime<Utc>,
}

impl From<ServiceAccount> for ServiceAccountView {
    fn from(account: ServiceAccount) -> Self {
        Self {
            id: account.id(),
            name: account.name().to_owned(),
            description: account.description().to_owned(),
            created_at: account.created_at(),
        }
    }
}

/// What is known of a client secret once it was handed over: never the
/// secret itself, which is not kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientSecretView {
    pub id: Uuid,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    /// When it was last exchanged for an access token.
    pub last_used_at: Option<DateTime<Utc>>,
}

impl From<&ClientSecret> for ClientSecretView {
    fn from(secret: &ClientSecret) -> Self {
        Self {
            id: secret.id(),
            created_at: secret.created_at(),
            expires_at: secret.expires_at(),
            last_used_at: secret.last_used_at(),
        }
    }
}

/// A new client secret, with the secret itself: handed over this once.
#[derive(Clone, PartialEq, Eq)]
pub struct NewClientSecret {
    /// The OAuth client id that goes with the secret.
    pub service_account_id: Uuid,
    pub secret: ClientSecretView,
    /// The secret, to send as the OAuth client secret.
    pub value: String,
}

/// Written by hand so that the secret never reaches the logs.
impl fmt::Debug for NewClientSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NewClientSecret")
            .field("service_account_id", &self.service_account_id)
            .field("secret", &self.secret)
            .field("value", &"<redacted>")
            .finish()
    }
}

/// An access token for a service account.
#[derive(Clone, PartialEq, Eq)]
pub struct ServiceToken {
    /// Sent with every request, as `Authorization: Bearer <access token>`.
    pub access_token: String,
    pub expires_in_secs: i64,
}

/// Written by hand so that the token never reaches the logs.
impl fmt::Debug for ServiceToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServiceToken")
            .field("access_token", &"<redacted>")
            .field("expires_in_secs", &self.expires_in_secs)
            .finish()
    }
}
