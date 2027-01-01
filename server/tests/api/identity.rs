//! Signing up, signing in, sessions, email links and access tokens.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use async_trait::async_trait;
use axum::http::{Method, StatusCode, header};
use framework::InMemory;
use identity_domain::{RevokedTokens, SessionId};
use identity_infrastructure::InMemoryRevokedTokens;
use kernel::{AppError, TimeDelta, Timestamp};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::support::{PASSWORD, TestApp, TestUser, jwt_settings};

#[tokio::test]
async fn signing_up_returns_a_session_that_is_never_cached() {
    let app = TestApp::in_memory().await;

    let response = app
        .post(
            "/api/v1/auth/sign-up",
            json!({ "email": "ada@example.com", "name": "Ada Lovelace", "password": PASSWORD }),
        )
        .await;

    assert_eq!(response.status, StatusCode::CREATED, "{response:?}");
    assert_eq!(response.headers["cache-control"], "no-store");
    assert_eq!(response.body["tokenType"], "Bearer");
    assert_eq!(response.body["expiresIn"], 900);
    assert_eq!(response.body["emailVerified"], false);
    let access_token = response.body["accessToken"].as_str().expect("a token");
    assert_eq!(access_token.split('.').count(), 3, "a JWT");
    assert!(response.body["refreshToken"].is_string());
}

const SIGN_UP: &str = "mutation($input: SignUpInput!) { signUp(input: $input) { accessToken } }";
const RESET_PASSWORD: &str =
    "mutation($input: ResetPasswordInput!) { resetPassword(input: $input) }";

#[tokio::test]
async fn weak_passwords_are_refused() {
    let app = TestApp::in_memory().await;
    let email = "ada.lovelace@example.com";
    let ada = app.sign_up(email).await;
    let asked = json!({ "email": email });
    app.post("/api/v1/auth/request-password-reset", asked).await;
    let link = app.emailed_token(email, "reset-password").await;
    let length = "passwords must be 15 to 128 characters long";
    let known = "your email address, your name or the name of this service";
    let common = "a password, a word or a name that many people use";
    let pattern = "it repeats itself or follows a pattern";

    for (weak, why) in [
        ("password1234", length),
        ("123456789123", length),
        ("qwerty123456", length),
        ("aaaaaaaaaaaa", length),
        ("short", length),
        (email, known),
        ("bento-bento-bento-bento", known),
        ("password12345678", common),
        ("zq3zq3zq3zq3zq3zq3", pattern),
    ] {
        let sign_up = json!({ "email": email, "name": "Ada Lovelace", "password": weak });
        let reset = json!({ "token": link, "password": weak });
        let change = json!({ "currentPassword": PASSWORD, "newPassword": weak });
        let input = |input: &Value| json!({ "input": input });
        let over_graphql = [
            app.graphql(SIGN_UP, input(&sign_up)).await,
            app.graphql(RESET_PASSWORD, input(&reset)).await,
            app.graphql_as(&ada, CHANGE_PASSWORD, input(&change)).await,
        ];
        let over_rest = [
            app.post("/api/v1/auth/sign-up", sign_up).await,
            app.post("/api/v1/auth/reset-password", reset).await,
            app.post_as(&ada, "/api/v1/auth/change-password", change)
                .await,
        ];

        for answer in over_rest {
            assert_eq!(answer.status, StatusCode::UNPROCESSABLE_ENTITY);
            assert_eq!(answer.body["code"], "identity.weak_password");
            let detail = answer.body["detail"].as_str().unwrap();
            assert!(detail.contains(why), "{detail}");
            assert!(!answer.body.to_string().contains(weak), "it is repeated");
        }
        for answer in over_graphql {
            let error = &answer["errors"][0];
            assert_eq!(error["extensions"]["code"], "BAD_USER_INPUT");
            assert_eq!(error["extensions"]["reason"], "identity.weak_password");
            let message = error["message"].as_str().unwrap();
            assert!(message.contains(why), "{message}");
            assert!(!answer.to_string().contains(weak), "it is repeated");
        }
    }

    // Nothing changed, and the link that was refused each time still works.
    let before = app.sign_in(email, PASSWORD).await;
    assert_eq!(before.status, StatusCode::OK, "{before:?}");
    let reset = json!({ "token": link, "password": Uuid::now_v7().to_string() });
    let reset = app.post("/api/v1/auth/reset-password", reset).await;
    assert_eq!(reset.status, StatusCode::NO_CONTENT, "{reset:?}");
}

#[tokio::test]
async fn a_few_words_make_a_strong_password() {
    let app = TestApp::in_memory().await;

    for (name, phrase) in [
        ("ada", "correct horse battery staple"),
        ("bob", "purple monkey dishwasher"),
        ("cy", "summer holiday 2026"),
    ] {
        let email = format!("{name}@example.com");
        let sign_up = json!({ "email": email, "name": name, "password": phrase });
        let signed_up = app.post("/api/v1/auth/sign-up", sign_up).await;
        assert_eq!(signed_up.status, StatusCode::CREATED, "{signed_up:?}");
    }
}

#[tokio::test]
async fn nobody_signs_up_with_an_address_that_only_looks_like_someones() {
    let app = TestApp::in_memory().await;
    app.sign_up("ada@example.com").await;
    // Shown the same as Ada's: it holds a zero-width space.
    let look_alike =
        json!({ "email": "ada\u{200b}@example.com", "name": "Ada", "password": PASSWORD });

    let rest = app.post("/api/v1/auth/sign-up", look_alike.clone()).await;
    let graphql = app
        .graphql(
            "mutation($input: SignUpInput!) { signUp(input: $input) { userId } }",
            json!({ "input": look_alike }),
        )
        .await;

    assert_eq!(rest.status, StatusCode::UNPROCESSABLE_ENTITY, "{rest:?}");
    assert_eq!(rest.body["code"], "users.invalid_email");
    let error = &graphql["errors"][0]["extensions"];
    assert_eq!(error["code"], "BAD_USER_INPUT", "{graphql}");
    assert_eq!(error["reason"], "users.invalid_email");
}

#[tokio::test]
async fn a_name_loses_what_would_turn_the_address_after_it_around() {
    let app = TestApp::in_memory().await;
    // From U+202E on, a line reads from right to left: after this name, the
    // address reads as `ada.lovelace@example.com`.
    let disguised = json!({
        "email": "moc.elpmaxe@ecalevol.ada",
        "name": "Ada\u{202e}",
        "password": PASSWORD,
    });

    let signed_up = app.post("/api/v1/auth/sign-up", disguised).await;
    assert_eq!(signed_up.status, StatusCode::CREATED, "{signed_up:?}");
    let token = signed_up.body["accessToken"].as_str().expect("a token");
    let user = TestUser::with_token("moc.elpmaxe@ecalevol.ada", token.to_owned());
    let me = app.get_as(&user, "/api/v1/users/me").await;

    assert_eq!(me.body["name"], "Ada", "{me:?}");
}

#[tokio::test]
async fn signing_in_needs_the_right_password() {
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;

    let signed_in = app.sign_in("ADA@example.com", PASSWORD).await;
    assert_eq!(signed_in.status, StatusCode::OK, "{signed_in:?}");
    assert_eq!(signed_in.body["userId"], ada.id.as_str());

    let wrong = app
        .sign_in("ada@example.com", "not the password at all")
        .await;
    assert_eq!(wrong.status, StatusCode::UNAUTHORIZED);
    assert_eq!(wrong.body["code"], "identity.invalid_credentials");

    let unknown = app.sign_in("bob@example.com", PASSWORD).await;
    assert_eq!(
        unknown.body, wrong.body,
        "unknown emails look like wrong passwords"
    );
}

#[tokio::test]
async fn refresh_tokens_rotate_and_a_reused_one_ends_the_session() {
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;

    let refreshed = app.refresh(&ada).await;
    assert_ne!(refreshed.refresh_token, ada.refresh_token);
    let me = app.get_as(&refreshed, "/api/v1/users/me").await;
    assert_eq!(me.status, StatusCode::OK);

    let reused = app
        .post(
            "/api/v1/auth/refresh",
            json!({ "refreshToken": ada.refresh_token }),
        )
        .await;
    assert_eq!(reused.status, StatusCode::UNAUTHORIZED);
    assert_eq!(reused.body["code"], "identity.invalid_refresh_token");

    let after = app
        .post(
            "/api/v1/auth/refresh",
            json!({ "refreshToken": refreshed.refresh_token }),
        )
        .await;
    assert_eq!(
        after.status,
        StatusCode::UNAUTHORIZED,
        "the session was revoked"
    );
    let me = app.get_as(&refreshed, "/api/v1/users/me").await;
    assert_eq!(me.status, StatusCode::UNAUTHORIZED, "its access tokens too");
}

#[tokio::test]
async fn signing_out_ends_the_session_and_its_access_tokens_at_once() {
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;
    let elsewhere = app.sign_in("ada@example.com", PASSWORD).await;
    assert_eq!(elsewhere.status, StatusCode::OK);
    let elsewhere = elsewhere.body["accessToken"].as_str().expect("a token");
    let body = json!({ "refreshToken": ada.refresh_token });
    assert_eq!(
        app.get_as(&ada, "/api/v1/users/me").await.status,
        StatusCode::OK
    );

    let signed_out = app.post("/api/v1/auth/sign-out", body.clone()).await;
    assert_eq!(signed_out.status, StatusCode::NO_CONTENT);
    let again = app.post("/api/v1/auth/sign-out", body.clone()).await;
    assert_eq!(again.status, StatusCode::NO_CONTENT);

    let refreshed = app.post("/api/v1/auth/refresh", body).await;
    assert_eq!(refreshed.status, StatusCode::UNAUTHORIZED);
    let me = app.get_as(&ada, "/api/v1/users/me").await;
    assert_eq!(me.status, StatusCode::UNAUTHORIZED, "{me:?}");
    assert_eq!(
        me.headers[header::WWW_AUTHENTICATE],
        r#"Bearer error="invalid_token""#
    );
    let other_session = TestUser::with_token("ada@example.com", elsewhere.to_owned());
    assert_eq!(
        app.get_as(&other_session, "/api/v1/users/me").await.status,
        StatusCode::OK,
        "another session goes on"
    );
}

#[tokio::test]
async fn signing_out_elsewhere_ends_every_other_session_and_its_access_tokens_at_once() {
    const MUTATION: &str =
        "mutation($token: String!) { signOutOtherSessions(refreshToken: $token) }";
    let app = TestApp::in_memory().await;
    let here = app.sign_up("ada@example.com").await;
    let grace = app.sign_up("grace@example.com").await;
    let rest = json!({ "refreshToken": here.refresh_token });
    let graphql = json!({ "token": here.refresh_token });

    for over_graphql in [false, true] {
        let session = app.sign_in("ada@example.com", PASSWORD).await.body;
        let access_token = session["accessToken"].as_str().expect("a token");
        let there = TestUser::with_token("ada@example.com", access_token.to_owned());
        let me = app.get_as(&there, "/api/v1/users/me").await;
        assert_eq!(me.status, StatusCode::OK, "{me:?}");

        if over_graphql {
            let answer = app.graphql(MUTATION, graphql.clone()).await;
            assert_eq!(answer["data"]["signOutOtherSessions"], true, "{answer}");
        } else {
            let uri = "/api/v1/auth/sign-out-others";
            let answer = app.post(uri, rest.clone()).await;
            assert_eq!(answer.status, StatusCode::NO_CONTENT, "{answer:?}");
        }

        let me = app.get_as(&there, "/api/v1/users/me").await;
        assert_eq!(me.status, StatusCode::UNAUTHORIZED, "{me:?}");
        let ended = json!({ "refreshToken": session["refreshToken"] });
        let refreshed = app.post("/api/v1/auth/refresh", ended).await;
        assert_eq!(refreshed.status, StatusCode::UNAUTHORIZED, "{refreshed:?}");
        for user in [&here, &grace] {
            let me = app.get_as(user, "/api/v1/users/me").await;
            assert_eq!(me.status, StatusCode::OK, "{me:?}");
        }
    }

    // It spent no token, so this one still refreshes its session. Then it
    // is a used one, which is refused as one that came back.
    app.refresh(&here).await;
    let used = app.post("/api/v1/auth/sign-out-others", rest).await;
    assert_eq!(used.status, StatusCode::UNAUTHORIZED, "{used:?}");
    assert_eq!(used.body["code"], "identity.invalid_refresh_token");
    let used = app.graphql(MUTATION, graphql).await;
    let error = &used["errors"][0]["extensions"];
    assert_eq!(error["reason"], "identity.invalid_refresh_token", "{used}");
}

/// A list of revoked tokens that refuses to write while it is told to, as
/// a Redis server whose ACL stopped allowing the list's script under
/// running instances, and reads all along.
#[derive(Default)]
struct RefusedWhileTold {
    list: InMemoryRevokedTokens,
    refusing: AtomicBool,
}

impl RefusedWhileTold {
    fn refuse(&self, refusing: bool) {
        self.refusing.store(refusing, Ordering::SeqCst);
    }

    fn written(&self) -> Result<(), AppError> {
        if self.refusing.load(Ordering::SeqCst) {
            Err(AppError::internal(
                "NOPERM this user has no permissions to run the 'eval' command",
            ))
        } else {
            Ok(())
        }
    }
}

#[async_trait]
impl RevokedTokens for RefusedWhileTold {
    async fn begin(&self) -> Result<(), AppError> {
        self.list.begin().await
    }

    async fn revoke_sessions(
        &self,
        sessions: &[SessionId],
        ttl: TimeDelta,
    ) -> Result<(), AppError> {
        self.written()?;
        self.list.revoke_sessions(sessions, ttl).await
    }

    async fn revoke_principal(&self, principal: Uuid, ttl: TimeDelta) -> Result<(), AppError> {
        self.written()?;
        self.list.revoke_principal(principal, ttl).await
    }

    async fn is_revoked(
        &self,
        principal: Uuid,
        session: Option<SessionId>,
        issued_at: Timestamp,
    ) -> Result<bool, AppError> {
        self.list.is_revoked(principal, session, issued_at).await
    }

    async fn delete_expired(&self, limit: u32) -> Result<u64, AppError> {
        self.list.delete_expired(limit).await
    }
}

#[tokio::test]
async fn a_sign_out_that_the_list_refuses_is_listed_by_a_job_once_it_answers() {
    let list = Arc::new(RefusedWhileTold::default());
    let app = TestApp::with_revoked_tokens(list.clone()).await;
    let ada = app.sign_up("ada@example.com").await;
    let bob = app.sign_up("bob@example.com").await;
    list.refuse(true);

    let rest = app
        .post(
            "/api/v1/auth/sign-out",
            json!({ "refreshToken": ada.refresh_token }),
        )
        .await;
    let graphql = app
        .graphql(
            "mutation($token: String!) { signOut(refreshToken: $token) }",
            json!({ "token": bob.refresh_token }),
        )
        .await;

    assert_eq!(rest.status, StatusCode::INTERNAL_SERVER_ERROR, "{rest:?}");
    assert_eq!(rest.body["code"], "internal", "as before");
    assert_eq!(
        graphql["errors"][0]["extensions"]["reason"], "internal",
        "{graphql}"
    );
    // A client that tries again gets the same answer, and queues nothing.
    for _ in 0..2 {
        let again = app
            .post(
                "/api/v1/auth/sign-out",
                json!({ "refreshToken": ada.refresh_token }),
            )
            .await;
        assert_eq!(again.status, StatusCode::INTERNAL_SERVER_ERROR, "{again:?}");
    }
    for user in [&ada, &bob] {
        assert_eq!(
            app.get_as(user, "/api/v1/users/me").await.status,
            StatusCode::OK,
            "not listed yet"
        );
    }
    let tried = app.run_jobs().await;
    assert_eq!(tried, 2, "a job for each, tried while the list refuses");
    assert_eq!(
        app.get_as(&ada, "/api/v1/users/me").await.status,
        StatusCode::OK,
        "still not listed"
    );

    // The list answers again. The jobs' next tries list the sessions,
    // without a second sign-out.
    list.refuse(false);
    app.advance(TimeDelta::minutes(1));
    assert_eq!(app.run_jobs().await, 2);

    for user in [&ada, &bob] {
        let me = app.get_as(user, "/api/v1/users/me").await;
        assert_eq!(me.status, StatusCode::UNAUTHORIZED, "{me:?}");
    }
    let carol = app.sign_up("carol@example.com").await;
    assert_eq!(
        app.get_as(&carol, "/api/v1/users/me").await.status,
        StatusCode::OK,
        "others go on"
    );
}

#[tokio::test]
async fn the_emailed_link_verifies_the_address_once() {
    let app = TestApp::in_memory().await;
    app.sign_up("ada@example.com").await;

    let token = app.emailed_token("ada@example.com", "verify-email").await;
    let email = app.emails().await.remove(0);
    assert_eq!(email.subject().as_str(), "Confirm your email address");
    assert!(
        email
            .body()
            .contains("http://localhost:3000/verify-email#token="),
        "{}",
        email.body()
    );

    let verified = app
        .post("/api/v1/auth/verify-email", json!({ "token": token }))
        .await;
    assert_eq!(verified.status, StatusCode::NO_CONTENT, "{verified:?}");
    let signed_in = app.sign_in("ada@example.com", PASSWORD).await;
    assert_eq!(signed_in.body["emailVerified"], true);

    let again = app
        .post("/api/v1/auth/verify-email", json!({ "token": token }))
        .await;
    assert_eq!(again.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(again.body["code"], "identity.invalid_link");
}

#[tokio::test]
async fn signed_in_users_can_ask_for_a_new_verification_link() {
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;
    let first = app.emailed_token("ada@example.com", "verify-email").await;

    let resent = app
        .post_empty_as(&ada, "/api/v1/auth/resend-verification")
        .await;
    assert_eq!(resent.status, StatusCode::NO_CONTENT);
    let second = app.emailed_token("ada@example.com", "verify-email").await;
    assert_ne!(second, first);

    let anonymous = app.post_empty("/api/v1/auth/resend-verification").await;
    assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn passwords_are_reset_through_the_emailed_link() {
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;
    let new_password = "a brand new passphrase";

    for email in ["ada@example.com", "nobody@example.com"] {
        let requested = app
            .post(
                "/api/v1/auth/request-password-reset",
                json!({ "email": email }),
            )
            .await;
        assert_eq!(
            requested.status,
            StatusCode::ACCEPTED,
            "the same for {email}"
        );
    }
    let token = app.emailed_token("ada@example.com", "reset-password").await;
    assert!(
        app.emails()
            .await
            .iter()
            .all(|email| email.to().as_str() != "nobody@example.com")
    );

    let reset = app
        .post(
            "/api/v1/auth/reset-password",
            json!({ "token": token, "password": new_password }),
        )
        .await;
    assert_eq!(reset.status, StatusCode::NO_CONTENT, "{reset:?}");

    assert_eq!(
        app.sign_in("ada@example.com", PASSWORD).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        app.sign_in("ada@example.com", new_password).await.status,
        StatusCode::OK
    );
    let old_session = app
        .post(
            "/api/v1/auth/refresh",
            json!({ "refreshToken": ada.refresh_token }),
        )
        .await;
    assert_eq!(
        old_session.status,
        StatusCode::UNAUTHORIZED,
        "signed out everywhere"
    );
    assert_eq!(
        app.get_as(&ada, "/api/v1/users/me").await.status,
        StatusCode::UNAUTHORIZED,
        "access tokens included"
    );
}

/// Whether an address has an account shows in nothing that a request for a
/// reset does: not in its answer, nor in what it queues (ADR 0146). Only
/// the job sends a link, or none.
#[tokio::test]
async fn a_password_reset_is_answered_alike_with_and_without_an_account() {
    let app = TestApp::in_memory().await;
    app.sign_up("ada@example.com").await;
    let sent = app.emails().await.len();

    let mut answers = Vec::new();
    for email in ["ada@example.com", "nobody@example.com"] {
        let over_rest = app
            .post(
                "/api/v1/auth/request-password-reset",
                json!({ "email": email }),
            )
            .await;
        let over_graphql = app
            .graphql(
                "mutation($email: String!) { requestPasswordReset(email: $email) }",
                json!({ "email": email }),
            )
            .await;
        let jobs = app.run_jobs().await;
        answers.push((over_rest.status, over_rest.body, over_graphql, jobs));
    }

    let alike = (
        StatusCode::ACCEPTED,
        Value::Null,
        json!({ "data": { "requestPasswordReset": true } }),
        2,
    );
    assert_eq!(answers, [alike.clone(), alike]);
    let links: Vec<String> = app.emails().await[sent..]
        .iter()
        .map(|email| email.to().as_str().to_owned())
        .collect();
    assert_eq!(links, ["ada@example.com"; 2]);
}

const CHANGE_PASSWORD: &str = "mutation($input: ChangePasswordInput!) {
    changePassword(input: $input) { accessToken refreshToken userId emailVerified }
}";

#[tokio::test]
async fn a_user_changes_their_own_password_and_goes_on_in_a_new_session() {
    let app = TestApp::in_memory().await;
    let grace = app.sign_up("grace@example.com").await;
    let mut ada = app.sign_up("ada@example.com").await;
    let mut password = PASSWORD.to_owned();

    for over_graphql in [false, true] {
        let there = app.sign_in("ada@example.com", &password).await;
        let there = TestUser::from_session("ada@example.com", &there.body);
        let address = json!({ "email": "ada@example.com" });
        app.post("/api/v1/auth/request-password-reset", address)
            .await;
        let link = app.emailed_token("ada@example.com", "reset-password").await;
        let emails = app.emails().await.len();
        let new_password = Uuid::now_v7().to_string();
        let input = json!({ "currentPassword": password, "newPassword": new_password });

        let session = if over_graphql {
            let input = json!({ "input": input });
            let mut changed = app.graphql_as(&ada, CHANGE_PASSWORD, input).await;
            assert!(changed["errors"].is_null(), "{changed}");
            changed["data"]["changePassword"].take()
        } else {
            let uri = "/api/v1/auth/change-password";
            let changed = app.post_as(&ada, uri, input).await;
            assert_eq!(changed.status, StatusCode::OK, "{changed:?}");
            assert_eq!(changed.headers["cache-control"], "no-store");
            changed.body
        };

        // Every session ends, the caller's too, and the new one goes on.
        for ended in [&ada, &there] {
            let me = app.get_as(ended, "/api/v1/users/me").await;
            assert_eq!(me.status, StatusCode::UNAUTHORIZED, "{me:?}");
            let token = json!({ "refreshToken": ended.refresh_token });
            let refreshed = app.post("/api/v1/auth/refresh", token).await;
            assert_eq!(refreshed.status, StatusCode::UNAUTHORIZED, "{refreshed:?}");
        }
        let here = TestUser::from_session("ada@example.com", &session);
        assert_eq!(here.id, ada.id);
        for user in [&here, &grace] {
            let me = app.get_as(user, "/api/v1/users/me").await;
            assert_eq!(me.status, StatusCode::OK, "{me:?}");
        }
        ada = app.refresh(&here).await;
        // The new password replaces the old one, and a link to reset that
        // one is spent.
        let old = app.sign_in("ada@example.com", &password).await;
        assert_eq!(old.status, StatusCode::UNAUTHORIZED, "{old:?}");
        let reset = json!({ "token": link, "password": Uuid::now_v7().to_string() });
        let reset = app.post("/api/v1/auth/reset-password", reset).await;
        assert_eq!(reset.body["code"], "identity.invalid_link", "{reset:?}");
        let new = app.sign_in("ada@example.com", &new_password).await;
        assert_eq!(new.status, StatusCode::OK, "{new:?}");
        assert_eq!(app.emails().await.len(), emails, "it emails nobody");
        password = new_password;
    }
}

#[tokio::test]
async fn a_change_of_password_needs_a_user_the_current_one_and_a_strong_new_one() {
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;
    let uri = "/api/v1/auth/change-password";
    let new = Uuid::now_v7().to_string();
    let wrong = json!({ "currentPassword": "a wrong guess", "newPassword": new });
    let weak = json!({ "currentPassword": PASSWORD, "newPassword": "short" });
    let same = json!({ "currentPassword": PASSWORD, "newPassword": PASSWORD });

    for (input, code) in [
        (&wrong, "identity.wrong_password"),
        (&weak, "identity.weak_password"),
        (&same, "identity.same_password"),
    ] {
        let rest = app.post_as(&ada, uri, input.clone()).await;
        let input = json!({ "input": input });
        let graphql = app.graphql_as(&ada, CHANGE_PASSWORD, input).await;

        assert_eq!(rest.status, StatusCode::UNPROCESSABLE_ENTITY, "{rest:?}");
        assert_eq!(rest.body["code"], code, "{rest:?}");
        let error = &graphql["errors"][0]["extensions"];
        assert_eq!(error["code"], "BAD_USER_INPUT", "{graphql}");
        assert_eq!(error["reason"], code, "{graphql}");
    }
    let right = json!({ "currentPassword": PASSWORD, "newPassword": new });
    let anonymous = app.post(uri, right).await;
    assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED, "{anonymous:?}");
    assert_eq!(anonymous.body["code"], "authentication.required");

    let me = app.get_as(&ada, "/api/v1/users/me").await;
    assert_eq!(me.status, StatusCode::OK, "still signed in: {me:?}");
    let signed_in = app.sign_in("ada@example.com", PASSWORD).await;
    assert_eq!(signed_in.status, StatusCode::OK, "{signed_in:?}");
}

#[tokio::test]
async fn a_bad_access_token_makes_the_caller_anonymous() {
    let app = TestApp::in_memory().await;
    app.sign_up("ada@example.com").await;
    let sign_in = json!({ "email": "ada@example.com", "password": PASSWORD }).to_string();

    // Public operations still work, so a client holding a stale token can
    // sign in or refresh.
    let signed_in = app
        .send(
            Method::POST,
            "/api/v1/auth/sign-in",
            Some(sign_in),
            Some("Bearer stale.or.forged"),
        )
        .await;
    assert_eq!(signed_in.status, StatusCode::OK, "{signed_in:?}");

    for authorization in ["Bearer stale.or.forged", "Basic dXNlcjpwYXNz"] {
        let me = app
            .send(Method::GET, "/api/v1/users/me", None, Some(authorization))
            .await;
        assert_eq!(me.status, StatusCode::UNAUTHORIZED);
        assert_eq!(me.body["code"], "authentication.required");
        assert_eq!(
            me.headers["www-authenticate"],
            r#"Bearer error="invalid_token""#
        );
    }

    // GraphQL answers 200, and says the same: the client can tell a refused
    // token from none, and sign in again.
    let graphql = app
        .send(
            Method::POST,
            "/graphql",
            Some(json!({ "query": "{ me { email } }" }).to_string()),
            Some("Bearer stale.or.forged"),
        )
        .await;
    assert_eq!(graphql.status, StatusCode::OK);
    assert!(graphql.body["data"]["me"].is_null(), "{graphql:?}");
    assert_eq!(
        graphql.headers["www-authenticate"],
        r#"Bearer error="invalid_token""#
    );
    let without = app
        .send(
            Method::POST,
            "/graphql",
            Some(json!({ "query": "{ me { email } }" }).to_string()),
            None,
        )
        .await;
    assert!(without.headers.get("www-authenticate").is_none());
}

/// ADR 0085: a new `AUTH_JWT_SECRET` reads the tokens of the secret that
/// it replaced while `AUTH_JWT_PREVIOUS_SECRETS` lists it, and signs with
/// itself alone. Once the old one is not listed, as after a leak, its
/// tokens are refused.
#[tokio::test]
async fn a_new_jwt_secret_reads_the_old_ones_tokens_while_it_is_listed() {
    let (old, new) = ("secret".repeat(6), "hunter2".repeat(5));
    let before = TestApp::with_jwt_secrets(&old, &[]).await;
    let ada = before.sign_up("ada@example.com").await;
    let orders = before.get_as(&ada, "/api/v1/orders").await;
    assert_eq!(orders.status, StatusCode::OK, "{orders:?}");

    // The app again, as a restart with the new secret makes it.
    let rotated = TestApp::with_jwt_secrets(&new, &[&old]).await;

    let orders = rotated.get_as(&ada, "/api/v1/orders").await;
    assert_eq!(orders.status, StatusCode::OK, "{orders:?}");
    let bob = rotated.sign_up("bob@example.com").await;
    let orders = before.get_as(&bob, "/api/v1/orders").await;
    assert_eq!(
        orders.status,
        StatusCode::UNAUTHORIZED,
        "signed with the new secret, which the old alone does not read: {orders:?}"
    );

    // Again, without the old one.
    let replaced = TestApp::with_jwt_secrets(&new, &[]).await;

    let orders = replaced.get_as(&ada, "/api/v1/orders").await;
    assert_eq!(orders.status, StatusCode::UNAUTHORIZED, "{orders:?}");
    assert_eq!(
        orders.headers[header::WWW_AUTHENTICATE],
        r#"Bearer error="invalid_token""#
    );
    let orders = replaced.get_as(&bob, "/api/v1/orders").await;
    assert_eq!(orders.status, StatusCode::OK, "{orders:?}");
}

/// The server does not start with a previous secret that is the current
/// one, shorter than 32 bytes, or the example once published, and says
/// which setting and which of its secrets, never the secret.
#[tokio::test]
async fn a_previous_jwt_secret_that_cannot_be_one_stops_the_server_unshown() {
    let secret = "secret".repeat(6);
    let published = "local-development-only-change-me-0123456789";
    for (previous, why) in [
        (secret.as_str(), "number 1 is the current secret"),
        ("hunter2", "number 1 must be at least 32 bytes long"),
        (published, "number 1 is the example once published"),
    ] {
        let err = server::program()
            .in_memory(InMemory {
                settings: jwt_settings(&secret, &[previous]),
                ..InMemory::default()
            })
            .await
            .err()
            .map(|err| format!("{err:#}"))
            .unwrap_or_default();

        assert!(
            err.starts_with("invalid AUTH_JWT_PREVIOUS_SECRETS: previous JWT secret"),
            "{err}"
        );
        assert!(err.contains(why), "{err}");
        assert!(!err.contains(previous), "never the secret: {err}");
    }
}
