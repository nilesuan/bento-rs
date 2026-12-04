use chrono::{DateTime, TimeDelta, Utc};
use uuid::Uuid;

use crate::TokenHash;

/// What a one-time token is for. A token works only for its own purpose.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TokenPurpose {
    VerifyEmail,
    ResetPassword,
}

impl TokenPurpose {
    /// How long a link stays valid. Reset links are short-lived because
    /// they can take over an account.
    pub fn lifetime(self) -> TimeDelta {
        match self {
            Self::VerifyEmail => TimeDelta::hours(48),
            Self::ResetPassword => TimeDelta::hours(1),
        }
    }
}

/// The token in an email link. Whoever holds it can read that mailbox.
/// It works once, for one purpose, until it expires.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OneTimeToken {
    hash: TokenHash,
    user_id: Uuid,
    purpose: TokenPurpose,
    issued_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
    used_at: Option<DateTime<Utc>>,
}

impl OneTimeToken {
    pub fn issue(
        hash: TokenHash,
        user_id: Uuid,
        purpose: TokenPurpose,
        now: DateTime<Utc>,
    ) -> Self {
        Self {
            hash,
            user_id,
            purpose,
            issued_at: now,
            expires_at: now + purpose.lifetime(),
            used_at: None,
        }
    }

    /// Rebuilds a token from storage. For repository adapters only.
    pub fn restore(
        hash: TokenHash,
        user_id: Uuid,
        purpose: TokenPurpose,
        issued_at: DateTime<Utc>,
        expires_at: DateTime<Utc>,
        used_at: Option<DateTime<Utc>>,
    ) -> Self {
        Self {
            hash,
            user_id,
            purpose,
            issued_at,
            expires_at,
            used_at,
        }
    }

    /// Records that the token was used. Returns `false`, changing nothing,
    /// if it already was.
    pub fn mark_used(&mut self, at: DateTime<Utc>) -> bool {
        if self.used_at.is_some() {
            return false;
        }
        self.used_at = Some(at);
        true
    }

    /// Whether the token can be used for `purpose` now.
    pub fn is_usable_for(&self, purpose: TokenPurpose, now: DateTime<Utc>) -> bool {
        self.purpose == purpose && self.used_at.is_none() && now < self.expires_at
    }

    pub fn hash(&self) -> &TokenHash {
        &self.hash
    }

    pub fn user_id(&self) -> Uuid {
        self.user_id
    }

    pub fn purpose(&self) -> TokenPurpose {
        self.purpose
    }

    pub fn issued_at(&self) -> DateTime<Utc> {
        self.issued_at
    }

    pub fn expires_at(&self) -> DateTime<Utc> {
        self.expires_at
    }

    pub fn used_at(&self) -> Option<DateTime<Utc>> {
        self.used_at
    }
}

#[cfg(test)]
mod tests {
    use kernel::{Clock, SystemClock};

    use super::*;
    use crate::SecretToken;

    #[test]
    fn a_token_works_for_its_purpose_until_it_expires() {
        let now = SystemClock.now();
        let token = OneTimeToken::issue(
            SecretToken::generate().hash(),
            Uuid::now_v7(),
            TokenPurpose::ResetPassword,
            now,
        );

        assert!(token.is_usable_for(TokenPurpose::ResetPassword, now));
        assert!(!token.is_usable_for(TokenPurpose::VerifyEmail, now));
        assert!(!token.is_usable_for(TokenPurpose::ResetPassword, now + TimeDelta::hours(1)));
    }
}
