use std::sync::Arc;

use identity_domain::{
    ExternalClaims, ExternalIdentityRepository, ExternalTokens, IdentityError, UserAccounts,
};
use kernel::{AppError, Clock};
use uuid::Uuid;

use crate::ProviderPorts;

/// How [`Authenticate`](crate::Authenticate) reads an identity provider's
/// tokens: a token names one of the provider's users, and each of them has
/// an account here, made the first time they call.
#[derive(Clone)]
pub(crate) struct ProviderSignIn {
    tokens: Arc<dyn ExternalTokens>,
    identities: Arc<dyn ExternalIdentityRepository>,
    accounts: Arc<dyn UserAccounts>,
    clock: Arc<dyn Clock>,
}

impl ProviderSignIn {
    pub(crate) fn new(ports: &ProviderPorts) -> Self {
        Self {
            tokens: ports.tokens.clone(),
            identities: ports.identities.clone(),
            accounts: ports.accounts.clone(),
            clock: ports.clock.clone(),
        }
    }

    /// The account of the user that `token` names.
    pub(crate) async fn user_id(&self, token: &str) -> Result<Uuid, AppError> {
        let claims = self
            .tokens
            .verify(token)
            .await?
            .ok_or(IdentityError::InvalidToken)?;
        if claims.expires_at <= self.clock.now() {
            return Err(IdentityError::InvalidToken.into());
        }
        // Users are known by who the provider says they are, never by
        // their email: an address can change hands, or be unconfirmed.
        match self.identities.find(&claims.identity).await? {
            Some(user_id) => Ok(user_id),
            None => self.first_call(claims).await,
        }
    }

    /// Makes the account of a user the provider signed in, from what their
    /// token says, and links it to them.
    async fn first_call(&self, claims: ExternalClaims) -> Result<Uuid, AppError> {
        let email = claims
            .email
            .as_deref()
            .map(str::trim)
            .filter(|email| !email.is_empty())
            .ok_or(IdentityError::EmailRequired)?;
        // An address the provider says it has not confirmed could be
        // anyone's. One it says nothing about is taken as it comes: some
        // providers, such as Entra ID, leave the claim out and set
        // addresses themselves (see the guide).
        if claims.email_verified == Some(false) {
            return Err(IdentityError::EmailUnverified.into());
        }
        let name = claims
            .name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| email.split('@').next().unwrap_or(email));

        // The id comes from the identity, so the first requests of a user,
        // racing here, make one account between them, and all link to it.
        let account = self
            .accounts
            .register_with_id(claims.identity.account_id(), email, name)
            .await?;
        let user_id = self
            .identities
            .link(&claims.identity, account.id, self.clock.now())
            .await?;
        tracing::info!(
            %user_id,
            issuer = %claims.identity.issuer,
            "an account was made for a new user of the identity provider"
        );
        Ok(user_id)
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeDelta;
    use identity_domain::{ExternalIdentity, ExternalIdentityRepository};
    use kernel::ErrorKind;

    use crate::testing::{ProviderHarness, provider_claims};

    #[tokio::test]
    async fn a_user_of_the_provider_gets_an_account_when_they_first_call() {
        let harness = ProviderHarness::new();
        let claims = provider_claims("ada");
        let token = harness.tokens.issue(claims.clone());

        let actor = harness.authenticate(&token).await.unwrap();

        let user_id = actor.user_id().expect("a user");
        assert_eq!(user_id, claims.identity.account_id());
        let accounts = harness.users.all();
        assert_eq!(accounts.len(), 1);
        assert_eq!(accounts[0].id, user_id);
        assert_eq!(accounts[0].email, "ada@example.com");
        assert_eq!(accounts[0].name, "Ada Lovelace");
        assert_eq!(
            harness.identities.find(&claims.identity).await.unwrap(),
            Some(user_id)
        );
    }

    #[tokio::test]
    async fn later_calls_are_from_the_same_account() {
        let harness = ProviderHarness::new();
        let first = harness.tokens.issue(provider_claims("ada"));
        let second = harness.tokens.issue(provider_claims("ada"));

        let one = harness.authenticate(&first).await.unwrap();
        let two = harness.authenticate(&second).await.unwrap();

        assert_eq!(one.user_id(), two.user_id());
        assert_eq!(harness.users.all().len(), 1);
    }

    #[tokio::test]
    async fn an_identity_linked_to_an_account_signs_in_to_it() {
        let harness = ProviderHarness::new();
        let existing = harness.users.add("ada@example.com");
        let claims = provider_claims("ada");
        harness
            .identities
            .link(&claims.identity, existing, harness.now)
            .await
            .unwrap();

        let actor = harness
            .authenticate(&harness.tokens.issue(claims))
            .await
            .unwrap();

        assert_eq!(actor.user_id(), Some(existing));
        assert_eq!(harness.users.all().len(), 1, "no account was made");
    }

    #[tokio::test]
    async fn calls_racing_to_make_an_account_share_it() {
        let harness = ProviderHarness::new();
        let claims = provider_claims("ada");
        // Another request made the account, and has not linked it yet.
        let account_id = claims.identity.account_id();
        harness.users.add_with_id(account_id, "ada@example.com");

        let actor = harness
            .authenticate(&harness.tokens.issue(claims.clone()))
            .await
            .unwrap();

        assert_eq!(actor.user_id(), Some(account_id));
        assert_eq!(harness.users.all().len(), 1);
        assert_eq!(
            harness.identities.find(&claims.identity).await.unwrap(),
            Some(account_id)
        );
    }

    #[tokio::test]
    async fn expired_and_unknown_tokens_are_refused() {
        let harness = ProviderHarness::new();
        let mut claims = provider_claims("ada");
        claims.expires_at = harness.now;
        let expired = harness.tokens.issue(claims);

        for token in [expired.as_str(), "not a token"] {
            let err = harness.authenticate(token).await.unwrap_err();

            assert_eq!(err.code(), "identity.invalid_token");
            assert_eq!(err.kind(), ErrorKind::Unauthorized);
        }
        assert!(harness.users.all().is_empty());
    }

    #[tokio::test]
    async fn an_account_needs_an_email_address() {
        let harness = ProviderHarness::new();
        let mut claims = provider_claims("ada");
        claims.email = None;

        let err = harness
            .authenticate(&harness.tokens.issue(claims))
            .await
            .unwrap_err();

        assert_eq!(err.code(), "identity.email_required");
        assert_eq!(err.kind(), ErrorKind::Forbidden);
        assert!(harness.users.all().is_empty());
    }

    #[tokio::test]
    async fn an_address_the_provider_has_not_confirmed_is_not_used() {
        let harness = ProviderHarness::new();
        let mut unconfirmed = provider_claims("ada");
        unconfirmed.email_verified = Some(false);
        let mut silent = provider_claims("bob");
        silent.email = Some("bob@example.com".to_owned());
        silent.email_verified = None;

        let err = harness
            .authenticate(&harness.tokens.issue(unconfirmed))
            .await
            .unwrap_err();
        let bob = harness.authenticate(&harness.tokens.issue(silent)).await;

        assert_eq!(err.code(), "identity.email_unverified");
        assert_eq!(err.kind(), ErrorKind::Forbidden);
        assert!(bob.is_ok(), "a provider that does not say is trusted");
        assert_eq!(harness.users.all().len(), 1);
    }

    #[tokio::test]
    async fn without_a_name_an_account_is_named_after_its_email() {
        let harness = ProviderHarness::new();
        let mut claims = provider_claims("ada");
        claims.name = Some("  ".to_owned());

        harness
            .authenticate(&harness.tokens.issue(claims))
            .await
            .unwrap();

        assert_eq!(harness.users.all()[0].name, "ada");
    }

    #[tokio::test]
    async fn an_email_another_account_has_is_refused_until_resolved() {
        let harness = ProviderHarness::new();
        harness.users.add("ada@example.com");
        let claims = provider_claims("ada");
        let token = harness.tokens.issue(claims.clone());

        for _ in 0..2 {
            let err = harness.authenticate(&token).await.unwrap_err();

            assert_eq!(err.code(), "users.email_taken");
        }
        assert_eq!(
            harness.identities.find(&claims.identity).await.unwrap(),
            None,
            "nothing is linked to the other account"
        );
    }

    #[tokio::test]
    async fn the_account_flows_are_the_providers() {
        let harness = ProviderHarness::new();

        let err = harness
            .use_cases
            .accounts()
            .err()
            .expect("no account flows");

        assert_eq!(err.code(), "identity.provider_managed");
        assert_eq!(err.kind(), ErrorKind::NotFound);
    }

    #[tokio::test]
    async fn users_of_two_providers_are_not_mixed_up() {
        let harness = ProviderHarness::new();
        let ada = provider_claims("ada");
        let mut other = provider_claims("ada");
        other.identity = ExternalIdentity {
            issuer: "https://other.example".to_owned(),
            ..ada.identity.clone()
        };
        other.email = Some("ada@other.example".to_owned());
        other.expires_at += TimeDelta::minutes(1);

        let one = harness
            .authenticate(&harness.tokens.issue(ada))
            .await
            .unwrap();
        let two = harness
            .authenticate(&harness.tokens.issue(other))
            .await
            .unwrap();

        assert_ne!(one.user_id(), two.user_id());
    }
}
