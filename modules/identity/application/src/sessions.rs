use std::{fmt, sync::Arc, time::Duration};

use identity_domain::{
    AccessClaims, AccessTokens, RefreshToken, RefreshTokenRepository, SecretToken, SessionId,
    Subject,
};
use kernel::{AppError, Clock, TimeDelta};
use uuid::Uuid;

use crate::IdentityPorts;

/// The longest an access token may live. `AUTH_ACCESS_TOKEN_TTL_SECS` may
/// not be more, and a token that claims a longer life is refused.
///
/// Revocations are kept for this long, whatever the current setting, so
/// that one made under a shorter setting still covers a token issued under
/// a longer one: by an earlier configuration, or another instance during a
/// rollout (ADR 0026).
pub const MAX_ACCESS_TOKEN_TTL: TimeDelta = TimeDelta::seconds(60 * 60);

/// The longest a session may last unused: ten years. A setting meant as
/// "never" would otherwise pass startup and overflow the date of each new
/// token, so that every sign-in failed.
pub const MAX_REFRESH_TOKEN_TTL: TimeDelta = TimeDelta::days(3650);

/// How long a revocation is kept: until every access token it refuses has
/// expired, under any setting. A minute more covers a token issued by a
/// request that raced the revocation, and clocks that differ a little.
pub(crate) const REVOCATION_TTL: TimeDelta = TimeDelta::seconds(60 * 60 + 60);

/// How long a deleted user stays on the list of revoked tokens: as long as
/// a revocation, and twice `request_timeout` more, the longest a request
/// may run (`APP_REQUEST_TIMEOUT_SECS`). The request that deletes the user
/// lists them before the account goes, which may take it that long; a
/// refresh that was past its check of the account by then issues its token
/// within as long again, and the token lives as long as any may. So the
/// entry alone refuses it until it has expired, with the revocation's spare
/// minute for clocks that differ a little. The identity eraser lists the
/// user for as long, on each pass (ADR 0074).
pub(crate) fn deleted_user_revocation(request_timeout: Duration) -> TimeDelta {
    request_timeout
        .checked_mul(2)
        .and_then(|window| TimeDelta::from_std(window).ok())
        .and_then(|window| REVOCATION_TTL.checked_add(window))
        .unwrap_or(TimeDelta::MAX)
}

/// How long tokens live, and are kept once they stop working. `server`
/// reads them from the configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionSettings {
    /// How long an access token works, unless its session ends, its client
    /// secret is revoked, or its service account or its user is deleted
    /// first: each stops it at once (ADR 0026, ADR 0074). Role and policy
    /// changes apply at once too, since the authorizer reads them on every
    /// request. At most [`MAX_ACCESS_TOKEN_TTL`].
    pub access_token_ttl: TimeDelta,
    /// How long a session lasts without being used. At most
    /// [`MAX_REFRESH_TOKEN_TTL`].
    pub refresh_token_ttl: TimeDelta,
    /// How long a refresh token, an email link's token or a client secret
    /// is kept once it stopped working, before [`DeleteExpiredTokens`]
    /// deletes it (ADR 0039).
    ///
    /// [`DeleteExpiredTokens`]: crate::DeleteExpiredTokens
    pub token_retention: TimeDelta,
}

impl Default for SessionSettings {
    fn default() -> Self {
        Self {
            access_token_ttl: TimeDelta::minutes(15),
            refresh_token_ttl: TimeDelta::days(30),
            token_retention: TimeDelta::days(30),
        }
    }
}

/// What a client gets when it signs up, signs in or refreshes.
#[derive(Clone, PartialEq, Eq)]
pub struct Session {
    pub user_id: Uuid,
    /// Sent with every request, as `Authorization: Bearer <access token>`.
    pub access_token: String,
    pub expires_in_secs: i64,
    /// Exchanged for new tokens (once) before the access token expires.
    pub refresh_token: String,
    pub email_verified: bool,
}

/// Written by hand so that tokens never reach the logs.
impl fmt::Debug for Session {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Session")
            .field("user_id", &self.user_id)
            .field("access_token", &"<redacted>")
            .field("expires_in_secs", &self.expires_in_secs)
            .field("refresh_token", &"<redacted>")
            .field("email_verified", &self.email_verified)
            .finish()
    }
}

/// Issues the tokens of a session: shared by sign-up, sign-in and refresh.
#[derive(Clone)]
pub(crate) struct SessionIssuer {
    refresh_tokens: Arc<dyn RefreshTokenRepository>,
    access_tokens: Arc<dyn AccessTokens>,
    clock: Arc<dyn Clock>,
    settings: SessionSettings,
}

impl SessionIssuer {
    pub(crate) fn new(ports: &IdentityPorts, settings: SessionSettings) -> Self {
        Self {
            refresh_tokens: ports.refresh_tokens.clone(),
            access_tokens: ports.access_tokens.clone(),
            clock: ports.clock.clone(),
            settings,
        }
    }

    /// An access token naming the user, and the next refresh token of the
    /// session.
    pub(crate) async fn issue(
        &self,
        user_id: Uuid,
        session_id: SessionId,
        email_verified: bool,
    ) -> Result<Session, AppError> {
        let now = self.clock.now();
        let access_token = self.access_tokens.sign(&AccessClaims {
            subject: Subject::User(user_id),
            session: Some(session_id),
            issued_at: now,
            expires_at: now + self.settings.access_token_ttl,
        })?;

        let refresh_token = SecretToken::generate();
        self.refresh_tokens
            .insert(&RefreshToken::issue(
                refresh_token.hash(),
                session_id,
                user_id,
                now,
                self.settings.refresh_token_ttl,
            ))
            .await?;

        Ok(Session {
            user_id,
            access_token,
            expires_in_secs: self.settings.access_token_ttl.num_seconds(),
            refresh_token: refresh_token.expose().to_owned(),
            email_verified,
        })
    }

    /// Ends a session that [`issue`](Self::issue) began. Its access token
    /// still works until it expires.
    pub(crate) async fn revoke(&self, session_id: SessionId) -> Result<(), AppError> {
        self.refresh_tokens
            .revoke_session(session_id, self.clock.now())
            .await
    }
}
