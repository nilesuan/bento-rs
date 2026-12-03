use axum::{
    Router,
    body::Body,
    http::{HeaderMap, Method, Request, StatusCode, header},
};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

/// The app, driven in-process through `tower::ServiceExt::oneshot`.
pub struct TestApp {
    router: Router,
}

/// A response with its body parsed as JSON (`Value::Null` when empty).
#[derive(Debug)]
pub struct TestResponse {
    pub status: StatusCode,
    pub content_type: Option<String>,
    pub headers: HeaderMap,
    pub body: Value,
}

impl TestApp {
    pub fn in_memory() -> Self {
        Self {
            router: server::App::in_memory().router(),
        }
    }

    pub async fn get(&self, uri: &str) -> TestResponse {
        self.send(Method::GET, uri, None).await
    }

    pub async fn post(&self, uri: &str, body: Value) -> TestResponse {
        self.send(Method::POST, uri, Some(body.to_string())).await
    }

    /// POST without a body.
    pub async fn post_empty(&self, uri: &str) -> TestResponse {
        self.send(Method::POST, uri, None).await
    }

    /// POST a raw (possibly invalid) JSON body.
    pub async fn post_raw(&self, uri: &str, body: &str) -> TestResponse {
        self.send(Method::POST, uri, Some(body.to_owned())).await
    }

    /// Runs a GraphQL operation and returns the whole response
    /// (`{ "data": ..., "errors": [...] }`).
    pub async fn graphql(&self, query: &str, variables: Value) -> Value {
        let response = self
            .post(
                "/graphql",
                json!({ "query": query, "variables": variables }),
            )
            .await;
        assert_eq!(response.status, StatusCode::OK, "{response:?}");
        response.body
    }

    async fn send(&self, method: Method, uri: &str, body: Option<String>) -> TestResponse {
        let mut request = Request::builder().method(method).uri(uri);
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

/// Registers a user over REST and returns its id.
pub async fn register_user(app: &TestApp, email: &str) -> String {
    let response = app
        .post(
            "/api/v1/users",
            json!({ "email": email, "name": "Ada Lovelace" }),
        )
        .await;
    assert_eq!(response.status, StatusCode::CREATED, "{response:?}");
    response.body["id"].as_str().expect("an id").to_owned()
}
