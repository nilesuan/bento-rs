use kernel::{TimeDelta, Timestamp};
use uuid::Uuid;

use crate::TokenHash;

/// Everything one sign-in started: a chain of refresh tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SessionId(Uuid);

impl SessionId {
    pub fn new() -> Self {
        Self(Uuid::now_v7())
    }

    pub fn from_uuid(id: Uuid) -> Self {
        Self(id)
    }

    pub fn as_uuid(self) -> Uuid {
        self.0
    }
}

impl Default for SessionId {
    fn default() -> Self {
        Self::new()
    }
}

/// Every session of a user but one, once a call has ended them
/// ([`RefreshTokenRepository::revoke_others`]): only those that issued a
/// token lately, whose access tokens may still work.
///
/// [`RefreshTokenRepository::revoke_others`]: crate::RefreshTokenRepository::revoke_others
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OtherSessions {
    /// Those that the call ended.
    pub ended: Vec<SessionId>,
    /// Those that had ended before it.
    pub ended_before: Vec<SessionId>,
}

/// Where a refresh token stands. See [`RefreshToken::state`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefreshTokenState {
    /// Can be exchanged for new tokens.
    Active,
    /// Already exchanged. Seeing it again means a copy of it exists
    /// somewhere else, so the whole session must be revoked.
    Used,
    Expired,
    /// Its session ended: signed out, here or from another session, reused,
    /// or the password was reset or changed.
    Revoked,
}

/// A refresh token as stored: its hash and its state, never the secret.
///
/// A session is a chain of refresh tokens. Each works once: exchanging it
/// marks it used and issues the next one, valid for the full lifetime
/// again, so a session lasts as long as it keeps being used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefreshToken {
    hash: TokenHash,
    session_id: SessionId,
    user_id: Uuid,
    issued_at: Timestamp,
    expires_at: Timestamp,
    used_at: Option<Timestamp>,
    revoked_at: Option<Timestamp>,
}

impl RefreshToken {
    pub fn issue(
        hash: TokenHash,
        session_id: SessionId,
        user_id: Uuid,
        now: Timestamp,
        lifetime: TimeDelta,
    ) -> Self {
        Self {
            hash,
            session_id,
            user_id,
            issued_at: now,
            expires_at: now + lifetime,
            used_at: None,
            revoked_at: None,
        }
    }

    /// Rebuilds a token from storage. For repository adapters only.
    pub fn restore(
        hash: TokenHash,
        session_id: SessionId,
        user_id: Uuid,
        issued_at: Timestamp,
        expires_at: Timestamp,
        used_at: Option<Timestamp>,
        revoked_at: Option<Timestamp>,
    ) -> Self {
        Self {
            hash,
            session_id,
            user_id,
            issued_at,
            expires_at,
            used_at,
            revoked_at,
        }
    }

    /// Records that the token was exchanged. Returns `false`, changing
    /// nothing, if it was already used or revoked.
    pub fn mark_used(&mut self, at: Timestamp) -> bool {
        if self.used_at.is_some() || self.revoked_at.is_some() {
            return false;
        }
        self.used_at = Some(at);
        true
    }

    /// Revokes the token. Keeps the first time if it happens again.
    pub fn revoke(&mut self, at: Timestamp) {
        self.revoked_at.get_or_insert(at);
    }

    pub fn state(&self, now: Timestamp) -> RefreshTokenState {
        if self.revoked_at.is_some() {
            RefreshTokenState::Revoked
        } else if self.used_at.is_some() {
            RefreshTokenState::Used
        } else if now >= self.expires_at {
            RefreshTokenState::Expired
        } else {
            RefreshTokenState::Active
        }
    }

    pub fn hash(&self) -> &TokenHash {
        &self.hash
    }

    pub fn session_id(&self) -> SessionId {
        self.session_id
    }

    pub fn user_id(&self) -> Uuid {
        self.user_id
    }

    pub fn issued_at(&self) -> Timestamp {
        self.issued_at
    }

    pub fn expires_at(&self) -> Timestamp {
        self.expires_at
    }

    pub fn used_at(&self) -> Option<Timestamp> {
        self.used_at
    }

    pub fn revoked_at(&self) -> Option<Timestamp> {
        self.revoked_at
    }
}

#[cfg(test)]
mod tests {
    use kernel::{Clock, SystemClock};

    use super::*;
    use crate::SecretToken;

    #[test]
    fn a_token_is_active_until_used_expired_or_revoked() {
        let now = SystemClock.now();
        let token = |used: bool, revoked: bool| {
            RefreshToken::restore(
                SecretToken::generate().hash(),
                SessionId::new(),
                Uuid::now_v7(),
                now,
                now + TimeDelta::days(30),
                used.then_some(now),
                revoked.then_some(now),
            )
        };

        assert_eq!(token(false, false).state(now), RefreshTokenState::Active);
        assert_eq!(
            token(false, false).state(now + TimeDelta::days(30)),
            RefreshTokenState::Expired
        );
        assert_eq!(token(true, false).state(now), RefreshTokenState::Used);
        assert_eq!(token(true, true).state(now), RefreshTokenState::Revoked);
    }
}
