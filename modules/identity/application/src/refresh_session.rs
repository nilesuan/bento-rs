use std::sync::Arc;

use identity_domain::{
    CredentialRepository, IdentityError, RefreshTokenRepository, RefreshTokenState, RevokedTokens,
    SessionId, TokenHash, UserAccounts,
};
use kernel::{AppError, Clock, Timestamp};

use crate::{
    IdentityPorts, Session, SessionSettings,
    sessions::{REVOCATION_TTL, SessionIssuer},
};

/// Exchanges a refresh token for a new access token and a new refresh
/// token.
///
/// Each refresh token works once. If a used one comes back, someone has a
/// copy of it: the whole session is revoked, the thief's tokens and the
/// user's alike, access tokens included, and the user has to sign in
/// again.
///
/// The refresh tokens are revoked first, which needs only the database, so
/// that the session stops refreshing even while the list of revoked tokens
/// cannot answer. Should listing its access tokens fail then, any of its
/// refresh tokens that comes back while they may still work lists them
/// again.
///
/// A session ends with its account: once the user is deleted, their refresh
/// tokens are refused, even before the erasure of their data deletes them.
/// The new tokens are issued as of just before it checked the account, so
/// that an access token issued as the user is deleted expires before the
/// entry that the deletion wrote, however long the refresh runs (ADR 0074).
#[derive(Clone)]
pub struct RefreshSession {
    refresh_tokens: Arc<dyn RefreshTokenRepository>,
    credentials: Arc<dyn CredentialRepository>,
    accounts: Arc<dyn UserAccounts>,
    revoked: Arc<dyn RevokedTokens>,
    clock: Arc<dyn Clock>,
    sessions: SessionIssuer,
}

impl RefreshSession {
    pub fn new(ports: &IdentityPorts, settings: SessionSettings) -> Self {
        Self {
            refresh_tokens: ports.refresh_tokens.clone(),
            credentials: ports.credentials.clone(),
            accounts: ports.accounts.clone(),
            revoked: ports.revoked_tokens.clone(),
            clock: ports.clock.clone(),
            sessions: SessionIssuer::new(ports, settings),
        }
    }

    /// Ends a session whose refresh token came back: its refresh tokens,
    /// then its access tokens.
    async fn end(&self, session: SessionId, now: Timestamp) -> Result<(), AppError> {
        self.refresh_tokens.revoke_session(session, now).await?;
        self.list(session).await
    }

    /// Refuses the access tokens of a session that has ended.
    async fn list(&self, session: SessionId) -> Result<(), AppError> {
        self.revoked
            .revoke_sessions(&[session], REVOCATION_TTL)
            .await
    }

    pub async fn execute(&self, refresh_token: &str) -> Result<Session, AppError> {
        let hash = TokenHash::of(refresh_token);
        let now = self.clock.now();
        let Some(token) = self.refresh_tokens.find(&hash).await? else {
            return Err(IdentityError::InvalidRefreshToken.into());
        };

        match token.state(now) {
            RefreshTokenState::Active => {}
            RefreshTokenState::Used => {
                self.end(token.session_id(), now).await?;
                return Err(IdentityError::InvalidRefreshToken.into());
            }
            // Revoked lately: its access tokens may still work, and listing
            // them may have failed. Listing them again costs one command.
            RefreshTokenState::Revoked
                if token
                    .revoked_at()
                    .is_some_and(|at| now - at < REVOCATION_TTL) =>
            {
                self.list(token.session_id()).await?;
                return Err(IdentityError::InvalidRefreshToken.into());
            }
            RefreshTokenState::Expired | RefreshTokenState::Revoked => {
                return Err(IdentityError::InvalidRefreshToken.into());
            }
        }
        // Before the check of the account: the new tokens are issued as of
        // then, however long the reads since take (ADR 0074).
        let issued_at = self.sessions.issue_time().await;
        // The user was deleted: their session went with their account.
        if self.accounts.find(token.user_id()).await?.is_none() {
            return Err(IdentityError::InvalidRefreshToken.into());
        }
        // Two requests with the same token: only one may win. The loser is
        // treated as a reuse.
        if !self.refresh_tokens.mark_used(&hash, now).await? {
            self.end(token.session_id(), now).await?;
            return Err(IdentityError::InvalidRefreshToken.into());
        }

        let email_verified = self
            .credentials
            .find(token.user_id())
            .await?
            .is_some_and(|credential| credential.is_email_verified());
        self.sessions
            .issue(
                token.user_id(),
                token.session_id(),
                email_verified,
                issued_at,
            )
            .await
    }
}

#[cfg(test)]
mod tests {
    use std::{sync::Arc, time::Duration};

    use async_trait::async_trait;
    use identity_domain::{Account, UserAccounts};
    use kernel::{AppError, TimeDelta};
    use uuid::Uuid;

    use super::RefreshSession;
    use crate::{
        IdentityPorts, MAX_ACCESS_TOKEN_TTL, SessionSettings,
        testing::{DeletedWhileUnderWay, Harness},
    };

    #[tokio::test]
    async fn rotates_the_refresh_token() {
        let harness = Harness::new();
        let first = harness.sign_up("ada@example.com").await;

        let second = harness
            .accounts
            .refresh_session
            .execute(&first.refresh_token)
            .await
            .unwrap();
        let third = harness
            .accounts
            .refresh_session
            .execute(&second.refresh_token)
            .await
            .unwrap();

        assert_eq!(third.user_id, first.user_id);
        assert_ne!(second.refresh_token, first.refresh_token);
        assert_ne!(third.refresh_token, second.refresh_token);
    }

    #[tokio::test]
    async fn the_session_of_a_deleted_user_ends_with_their_account() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await;
        harness.users.remove(ada.user_id);

        let err = harness
            .accounts
            .refresh_session
            .execute(&ada.refresh_token)
            .await
            .unwrap_err();

        assert_eq!(err.code(), "identity.invalid_refresh_token");
    }

    /// Accounts whose user is deleted as soon as a refresh has found them,
    /// and that then takes long.
    struct FoundThenDeleted(Arc<dyn UserAccounts>, Arc<DeletedWhileUnderWay>);

    #[async_trait]
    impl UserAccounts for FoundThenDeleted {
        async fn find(&self, id: Uuid) -> Result<Option<Account>, AppError> {
            let found = self.0.find(id).await?;
            self.1.delete(id).await?;
            Ok(found)
        }

        async fn find_by_email(&self, email: &str) -> Result<Option<Account>, AppError> {
            self.0.find_by_email(email).await
        }

        async fn register(&self, email: &str, name: &str) -> Result<Account, AppError> {
            self.0.register(email, name).await
        }

        async fn register_with_id(
            &self,
            id: Uuid,
            email: &str,
            name: &str,
        ) -> Result<Account, AppError> {
            self.0.register_with_id(id, email, name).await
        }
    }

    #[tokio::test]
    async fn a_token_refreshed_as_its_user_is_deleted_expires_before_their_entry_however_long_the_refresh_runs()
     {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await;
        // The instance that deletes her lets a request run 30 seconds, the
        // default. The one that refreshes lets it run ten minutes, and the
        // refresh takes them, once it has found her account.
        let deletion = Arc::new(DeletedWhileUnderWay::new(
            &harness,
            Duration::from_secs(30),
            TimeDelta::minutes(10),
        ));
        let ports = harness.ports();
        let refresh = RefreshSession::new(
            &IdentityPorts {
                accounts: Arc::new(FoundThenDeleted(ports.accounts.clone(), deletion.clone())),
                clock: deletion.clock.clone(),
                ..ports.clone()
            },
            SessionSettings {
                access_token_ttl: MAX_ACCESS_TOKEN_TTL,
                ..SessionSettings::default()
            },
        );

        let late = refresh.execute(&ada.refresh_token).await.unwrap();

        assert!(!harness.works(&late.access_token).await, "refused at once");
        let expires = ports
            .access_tokens
            .read(&late.access_token)
            .expect("a token the server signed")
            .expires_at;
        let listed_until = deletion.listed_until(&harness);
        assert!(
            listed_until >= expires + TimeDelta::minutes(1),
            "her entry alone refuses the token until it has expired, with a minute for \
             clocks: listed until {listed_until}, the token expires at {expires}"
        );
    }

    #[tokio::test]
    async fn reusing_a_refresh_token_revokes_the_session() {
        let harness = Harness::new();
        let stolen = harness.sign_up("ada@example.com").await.refresh_token;
        let refresh = &harness.accounts.refresh_session;
        let legitimate = refresh.execute(&stolen).await.unwrap();

        let reuse = refresh.execute(&stolen).await.unwrap_err();
        let after = refresh
            .execute(&legitimate.refresh_token)
            .await
            .unwrap_err();

        assert_eq!(reuse.code(), "identity.invalid_refresh_token");
        assert_eq!(after.code(), "identity.invalid_refresh_token");
        assert!(
            !harness.works(&legitimate.access_token).await,
            "its access tokens stop too"
        );
    }

    #[tokio::test]
    async fn a_reuse_while_the_list_cannot_answer_still_stops_the_session() {
        let harness = Harness::new();
        let stolen = harness.sign_up("ada@example.com").await.refresh_token;
        let legitimate = harness
            .accounts
            .refresh_session
            .execute(&stolen)
            .await
            .unwrap();
        let unreachable = harness.with_revocations_unreachable();
        let outage = unreachable.accounts().unwrap();

        assert!(outage.refresh_session.execute(&stolen).await.is_err());
        // The thief's copy, or the user's, can no longer refresh.
        assert!(
            outage
                .refresh_session
                .execute(&legitimate.refresh_token)
                .await
                .is_err()
        );
        assert!(
            harness.works(&legitimate.access_token).await,
            "not listed yet"
        );

        // Once the list answers, the next token of the session that comes
        // back lists its access tokens.
        let err = harness
            .accounts
            .refresh_session
            .execute(&legitimate.refresh_token)
            .await
            .unwrap_err();
        assert_eq!(err.code(), "identity.invalid_refresh_token");
        assert!(!harness.works(&legitimate.access_token).await);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn concurrent_redemption_leaves_no_active_successor() {
        let harness = Harness::new();
        let token = harness.sign_up("ada@example.com").await.refresh_token;
        let gate = std::sync::Arc::new(tokio::sync::Barrier::new(2));
        let redeem = || {
            let (refresh, token, gate) = (
                harness.accounts.refresh_session.clone(),
                token.clone(),
                gate.clone(),
            );
            tokio::spawn(async move {
                gate.wait().await;
                refresh.execute(&token).await
            })
        };
        let (a, b) = tokio::join!(redeem(), redeem());
        let results = [a.unwrap(), b.unwrap()];
        assert!(results.iter().any(Result::is_err));
        for session in results.into_iter().flatten() {
            assert!(
                harness
                    .accounts
                    .refresh_session
                    .execute(&session.refresh_token)
                    .await
                    .is_err()
            );
        }
    }

    #[tokio::test]
    async fn an_expired_or_unknown_refresh_token_is_refused() {
        let harness = Harness::new();
        let session = harness.sign_up("ada@example.com").await;
        let later = harness.accounts_at(TimeDelta::days(31));

        let expired = later
            .refresh_session
            .execute(&session.refresh_token)
            .await
            .unwrap_err();
        let unknown = harness
            .accounts
            .refresh_session
            .execute("made up")
            .await
            .unwrap_err();

        assert_eq!(expired.code(), "identity.invalid_refresh_token");
        assert_eq!(unknown.code(), "identity.invalid_refresh_token");
    }
}
