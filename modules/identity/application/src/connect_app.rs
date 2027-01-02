use std::{fmt, sync::Arc};

use identity_domain::{
    AttemptFlow, ConnectedApp, ConnectedAppRepository, RefreshTokenRepository,
    authorization::{CONNECT_APP, connected_app, on_apps_of},
    features::CONNECTED_APPS,
};
use kernel::{Actor, AppError, Authorizer, Change, Clock, FeatureFlags};

use crate::{
    AppRequest, AppSettings, AppSignInSettings, IdentityPorts, SignIn,
    app_request::AppRequests,
    attempts::{Attempts, Target},
    credentials::PasswordSignIn,
};

/// Input of [`ConnectApp`]: what the app asks with, and who says yes.
#[derive(Clone)]
pub struct ConnectAppInput {
    pub request: AppRequest,
    pub email: String,
    pub password: String,
}

/// Written by hand so that the password never reaches the logs.
impl fmt::Debug for ConnectAppInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConnectAppInput")
            .field("request", &self.request)
            .field("email", &self.email)
            .field("password", &"<redacted>")
            .finish()
    }
}

/// Where the browser of a person who let an app in goes back to: an address
/// of the app's, with its code.
#[derive(Clone, PartialEq, Eq)]
pub struct ReturnToApp {
    pub url: String,
}

/// Written by hand so that the code never reaches the logs.
impl fmt::Debug for ReturnToApp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReturnToApp")
            .field("url", &"<redacted>")
            .finish()
    }
}

/// Lets an app into the account of the person who says so, with their email
/// and password, and answers where their browser takes the app its code
/// (ADR 0165).
///
/// Each approval takes the password, even from someone who is signed in: an
/// access token that was stolen must not become an app's connection, which
/// lasts. So its attempts count with those of signing in, from the same
/// address and at the same email, before anything else is looked at, and a
/// refusal is the same `identity.invalid_credentials` whatever is wrong with
/// them.
///
/// What the app asks with is checked again, as the page's first call did
/// ([`DescribeAppRequest`](crate::DescribeAppRequest)): that call may be
/// long ago, or never have been. Then policies decide whether the person may
/// connect apps, `identity:ConnectApp` on
/// `urn:bento::identity:connected-app/*`, which `IdentityConnectedApps` lets
/// everyone do for their own account. The connection is recorded with it
/// (ADR 0041).
///
/// While the feature is on for nobody, no password is even checked. While it
/// is on for some, the password says whether the person is one of them.
#[derive(Clone)]
pub struct ConnectApp {
    features: Arc<dyn FeatureFlags>,
    attempts: Attempts,
    requests: AppRequests,
    passwords: PasswordSignIn,
    authorizer: Arc<dyn Authorizer>,
    apps: Arc<dyn ConnectedAppRepository>,
    refresh_tokens: Arc<dyn RefreshTokenRepository>,
    clock: Arc<dyn Clock>,
}

impl ConnectApp {
    /// `sign_in` is the use case whose attempts these count with. They share
    /// its counter, not only its limits, so that the refusals of both are
    /// logged as one flow's (ADR 0137).
    pub fn new(
        ports: &IdentityPorts,
        sign_in: &SignIn,
        apps: &AppSettings,
        settings: &AppSignInSettings,
    ) -> Self {
        Self {
            features: ports.features.clone(),
            attempts: sign_in.attempts(),
            requests: AppRequests::new(ports, apps, settings),
            passwords: PasswordSignIn::new(ports, AttemptFlow::ConnectApp),
            authorizer: ports.authorizer.clone(),
            apps: ports.connected_apps.clone(),
            refresh_tokens: ports.refresh_tokens.clone(),
            clock: ports.clock.clone(),
        }
    }

    /// `actor` is whoever is calling, signed in or not: only its address
    /// counts. Whose account it is, the password says.
    pub async fn execute(
        &self,
        actor: &Actor,
        input: &ConnectAppInput,
    ) -> Result<ReturnToApp, AppError> {
        self.features.require_for_anyone(CONNECTED_APPS).await?;
        self.attempts
            .count(AttemptFlow::SignIn, actor, Target::Email(&input.email))
            .await?;
        let checked = self.requests.check(&input.request).await?;
        let (account, credential) = self.passwords.check(&input.email, &input.password).await?;
        let user_id = credential.user_id();
        // Of the person whom the password shows, whoever is calling.
        let person = Actor::user(user_id);
        self.features.require(&person, CONNECTED_APPS).await?;
        self.authorizer
            .authorize(&person, &on_apps_of(user_id, CONNECT_APP))
            .await?;

        // Only now, so that the app has the whole minute that its code
        // works, however long the password took to check.
        let now = self.clock.now();
        let (app, code, stored) = ConnectedApp::connect(user_id, checked.connection.clone(), now);
        let change =
            Change::new(&person, CONNECT_APP, connected_app(app.id()), now).principal(user_id);
        self.apps.insert(&app, &stored, &change).await?;
        change.trace();
        // A reset or a change of the password that commits while the one
        // above is being checked ends the sessions that it finds, which may
        // not include this one: it was bought with the password that went. So
        // does an operator's correction of the address.
        let still = self
            .passwords
            .if_still_opens(&input.password, &account, &credential)
            .await?;
        let Some(credential) = still else {
            self.refresh_tokens.revoke_session(app.id(), now).await?;
            return Err(self.passwords.replaced());
        };
        self.passwords
            .rehash_if_needed(&input.password, &credential)
            .await;
        Ok(ReturnToApp {
            url: checked.answered("code", code.expose()),
        })
    }
}

#[cfg(test)]
mod tests {
    use kernel::{
        Author, ErrorKind,
        testing::{FakeAuthorizer, FakeFeatures, TracedChanges},
    };
    use uuid::Uuid;

    use super::*;
    use crate::{
        AttemptLimits, ConnectedAppView, FlowLimits, ResetPasswordInput, SessionSettings,
        SignInInput,
        quiet::LOG_EVERY,
        testing::{
            ADDRESS, APP, APP_RETURN, HASH_WITH_OTHER_SETTINGS, Harness, InterruptedPasswords,
            MovingClock, OTHER_ADDRESS, PASSWORD, REQUEST_TIMEOUT, RESOURCE, TracedWarnings,
            app_request, app_settings, code_input, document_of, limit, parameter,
        },
    };

    fn input(email: &str, typed: &str) -> ConnectAppInput {
        ConnectAppInput {
            request: app_request(),
            email: email.to_owned(),
            password: typed.to_owned(),
        }
    }

    /// The approval on `ports`, with the harness's limits and settings.
    fn connect_on(harness: &Harness, ports: &IdentityPorts) -> ConnectApp {
        connect_within(&harness.limits(), ports)
    }

    /// The approval on `ports`, with `limits` and the harness's settings.
    fn connect_within(limits: &AttemptLimits, ports: &IdentityPorts) -> ConnectApp {
        let apps = app_settings();
        let sign_in = SignIn::new(ports, SessionSettings::default(), limits);
        ConnectApp::new(ports, &sign_in, &apps, apps.sign_in.as_ref().unwrap())
    }

    #[tokio::test]
    async fn the_right_password_connects_the_app_and_sends_the_person_back_with_a_code() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await.user_id;
        let connect = &harness.app_sign_in().connect_app;
        let traced = TracedChanges::start();

        // Email addresses are the same in any case, as at signing in.
        let back = connect
            .execute(&Actor::anonymous(), &input("Ada@example.com", PASSWORD))
            .await
            .unwrap();

        let code = parameter(&back.url, "code").expect("a code");
        assert_eq!(
            back.url,
            format!("{APP_RETURN}?code={code}&state=a%20state&iss=https%3A%2F%2Fapi.example.com")
        );
        let apps = harness.apps_of(ada).await;
        let [app] = &apps[..] else {
            panic!("one app: {apps:?}");
        };
        assert_eq!(
            app,
            &ConnectedAppView {
                id: app.id,
                user_id: ada,
                host: "claude.ai".to_owned(),
                name: Some("Claude".to_owned()),
                resource: RESOURCE.to_owned(),
                returns_to: "claude.ai".to_owned(),
                connected_at: harness.now(),
                last_used_at: None,
                expires_at: harness.now() + ConnectedApp::CODE_LIFETIME,
            }
        );
        let changes = harness.changes().await;
        let [change] = &changes[..] else {
            panic!("one record: {changes:?}");
        };
        assert_eq!(change.by, Author::User(ada));
        assert_eq!(change.principal, Some(ada));
        assert_eq!(change.action, "identity:ConnectApp");
        assert_eq!(
            change.resource,
            format!("urn:bento::identity:connected-app/{}", app.id)
        );
        let kept = format!("{change:?}");
        for left_out in ["claude", "example.com", code] {
            assert!(!kept.contains(left_out), "{left_out}: {kept}");
        }
        assert_eq!(traced.actions(), ["identity:ConnectApp"], "logged too");
    }

    #[tokio::test]
    async fn a_wrong_password_and_an_unknown_email_connect_nothing_and_look_the_same() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await.user_id;
        let connect = &harness.app_sign_in().connect_app;
        let guess = Uuid::now_v7().to_string();
        let traced = TracedWarnings::start();

        for email in ["ada@example.com", "nobody@example.com"] {
            let work = harness.password_work();
            let refused = connect
                .execute(&Actor::anonymous(), &input(email, &guess))
                .await
                .unwrap_err();
            assert_eq!(refused.code(), "identity.invalid_credentials");
            assert_eq!(harness.password_work() - work, 1, "as long for each");
        }

        assert_eq!(harness.apps_of(ada).await, []);
        assert_eq!(harness.changes().await, []);
        let events = traced.events();
        let reasons: Vec<_> = events
            .iter()
            .map(|event| (&*event.fields["flow"], &*event.fields["reason"]))
            .collect();
        assert_eq!(
            reasons,
            [
                ("connect_app", "wrong password"),
                ("connect_app", "no account signs in with this email")
            ]
        );
        assert!(events.iter().all(|event| !event.text().contains("example")));
    }

    /// A guess here is worth as much as one at signing in, so both spend
    /// the same allowance.
    #[tokio::test]
    async fn its_attempts_count_with_those_of_signing_in() {
        let harness = Harness::new();
        for email in ["ada@example.com", "bob@example.com"] {
            harness.sign_up(email).await;
        }
        let of_the_account = FlowLimits {
            per_account: limit(2),
            per_address: None,
        };
        let of_the_address = FlowLimits {
            per_address: limit(2),
            per_account: None,
        };
        let guess = Uuid::now_v7().to_string();
        for (sign_in, second) in [
            (of_the_account, "ada@example.com"),
            (of_the_address, "bob@example.com"),
        ] {
            let limits = AttemptLimits {
                sign_in,
                ..harness.limits()
            };
            // Each with counts of its own.
            let ports = IdentityPorts {
                attempts: Arc::new(identity_infrastructure::InMemoryAttemptLimiter::default()),
                ..harness.ports()
            };
            let use_cases = crate::IdentityUseCases::new(
                &ports,
                crate::SessionSettings::default(),
                &limits,
                &app_settings(),
                REQUEST_TIMEOUT,
            );
            let connect = &use_cases.app_sign_in().unwrap().connect_app;
            let from = |ip| Actor::anonymous().with_source_ip(ip);

            let first = SignInInput {
                email: "ada@example.com".to_owned(),
                password: guess.clone(),
            };
            let accounts = use_cases.accounts().unwrap();
            let signing_in = accounts.sign_in.execute(&from(ADDRESS), first).await;
            assert_eq!(
                signing_in.unwrap_err().code(),
                "identity.invalid_credentials"
            );
            let connecting = connect
                .execute(&from(ADDRESS), &input(second, &guess))
                .await;
            assert_eq!(
                connecting.unwrap_err().code(),
                "identity.invalid_credentials"
            );

            let work = harness.password_work();
            let third = connect
                .execute(&from(ADDRESS), &input("ada@example.com", PASSWORD))
                .await;
            assert_eq!(third.unwrap_err().code(), "identity.too_many_attempts");
            assert_eq!(harness.password_work(), work, "no password checked");
            let elsewhere = connect
                .execute(&from(OTHER_ADDRESS), &input(second, PASSWORD))
                .await;
            assert_eq!(
                elsewhere.map_err(|err| err.code().to_owned()).err(),
                (sign_in == of_the_account).then(|| "identity.too_many_attempts".to_owned())
            );
        }
    }

    /// The two count one flow, and its refusals are logged once in a while,
    /// not once for each of the two (#557).
    #[tokio::test]
    async fn its_refusals_are_logged_as_one_flow_with_those_of_signing_in() {
        let harness = Harness::new();
        let clock = Arc::new(MovingClock::at(harness.now()));
        let ports = IdentityPorts {
            clock: clock.clone(),
            ..harness.ports()
        };
        let limits = AttemptLimits {
            sign_in: FlowLimits {
                per_address: limit(1),
                per_account: None,
            },
            ..harness.limits()
        };
        // Put together as `framework` does it.
        let use_cases = crate::IdentityUseCases::new(
            &ports,
            SessionSettings::default(),
            &limits,
            &app_settings(),
            REQUEST_TIMEOUT,
        );
        let from = Actor::anonymous().with_source_ip(ADDRESS);
        let sign_in = async || {
            let input = SignInInput {
                email: "ada@example.com".to_owned(),
                password: PASSWORD.to_owned(),
            };
            let sign_in = &use_cases.accounts().unwrap().sign_in;
            let refused = sign_in.execute(&from, input).await.unwrap_err();
            refused.code().to_owned()
        };
        let connect = async || {
            let connect = &use_cases.app_sign_in().unwrap().connect_app;
            let input = input("ada@example.com", PASSWORD);
            let refused = connect.execute(&from, &input).await.unwrap_err();
            refused.code().to_owned()
        };
        assert_eq!(
            sign_in().await,
            "identity.invalid_credentials",
            "the address's one attempt, at an account that is not there"
        );
        let traced = TracedWarnings::down_to(tracing::Level::INFO);
        let logged = || {
            let events = traced.events();
            assert!(
                events
                    .iter()
                    .all(|event| event.message.starts_with("too many attempts")
                        && event.fields["flow"] == "sign_in"),
                "{events:#?}"
            );
            events.len()
        };

        assert_eq!(sign_in().await, "identity.too_many_attempts");
        assert_eq!(connect().await, "identity.too_many_attempts");
        assert_eq!(logged(), 1, "the second is as quiet as another sign-in");
        clock.advance(LOG_EVERY);
        assert_eq!(connect().await, "identity.too_many_attempts");
        assert_eq!(sign_in().await, "identity.too_many_attempts");
        assert_eq!(logged(), 2, "and the other way round");
    }

    #[tokio::test]
    async fn checks_no_password_while_attempts_cannot_be_counted() {
        let harness = Harness::new();
        harness.sign_up("ada@example.com").await;
        let work = harness.password_work();

        let err = harness
            .with_attempts_unreachable()
            .app_sign_in()
            .unwrap()
            .connect_app
            .execute(&Actor::anonymous(), &input("ada@example.com", PASSWORD))
            .await
            .unwrap_err();

        assert_eq!(err.kind(), ErrorKind::Internal);
        assert_eq!(harness.password_work(), work);
    }

    #[tokio::test]
    async fn while_the_feature_is_on_for_nobody_no_password_is_checked_or_counted() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await.user_id;
        // With `features`, and one attempt at each account.
        let connect = async |features| {
            let ports = IdentityPorts {
                features: Arc::new(features),
                ..harness.ports()
            };
            let limits = AttemptLimits {
                sign_in: FlowLimits {
                    per_account: limit(1),
                    per_address: None,
                },
                ..harness.limits()
            };
            let input = input("ada@example.com", PASSWORD);
            connect_within(&limits, &ports)
                .execute(&Actor::anonymous(), &input)
                .await
        };
        let work = harness.password_work();

        for _ in 0..2 {
            let refused = connect(FakeFeatures::off()).await.unwrap_err();
            assert_eq!(refused.kind(), ErrorKind::NotFound);
            assert_eq!(refused.code(), "feature.unavailable");
        }

        assert_eq!(harness.password_work(), work);
        assert_eq!(harness.apps_of(ada).await, []);
        // The one attempt is still hers.
        let for_her = || FakeFeatures::on_for(ada, &[CONNECTED_APPS]);
        assert!(connect(for_her()).await.is_ok());
        let refused = connect(for_her()).await.unwrap_err();
        assert_eq!(refused.code(), "identity.too_many_attempts");
    }

    #[tokio::test]
    async fn the_feature_must_be_on_for_the_person_whoever_calls() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await.user_id;
        let bob = harness.sign_up("bob@example.com").await.user_id;
        let for_bob = harness.with_features(FakeFeatures::on_for(bob, &[CONNECTED_APPS]));
        let connect = &for_bob.app_sign_in().unwrap().connect_app;

        let refused = connect
            .execute(&Actor::user(bob), &input("ada@example.com", PASSWORD))
            .await;

        assert_eq!(refused.unwrap_err().code(), "feature.unavailable");
        assert_eq!(harness.authorizer.asked(), [], "nor are policies asked");
        assert_eq!(harness.apps_of(ada).await, []);
        assert_eq!(harness.changes().await, []);
        // Only the right password says that.
        let guess = Uuid::now_v7().to_string();
        let wrong = connect
            .execute(&Actor::anonymous(), &input("ada@example.com", &guess))
            .await;
        assert_eq!(wrong.unwrap_err().code(), "identity.invalid_credentials");

        connect
            .execute(&Actor::anonymous(), &input("bob@example.com", PASSWORD))
            .await
            .unwrap();
        assert_eq!(harness.apps_of(bob).await.len(), 1);
    }

    #[tokio::test]
    async fn what_the_app_asks_with_is_checked_again_as_the_person_says_yes() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await.user_id;
        let apps = harness.app_sign_in();
        let described = apps
            .describe_app_request
            .execute(&Actor::anonymous(), &app_request())
            .await;
        assert!(described.is_ok());
        // The app has moved its page since.
        let moved = document_of(APP, &["https://claude.ai/callback/v2"]);
        harness.documents.publish(APP, moved);
        let work = harness.password_work();

        let refused = apps
            .connect_app
            .execute(&Actor::anonymous(), &input("ada@example.com", PASSWORD))
            .await;

        assert_eq!(refused.unwrap_err().code(), "identity.invalid_app_request");
        assert_eq!(harness.password_work(), work, "no password checked");
        assert_eq!(harness.apps_of(ada).await, []);
    }

    #[tokio::test]
    async fn policies_decide_whether_the_person_may_connect_apps_whoever_calls() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await.user_id;
        let admin = harness.admin();
        // Everyone but Ada may do anything.
        let authorizer = Arc::new(FakeAuthorizer::allowing(move |actor, _| {
            actor.user_id() != Some(ada)
        }));

        let refused = harness
            .asking(authorizer.clone())
            .app_sign_in()
            .unwrap()
            .connect_app
            .execute(&admin, &input("ada@example.com", PASSWORD))
            .await;

        assert_eq!(refused.unwrap_err().code(), "authorization.denied");
        assert_eq!(authorizer.asked(), [on_apps_of(ada, CONNECT_APP)]);
        assert_eq!(harness.apps_of(ada).await, []);

        // Where she may, it is hers, and it is she who connected it.
        let connect = &harness.app_sign_in().connect_app;
        connect
            .execute(&admin, &input("ada@example.com", PASSWORD))
            .await
            .unwrap();
        assert_eq!(harness.apps_of(ada).await.len(), 1);
        assert_eq!(harness.changes().await[0].by, Author::User(ada));
    }

    /// A password reset that commits while the old password is checked: the
    /// second read finds the new one.
    #[tokio::test]
    async fn a_password_reset_meanwhile_ends_the_connection_it_did_not_find() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await.user_id;
        let (anyone, email) = (Actor::anonymous(), "ada@example.com");
        harness.ask_for_a_reset(email).await;
        let reset = harness.accounts.reset_password.clone();
        let by_the_link = ResetPasswordInput {
            token: harness.mailer.last_link("reset-password", email).unwrap(),
            password: "a brand new passphrase".to_owned(),
        };
        let ports = harness.ports();
        let ports = IdentityPorts {
            passwords: InterruptedPasswords::at(1, ports.passwords.clone(), async move {
                reset.execute(by_the_link).await.unwrap();
            }),
            ..ports
        };
        let traced = TracedWarnings::start();

        let refused = connect_on(&harness, &ports)
            .execute(&anyone, &input(email, PASSWORD))
            .await;

        assert_eq!(refused.unwrap_err().code(), "identity.invalid_credentials");
        assert_eq!(harness.apps_of(ada).await, []);
        let events = traced.events();
        let [event] = &events[..] else {
            panic!("one event: {events:?}");
        };
        assert_eq!(event.fields["flow"], "connect_app");
        assert_eq!(
            event.fields["reason"],
            "the address or the password was replaced, or the account deleted, meanwhile"
        );
    }

    /// An operator corrects the address while somebody lets an app in at the
    /// old one: the correction ends the sessions that are there by then, and
    /// the app's is not.
    #[tokio::test]
    async fn a_corrected_address_meanwhile_ends_the_connection_it_did_not_find() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@exmaple.com").await.user_id;
        let correction = harness.correction_of(ada, "ada@example.com");
        let ports = harness.ports();
        let ports = IdentityPorts {
            passwords: InterruptedPasswords::at(1, ports.passwords.clone(), correction),
            ..ports
        };

        let refused = connect_on(&harness, &ports)
            .execute(&Actor::anonymous(), &input("ada@exmaple.com", PASSWORD))
            .await;

        assert_eq!(refused.unwrap_err().code(), "identity.invalid_credentials");
        assert_eq!(harness.apps_of(ada).await, []);
        harness.connect("ada@example.com").await;
        assert_eq!(harness.apps_of(ada).await.len(), 1);
    }

    #[tokio::test]
    async fn a_hash_made_with_other_settings_is_replaced_and_the_connection_stays() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await.user_id;
        harness
            .put_password_hash(ada, HASH_WITH_OTHER_SETTINGS)
            .await;

        let code = harness.connect("ada@example.com").await;

        let replaced = harness.password_hash(ada).await.unwrap();
        assert!(!harness.ports().passwords.needs_rehash(&replaced));
        let exchange = &harness.app_sign_in().exchange_app_code;
        assert!(exchange.execute(&code_input(&code)).await.is_ok());
    }

    #[tokio::test]
    async fn neither_the_password_nor_the_code_is_ever_shown() {
        let harness = Harness::new();
        harness.sign_up("ada@example.com").await;
        let input = input("ada@example.com", PASSWORD);

        let back = harness
            .app_sign_in()
            .connect_app
            .execute(&Actor::anonymous(), &input)
            .await
            .unwrap();

        assert!(!format!("{input:?}").contains(PASSWORD));
        let code = parameter(&back.url, "code").unwrap();
        assert!(!format!("{back:?}").contains(code));
    }
}
