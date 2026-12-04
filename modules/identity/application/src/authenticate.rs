use std::sync::Arc;

use identity_domain::{AccessTokens, IdentityError};
use kernel::{Actor, AppError, Clock};

use crate::IdentityPorts;

/// Turns the access token a request carries into the [`Actor`] that use
/// cases check. Fails with `identity.invalid_token` (401) for a token that
/// this server did not sign or that has expired.
///
/// It checks the signature and the expiry, not storage, so it costs no
/// database query.
#[derive(Clone)]
pub struct Authenticate {
    access_tokens: Arc<dyn AccessTokens>,
    clock: Arc<dyn Clock>,
}

impl Authenticate {
    pub fn new(ports: &IdentityPorts) -> Self {
        Self {
            access_tokens: ports.access_tokens.clone(),
            clock: ports.clock.clone(),
        }
    }

    pub async fn execute(&self, access_token: &str) -> Result<Actor, AppError> {
        let claims = self
            .access_tokens
            .read(access_token)
            .ok_or(IdentityError::InvalidToken)?;
        if claims.expires_at <= self.clock.now() {
            return Err(IdentityError::InvalidToken.into());
        }
        Ok(Actor::user(claims.user_id, claims.grants))
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeDelta;
    use kernel::{ErrorKind, Permission};

    use crate::testing::Harness;

    #[tokio::test]
    async fn the_actor_carries_the_grants_of_the_users_roles() {
        let harness = Harness::new();
        harness.grants.set(&["orders.*"]);
        let session = harness.sign_up("ada@example.com").await;

        let actor = harness
            .use_cases
            .authenticate
            .execute(&session.access_token)
            .await
            .unwrap();

        assert!(actor.can(Permission::new("orders.read_any")));
        assert!(!actor.can(Permission::new("users.list")));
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
