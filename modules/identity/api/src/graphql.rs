use async_graphql::{Context, Object, Result, connection::Connection};
use identity_application::{
    AccountUseCases, ConnectedAppUseCases, IdentityUseCases, ServiceAccountUseCases, SessionId,
};
use kernel::{ChangeFilter, ErrorKind};
use uuid::Uuid;
use web::{ChangeDto, Costly, connection, graphql_actor, graphql_error, graphql_page};

use crate::dto::{
    ChangePasswordRequest, ClientSecretDto, ConnectedAppDto, CreateClientSecretRequest,
    CreateServiceAccountRequest, NewClientSecretDto, ResetPasswordRequest, ServiceAccountDto,
    SessionDto, SignInRequest, SignUpRequest,
};

/// The identity fields of the GraphQL `Query` root: service accounts, and
/// the apps that people let into their accounts. When an identity provider
/// keeps the accounts, each fails with `identity.provider_managed`.
pub struct IdentityQuery {
    use_cases: IdentityUseCases,
}

impl IdentityQuery {
    pub fn new(use_cases: IdentityUseCases) -> Self {
        Self { use_cases }
    }

    fn service_account_use_cases(&self) -> Result<&ServiceAccountUseCases> {
        self.use_cases.service_accounts().map_err(graphql_error)
    }

    fn connected_app_use_cases(&self) -> Result<&ConnectedAppUseCases> {
        self.use_cases.connected_apps().map_err(graphql_error)
    }
}

#[Object]
impl IdentityQuery {
    /// The service accounts, the newest first, a page at a time: the
    /// `first` ones (20, at most 100), created before the one `after`
    /// names, or the `last` ones, created after the one `before` names.
    /// Needs `identity:ListServiceAccounts`. A page also needs
    /// `identity:ListServiceAccounts` and `identity:GetServiceAccount` for
    /// each account on it, as reading the account does: a caller who may
    /// not read service accounts is refused every page that holds one, with
    /// `FORBIDDEN`.
    async fn service_accounts(
        &self,
        ctx: &Context<'_>,
        first: Option<i32>,
        after: Option<String>,
        last: Option<i32>,
        before: Option<String>,
    ) -> Result<Connection<String, ServiceAccountDto>> {
        let page = graphql_page(first, after, last, before)?;
        let accounts = self
            .service_account_use_cases()?
            .list_service_accounts
            .execute(graphql_actor(ctx), page)
            .await
            .map_err(graphql_error)?;
        Ok(connection(accounts))
    }

    /// One service account; null if there is none with this id. Needs
    /// `identity:GetServiceAccount` on `urn:bento::identity:service-account/<id>`.
    async fn service_account(
        &self,
        ctx: &Context<'_>,
        id: Uuid,
    ) -> Result<Option<ServiceAccountDto>> {
        match self
            .service_account_use_cases()?
            .get_service_account
            .execute(graphql_actor(ctx), id)
            .await
        {
            Ok(account) => Ok(Some(account.into())),
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
            Err(err) => Err(graphql_error(err)),
        }
    }

    /// The client secrets of a service account that work, the newest
    /// first: never the secrets themselves. Needs
    /// `identity:ListClientSecrets` on `urn:bento::identity:service-account/<id>`.
    async fn client_secrets(
        &self,
        ctx: &Context<'_>,
        service_account_id: Uuid,
    ) -> Result<Vec<ClientSecretDto>> {
        let secrets = self
            .service_account_use_cases()?
            .list_client_secrets
            .execute(graphql_actor(ctx), service_account_id)
            .await
            .map_err(graphql_error)?;
        Ok(secrets.into_iter().map(ClientSecretDto::from).collect())
    }

    /// The apps, such as an AI assistant, that a user let into their
    /// account, yours by default, the latest first, a page at a time: the
    /// `first` ones (20, at most 100), connected before the one `after`
    /// names, or the `last` ones, connected after the one `before` names.
    /// Not those that were disconnected, or that ended with the user's other
    /// sessions. Needs `identity:ListConnectedApps`, which everyone has on
    /// their own, and again on each app on the page.
    async fn connected_apps(
        &self,
        ctx: &Context<'_>,
        user_id: Option<Uuid>,
        first: Option<i32>,
        after: Option<String>,
        last: Option<i32>,
        before: Option<String>,
    ) -> Result<Connection<String, ConnectedAppDto>> {
        let page = graphql_page(first, after, last, before)?;
        let apps = self
            .connected_app_use_cases()?
            .list_connected_apps
            .execute(graphql_actor(ctx), user_id, page)
            .await
            .map_err(graphql_error)?;
        Ok(connection(apps))
    }

    /// Who created and deleted service accounts, created and revoked their
    /// client secrets, and connected and disconnected apps, and when: the
    /// newest first, a page at a time, made by `actor`, concerning the
    /// service account or the user `principal`, or on or making `resource`,
    /// when given. Needs `identity:ListChanges`.
    #[allow(clippy::too_many_arguments)] // A filter of three, and a page of four, as GraphQL takes them.
    async fn identity_changes(
        &self,
        ctx: &Context<'_>,
        actor: Option<Uuid>,
        principal: Option<Uuid>,
        resource: Option<String>,
        first: Option<i32>,
        after: Option<String>,
        last: Option<i32>,
        before: Option<String>,
    ) -> Result<Connection<String, ChangeDto>> {
        let page = graphql_page(first, after, last, before)?;
        let filter = ChangeFilter {
            actor,
            principal,
            resource,
        };
        let changes = self
            .service_account_use_cases()?
            .list_changes
            .execute(graphql_actor(ctx), &filter, page)
            .await
            .map_err(graphql_error)?;
        Ok(connection(changes))
    }
}

/// The identity fields of the GraphQL `Mutation` root. Of the account
/// flows, only `resendEmailVerification` and `changePassword` need an access
/// token. When an identity provider keeps the accounts, each field fails
/// with `identity.provider_managed`.
///
/// The fields that hash or check a password, or send an email, are
/// [`Costly`], and so is `signOutOtherSessions`, which lists each of the
/// user's other sessions as revoked: an HTTP request runs one of them, as
/// over REST. Of them, `signUp`, `signIn`, `resendEmailVerification`,
/// `requestPasswordReset` and `changePassword` count as attempts, held to
/// the same limits as over REST; `resetPassword` and `signOutOtherSessions`
/// do not, as their tokens cannot be guessed (ADR 0038, ADR 0131). Past a
/// limit, the field fails with `TOO_MANY_REQUESTS`,
/// `identity.too_many_attempts` and `retryAfter`, the seconds to wait, in a
/// 200 response, as every GraphQL error is.
pub struct IdentityMutation {
    use_cases: IdentityUseCases,
}

impl IdentityMutation {
    pub fn new(use_cases: IdentityUseCases) -> Self {
        Self { use_cases }
    }

    fn accounts(&self) -> Result<&AccountUseCases> {
        self.use_cases.accounts().map_err(graphql_error)
    }

    fn service_account_use_cases(&self) -> Result<&ServiceAccountUseCases> {
        self.use_cases.service_accounts().map_err(graphql_error)
    }

    fn connected_app_use_cases(&self) -> Result<&ConnectedAppUseCases> {
        self.use_cases.connected_apps().map_err(graphql_error)
    }
}

#[Object]
impl IdentityMutation {
    /// Creates an account and signs in. Emails a link to confirm the address.
    /// Fails with `TOO_MANY_REQUESTS` when the caller's address has signed
    /// up too often: `retryAfter` says how many seconds to wait.
    #[graphql(guard = "Costly")]
    async fn sign_up(&self, ctx: &Context<'_>, input: SignUpRequest) -> Result<SessionDto> {
        let session = self
            .accounts()?
            .sign_up
            .execute(graphql_actor(ctx), input.into())
            .await
            .map_err(graphql_error)?;
        Ok(session.into())
    }

    /// Starts a session. Fails with `TOO_MANY_REQUESTS` when the caller's
    /// address has tried too often, or this email has been tried too often
    /// from anywhere: `retryAfter` says how many seconds to wait.
    #[graphql(guard = "Costly")]
    async fn sign_in(&self, ctx: &Context<'_>, input: SignInRequest) -> Result<SessionDto> {
        let session = self
            .accounts()?
            .sign_in
            .execute(graphql_actor(ctx), input.into())
            .await
            .map_err(graphql_error)?;
        Ok(session.into())
    }

    /// Exchanges a refresh token, once, for new tokens.
    async fn refresh_session(&self, refresh_token: String) -> Result<SessionDto> {
        let session = self
            .accounts()?
            .refresh_session
            .execute(&refresh_token)
            .await
            .map_err(graphql_error)?;
        Ok(session.into())
    }

    /// Ends the session the refresh token belongs to, and stops its access
    /// tokens at once. Always true.
    async fn sign_out(&self, refresh_token: String) -> Result<bool> {
        self.accounts()?
            .sign_out
            .execute(&refresh_token)
            .await
            .map_err(graphql_error)?;
        Ok(true)
    }

    /// Ends every session of the user but the one the refresh token belongs
    /// to, stops their access tokens at once, and disconnects every app that
    /// the user connected. The token is not spent. It must be one that
    /// `refreshSession` would take: reused, it ends its own session. Always
    /// true.
    #[graphql(guard = "Costly")]
    async fn sign_out_other_sessions(&self, refresh_token: String) -> Result<bool> {
        self.accounts()?
            .sign_out_other_sessions
            .execute(&refresh_token)
            .await
            .map_err(graphql_error)?;
        Ok(true)
    }

    /// Confirms the email address with the token from the emailed link.
    /// Always true.
    async fn verify_email(&self, token: String) -> Result<bool> {
        self.accounts()?
            .verify_email
            .execute(&token)
            .await
            .map_err(graphql_error)?;
        Ok(true)
    }

    /// Emails the signed-in user a new link to confirm their address.
    /// Always true. Fails with `TOO_MANY_REQUESTS` when the user, or the
    /// caller's address, has asked too often: `retryAfter` says how many
    /// seconds to wait.
    #[graphql(guard = "Costly")]
    async fn resend_email_verification(&self, ctx: &Context<'_>) -> Result<bool> {
        self.accounts()?
            .resend_email_verification
            .execute(graphql_actor(ctx))
            .await
            .map_err(graphql_error)?;
        Ok(true)
    }

    /// Emails a password-reset link, if a user has this address. Always
    /// true, so that nobody can find out which addresses have accounts.
    /// Fails with `TOO_MANY_REQUESTS` when this email, or the caller's
    /// address, has asked too often, whether or not it has an account:
    /// `retryAfter` says how many seconds to wait.
    #[graphql(guard = "Costly")]
    async fn request_password_reset(&self, ctx: &Context<'_>, email: String) -> Result<bool> {
        self.accounts()?
            .request_password_reset
            .execute(graphql_actor(ctx), &email)
            .await
            .map_err(graphql_error)?;
        Ok(true)
    }

    /// Sets a new password with the token from the reset link, signs out
    /// every session, and disconnects every app that the user connected.
    /// Always true. Fails with `identity.weak_password` when the password is
    /// too short or easy to guess, and the link works on, and with
    /// `TOO_MANY_REQUESTS` when too many were tried with the user's links:
    /// `retryAfter` says how many seconds to wait.
    #[graphql(guard = "Costly")]
    async fn reset_password(&self, input: ResetPasswordRequest) -> Result<bool> {
        self.accounts()?
            .reset_password
            .execute(input.into())
            .await
            .map_err(graphql_error)?;
        Ok(true)
    }

    /// Changes the signed-in user's own password, given the current one.
    /// Signs out every session, the caller's too, disconnects every app that
    /// the user connected, and returns a new session to go on with. Needs
    /// `identity:ChangePassword` on `urn:bento::users:user/<id>`, which every
    /// user has on themselves unless an admin takes it away. Fails with
    /// `identity.wrong_password` when the current password is wrong, with
    /// `identity.same_password` when the new one is the same, and with
    /// `TOO_MANY_REQUESTS` when the user, or the caller's address, has tried
    /// too often: `retryAfter` says how many seconds to wait.
    #[graphql(guard = "Costly")]
    async fn change_password(
        &self,
        ctx: &Context<'_>,
        input: ChangePasswordRequest,
    ) -> Result<SessionDto> {
        // `framework` adds it to each request's data, as it does the actor.
        let asking = ctx.data_opt::<SessionId>().copied();
        let session = self
            .accounts()?
            .change_password
            .execute(graphql_actor(ctx), asking, input.into())
            .await
            .map_err(graphql_error)?;
        Ok(session.into())
    }

    /// Creates a service account, which may do nothing yet but what the
    /// `service` role allows: give it roles, groups or policies, and a
    /// client secret. Needs `identity:CreateServiceAccount`.
    async fn create_service_account(
        &self,
        ctx: &Context<'_>,
        input: CreateServiceAccountRequest,
    ) -> Result<ServiceAccountDto> {
        let account = self
            .service_account_use_cases()?
            .create_service_account
            .execute(graphql_actor(ctx), &input.name, &input.description)
            .await
            .map_err(graphql_error)?;
        Ok(account.into())
    }

    /// Deletes a service account, its client secrets, and what it was
    /// given. Needs `identity:DeleteServiceAccount` on
    /// `urn:bento::identity:service-account/<id>`. Always true.
    async fn delete_service_account(&self, ctx: &Context<'_>, id: Uuid) -> Result<bool> {
        self.service_account_use_cases()?
            .delete_service_account
            .execute(graphql_actor(ctx), id)
            .await
            .map_err(graphql_error)?;
        Ok(true)
    }

    /// Creates a client secret for a service account, and returns it this
    /// once. A service account has at most two that work. Needs
    /// `identity:CreateClientSecret` on `urn:bento::identity:service-account/<id>`,
    /// which every service account has on itself.
    async fn create_client_secret(
        &self,
        ctx: &Context<'_>,
        service_account_id: Uuid,
        input: Option<CreateClientSecretRequest>,
    ) -> Result<NewClientSecretDto> {
        let input = input.unwrap_or_default();
        let secret = self
            .service_account_use_cases()?
            .create_client_secret
            .execute(
                graphql_actor(ctx),
                service_account_id,
                input.expires_in_days,
            )
            .await
            .map_err(graphql_error)?;
        Ok(secret.into())
    }

    /// Disconnects an app from the account that it was let into: its next
    /// call is refused, and it gets no new token. Needs
    /// `identity:DisconnectApp` on `urn:bento::identity:connected-app/<id>`,
    /// which everyone has on their own. Always true.
    async fn disconnect_app(&self, ctx: &Context<'_>, id: Uuid) -> Result<bool> {
        self.connected_app_use_cases()?
            .disconnect_app
            .execute(graphql_actor(ctx), id)
            .await
            .map_err(graphql_error)?;
        Ok(true)
    }

    /// Revokes a client secret: it stops working at once. Needs
    /// `identity:RevokeClientSecret` on `urn:bento::identity:service-account/<id>`,
    /// which every service account has on itself. Always true.
    async fn revoke_client_secret(
        &self,
        ctx: &Context<'_>,
        service_account_id: Uuid,
        secret_id: Uuid,
    ) -> Result<bool> {
        self.service_account_use_cases()?
            .revoke_client_secret
            .execute(graphql_actor(ctx), service_account_id, secret_id)
            .await
            .map_err(graphql_error)?;
        Ok(true)
    }
}
