//! The requests that tests send to a [`TestApp`], over REST and GraphQL, and
//! its answers.

use std::fmt;

use axum::{
    body::Body,
    http::{HeaderMap, HeaderName, Method, Request, StatusCode, header},
    response::Response,
};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::{CLIENT_IP_HEADER, TestApp, TestUser};

/// A response with its body parsed as JSON (`Value::Null` when empty). Its
/// `Debug` output, which a failing test prints, holds no secret.
pub struct TestResponse {
    pub status: StatusCode,
    pub content_type: Option<String>,
    pub headers: HeaderMap,
    pub body: Value,
}

/// A response whose body is not JSON, such as a download. Its `Debug` output
/// has the body only where it is JSON after all, and no secret of it.
pub struct RawResponse {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
}

impl fmt::Debug for TestResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TestResponse")
            .field("status", &self.status)
            .field("headers", &shown_headers(&self.headers))
            .field("body", &shown(&self.body))
            .finish()
    }
}

impl fmt::Debug for RawResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut shown_response = f.debug_struct("RawResponse");
        shown_response
            .field("status", &self.status)
            .field("headers", &shown_headers(&self.headers));
        match serde_json::from_slice(&self.body) {
            Ok(body) => shown_response.field("body", &shown(&body)),
            Err(_) => shown_response.field("body", &format!("{} bytes", self.body.len())),
        };
        shown_response.finish()
    }
}

/// `headers`, but for the values that may hold a secret: a cookie's, and the
/// address that an app's sign-in goes back to, with its code.
fn shown_headers(headers: &HeaderMap) -> HeaderMap {
    let mut shown = headers.clone();
    for name in [header::SET_COOKIE, header::LOCATION] {
        if let header::Entry::Occupied(mut values) = shown.entry(name) {
            for value in values.iter_mut() {
                value.set_sensitive(true);
            }
        }
    }
    shown
}

/// `body`, with what its names say is a secret left out. An app's sign-in
/// goes back to `returnUrl`, with its code.
fn shown(body: &Value) -> Value {
    match body {
        Value::Object(fields) => {
            let fields = fields.iter().map(|(name, value)| {
                let lower = name.to_lowercase();
                let is_secret = ["token", "secret", "password", "returnurl"]
                    .iter()
                    .any(|word| lower.contains(word));
                let value = if is_secret {
                    json!("<redacted>")
                } else {
                    shown(value)
                };
                (name.clone(), value)
            });
            Value::Object(fields.collect())
        }
        Value::Array(items) => items.iter().map(shown).collect(),
        other => other.clone(),
    }
}

impl RawResponse {
    /// The response with its body parsed as JSON.
    pub fn json(self) -> TestResponse {
        let body = if self.body.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&self.body).expect("JSON body")
        };
        self.with_body(body)
    }

    /// The same, for a check that knows nothing of the route: `Value::Null`
    /// stands for a body that is not JSON, such as a file's content.
    pub(crate) fn json_or_null(self) -> TestResponse {
        let body = serde_json::from_slice(&self.body).unwrap_or_default();
        self.with_body(body)
    }

    fn with_body(self, body: Value) -> TestResponse {
        let content_type = self
            .headers
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        TestResponse {
            status: self.status,
            content_type,
            headers: self.headers,
            body,
        }
    }
}

impl TestApp {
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

    /// POSTs `content` as the raw body, as `user`, with `content_type` as
    /// its `Content-Type` if given.
    pub async fn upload_as(
        &self,
        user: &TestUser,
        uri: &str,
        content_type: Option<&str>,
        content: &[u8],
    ) -> TestResponse {
        let mut headers = vec![(header::AUTHORIZATION, bearer(user))];
        if let Some(content_type) = content_type {
            headers.push((header::CONTENT_TYPE, content_type.to_owned()));
        }
        self.send_raw(Method::POST, uri, Body::from(content.to_vec()), &headers)
            .await
            .json()
    }

    /// GETs a body that is not JSON, such as a file's content, as `user`.
    pub async fn download_as(&self, user: &TestUser, uri: &str) -> RawResponse {
        let headers = [(header::AUTHORIZATION, bearer(user))];
        self.send_raw(Method::GET, uri, Body::empty(), &headers)
            .await
    }

    /// Runs a GraphQL operation anonymously and returns the whole response
    /// (`{ "data": ..., "errors": [...] }`).
    pub async fn graphql(&self, query: &str, variables: Value) -> Value {
        self.run_graphql(query, variables, None).await.body
    }

    /// Runs a GraphQL operation as `user`.
    pub async fn graphql_as(&self, user: &TestUser, query: &str, variables: Value) -> Value {
        self.run_graphql(query, variables, Some(&bearer(user)))
            .await
            .body
    }

    /// Runs a GraphQL operation as `user`, and returns the whole HTTP
    /// response, headers included.
    pub async fn graphql_response_as(
        &self,
        user: &TestUser,
        query: &str,
        variables: Value,
    ) -> TestResponse {
        self.run_graphql(query, variables, Some(&bearer(user)))
            .await
    }

    async fn run_graphql(
        &self,
        query: &str,
        variables: Value,
        authorization: Option<&str>,
    ) -> TestResponse {
        let body = json!({ "query": query, "variables": variables }).to_string();
        let response = self
            .send(Method::POST, "/graphql", Some(body), authorization)
            .await;
        assert_eq!(response.status, StatusCode::OK, "{response:?}");
        response
    }

    /// A list as `user` reads it: over REST at `uri`, and over GraphQL with
    /// `query`.
    pub async fn list_as(&self, user: &TestUser, uri: &str, query: &str) -> (TestResponse, Value) {
        (
            self.get_as(user, uri).await,
            self.graphql_as(user, query, json!({})).await,
        )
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

    /// Sends any request, with these headers and a JSON body if given.
    pub async fn send_with(
        &self,
        method: Method,
        uri: &str,
        body: Option<String>,
        headers: &[(HeaderName, String)],
    ) -> TestResponse {
        let mut headers = headers.to_vec();
        let body = match body {
            Some(body) => {
                headers.push((header::CONTENT_TYPE, "application/json".to_owned()));
                Body::from(body)
            }
            None => Body::empty(),
        };
        self.send_raw(method, uri, body, &headers).await.json()
    }

    /// Sends any request, with these headers, and returns the body as it is.
    pub async fn send_raw(
        &self,
        method: Method,
        uri: &str,
        body: Body,
        headers: &[(HeaderName, String)],
    ) -> RawResponse {
        let response = self.send_unread(method, uri, body, headers).await;
        let status = response.status();
        let headers = response.headers().clone();
        let body = response
            .into_body()
            .collect()
            .await
            .expect("readable body")
            .to_bytes()
            .to_vec();
        RawResponse {
            status,
            headers,
            body,
        }
    }

    /// Sends a request, and returns the answer with its body still to come.
    pub async fn send_unread(
        &self,
        method: Method,
        uri: &str,
        body: Body,
        headers: &[(HeaderName, String)],
    ) -> Response {
        let mut request = Request::builder().method(method).uri(uri);
        for (name, value) in headers {
            request = request.header(name, value);
        }
        self.router
            .clone()
            .oneshot(request.body(body).expect("valid request"))
            .await
            .expect("the router never fails")
    }
}

/// The `Authorization` that `user` sends.
pub fn bearer(user: &TestUser) -> String {
    format!("Bearer {}", user.access_token)
}

/// The `name` of each item of a JSON list, such as roles or policies.
pub fn names(list: &Value) -> Vec<&str> {
    list.as_array()
        .expect("a list")
        .iter()
        .filter_map(|item| item["name"].as_str())
        .collect()
}

#[cfg(test)]
mod tests {
    use axum::http::HeaderValue;

    use super::*;
    use crate::PASSWORD;

    /// A failing test prints the whole response, into a log that others read.
    #[test]
    fn a_response_prints_what_a_failure_needs_and_no_secret() {
        let headers = HeaderMap::from_iter(
            [
                (header::LOCATION, "https://app.example.com/?code=hidden-1"),
                (header::SET_COOKIE, "session=hidden-2"),
                (header::RETRY_AFTER, "30"),
            ]
            .map(|(name, value)| (name, HeaderValue::from_static(value))),
        );
        let body = json!({
            "code": "order.not_found",
            "data": { "signIn": [{ "userId": "ada", "accessToken": "hidden-3" }] },
            "clientSecret": { "value": "hidden-4" },
            "newPassword": PASSWORD,
            "returnUrl": "https://app.example.com/?code=hidden-5",
        });
        let raw = |body: Vec<u8>| RawResponse {
            status: StatusCode::NOT_FOUND,
            headers: headers.clone(),
            body,
        };

        let printed = format!("{:?}", raw(body.to_string().into_bytes()));
        let parsed = format!("{:?}", raw(body.to_string().into_bytes()).json());

        for printed in [printed, parsed] {
            for shown in ["404", "\"30\"", "order.not_found", "ada", "accessToken"] {
                assert!(printed.contains(shown), "{shown}: {printed}");
            }
            assert!(!printed.contains("hidden"), "{printed}");
            assert!(!printed.contains(PASSWORD), "a password is printed");
        }
        let file = format!("{:?}", raw(b"hidden".to_vec()));
        assert!(file.contains("6 bytes"), "{file}");
    }
}
