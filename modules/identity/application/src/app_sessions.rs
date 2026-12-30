use std::{fmt, sync::Arc};

use identity_domain::{
    AccessClaims, AccessTokens, AppAddress, AppTokenKind, ConnectedApp, ConnectedAppRepository,
    Exchange, IdentityError, RefreshToken, RefreshTokenRepository, RevokedTokens, SecretToken,
    Subject, TokenHash, UserAccounts, features::CONNECTED_APPS,
};
use kernel::{Actor, AppError, Clock, FeatureFlags};

use crate::{
    AppSettings, IdentityPorts, SessionSettings,
    accounts::find_account,
    refresh_tokens::{PresentedTokens, USED_AT_ONCE},
    sessions::issue_time,
};

/// What an app gets for its code, or for its refresh token.
#[derive(Clone, PartialEq, Eq)]
pub struct AppTokens {
    /// Opens the one part of the API that the person let the app into, as
    /// that person.
    pub access_token: String,
    pub expires_in_secs: i64,
    /// Exchanged for the next tokens (once).
    pub refresh_token: String,
}

/// Written by hand so that the tokens never reach the logs.
impl fmt::Debug for AppTokens {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AppTokens")
            .field("access_token", &"<redacted>")
            .field("expires_in_secs", &self.expires_in_secs)
            .field("refresh_token", &"<redacted>")
            .finish()
    }
}

/// The sessions of connected apps, and their next tokens: shared by the two
/// use cases that give an app some, for its code
/// ([`ExchangeAppCode`](crate::ExchangeAppCode)) and for its refresh token
/// ([`RefreshAppSession`](crate::RefreshAppSession)).
///
/// Whatever is wrong with a code or a refresh token, the app gets the same
/// `identity.invalid_grant`, and has to ask the person again.
#[derive(Clone)]
pub(crate) struct AppSessions {
    features: Arc<dyn FeatureFlags>,
    refresh_tokens: Arc<dyn RefreshTokenRepository>,
    connected: Arc<dyn ConnectedAppRepository>,
    accounts: Arc<dyn UserAccounts>,
    access_tokens: Arc<dyn AccessTokens>,
    revoked: Arc<dyn RevokedTokens>,
    clock: Arc<dyn Clock>,
    presented: PresentedTokens,
    sessions: SessionSettings,
    apps: AppSettings,
}

impl AppSessions {
    /// `flow` is the one that the tokens are presented to, for the log.
    pub(crate) fn new(
        ports: &IdentityPorts,
        sessions: SessionSettings,
        apps: &AppSettings,
        flow: &'static str,
    ) -> Self {
        Self {
            features: ports.features.clone(),
            refresh_tokens: ports.refresh_tokens.clone(),
            connected: ports.connected_apps.clone(),
            accounts: ports.accounts.clone(),
            access_tokens: ports.access_tokens.clone(),
            revoked: ports.revoked_tokens.clone(),
            clock: ports.clock.clone(),
            presented: PresentedTokens::new(ports, flow),
            sessions,
            apps: apps.clone(),
        }
    }

    /// The token that the app of `client_id` presents, with the connection
    /// that it belongs to, if it is that app's and is for `resource`, where
    /// the app says so again. In whatever state it is: the flow first checks
    /// all that only the app can know, so that nobody else can end the
    /// connection, or use up its token, with a copy of the token alone.
    pub(crate) async fn find(
        &self,
        kind: AppTokenKind,
        token: &str,
        client_id: &str,
        resource: Option<&str>,
    ) -> Result<(RefreshToken, ConnectedApp), AppError> {
        let address = AppAddress::parse(client_id).map_err(|_| IdentityError::InvalidClient)?;
        if !self.apps.allow(&address) {
            return Err(IdentityError::AppNotAllowed.into());
        }
        let hash = TokenHash::of_app(kind, token);
        let Some(token) = self.refresh_tokens.find(&hash).await? else {
            return Err(IdentityError::InvalidGrant.into());
        };
        let connected = self.connected.find(token.session_id()).await?;
        let Some(app) = connected.filter(|app| app.address() == address.as_str()) else {
            return Err(IdentityError::InvalidGrant.into());
        };
        // The server may have moved, or have closed that part, since: the
        // app would get tokens that open nothing.
        if self.apps.resources.named(app.resource()).is_err() {
            return Err(IdentityError::InvalidGrant.into());
        }
        match resource {
            Some(asked) if self.apps.resources.named(asked)? != app.resource() => {
                Err(IdentityError::InvalidTarget.into())
            }
            _ => Ok((token, app)),
        }
    }

    /// The next tokens of `app`, in exchange for `token`, if it works. One
    /// that has been used ends the connection, as a copy of a session's
    /// refresh token ends the session.
    ///
    /// While the feature is off for the person, a token that works gets
    /// `feature.unavailable`, and is not used up: once the feature is on
    /// again, the app goes on with it.
    ///
    /// The access token is dated, and the account checked, as at a refresh
    /// ([`SessionIssuer::issue`](crate::sessions::SessionIssuer::issue)), so
    /// that the entry which a deletion of the user writes outlives it
    /// (ADR 0074).
    pub(crate) async fn next_tokens(
        &self,
        token: &RefreshToken,
        app: &ConnectedApp,
    ) -> Result<AppTokens, AppError> {
        let now = self.clock.now();
        if !self.presented.works(token, now).await? {
            return Err(IdentityError::InvalidGrant.into());
        }
        let person = Actor::user(app.user_id());
        self.features.require(&person, CONNECTED_APPS).await?;
        let issued_at = issue_time(&*self.revoked, &*self.clock).await;
        // The user was deleted: the connection went with their account.
        if find_account(&*self.accounts, app.user_id())
            .await?
            .is_none()
        {
            return Err(IdentityError::InvalidGrant.into());
        }
        let ttl = self.sessions.access_token_ttl;
        let access_token = self.access_tokens.sign(&AccessClaims {
            subject: Subject::User(app.user_id()),
            session: Some(app.id()),
            resource: Some(app.resource().to_owned()),
            app: Some(AppAddress::parse(app.address())?),
            issued_at,
            expires_at: issued_at + ttl,
        })?;
        let next = SecretToken::generate();
        let stored = RefreshToken::issue(
            next.hash_of(AppTokenKind::Refresh),
            app.id(),
            app.user_id(),
            issued_at,
            self.sessions.refresh_token_ttl,
        );
        match self.connected.exchange(token.hash(), &stored).await? {
            Exchange::Done => Ok(AppTokens {
                access_token,
                expires_in_secs: ttl.num_seconds(),
                refresh_token: next.expose().to_owned(),
            }),
            // Two requests with the same token: only one may win.
            Exchange::UsedBefore => {
                self.presented.end_reused(token, now, USED_AT_ONCE).await?;
                Err(IdentityError::InvalidGrant.into())
            }
            Exchange::Ended => Err(IdentityError::InvalidGrant.into()),
        }
    }
}
