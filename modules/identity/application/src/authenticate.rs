use std::sync::Arc;

use identity_domain::{
    AccessTokens, IdentityError, RevokedTokens, SessionId, Subject, features::CONNECTED_APPS,
};
use kernel::{Actor, AppError, Clock, FeatureFlags};

use crate::{
    AppSettings, IdentityPorts, MAX_ACCESS_TOKEN_TTL, ProviderPorts, ProviderSettings,
    provider::ProviderSignIn,
};

/// Who sent a request, by the access token that it carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caller {
    /// What use cases check.
    pub actor: Actor,
    /// The user's session that the token belongs to, which only this module
    /// knows of (ADR 0131): [`ChangePassword`](crate::ChangePassword) needs
    /// one that goes on (ADR 0186). `None` for a service account, and for a
    /// user whose sessions are an identity provider's.
    pub session: Option<SessionId>,
}

/// Turns the access token a request carries into the [`Actor`] that use
/// cases check. Fails with `identity.invalid_token` (401) for a token that
/// was not signed for this server, has expired, claims to live longer than
/// [`MAX_ACCESS_TOKEN_TTL`], or was revoked: its session ended, its client
/// secret was revoked, its service account or its user was deleted, or it
/// was issued before the list of revoked tokens began.
///
/// A token this server signed costs one round trip: it checks the
/// signature and the expiry, then asks the list of revoked tokens, on the
/// module's cache server (ADR 0026), or in its database without one (ADR
/// 0231). When the list cannot answer, the request fails (500) rather than
/// let a revoked token in. An app's token alone
/// costs one more look: whether the feature is on for its user. An identity
/// provider's token costs a lookup of the account it is linked to instead,
/// and the first one of each of the provider's users makes that account (see
/// [`IdentityUseCases::with_provider`](crate::IdentityUseCases::with_provider)).
/// Revoking it is the provider's business.
///
/// The token names the user or the service account only: what it may do
/// is decided on each request by the `kernel::Authorizer`, from the current
/// policies of its roles, groups and its own.
///
/// A token may be for one part of the API alone, by its address: each that
/// an app got, to act for the user who let it in (ADR 0165), and those that
/// a service account asked for so. That part takes it, by
/// [`for_resource`](Self::for_resource), and no other token of this
/// server's; [`execute`](Self::execute), which REST and GraphQL ask, never
/// does.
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
        apps: AppSettings,
        features: Arc<dyn FeatureFlags>,
    },
    /// An identity provider: a token names one of the provider's users.
    Provider(ProviderSignIn),
}

impl Authenticate {
    pub fn new(ports: &IdentityPorts, apps: &AppSettings) -> Self {
        Self(Tokens::Own {
            access_tokens: ports.access_tokens.clone(),
            revoked: ports.revoked_tokens.clone(),
            clock: ports.clock.clone(),
            apps: apps.clone(),
            features: ports.features.clone(),
        })
    }

    pub fn with_provider(ports: &ProviderPorts, settings: ProviderSettings) -> Self {
        Self(Tokens::Provider(ProviderSignIn::new(ports, settings)))
    }

    /// The caller of REST and GraphQL, which take only a token for the
    /// whole API: one that is for a part of it alone is no token there.
    pub async fn execute(&self, access_token: &str) -> Result<Caller, AppError> {
        self.caller(access_token, None).await
    }

    /// The caller of the part of the API at `resource`, one of
    /// [`AppSettings::resources`], which takes only tokens for it: a user's
    /// own, and a service account's that asked for none, are refused there.
    /// An app's token gets the user who let the app in, and works only
    /// while the server still lets that app in, and the feature is on for
    /// that user.
    ///
    /// An identity provider's token is for the audience that the settings
    /// name (`AUTH_OIDC_AUDIENCE`), which is this whole API, so it opens
    /// this part of it too.
    pub async fn for_resource(
        &self,
        access_token: &str,
        resource: &str,
    ) -> Result<Actor, AppError> {
        let caller = self.caller(access_token, Some(resource)).await?;
        Ok(caller.actor)
    }

    async fn caller(&self, access_token: &str, resource: Option<&str>) -> Result<Caller, AppError> {
        match &self.0 {
            Tokens::Own {
                access_tokens,
                revoked,
                clock,
                apps,
                features,
            } => {
                let claims = access_tokens
                    .read(access_token)
                    .ok_or(IdentityError::InvalidToken)?;
                // An app never gets a token for the whole API. Should one
                // ever be signed, it opens nothing all the same.
                let app_is_out = claims
                    .app
                    .as_ref()
                    .is_some_and(|app| resource.is_none() || !apps.allow(app));
                // A longer life than any setting allows would outlast its
                // revocation, which is kept for that long and no longer.
                if claims.resource.as_deref() != resource
                    || app_is_out
                    || claims.expires_at <= clock.now()
                    || claims.expires_at - claims.issued_at > MAX_ACCESS_TOKEN_TTL
                    || revoked
                        .is_revoked(claims.subject.id(), claims.session, claims.issued_at)
                        .await?
                {
                    return Err(IdentityError::InvalidToken.into());
                }
                // A service account's token names its client secret there.
                let (actor, session) = match claims.subject {
                    Subject::User(id) => (Actor::user(id), claims.session),
                    Subject::ServiceAccount(id) => (Actor::service_account(id), None),
                };
                if claims.app.is_some() && !features.is_on(&actor, CONNECTED_APPS).await {
                    return Err(IdentityError::InvalidToken.into());
                }
                Ok(Caller { actor, session })
            }
            Tokens::Provider(provider) => Ok(Caller {
                actor: Actor::user(provider.user_id(access_token).await?),
                session: None,
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use async_trait::async_trait;
    use identity_domain::{AccessClaims, AllowedApps, AppAddress};
    use kernel::{ErrorKind, Feature, TimeDelta, testing::FakeFeatures};
    use uuid::Uuid;

    use super::*;
    use crate::{
        AppSignInSettings,
        testing::{APP, Harness, ISSUER, OTHER_RESOURCE, PASSWORD, RESOURCE, app_settings},
    };

    #[tokio::test]
    async fn the_caller_is_the_signed_in_user_in_the_session_of_the_token() {
        let harness = Harness::new();
        let here = harness.sign_up("ada@example.com").await;
        let there = harness.sign_in("ada@example.com", PASSWORD).await.unwrap();
        let authenticate = &harness.use_cases.authenticate;

        for session in [&here, &there] {
            let caller = authenticate.execute(&session.access_token).await;
            let Caller { actor, session: id } = caller.unwrap();

            assert_eq!(actor.user_id(), Some(here.user_id));
            assert_eq!(id, harness.in_session(session));
        }
        assert_ne!(harness.in_session(&here), harness.in_session(&there));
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
            resource: None,
            app: None,
            issued_at: harness.now(),
            expires_at: harness.now() + TimeDelta::minutes(15),
        });

        let caller = harness.use_cases.authenticate.execute(&token).await;

        let Caller { actor, session } = caller.unwrap();
        assert_eq!(actor.user_id(), Some(user));
        assert_eq!(session, None);
    }

    /// A token from a configuration that let tokens live longer: its
    /// revocation would be forgotten before it expires.
    #[tokio::test]
    async fn a_token_that_claims_a_longer_life_than_the_most_is_refused() {
        let harness = Harness::new();
        let claims = |lifetime| AccessClaims {
            subject: Subject::User(Uuid::now_v7()),
            session: None,
            resource: None,
            app: None,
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

    /// Each part of the API takes the tokens that are for it alone, so that
    /// none can be carried from one to another.
    #[tokio::test]
    async fn a_token_opens_what_it_is_for_and_nothing_else() {
        let harness = Harness::new();
        let user = Uuid::now_v7();
        let token_for = |resource: Option<&str>| {
            harness.sign(&AccessClaims {
                subject: Subject::User(user),
                session: None,
                resource: resource.map(str::to_owned),
                app: None,
                issued_at: harness.now(),
                expires_at: harness.now() + TimeDelta::minutes(15),
            })
        };
        let all = [None, Some(RESOURCE), Some(OTHER_RESOURCE)];

        for token_is_for in all {
            let token = token_for(token_is_for);
            for asked_at in all {
                let authenticate = &harness.use_cases.authenticate;
                let actor = match asked_at {
                    None => {
                        let caller = authenticate.execute(&token).await;
                        caller.map(|caller| caller.actor)
                    }
                    Some(resource) => authenticate.for_resource(&token, resource).await,
                };
                let opened = actor.map(|actor| actor.user_id());
                if token_is_for == asked_at {
                    assert_eq!(opened.unwrap(), Some(user));
                } else {
                    let refused = opened.expect_err("for something else");
                    assert_eq!(refused.code(), "identity.invalid_token");
                }
            }
        }
    }

    #[tokio::test]
    async fn an_apps_tokens_stop_as_soon_as_the_settings_name_it_no_more() {
        let harness = Harness::new();
        harness.sign_up("ada@example.com").await;
        let app = harness.connected("ada@example.com").await;
        let opens = async |apps: &AppSettings| {
            let authenticate = harness.letting_in(apps).authenticate;
            let actor = authenticate.for_resource(&app.access_token, RESOURCE).await;
            actor.is_ok()
        };

        assert!(opens(&app_settings()).await);
        let without_its_host = AppSettings {
            sign_in: Some(AppSignInSettings {
                issuer: ISSUER.to_owned(),
                allowed: AllowedApps::parse(&["chatgpt.com"]).unwrap(),
            }),
            ..app_settings()
        };
        assert!(!opens(&without_its_host).await);
        let off = AppSettings {
            sign_in: None,
            ..app_settings()
        };
        assert!(!opens(&off).await);
    }

    #[tokio::test]
    async fn an_apps_token_opens_nothing_while_the_feature_is_off_for_its_user() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await.user_id;
        let app = harness.connected("ada@example.com").await;

        for (features, opens) in [
            (FakeFeatures::on(&[CONNECTED_APPS]), true),
            (FakeFeatures::on_for(ada, &[CONNECTED_APPS]), true),
            (
                FakeFeatures::on_for(Uuid::now_v7(), &[CONNECTED_APPS]),
                false,
            ),
            (FakeFeatures::off(), false),
        ] {
            let authenticate = harness.with_features(features).authenticate;
            let actor = authenticate.for_resource(&app.access_token, RESOURCE).await;
            let actor = actor.map(|actor| actor.user_id());
            if opens {
                assert_eq!(actor.unwrap(), Some(ada));
            } else {
                assert_eq!(actor.unwrap_err().code(), "identity.invalid_token");
            }
        }
    }

    /// Feature flags that must not be asked: each look is a query.
    struct Unasked;

    #[async_trait]
    impl FeatureFlags for Unasked {
        async fn is_on(&self, _: &Actor, feature: Feature) -> bool {
            unreachable!("{feature} was asked for")
        }

        async fn is_on_for_anyone(&self, feature: Feature) -> bool {
            unreachable!("{feature} was asked for")
        }

        async fn check(&self, _: &Actor, feature: Feature) -> Result<bool, AppError> {
            unreachable!("{feature} was asked for")
        }
    }

    #[tokio::test]
    async fn only_an_apps_token_costs_a_look_at_the_feature() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await;
        let robot = Uuid::now_v7();
        let robots = harness.sign(&AccessClaims {
            subject: Subject::ServiceAccount(robot),
            session: None,
            resource: Some(RESOURCE.to_owned()),
            app: None,
            issued_at: harness.now(),
            expires_at: harness.now() + TimeDelta::minutes(15),
        });
        let ports = IdentityPorts {
            features: Arc::new(Unasked),
            ..harness.ports()
        };
        let authenticate = Authenticate::new(&ports, &app_settings());

        let person = authenticate.execute(&ada.access_token).await.unwrap().actor;
        let program = authenticate.for_resource(&robots, RESOURCE).await.unwrap();

        assert_eq!(person.user_id(), Some(ada.user_id));
        assert_eq!(program.service_account_id(), Some(robot));
    }

    /// Reads the same claims from whatever token it is given.
    struct Says(AccessClaims);

    impl AccessTokens for Says {
        fn sign(&self, _: &AccessClaims) -> Result<String, AppError> {
            unreachable!("nothing is signed")
        }

        fn read(&self, _: &str) -> Option<AccessClaims> {
            Some(self.0.clone())
        }
    }

    /// None is ever signed: an app that had one would have all of the API.
    #[tokio::test]
    async fn an_apps_token_that_names_no_part_of_the_api_opens_nothing() {
        let harness = Harness::new();
        let claims = |app| AccessClaims {
            subject: Subject::User(Uuid::now_v7()),
            session: None,
            resource: None,
            app,
            issued_at: harness.now(),
            expires_at: harness.now() + TimeDelta::minutes(15),
        };
        let opens = async |claims| {
            let ports = IdentityPorts {
                access_tokens: Arc::new(Says(claims)),
                ..harness.ports()
            };
            let authenticate = Authenticate::new(&ports, &app_settings());
            authenticate.execute("a token").await.is_ok()
        };

        assert!(opens(claims(None)).await);
        assert!(!opens(claims(Some(AppAddress::parse(APP).unwrap()))).await);
    }
}
