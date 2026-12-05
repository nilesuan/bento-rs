use std::sync::Arc;

use identity_domain::{AccessTokens, IdentityError, Subject};
use kernel::{Actor, AppError, Clock};

use crate::{IdentityPorts, ProviderPorts, provider::ProviderSignIn};

/// Turns the access token a request carries into the [`Actor`] that use
/// cases check. Fails with `identity.invalid_token` (401) for a token that
/// was not signed for this server or that has expired.
///
/// A token this server signed costs no database query: it checks the
/// signature and the expiry, not storage. An identity provider's token also
/// costs a lookup of the account it is linked to, and the first one of each
/// of the provider's users makes that account (see
/// [`IdentityUseCases::with_provider`](crate::IdentityUseCases::with_provider)).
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
        clock: Arc<dyn Clock>,
    },
    /// An identity provider: a token names one of the provider's users.
    Provider(ProviderSignIn),
}

impl Authenticate {
    pub fn new(ports: &IdentityPorts) -> Self {
        Self(Tokens::Own {
            access_tokens: ports.access_tokens.clone(),
            clock: ports.clock.clone(),
        })
    }

    pub fn with_provider(ports: &ProviderPorts) -> Self {
        Self(Tokens::Provider(ProviderSignIn::new(ports)))
    }

    pub async fn execute(&self, access_token: &str) -> Result<Actor, AppError> {
        match &self.0 {
            Tokens::Own {
                access_tokens,
                clock,
            } => {
                let claims = access_tokens
                    .read(access_token)
                    .ok_or(IdentityError::InvalidToken)?;
                if claims.expires_at <= clock.now() {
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
    use chrono::TimeDelta;
    use kernel::ErrorKind;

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
}
