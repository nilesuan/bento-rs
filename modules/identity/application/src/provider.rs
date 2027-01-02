use std::sync::Arc;

use identity_domain::{
    ExternalClaims, ExternalIdentityRepository, ExternalTokens, IdentityError, UnmetClaim,
    UserAccounts,
};
use kernel::{AppError, Clock};
use uuid::Uuid;

use crate::{
    ProviderPorts,
    accounts::asked_for,
    quiet::{LOG_EVERY, QuietPeriods},
};

/// What `framework` reads from the configuration when an identity provider
/// keeps the accounts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ProviderSettings {
    /// The provider confirms every address it puts in a token
    /// (`AUTH_OIDC_EMAIL_ALWAYS_VERIFIED`), so a token that does not say
    /// whether its address is confirmed counts as confirmed. Off by
    /// default: such a token is refused, as one that says no is. A token
    /// that says no is refused either way.
    pub email_always_verified: bool,
}

/// How [`Authenticate`](crate::Authenticate) reads an identity provider's
/// tokens: a token names one of the provider's users, and each of them has
/// an account here, made the first time they call. Where whoever runs the
/// server asks for a claim (ADR 0230), only those whose token has it do.
#[derive(Clone)]
pub(crate) struct ProviderSignIn {
    tokens: Arc<dyn ExternalTokens>,
    identities: Arc<dyn ExternalIdentityRepository>,
    accounts: Arc<dyn UserAccounts>,
    clock: Arc<dyn Clock>,
    settings: ProviderSettings,
    refusals: QuietPeriods,
}

impl ProviderSignIn {
    pub(crate) fn new(ports: &ProviderPorts, settings: ProviderSettings) -> Self {
        Self {
            tokens: ports.tokens.clone(),
            identities: ports.identities.clone(),
            accounts: ports.accounts.clone(),
            clock: ports.clock.clone(),
            settings,
            refusals: QuietPeriods::new(ports.clock.clone()),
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
        // Before the account is looked for, so that a refusal asks the
        // database nothing, and on each call, so that an account from before
        // opens nothing either.
        if let Err(unmet) = &claims.required_claim {
            return Err(self.not_allowed(unmet));
        }
        // Users are known by who the provider says they are, never by
        // their email: an address can change hands, or be unconfirmed.
        match self.identities.find(&claims.identity).await? {
            Some(user_id) => Ok(user_id),
            None => self.first_call(claims).await,
        }
    }

    /// The refusal of a good token without the claim that lets its user in.
    /// It logs which claim, and why, once in [`LOG_EVERY`] at most for each
    /// reason: how many come is up to everyone else who has an account at
    /// the provider (ADR 0133). Never what the claim holds, nor whose token
    /// it is.
    fn not_allowed(&self, unmet: &UnmetClaim) -> AppError {
        let reason = if unmet.missing {
            "the token has no such claim"
        } else {
            "the claim has another value"
        };
        if self.refusals.is_due(reason) {
            tracing::warn!(
                claim = %unmet.claim,
                reason,
                "refused a user of the identity provider, whose token does not have what \
                 AUTH_OIDC_REQUIRED_CLAIM asks for; refusals for this reason in the next {}s are \
                 not logged",
                LOG_EVERY.num_seconds()
            );
        }
        IdentityError::AccountNotAllowed.into()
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
        // An address the provider has not confirmed could be anyone's, and
        // so could one it says nothing about, unless the operator says that
        // it confirms every address it sends (see the guide).
        let confirmed = match claims.email_verified {
            Some(verified) => verified,
            None if self.settings.email_always_verified => true,
            None => {
                // The caller cannot fix this one: the configuration can.
                tracing::warn!(
                    issuer = %claims.identity.issuer,
                    "refused a new user of the identity provider, whose token does not say \
                     whether their address is confirmed: see AUTH_OIDC_EMAIL_VERIFIED_CLAIM \
                     and AUTH_OIDC_EMAIL_ALWAYS_VERIFIED"
                );
                false
            }
        };
        if !confirmed {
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
        // The link is what signs this user in from now on, for good, so it is
        // made to the account with that id and to no other.
        let id = claims.identity.account_id();
        let account = self.accounts.register_with_id(id, email, name).await?;
        let account = asked_for(account, id)?;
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
    use std::sync::Arc;

    use identity_domain::{Account, ExternalIdentity, ExternalIdentityRepository, UnmetClaim};
    use kernel::{ErrorKind, TimeDelta};

    use crate::{
        IdentityUseCases, ProviderPorts, ProviderSettings,
        quiet::LOG_EVERY,
        testing::{
            AnswersWith, Logged, MovingClock, NeverAsked, ProviderHarness, TracedWarnings,
            provider_claims,
        },
    };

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

    /// Whoever writes to the database can have it find an admin's row for the
    /// id of their own first call. A link made to that row would sign them in
    /// to it from then on.
    #[tokio::test]
    async fn a_first_call_that_gets_somebody_elses_account_is_refused_and_linked_to_nobody() {
        let harness = ProviderHarness::new();
        let ada = Account {
            id: harness.users.add("ada@example.com"),
            email: "ada@example.com".to_owned(),
            name: "Ada Lovelace".to_owned(),
        };
        let claims = provider_claims("mallory");
        let token = harness.tokens.issue(claims.clone());
        let lying = harness.on(Arc::new(AnswersWith(ada.clone())));

        let refused = lying.authenticate.execute(&token).await.unwrap_err();

        assert_eq!(refused.kind(), ErrorKind::Internal);
        let logged = format!("{refused:?}");
        for id in [ada.id, claims.identity.account_id()] {
            assert!(logged.contains(&id.to_string()), "{logged}");
        }
        let linked = harness.identities.find(&claims.identity).await.unwrap();
        assert_eq!(linked, None);
        // Once the accounts answer as they should, the caller gets their own.
        let actor = harness.authenticate(&token).await.unwrap();
        assert_eq!(actor.user_id(), Some(claims.identity.account_id()));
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

    /// Of a token that has no `tenant`, or has it with another value.
    fn unmet(missing: bool) -> Result<(), UnmetClaim> {
        let claim = "tenant".to_owned();
        Err(UnmetClaim { claim, missing })
    }

    #[tokio::test]
    async fn without_the_required_claim_nobody_comes_in_and_no_account_is_looked_for() {
        let harness = ProviderHarness::new();
        let nowhere = Arc::new(NeverAsked);
        let use_cases = IdentityUseCases::with_provider(
            &ProviderPorts {
                identities: nowhere.clone(),
                accounts: nowhere,
                ..harness.ports()
            },
            ProviderSettings::default(),
        );

        for missing in [true, false] {
            let mut claims = provider_claims("ada");
            claims.required_claim = unmet(missing);
            let token = harness.tokens.issue(claims);

            let err = use_cases.authenticate.execute(&token).await.unwrap_err();

            assert_eq!(err.code(), "identity.account_not_allowed");
            assert_eq!(err.kind(), ErrorKind::Forbidden);
            assert!(!err.message().contains("tenant"), "{}", err.message());
        }
    }

    #[tokio::test]
    async fn an_account_from_before_opens_nothing_without_the_required_claim() {
        let harness = ProviderHarness::new();
        let before = harness.tokens.issue(provider_claims("ada"));
        harness.authenticate(&before).await.unwrap();
        let mut claims = provider_claims("ada");
        claims.required_claim = unmet(false);

        let now = harness.tokens.issue(claims);
        let err = harness.authenticate(&now).await.unwrap_err();

        assert_eq!(err.code(), "identity.account_not_allowed");
        assert_eq!(harness.users.all().len(), 1, "her account stays");
    }

    /// An app answers a 401 with a new token, and a 403 with an explanation.
    #[tokio::test]
    async fn an_expired_token_without_the_required_claim_is_an_expired_token() {
        let harness = ProviderHarness::new();
        let mut claims = provider_claims("ada");
        claims.expires_at = harness.now;
        claims.required_claim = unmet(true);

        let err = harness
            .authenticate(&harness.tokens.issue(claims))
            .await
            .unwrap_err();

        assert_eq!(err.code(), "identity.invalid_token");
    }

    #[tokio::test]
    async fn refusals_for_want_of_the_claim_are_logged_once_in_a_while_for_each_reason() {
        let harness = ProviderHarness::new();
        let clock = Arc::new(MovingClock::at(harness.now));
        let use_cases = IdentityUseCases::with_provider(
            &ProviderPorts {
                clock: clock.clone(),
                ..harness.ports()
            },
            ProviderSettings::default(),
        );
        // As many clones as transports have one.
        let refuse = async |subject, missing| {
            let mut claims = provider_claims(subject);
            claims.required_claim = unmet(missing);
            let token = harness.tokens.issue(claims);
            let refused = use_cases.clone().authenticate.execute(&token).await;
            let err = refused.unwrap_err();
            assert_eq!(err.code(), "identity.account_not_allowed");
        };
        let logged = |reason: &str| Logged {
            level: tracing::Level::WARN,
            message: "refused a user of the identity provider, whose token does not have what \
                      AUTH_OIDC_REQUIRED_CLAIM asks for; refusals for this reason in the next 5s \
                      are not logged"
                .to_owned(),
            fields: [("claim", "tenant"), ("reason", reason)]
                .map(|(name, value)| (name.to_owned(), value.to_owned()))
                .into(),
        };
        let another = logged("the claim has another value");
        let missing = logged("the token has no such claim");
        let traced = TracedWarnings::start();

        for subject in ["ada", "bob", "ada"] {
            refuse(subject, false).await;
        }
        assert_eq!(traced.events(), std::slice::from_ref(&another));
        for subject in ["ada", "bob"] {
            refuse(subject, true).await;
        }
        assert_eq!(traced.events(), [another.clone(), missing.clone()]);
        clock.advance(LOG_EVERY);
        refuse("ada", false).await;
        assert_eq!(traced.events(), [another.clone(), missing, another]);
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
        silent.email_verified = None;

        for claims in [unconfirmed, silent] {
            let err = harness
                .authenticate(&harness.tokens.issue(claims))
                .await
                .unwrap_err();

            assert_eq!(err.code(), "identity.email_unverified");
            assert_eq!(err.kind(), ErrorKind::Forbidden);
        }
        assert!(
            harness.users.all().is_empty(),
            "a token that does not say is refused, as one that says no is"
        );
    }

    #[tokio::test]
    async fn a_provider_said_to_confirm_every_address_is_trusted_when_its_token_does_not_say() {
        let harness = ProviderHarness::with_settings(ProviderSettings {
            email_always_verified: true,
        });
        let mut silent = provider_claims("ada");
        silent.email_verified = None;
        let mut unconfirmed = provider_claims("bob");
        unconfirmed.email_verified = Some(false);

        let ada = harness.authenticate(&harness.tokens.issue(silent)).await;
        let err = harness
            .authenticate(&harness.tokens.issue(unconfirmed))
            .await
            .unwrap_err();

        assert!(ada.is_ok(), "{ada:?}");
        assert_eq!(
            err.code(),
            "identity.email_unverified",
            "a token that says no is still refused"
        );
        assert_eq!(harness.users.all().len(), 1);
        assert_eq!(harness.users.all()[0].email, "ada@example.com");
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
        let use_cases = &harness.use_cases;

        for refused in [
            use_cases.accounts().err(),
            use_cases.connected_apps().err(),
            use_cases.app_sign_in().err(),
        ] {
            let err = refused.expect("no account flows");
            assert_eq!(err.code(), "identity.provider_managed");
            assert_eq!(err.kind(), ErrorKind::NotFound);
        }
    }

    /// Its tokens are for the audience that the settings name, which is the
    /// whole of this API.
    #[tokio::test]
    async fn a_token_of_the_provider_opens_each_part_of_the_api() {
        let harness = ProviderHarness::new();
        let token = harness.tokens.issue(provider_claims("ada"));
        let user = harness.authenticate(&token).await.unwrap().user_id();

        let at_a_part = harness
            .use_cases
            .authenticate
            .for_resource(&token, "https://api.example.com/mcp")
            .await;

        assert_eq!(at_a_part.unwrap().user_id(), user);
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
