use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    Router,
    body::Body,
    http::{HeaderMap, HeaderName, Method, Request, StatusCode, header},
};
use http_body_util::BodyExt;
use kernel::{Actor, SystemClock};
use notifications_domain::Email;
use notifications_infrastructure::InMemoryMailbox;
use serde_json::{Value, json};
use server::{App, ClientIp, Modules};
use tower::ServiceExt;
use uuid::Uuid;

/// The password every test user signs up with.
pub const PASSWORD: &str = "correct horse battery staple";

/// Where the test app reads the caller's address, as it would behind a
/// proxy: requests sent in-process have no TCP peer.
pub const CLIENT_IP_HEADER: &str = "x-forwarded-for";

/// The app, driven in-process through `tower::ServiceExt::oneshot`.
pub struct TestApp {
    router: Router,
    modules: Modules,
    mailbox: InMemoryMailbox,
    /// Every email delivered so far, oldest first.
    sent: Mutex<Vec<Email>>,
}

/// A response with its body parsed as JSON (`Value::Null` when empty).
#[derive(Debug)]
pub struct TestResponse {
    pub status: StatusCode,
    pub content_type: Option<String>,
    pub headers: HeaderMap,
    pub body: Value,
}

/// A signed-in user and their tokens.
#[derive(Debug, Clone)]
pub struct TestUser {
    pub id: String,
    pub email: String,
    pub access_token: String,
    pub refresh_token: String,
}

impl TestUser {
    fn from_session(email: &str, session: &Value) -> Self {
        let field = |name: &str| {
            session[name]
                .as_str()
                .unwrap_or_else(|| panic!("no {name} in {session}"))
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
}

impl TestApp {
    pub async fn in_memory() -> Self {
        let mailbox = InMemoryMailbox::default();
        let modules = Modules::in_memory(Arc::new(mailbox.clone()), Arc::new(SystemClock)).await;
        let router = App {
            modules: modules.clone(),
            database: None,
            request_timeout: Duration::from_secs(30),
            client_ip: ClientIp::Header(HeaderName::from_static(CLIENT_IP_HEADER)),
        }
        .router();
        Self {
            router,
            modules,
            mailbox,
            sent: Mutex::default(),
        }
    }

    pub async fn get(&self, uri: &str) -> TestResponse {
        self.send(Method::GET, uri, None, None).await
    }

    pub async fn get_as(&self, user: &TestUser, uri: &str) -> TestResponse {
        self.send(Method::GET, uri, None, Some(&bearer(user))).await
    }

    /// GET as `user`, calling from the address `ip`.
    pub async fn get_as_from(&self, user: &TestUser, uri: &str, ip: &str) -> TestResponse {
        let headers = [
            (header::AUTHORIZATION, bearer(user)),
            (HeaderName::from_static(CLIENT_IP_HEADER), ip.to_owned()),
        ];
        self.send_with(Method::GET, uri, None, &headers).await
    }

    pub async fn post(&self, uri: &str, body: Value) -> TestResponse {
        self.send(Method::POST, uri, Some(body.to_string()), None)
            .await
    }

    pub async fn post_as(&self, user: &TestUser, uri: &str, body: Value) -> TestResponse {
        self.send(
            Method::POST,
            uri,
            Some(body.to_string()),
            Some(&bearer(user)),
        )
        .await
    }

    /// POST without a body.
    pub async fn post_empty(&self, uri: &str) -> TestResponse {
        self.send(Method::POST, uri, None, None).await
    }

    pub async fn post_empty_as(&self, user: &TestUser, uri: &str) -> TestResponse {
        self.send(Method::POST, uri, None, Some(&bearer(user)))
            .await
    }

    /// POST a raw (possibly invalid) JSON body.
    pub async fn post_raw(&self, uri: &str, body: &str) -> TestResponse {
        self.send(Method::POST, uri, Some(body.to_owned()), None)
            .await
    }

    pub async fn put_as(&self, user: &TestUser, uri: &str) -> TestResponse {
        self.send(Method::PUT, uri, None, Some(&bearer(user))).await
    }

    /// PUT a JSON body as `user`.
    pub async fn put_json_as(&self, user: &TestUser, uri: &str, body: Value) -> TestResponse {
        self.send(
            Method::PUT,
            uri,
            Some(body.to_string()),
            Some(&bearer(user)),
        )
        .await
    }

    pub async fn delete_as(&self, user: &TestUser, uri: &str) -> TestResponse {
        self.send(Method::DELETE, uri, None, Some(&bearer(user)))
            .await
    }

    /// Runs a GraphQL operation anonymously and returns the whole response
    /// (`{ "data": ..., "errors": [...] }`).
    pub async fn graphql(&self, query: &str, variables: Value) -> Value {
        self.run_graphql(query, variables, None).await
    }

    /// Runs a GraphQL operation as `user`.
    pub async fn graphql_as(&self, user: &TestUser, query: &str, variables: Value) -> Value {
        self.run_graphql(query, variables, Some(&bearer(user)))
            .await
    }

    async fn run_graphql(
        &self,
        query: &str,
        variables: Value,
        authorization: Option<&str>,
    ) -> Value {
        let body = json!({ "query": query, "variables": variables }).to_string();
        let response = self
            .send(Method::POST, "/graphql", Some(body), authorization)
            .await;
        assert_eq!(response.status, StatusCode::OK, "{response:?}");
        response.body
    }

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

    pub async fn sign_in(&self, email: &str, password: &str) -> TestResponse {
        self.post(
            "/api/v1/auth/sign-in",
            json!({ "email": email, "password": password }),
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

    /// Signs a user up and gives them `role` the way `bento grant-role`
    /// does. It applies from their next request.
    pub async fn user_with_role(&self, email: &str, role: &str) -> TestUser {
        let user = self.sign_up(email).await;
        self.modules
            .access
            .assign_role
            .execute(&Actor::system(), user.uuid(), role)
            .await
            .expect("granting the role");
        user
    }

    pub async fn admin(&self, email: &str) -> TestUser {
        self.user_with_role(email, "admin").await
    }

    /// Delivers the queued emails, as the server's worker does, and returns
    /// every email delivered so far.
    pub async fn emails(&self) -> Vec<Email> {
        self.modules
            .notifications
            .deliver_due
            .execute()
            .await
            .expect("delivering emails");
        let mut sent = self.sent.lock().expect("not poisoned");
        sent.extend(self.mailbox.take());
        sent.clone()
    }

    /// The token in the last `page` link (`verify-email`, `reset-password`)
    /// emailed to `to`.
    pub async fn emailed_token(&self, to: &str, page: &str) -> String {
        let marker = format!("/{page}?token=");
        self.emails()
            .await
            .iter()
            .rev()
            .filter(|email| email.to().as_str() == to)
            .find_map(|email| {
                let start = email.body().find(&marker)? + marker.len();
                email.body()[start..]
                    .split_whitespace()
                    .next()
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| panic!("no {page} link was emailed to {to}"))
    }

    /// Sends any request. `authorization` is the whole header value.
    pub async fn send(
        &self,
        method: Method,
        uri: &str,
        body: Option<String>,
        authorization: Option<&str>,
    ) -> TestResponse {
        let headers: Vec<(HeaderName, String)> = authorization
            .map(|value| (header::AUTHORIZATION, value.to_owned()))
            .into_iter()
            .collect();
        self.send_with(method, uri, body, &headers).await
    }

    /// Sends any request, with these headers.
    pub async fn send_with(
        &self,
        method: Method,
        uri: &str,
        body: Option<String>,
        headers: &[(HeaderName, String)],
    ) -> TestResponse {
        let mut request = Request::builder().method(method).uri(uri);
        for (name, value) in headers {
            request = request.header(name, value);
        }
        let body = match body {
            Some(body) => {
                request = request.header(header::CONTENT_TYPE, "application/json");
                Body::from(body)
            }
            None => Body::empty(),
        };
        let response = self
            .router
            .clone()
            .oneshot(request.body(body).expect("valid request"))
            .await
            .expect("the router never fails");

        let status = response.status();
        let headers = response.headers().clone();
        let content_type = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let bytes = response
            .into_body()
            .collect()
            .await
            .expect("readable body")
            .to_bytes();
        let body = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).expect("JSON body")
        };
        TestResponse {
            status,
            content_type,
            headers,
            body,
        }
    }
}

fn bearer(user: &TestUser) -> String {
    format!("Bearer {}", user.access_token)
}
