//! The requests that the load is made of, and what a right answer to each is.

use bytes::Bytes;
use http_body_util::Full;
use hyper::{Method, Request, StatusCode, header};
use serde_json::{Value, json};

/// How many orders a list asks for: the server's own default.
pub const PAGE: usize = 20;

/// One kind of request, as an app sends it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    /// Whether the server runs: no sign-in and no database, so what HTTP and
    /// the router cost by themselves.
    Live,
    ReadMe,
    ReadOrder,
    ListOrders,
    /// The same list over GraphQL.
    QueryOrders,
    PlaceOrder,
    /// Checks a password, which is slow on purpose.
    SignIn,
}

/// Someone who sends requests.
pub struct User {
    pub id: String,
    pub email: String,
    pub password: String,
    pub token: String,
    /// An order of theirs, for them to read.
    pub order: String,
}

/// What came back for a request.
#[derive(Debug, PartialEq, Eq)]
pub enum Answer {
    /// What was asked for. An order that was placed comes with its id.
    Right(Option<String>),
    /// The server said that it has too much to do, as it may.
    Refused(String),
    /// An error, or somebody else's data.
    Wrong(String),
}

impl Answer {
    /// Whether the server may have done what it was asked for all the same.
    /// One that gives up half way, since it ran out of time or a database was
    /// too busy, does not know, and says so; any other refusal comes before
    /// it begins.
    pub fn leaves_in_doubt(&self) -> bool {
        match self {
            Self::Right(_) => false,
            Self::Refused(what) => [" request.timeout", " request.server_busy"]
                .iter()
                .any(|code| what.ends_with(code)),
            Self::Wrong(_) => true,
        }
    }
}

impl Operation {
    pub fn name(self) -> &'static str {
        match self {
            Self::Live => "GET /health/live",
            Self::ReadMe => "GET /api/v1/users/me",
            Self::ReadOrder => "GET /api/v1/orders/{id}",
            Self::ListOrders => "GET /api/v1/orders",
            Self::QueryOrders => "POST /graphql",
            Self::PlaceOrder => "POST /api/v1/orders",
            Self::SignIn => "POST /api/v1/auth/sign-in",
        }
    }

    /// The request that `user` sends.
    pub fn request(self, user: &User) -> Request<Full<Bytes>> {
        let as_user = Some(user.token.as_str());
        match self {
            Self::Live => request(Method::GET, "/health/live", None, None),
            Self::ReadMe => request(Method::GET, "/api/v1/users/me", as_user, None),
            Self::ReadOrder => {
                let path = format!("/api/v1/orders/{}", user.order);
                request(Method::GET, &path, as_user, None)
            }
            Self::ListOrders => {
                let path = format!("/api/v1/orders?limit={PAGE}");
                request(Method::GET, &path, as_user, None)
            }
            Self::QueryOrders => {
                let query = format!(
                    "{{ orders(first: {PAGE}) {{ nodes {{ id customerId status placedAt \
                     totalCents }} pageInfo {{ hasNextPage endCursor }} }} }}"
                );
                let body = json!({ "query": query });
                request(Method::POST, "/graphql", as_user, Some(&body))
            }
            Self::PlaceOrder => {
                let body = json!({ "totalCents": 1200 });
                request(Method::POST, "/api/v1/orders", as_user, Some(&body))
            }
            Self::SignIn => {
                let body = json!({ "email": user.email, "password": user.password });
                request(Method::POST, "/api/v1/auth/sign-in", None, Some(&body))
            }
        }
    }

    /// Whether `status` and `body` are the answer that `user` should get. It
    /// looks at every answer, not at its status alone: a server that mixes up
    /// two requests answers 200 with somebody else's data.
    pub fn judge(self, user: &User, status: StatusCode, body: &[u8]) -> Answer {
        let expected = match self {
            Self::PlaceOrder => StatusCode::CREATED,
            _ => StatusCode::OK,
        };
        let text = String::from_utf8_lossy(body);
        if status != expected {
            let code = serde_json::from_slice::<Value>(body)
                .ok()
                .and_then(|problem| Some(format!(" {}", problem.get("code")?.as_str()?)))
                .unwrap_or_default();
            let said = format!("{}: {}{code}", self.name(), status.as_u16());
            return match status {
                StatusCode::SERVICE_UNAVAILABLE | StatusCode::TOO_MANY_REQUESTS => {
                    Answer::Refused(said)
                }
                _ => Answer::Wrong(said),
            };
        }
        let holds = |name: &str, value: &str| text.contains(&format!("\"{name}\":\"{value}\""));
        let right = match self {
            Self::Live => holds("status", "ok"),
            Self::ReadMe => holds("id", &user.id),
            Self::ReadOrder => holds("id", &user.order) && holds("customerId", &user.id),
            Self::ListOrders | Self::QueryOrders => {
                let theirs = format!("\"customerId\":\"{}\"", user.id);
                text.matches(&theirs).count() == PAGE
                    && text.matches("\"customerId\":").count() == PAGE
            }
            Self::PlaceOrder => holds("customerId", &user.id),
            Self::SignIn => holds("userId", &user.id),
        };
        if !right {
            return match graphql_code(body).as_deref() {
                Some(code @ ("SERVICE_UNAVAILABLE" | "TOO_MANY_REQUESTS")) => {
                    Answer::Refused(format!("{}: {code}", self.name()))
                }
                Some(code) => Answer::Wrong(format!("{}: {code}", self.name())),
                None => Answer::Wrong(format!("{}: not what this user asked for", self.name())),
            };
        }
        if self != Self::PlaceOrder {
            return Answer::Right(None);
        }
        match serde_json::from_slice::<Value>(body)
            .ok()
            .and_then(|order| Some(order.get("id")?.as_str()?.to_owned()))
        {
            Some(id) => Answer::Right(Some(id)),
            None => Answer::Wrong(format!("{}: an order without an id", self.name())),
        }
    }
}

/// What GraphQL says went wrong, if anything, which comes with 200 all the
/// same: the code of its first error.
fn graphql_code(body: &[u8]) -> Option<String> {
    let answer: Value = serde_json::from_slice(body).ok()?;
    let code = answer.pointer("/errors/0/extensions/code")?;
    Some(code.as_str()?.to_owned())
}

/// A request for `path`, with `token` and `body` if there are any.
pub fn request(
    method: Method,
    path: &str,
    token: Option<&str>,
    body: Option<&Value>,
) -> Request<Full<Bytes>> {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header(header::HOST, "localhost");
    if let Some(token) = token {
        request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    if body.is_some() {
        request = request.header(header::CONTENT_TYPE, "application/json");
    }
    request
        .body(Full::from(body.map_or_else(String::new, Value::to_string)))
        .expect("the parts of a request are valid")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user() -> User {
        User {
            id: "u1".to_owned(),
            email: String::new(),
            password: String::new(),
            token: String::new(),
            order: "o1".to_owned(),
        }
    }

    fn judge(operation: Operation, status: u16, body: &Value) -> Answer {
        let status = StatusCode::from_u16(status).unwrap();
        operation.judge(&user(), status, body.to_string().as_bytes())
    }

    #[test]
    fn somebody_elses_data_is_a_wrong_answer() {
        let mine = json!({ "id": "o1", "customerId": "u1" });
        let theirs = json!({ "id": "o1", "customerId": "u2" });
        let another = json!({ "id": "o2", "customerId": "u1" });
        let wrong = |operation: Operation| {
            Answer::Wrong(format!(
                "{}: not what this user asked for",
                operation.name()
            ))
        };

        let read = Operation::ReadOrder;
        assert_eq!(judge(read, 200, &mine), Answer::Right(None));
        assert_eq!(judge(read, 200, &theirs), wrong(read));
        assert_eq!(judge(read, 200, &another), wrong(read));

        let me = Operation::ReadMe;
        assert_eq!(judge(me, 200, &json!({ "id": "u1" })), Answer::Right(None));
        assert_eq!(judge(me, 200, &json!({ "id": "u2" })), wrong(me));

        let sign_in = Operation::SignIn;
        let session = json!({ "userId": "u1" });
        assert_eq!(judge(sign_in, 200, &session), Answer::Right(None));
        assert_eq!(
            judge(sign_in, 200, &json!({ "userId": "u2" })),
            wrong(sign_in)
        );
    }

    #[test]
    fn a_list_holds_a_whole_page_of_the_users_own() {
        for list in [Operation::ListOrders, Operation::QueryOrders] {
            let page = |mine: usize, others: usize| {
                let item = |customer: &str| json!({ "customerId": customer });
                let items: Vec<_> = std::iter::repeat_n(item("u1"), mine)
                    .chain(std::iter::repeat_n(item("u2"), others))
                    .collect();
                json!({ "items": items })
            };

            assert_eq!(judge(list, 200, &page(PAGE, 0)), Answer::Right(None));
            for wrong in [
                page(PAGE - 1, 0),
                page(PAGE - 1, 1),
                page(PAGE, 1),
                page(0, 0),
            ] {
                assert!(
                    matches!(judge(list, 200, &wrong), Answer::Wrong(_)),
                    "{wrong}"
                );
            }
        }
    }

    #[test]
    fn an_order_that_was_placed_comes_with_its_id() {
        let place = Operation::PlaceOrder;
        let placed = json!({ "id": "o7", "customerId": "u1" });

        assert_eq!(
            judge(place, 201, &placed),
            Answer::Right(Some("o7".to_owned()))
        );
        assert!(
            matches!(judge(place, 200, &placed), Answer::Wrong(_)),
            "not created"
        );
        let nameless = json!({ "customerId": "u1" });
        assert!(matches!(judge(place, 201, &nameless), Answer::Wrong(_)));
    }

    /// A server may have too much to do, and says so with 503 or 429. Any
    /// other error is a fault.
    #[test]
    fn too_much_to_do_is_a_refusal_and_any_other_error_is_wrong() {
        let read = Operation::ReadOrder;
        let problem = |code: &str| json!({ "code": code });

        let timeout = judge(read, 503, &problem("request.timeout"));
        assert_eq!(
            timeout,
            Answer::Refused("GET /api/v1/orders/{id}: 503 request.timeout".to_owned())
        );
        assert!(matches!(
            judge(read, 429, &problem("x")),
            Answer::Refused(_)
        ));
        assert_eq!(
            judge(read, 500, &problem("internal")),
            Answer::Wrong("GET /api/v1/orders/{id}: 500 internal".to_owned())
        );
        assert_eq!(
            judge(read, 404, &Value::Null),
            Answer::Wrong("GET /api/v1/orders/{id}: 404".to_owned())
        );

        let query = Operation::QueryOrders;
        let error =
            |code: &str| json!({ "data": null, "errors": [{ "extensions": { "code": code } }] });
        for refusal in ["SERVICE_UNAVAILABLE", "TOO_MANY_REQUESTS"] {
            assert_eq!(
                judge(query, 200, &error(refusal)),
                Answer::Refused(format!("POST /graphql: {refusal}"))
            );
        }
        assert_eq!(
            judge(query, 200, &error("INTERNAL_SERVER_ERROR")),
            Answer::Wrong("POST /graphql: INTERNAL_SERVER_ERROR".to_owned())
        );

        assert!(timeout.leaves_in_doubt());
        assert!(judge(read, 503, &problem("request.server_busy")).leaves_in_doubt());
        assert!(judge(read, 500, &problem("internal")).leaves_in_doubt());
        assert!(!judge(read, 503, &problem("request.at_capacity")).leaves_in_doubt());
    }
}
