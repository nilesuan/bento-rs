use std::sync::Arc;

use identity_domain::{AccessTokens, IdentityError, RevokedTokens, Subject};
use kernel::{Actor, AppError, Clock};

use crate::{
    IdentityPorts, MAX_ACCESS_TOKEN_TTL, ProviderPorts, ProviderSettings, provider::ProviderSignIn,
};

/// Turns the access token a request carries into the [`Actor`] that use
/// cases check. Fails with `identity.invalid_token` (401) for a token that
/// was not signed for this server, has expired, claims to live longer than
/// [`MAX_ACCESS_TOKEN_TTL`], or was revoked: its session ended, its client
/// secret was revoked, its service account or its user was deleted, or it
/// was issued before the list of revoked tokens began.
///
/// A token this server signed costs no database query: it checks the
/// signature and the expiry, then asks the list of revoked tokens, one
/// round trip to Redis (ADR 0026). When the list cannot answer, the request
/// fails (500) rather than let a revoked token in. An identity provider's
/// token costs a lookup of the account it is linked to instead, and the
/// first one of each of the provider's users makes that account (see
/// [`IdentityUseCases::with_provider`](crate::IdentityUseCases::with_provider)).
/// Revoking it is the provider's business.
///
/// The token names the user or the service account only: what it may do
/// is decided on each request by the `kernel::Authorizer`, from the current
/// policies of its roles, groups and its own.
#[derive(Clone)]
pub struct Authenticate(Tokens);

/// Who signs the tokens that callers send.
#[derive(Clone)]
enum Tokens {
    /// This server: a token names one of its users or service accounts.
    Own {
        access_tokens: Arc<dyn AccessTokens>,
        revoked: Arc<dyn RevokedTokens>,
        clock: Arc<dyn Clock>,
    },
    /// An identity provider: a token names one of the provider's users.
    Provider(ProviderSignIn),
}

impl Authenticate {
    pub fn new(ports: &IdentityPorts) -> Self {
        Self(Tokens::Own {
            access_tokens: ports.access_tokens.clone(),
            revoked: ports.revoked_tokens.clone(),
            clock: ports.clock.clone(),
        })
    }

    pub fn with_provider(ports: &ProviderPorts, settings: ProviderSettings) -> Self {
        Self(Tokens::Provider(ProviderSignIn::new(ports, settings)))
    }

    pub async fn execute(&self, access_token: &str) -> Result<Actor, AppError> {
        match &self.0 {
            Tokens::Own {
                access_tokens,
                revoked,
                clock,
            } => {
                let claims = access_tokens
                    .read(access_token)
                    .ok_or(IdentityError::InvalidToken)?;
                // A longer life than any setting allows would outlast its
                // revocation, which is kept for that long and no longer.
                if claims.expires_at <= clock.now()
                    || claims.expires_at - claims.issued_at > MAX_ACCESS_TOKEN_TTL
                    || revoked
                        .is_revoked(claims.subject.id(), claims.session, claims.issued_at)
                        .await?
                {
                    return Err(IdentityError::InvalidToken.into());
                }
                Ok(match claims.subject {
                    Subject::User(id) => Actor::user(id),
                    Subject::ServiceAccount(id) => Actor::service_account(id),
                })
            }
            Tokens::Provider(provider) => Ok(Actor::user(provider.user_id(access_token).await?)),
        }
    }
}

#[cfg(test)]
mod tests {
    use identity_domain::{AccessClaims, Subject};
    use kernel::{ErrorKind, TimeDelta};
    use uuid::Uuid;

    use crate::testing::Harness;

    #[tokio::test]
    async fn the_actor_is_the_signed_in_user() {
        let harness = Harness::new();
        let session = harness.sign_up("ada@example.com").await;

        let actor = harness
            .use_cases
            .authenticate
            .execute(&session.access_token)
            .await
            .unwrap();

        assert_eq!(actor.user_id(), Some(session.user_id));
    }

    #[tokio::test]
    async fn expired_and_forged_tokens_are_refused() {
        let harness = Harness::new();
        let session = harness.sign_up("ada@example.com").await;

        let expired = harness
            .at(TimeDelta::minutes(15))
            .authenticate
            .execute(&session.access_token)
            .await
            .unwrap_err();
        let forged = harness
            .use_cases
            .authenticate
            .execute("eyJhbGciOiJub25lIn0.e30.")
            .await
            .unwrap_err();

        assert_eq!(expired.code(), "identity.invalid_token");
        assert_eq!(expired.kind(), ErrorKind::Unauthorized);
        assert_eq!(forged.code(), "identity.invalid_token");
    }

    #[tokio::test]
    async fn revoked_tokens_are_refused_and_every_token_while_the_list_cannot_answer() {
        let harness = Harness::new();
        let session = harness.sign_up("ada@example.com").await;
        assert!(harness.works(&session.access_token).await);

        let unanswered = harness
            .with_revocations_unreachable()
            .authenticate
            .execute(&session.access_token)
            .await
            .unwrap_err();
        assert_eq!(
            unanswered.kind(),
            ErrorKind::Internal,
            "no token gets in for want of an answer"
        );

        harness
            .accounts
            .sign_out
            .execute(&session.refresh_token)
            .await
            .unwrap();
        let revoked = harness
            .use_cases
            .authenticate
            .execute(&session.access_token)
            .await
            .unwrap_err();
        assert_eq!(revoked.code(), "identity.invalid_token");
    }

    #[tokio::test]
    async fn a_token_signed_before_tokens_carried_a_session_works_until_it_expires() {
        let harness = Harness::new();
        let user = Uuid::now_v7();
        let token = harness.sign(&AccessClaims {
            subject: Subject::User(user),
            session: None,
            issued_at: harness.now(),
            expires_at: harness.now() + TimeDelta::minutes(15),
        });

        let actor = harness.use_cases.authenticate.execute(&token).await;

        assert_eq!(actor.unwrap().user_id(), Some(user));
    }

    /// A token from a configuration that let tokens live longer: its
    /// revocation would be forgotten before it expires.
    #[tokio::test]
    async fn a_token_that_claims_a_longer_life_than_the_most_is_refused() {
        let harness = Harness::new();
        let claims = |lifetime| AccessClaims {
            subject: Subject::User(Uuid::now_v7()),
            session: None,
            issued_at: harness.now(),
            expires_at: harness.now() + lifetime,
        };

        let longest = harness.sign(&claims(crate::MAX_ACCESS_TOKEN_TTL));
        let longer = harness.sign(&claims(crate::MAX_ACCESS_TOKEN_TTL + TimeDelta::seconds(1)));

        assert!(harness.works(&longest).await);
        let err = harness
            .use_cases
            .authenticate
            .execute(&longer)
            .await
            .unwrap_err();
        assert_eq!(err.code(), "identity.invalid_token");
    }
}
