use chrono::{DateTime, TimeDelta, Utc};
use uuid::Uuid;

use crate::{IdentityError, SecretToken, TokenHash};

/// A program that calls the API on its own behalf, such as another
/// service: what a user is to a person. It proves who it is with a
/// [`ClientSecret`], in exchange for a short-lived access token (OAuth 2.0's
/// client credentials grant), and what it may do is decided by the
/// policies of its roles and groups and its own, as for a user.
///
/// Its id is its OAuth client id, and names it in policies:
/// `urn:bento::identity:service-account/<id>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceAccount {
    id: Uuid,
    name: String,
    description: String,
    created_at: DateTime<Utc>,
}

impl ServiceAccount {
    /// The longest description, in characters.
    pub const MAX_DESCRIPTION_CHARS: usize = 1000;

    /// A new service account. Its name is 1 to 63 characters: a lowercase
    /// letter, then lowercase letters, digits, `-` and `_`, such as
    /// `billing-worker`. Names are unique.
    pub fn create(
        name: &str,
        description: &str,
        now: DateTime<Utc>,
    ) -> Result<Self, IdentityError> {
        let mut chars = name.chars();
        let valid = chars.next().is_some_and(|c| c.is_ascii_lowercase())
            && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
            && name.len() <= 63;
        if !valid {
            return Err(IdentityError::InvalidServiceAccountName);
        }
        // No control character but line breaks and tabs: Postgres cannot
        // store a NUL, and the rest are never text.
        let allowed = |c: char| !c.is_control() || matches!(c, '\n' | '\r' | '\t');
        if description.chars().count() > Self::MAX_DESCRIPTION_CHARS
            || !description.chars().all(allowed)
        {
            return Err(IdentityError::InvalidDescription);
        }
        Ok(Self {
            id: Uuid::now_v7(),
            name: name.to_owned(),
            description: description.to_owned(),
            created_at: now,
        })
    }

    /// Rebuilds a stored service account.
    pub fn restore(id: Uuid, name: String, description: String, created_at: DateTime<Utc>) -> Self {
        Self {
            id,
            name,
            description,
            created_at,
        }
    }

    pub fn id(&self) -> Uuid {
        self.id
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn description(&self) -> &str {
        &self.description
    }

    pub fn created_at(&self) -> DateTime<Utc> {
        self.created_at
    }
}

/// A secret that a [`ServiceAccount`] proves itself with, as a user does
/// with a password: a [`SecretToken`], of which only the hash is kept. It
/// works until it expires or is revoked.
///
/// A service account has at most [`MAX_WORKING`](Self::MAX_WORKING) secrets
/// that work at once, so that it can move to a new secret before it
/// revokes the old one, and no secret lives longer than
/// [`MAX_LIFETIME_DAYS`](Self::MAX_LIFETIME_DAYS): a secret that leaks
/// stops working on its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientSecret {
    id: Uuid,
    service_account_id: Uuid,
    hash: TokenHash,
    created_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
    last_used_at: Option<DateTime<Utc>>,
    revoked_at: Option<DateTime<Utc>>,
}

impl ClientSecret {
    /// How many secrets of one service account may work at once.
    pub const MAX_WORKING: usize = 2;
    /// How long a secret works when its creator does not say.
    pub const DEFAULT_LIFETIME_DAYS: u32 = 90;
    /// The longest a secret may work.
    pub const MAX_LIFETIME_DAYS: u32 = 365;

    /// A new secret for the service account, working for `lifetime_days`
    /// (1 to 365; 90 when `None`), and the secret itself, to hand over
    /// once.
    pub fn issue(
        service_account_id: Uuid,
        lifetime_days: Option<u32>,
        now: DateTime<Utc>,
    ) -> Result<(Self, SecretToken), IdentityError> {
        let days = lifetime_days.unwrap_or(Self::DEFAULT_LIFETIME_DAYS);
        if !(1..=Self::MAX_LIFETIME_DAYS).contains(&days) {
            return Err(IdentityError::InvalidSecretLifetime);
        }
        let token = SecretToken::generate();
        let secret = Self {
            id: Uuid::now_v7(),
            service_account_id,
            hash: token.hash(),
            created_at: now,
            expires_at: now + TimeDelta::days(i64::from(days)),
            last_used_at: None,
            revoked_at: None,
        };
        Ok((secret, token))
    }

    /// Rebuilds a stored secret.
    pub fn restore(
        id: Uuid,
        service_account_id: Uuid,
        hash: TokenHash,
        created_at: DateTime<Utc>,
        expires_at: DateTime<Utc>,
        last_used_at: Option<DateTime<Utc>>,
        revoked_at: Option<DateTime<Utc>>,
    ) -> Self {
        Self {
            id,
            service_account_id,
            hash,
            created_at,
            expires_at,
            last_used_at,
            revoked_at,
        }
    }

    /// Whether it proves who its service account is at `now`: it is neither
    /// revoked nor expired.
    pub fn works_at(&self, now: DateTime<Utc>) -> bool {
        self.revoked_at.is_none() && now < self.expires_at
    }

    /// When it stops working, or stopped: when it expires, or when it was
    /// revoked, if that came first.
    pub fn works_until(&self) -> DateTime<Utc> {
        self.revoked_at
            .map_or(self.expires_at, |revoked| revoked.min(self.expires_at))
    }

    /// Stops it working from `at`. Revoking it again changes nothing.
    pub fn revoke(&mut self, at: DateTime<Utc>) {
        self.revoked_at.get_or_insert(at);
    }

    /// Records that it was exchanged for an access token at `at`. Two
    /// exchanges that overlap may record out of order, so the latest time
    /// stays.
    pub fn record_use(&mut self, at: DateTime<Utc>) {
        if self.last_used_at.is_none_or(|last| last < at) {
            self.last_used_at = Some(at);
        }
    }

    pub fn id(&self) -> Uuid {
        self.id
    }

    pub fn service_account_id(&self) -> Uuid {
        self.service_account_id
    }

    pub fn hash(&self) -> &TokenHash {
        &self.hash
    }

    pub fn created_at(&self) -> DateTime<Utc> {
        self.created_at
    }

    pub fn expires_at(&self) -> DateTime<Utc> {
        self.expires_at
    }

    pub fn last_used_at(&self) -> Option<DateTime<Utc>> {
        self.last_used_at
    }

    pub fn revoked_at(&self) -> Option<DateTime<Utc>> {
        self.revoked_at
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-12-05T09:00:00Z")
            .unwrap()
            .to_utc()
    }

    #[test]
    fn names_are_short_lowercase_words() {
        for name in ["billing-worker", "etl_nightly", "a", &"a".repeat(63)] {
            assert!(ServiceAccount::create(name, "", now()).is_ok(), "{name}");
        }
        for name in [
            "",
            "Billing",
            "1worker",
            "-worker",
            "billing worker",
            &"a".repeat(64),
        ] {
            assert_eq!(
                ServiceAccount::create(name, "", now()),
                Err(IdentityError::InvalidServiceAccountName),
                "{name}"
            );
        }
        assert_eq!(
            ServiceAccount::create("worker", &"x".repeat(1001), now()),
            Err(IdentityError::InvalidDescription)
        );
        assert_eq!(
            ServiceAccount::create("worker", "nightly\u{0}export", now()),
            Err(IdentityError::InvalidDescription)
        );
        assert!(ServiceAccount::create("worker", "Runs the\n\texport.", now()).is_ok());
    }

    #[test]
    fn a_secret_works_until_it_expires_or_is_revoked() {
        let account = Uuid::now_v7();
        let (mut secret, token) = ClientSecret::issue(account, None, now()).unwrap();

        assert_eq!(secret.hash(), &token.hash());
        assert_eq!(secret.expires_at(), now() + TimeDelta::days(90));
        assert!(secret.works_at(now()));
        assert!(!secret.works_at(secret.expires_at()));

        assert_eq!(secret.works_until(), secret.expires_at());

        let later = now() + TimeDelta::hours(1);
        secret.revoke(later);
        secret.revoke(later + TimeDelta::hours(1));
        assert_eq!(secret.revoked_at(), Some(later));
        assert!(!secret.works_at(later));
        assert_eq!(secret.works_until(), later);

        let (mut lapsed, _) = ClientSecret::issue(account, Some(1), now()).unwrap();
        lapsed.revoke(now() + TimeDelta::days(2));
        assert_eq!(
            lapsed.works_until(),
            lapsed.expires_at(),
            "revoked after it expired, it stopped when it expired"
        );
    }

    #[test]
    fn a_secret_works_for_one_day_to_one_year() {
        let account = Uuid::now_v7();
        for days in [1, 365] {
            let (secret, _) = ClientSecret::issue(account, Some(days), now()).unwrap();
            assert_eq!(
                secret.expires_at(),
                now() + TimeDelta::days(i64::from(days))
            );
        }
        for days in [0, 366] {
            assert_eq!(
                ClientSecret::issue(account, Some(days), now()).unwrap_err(),
                IdentityError::InvalidSecretLifetime
            );
        }
    }
}
