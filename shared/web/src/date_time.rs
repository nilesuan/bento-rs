//! The type of a DTO's time: a [`Timestamp`] that GraphQL calls
//! `DateTime`, with the text both APIs have always written (ADR 0058).

use async_graphql::{InputValueError, InputValueResult, Scalar, ScalarType, Value};
use kernel::{SecondsFormat, Timestamp};
use serde::{Deserialize, Serialize};
use utoipa::{
    PartialSchema, ToSchema,
    openapi::{KnownFormat, ObjectBuilder, RefOr, Schema, SchemaFormat, Type},
};

/// A time in a DTO. REST writes RFC 3339 with `Z`, and GraphQL with
/// `+00:00`, each with the fewest of 0, 3, 6 or 9 fractional digits that
/// hold the time: `2026-12-09T09:48:11.120Z` and
/// `2026-12-09T09:48:11.120+00:00`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DateTime(pub Timestamp);

/// In the OpenAPI document, a string in RFC 3339's `date-time` format, as
/// REST writes it.
impl PartialSchema for DateTime {
    fn schema() -> RefOr<Schema> {
        ObjectBuilder::new()
            .schema_type(Type::String)
            .format(Some(SchemaFormat::KnownFormat(KnownFormat::DateTime)))
            .description(Some(
                "A time in UTC, in RFC 3339 with `Z`, with 0, 3, 6 or 9 fractional digits: \
                 `2026-12-09T09:48:11.120Z`.",
            ))
            .into()
    }
}

impl ToSchema for DateTime {}

impl From<Timestamp> for DateTime {
    fn from(at: Timestamp) -> Self {
        Self(at)
    }
}

impl From<DateTime> for Timestamp {
    fn from(at: DateTime) -> Self {
        at.0
    }
}

// The description and the URL are those of async-graphql's scalar for
// chrono, which the schema has always declared: the snapshot holds them byte
// for byte, and introspection shows the URL. rustdoc reads `<Utc>` as an HTML
// tag that is never closed, but backticks would change the description.
#[allow(rustdoc::invalid_html_tags)]
/// Implement the DateTime<Utc> scalar
///
/// The input/output is a string in RFC3339 format.
#[Scalar(
    name = "DateTime",
    specified_by_url = "https://datatracker.ietf.org/doc/html/rfc3339"
)]
impl ScalarType for DateTime {
    fn parse(value: Value) -> InputValueResult<Self> {
        match &value {
            Value::String(text) => Ok(Self(text.parse()?)),
            _ => Err(InputValueError::expected_type(value)),
        }
    }

    fn to_value(&self) -> Value {
        Value::String(self.0.to_rfc3339_opts(SecondsFormat::AutoSi, false))
    }
}

#[cfg(test)]
mod tests {
    use async_graphql::{EmptyMutation, EmptySubscription, Object, Schema};
    use serde_json::json;

    use super::*;

    /// Times after 2026-12-09T09:48:11Z, with the text that chrono's types
    /// wrote: those of `change.rs`'s tests, 0, 120 ms, 123,450 µs and 123,456
    /// µs, and one of nine digits, 123,456,789 ns.
    const TIMES: [(u32, &str, &str); 5] = [
        (0, "2026-12-09T09:48:11Z", "2026-12-09T09:48:11+00:00"),
        (
            120_000_000,
            "2026-12-09T09:48:11.120Z",
            "2026-12-09T09:48:11.120+00:00",
        ),
        (
            123_450_000,
            "2026-12-09T09:48:11.123450Z",
            "2026-12-09T09:48:11.123450+00:00",
        ),
        (
            123_456_000,
            "2026-12-09T09:48:11.123456Z",
            "2026-12-09T09:48:11.123456+00:00",
        ),
        (
            123_456_789,
            "2026-12-09T09:48:11.123456789Z",
            "2026-12-09T09:48:11.123456789+00:00",
        ),
    ];

    fn at(nanos: u32) -> DateTime {
        Timestamp::from_timestamp(1_796_809_691, nanos)
            .expect("a time")
            .into()
    }

    struct Query;

    #[Object]
    impl Query {
        async fn times(&self) -> Vec<DateTime> {
            TIMES.map(|(nanos, ..)| at(nanos)).to_vec()
        }

        async fn echo(&self, at: DateTime) -> DateTime {
            at
        }
    }

    #[test]
    fn rest_writes_a_time_as_chronos_did() {
        for (nanos, rest, _) in TIMES {
            assert_eq!(serde_json::to_value(at(nanos)).expect("JSON"), rest);
            let read: DateTime = serde_json::from_value(json!(rest)).expect("a time");
            assert_eq!(read, at(nanos));
        }
    }

    #[tokio::test]
    async fn graphql_writes_a_time_and_describes_its_type_as_chronos_did() {
        let schema = Schema::new(Query, EmptyMutation, EmptySubscription);

        let response = schema
            .execute(
                r#"{ times __type(name: "DateTime") { description specifiedByURL } echo(at: "2026-12-09T10:48:11.120+01:00") }"#,
            )
            .await;

        assert!(response.errors.is_empty(), "{:?}", response.errors);
        assert_eq!(
            serde_json::to_value(&response.data).expect("JSON"),
            json!({
                "times": TIMES.map(|(.., graphql)| graphql),
                "__type": {
                    "description": "Implement the DateTime<Utc> scalar\n\nThe input/output is a string in RFC3339 format.",
                    "specifiedByURL": "https://datatracker.ietf.org/doc/html/rfc3339",
                },
                "echo": "2026-12-09T09:48:11.120+00:00",
            })
        );
    }

    #[tokio::test]
    async fn graphql_refuses_what_is_not_a_time() {
        let schema = Schema::new(Query, EmptyMutation, EmptySubscription);

        for argument in [r#""2026-12-09""#, "1796809691"] {
            let response = schema.execute(format!("{{ echo(at: {argument}) }}")).await;

            assert_eq!(response.errors.len(), 1, "{argument}");
        }
    }

    mod properties {
        use proptest::prelude::*;

        use super::*;

        /// Any time in the range, with fractions of 0, 3 and 9 digits.
        fn any_time() -> impl Strategy<Value = DateTime> {
            let nanos = prop_oneof![
                Just(0),
                (0..1_000_u32).prop_map(|millis| millis * 1_000_000),
                0..1_000_000_000_u32,
            ];
            (
                Timestamp::MIN.timestamp()..=Timestamp::MAX.timestamp(),
                nanos,
            )
                .prop_map(|(seconds, nanos)| {
                    Timestamp::from_timestamp(seconds, nanos)
                        .expect("a time in range")
                        .into()
                })
        }

        proptest! {
            #[test]
            fn graphql_reads_any_string_without_panicking(
                text in prop::collection::vec(any::<char>(), 0..40).prop_map(String::from_iter),
            ) {
                let _ = DateTime::parse(Value::String(text));
            }

            #[test]
            fn graphql_and_rest_read_back_every_time_they_write(at in any_time()) {
                let graphql = DateTime::parse(at.to_value());
                let rest: DateTime =
                    serde_json::from_value(serde_json::to_value(at).unwrap()).unwrap();

                prop_assert_eq!(graphql.ok(), Some(at));
                prop_assert_eq!(rest, at);
            }
        }
    }
}
