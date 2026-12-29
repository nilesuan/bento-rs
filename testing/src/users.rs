//! The users of a [`TestApp`]: they sign up over REST, as anyone does, and
//! get their roles and policies as an admin gives them.

use std::fmt;

use access_application::Principal;
use axum::http::StatusCode;
use kernel::Actor;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{TestApp, TestResponse, names};

/// The password every test user signs up with.
pub const PASSWORD: &str = "correct horse battery staple";

/// The callers of a list whose items have a read action of their own
/// ([`TestApp::list_callers`]): such a list answers only a caller who may
/// also read what it returns (ADR 0071, ADR 0077), so only `reading` gets a
/// page that holds an item.
pub struct ListCallers {
    /// Allowed the list action alone.
    pub listing: TestUser,
    /// Allowed the list and read actions, and denied the read action.
    pub denied_reading: TestUser,
    /// Allowed the list and read actions.
    pub reading: TestUser,
}

/// A signed-in user and their tokens.
#[derive(Clone)]
pub struct TestUser {
    pub id: String,
    pub email: String,
    pub access_token: String,
    pub refresh_token: String,
}

impl fmt::Debug for TestUser {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TestUser")
            .field("id", &self.id)
            .field("email", &self.email)
            .field("access_token", &"<redacted>")
            .field("refresh_token", &"<redacted>")
            .finish()
    }
}

impl TestUser {
    /// The user with `email`, by the session that signing up or in began.
    pub fn from_session(email: &str, session: &Value) -> Self {
        let field = |name: &str| {
            session[name]
                .as_str()
                .unwrap_or_else(|| panic!("no {name} in the session"))
                .to_owned()
        };
        Self {
            id: field("userId"),
            email: email.to_owned(),
            access_token: field("accessToken"),
            refresh_token: field("refreshToken"),
        }
    }

    pub fn uuid(&self) -> Uuid {
        Uuid::parse_str(&self.id).expect("a UUID")
    }

    /// A caller with an identity provider's token, before the server knows
    /// who it names. `id` is unknown until a call tells.
    pub fn with_token(email: &str, access_token: String) -> Self {
        Self {
            id: String::new(),
            email: email.to_owned(),
            access_token,
            refresh_token: String::new(),
        }
    }
}

impl TestApp {
    /// Signs a user up over REST.
    pub async fn sign_up(&self, email: &str) -> TestUser {
        let response = self
            .post(
                "/api/v1/auth/sign-up",
                json!({ "email": email, "name": "Ada Lovelace", "password": PASSWORD }),
            )
            .await;
        assert_eq!(response.status, StatusCode::CREATED, "{response:?}");
        TestUser::from_session(email, &response.body)
    }

    /// Signs in over REST with the password `typed`, right or wrong.
    pub async fn sign_in(&self, email: &str, typed: &str) -> TestResponse {
        self.post(
            "/api/v1/auth/sign-in",
            json!({ "email": email, "password": typed }),
        )
        .await
    }

    /// Exchanges the user's refresh token for new tokens.
    pub async fn refresh(&self, user: &TestUser) -> TestUser {
        let response = self
            .post(
                "/api/v1/auth/refresh",
                json!({ "refreshToken": user.refresh_token }),
            )
            .await;
        assert_eq!(response.status, StatusCode::OK, "{response:?}");
        TestUser::from_session(&user.email, &response.body)
    }

    /// Signs a user up and gives them `role` the way the `grant-role`
    /// command does. It applies from their next request.
    pub async fn user_with_role(&self, email: &str, role: &str) -> TestUser {
        let user = self.sign_up(email).await;
        self.give_role(user.uuid(), role).await;
        user
    }

    /// Gives the user `id` the `role`, the way the `grant-role` command
    /// does. It applies from their next request.
    pub async fn give_role(&self, id: Uuid, role: &str) {
        self.modules()
            .access
            .assign_role
            .execute(&Actor::system(), Principal::User(id), role)
            .await
            .expect("granting the role");
    }

    /// Signs an admin up, whom Bento's policies allow everything.
    pub async fn admin(&self, email: &str) -> TestUser {
        self.user_with_role(email, "admin").await
    }

    /// Creates a policy as `admin` and attaches it to `role`, creating the
    /// role if needed. It applies from its holders' next request.
    pub async fn grant(&self, admin: &TestUser, role: &str, policy: &str, document: Value) {
        let put = self
            .put_json_as(
                admin,
                &format!("/api/v1/policies/{policy}"),
                json!({ "description": "Test policy.", "document": document }),
            )
            .await;
        assert_eq!(put.status, StatusCode::OK, "{put:?}");
        let roles = self.get_as(admin, "/api/v1/roles").await;
        if !names(&roles.body).contains(&role) {
            let created = self
                .put_json_as(admin, &format!("/api/v1/roles/{role}"), json!({}))
                .await;
            assert_eq!(created.status, StatusCode::OK, "{created:?}");
        }
        let attached = self
            .put_as(admin, &format!("/api/v1/roles/{role}/policies/{policy}"))
            .await;
        assert_eq!(attached.status, StatusCode::NO_CONTENT, "{attached:?}");
    }

    /// Signs up the [`ListCallers`] of a list whose items have a read action
    /// of their own: `list` and `read` are its actions, such as
    /// `users:ListUsers` and `users:GetUser`, which policies that `admin`
    /// writes allow, or deny, on every resource. They apply from the
    /// callers' next request.
    pub async fn list_callers(&self, admin: &TestUser, list: &str, read: &str) -> ListCallers {
        let allow =
            |actions: Value| json!({ "Effect": "Allow", "Action": actions, "Resource": "*" });
        let deny_read = json!({ "Effect": "Deny", "Action": read, "Resource": "*" });
        ListCallers {
            listing: self
                .user_allowed(admin, "listing", json!([allow(json!(list))]))
                .await,
            denied_reading: self
                .user_allowed(
                    admin,
                    "denied_reading",
                    json!([allow(json!([list, read])), deny_read]),
                )
                .await,
            reading: self
                .user_allowed(admin, "reading", json!([allow(json!([list, read]))]))
                .await,
        }
    }

    /// Signs a user up as `<role>@example.com`, and gives them `role`, a
    /// role of their own, with one policy of the same name that holds
    /// `statements`.
    async fn user_allowed(&self, admin: &TestUser, role: &str, statements: Value) -> TestUser {
        self.grant(admin, role, role, json!({ "Statement": statements }))
            .await;
        self.user_with_role(&format!("{role}@example.com"), role)
            .await
    }
}
