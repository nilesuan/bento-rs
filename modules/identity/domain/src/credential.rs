use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::PasswordHash;

/// How a user signs in: their password hash, and whether they have shown
/// that they read the email address they signed up with. One per user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Credential {
    user_id: Uuid,
    password_hash: PasswordHash,
    email_verified_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl Credential {
    pub fn new(user_id: Uuid, password_hash: PasswordHash, now: DateTime<Utc>) -> Self {
        Self {
            user_id,
            password_hash,
            email_verified_at: None,
            created_at: now,
            updated_at: now,
        }
    }

    /// Rebuilds a credential from storage. For repository adapters only.
    pub fn restore(
        user_id: Uuid,
        password_hash: PasswordHash,
        email_verified_at: Option<DateTime<Utc>>,
        created_at: DateTime<Utc>,
        updated_at: DateTime<Utc>,
    ) -> Self {
        Self {
            user_id,
            password_hash,
            email_verified_at,
            created_at,
            updated_at,
        }
    }

    pub fn change_password(&mut self, password_hash: PasswordHash, now: DateTime<Utc>) {
        self.password_hash = password_hash;
        self.updated_at = now;
    }

    /// Records that the user proved they read their email. Keeps the first
    /// time if it happens again.
    pub fn verify_email(&mut self, now: DateTime<Utc>) {
        if self.email_verified_at.is_none() {
            self.email_verified_at = Some(now);
            self.updated_at = now;
        }
    }

    pub fn user_id(&self) -> Uuid {
        self.user_id
    }

    pub fn password_hash(&self) -> &PasswordHash {
        &self.password_hash
    }

    pub fn email_verified_at(&self) -> Option<DateTime<Utc>> {
        self.email_verified_at
    }

    pub fn is_email_verified(&self) -> bool {
        self.email_verified_at.is_some()
    }

    pub fn created_at(&self) -> DateTime<Utc> {
        self.created_at
    }

    pub fn updated_at(&self) -> DateTime<Utc> {
        self.updated_at
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeDelta;
    use kernel::{Clock, SystemClock};

    use super::*;

    #[test]
    fn verifying_an_email_keeps_the_first_time() {
        let now = SystemClock.now();
        let mut credential = Credential::new(Uuid::now_v7(), PasswordHash::from_phc("$x"), now);
        assert!(!credential.is_email_verified());

        credential.verify_email(now);
        credential.verify_email(now + TimeDelta::hours(1));

        assert_eq!(credential.email_verified_at(), Some(now));
    }
}
