//! Records of changes to who may do what, as every module's API returns
//! them (ADR 0041): the same wire type for each module that records them,
//! over REST and GraphQL.

use async_graphql::{Enum, SimpleObject};
use kernel::{AppError, Author, Change, ChangeFilter, PageRequest};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use crate::DateTime;

/// Who made a change: `USER`, `SERVICE_ACCOUNT`, `SYSTEM` (startup, a
/// command such as `bento grant-role`, or a job such as a deleted user's
/// erasure) or `ANONYMOUS`, the same in JSON and GraphQL.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Enum, ToSchema)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[graphql(name = "ChangeActorKind")]
pub enum ActorKindDto {
    Anonymous,
    User,
    ServiceAccount,
    System,
}

/// A change to who may do what: who made it, which action, on what, and
/// when. Kept for good: nothing changes or deletes one.
#[derive(Debug, Clone, Serialize, SimpleObject, ToSchema)]
#[serde(rename_all = "camelCase")]
#[graphql(name = "Change")]
pub struct ChangeDto {
    pub id: Uuid,
    pub changed_at: DateTime,
    pub actor_kind: ActorKindDto,
    /// The user or service account that made it: null for the system and
    /// for anonymous callers.
    pub actor_id: Option<Uuid>,
    /// The action, as policies name it: `access:AssignRole`.
    pub action: String,
    /// What it acted on: `urn:bento::access:role/admin`.
    pub resource: String,
    /// The other resource it linked or unlinked, if any: the policy attached
    /// to a role, the client secret created.
    pub related: Option<String>,
    /// The user or service account it gave something to or took something
    /// from, if any.
    pub principal_id: Option<Uuid>,
}

impl From<Change> for ChangeDto {
    fn from(change: Change) -> Self {
        let actor_kind = match change.by {
            Author::Anonymous => ActorKindDto::Anonymous,
            Author::User(_) => ActorKindDto::User,
            Author::ServiceAccount(_) => ActorKindDto::ServiceAccount,
            Author::System => ActorKindDto::System,
        };
        Self {
            id: change.id,
            changed_at: change.at.into(),
            actor_kind,
            actor_id: change.by.id(),
            action: change.action,
            resource: change.resource,
            related: change.related,
            principal_id: change.principal,
        }
    }
}

/// The query of a REST list of changes:
/// `?actor=<id>&principal=<id>&resource=<urn>&limit&after&before`. An id
/// that is not a UUID gets the standard 400.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ChangeQuery {
    /// Only the changes that this user or service account made.
    actor: Option<Uuid>,
    /// Only the changes that gave something to this user or service
    /// account, or took something from them.
    principal: Option<Uuid>,
    /// Only the changes to this resource, by its URN.
    resource: Option<String>,
    /// How many changes a page holds.
    // Read as sent, so that any value out of range is `page.invalid_limit`.
    #[param(value_type = u32, required = false, minimum = 1, maximum = 100, default = 20)]
    limit: Option<String>,
    /// The `nextCursor` of the page before the one wanted.
    after: Option<String>,
    /// The `previousCursor` of the page after the one wanted.
    before: Option<String>,
}

impl ChangeQuery {
    /// Which changes the query lists.
    pub fn filter(&self) -> ChangeFilter {
        ChangeFilter {
            actor: self.actor,
            principal: self.principal,
            resource: self.resource.clone(),
        }
    }

    /// Which page of them.
    pub fn page(&self) -> Result<PageRequest, AppError> {
        PageRequest::new(
            self.limit.as_deref(),
            self.after.as_deref(),
            self.before.as_deref(),
        )
    }
}

#[cfg(test)]
mod tests {
    use async_graphql::{EmptyMutation, EmptySubscription, Object, Schema};
    use kernel::{Action, Actor, Timestamp};
    use serde_json::json;

    use super::*;

    /// Times of a change at 2026-12-09T09:48:11Z, plus the nanoseconds, as
    /// REST and GraphQL write them: REST with `Z`, GraphQL with `+00:00`,
    /// each with the fewest of 0, 3, 6 or 9 digits that hold the time.
    /// Clients may compare the text, so a new time type writes it the same
    /// (#114).
    const TIMES: [(u32, &str, &str); 4] = [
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
    ];

    fn change_at(nanos: u32) -> ChangeDto {
        let at = Timestamp::from_timestamp(1_796_809_691, nanos).expect("a time");
        Change::new(&Actor::system(), Action::new("a:B"), "r", at).into()
    }

    struct Query(Vec<ChangeDto>);

    #[Object]
    impl Query {
        async fn changes(&self) -> Vec<ChangeDto> {
            self.0.clone()
        }
    }

    #[test]
    fn rest_writes_a_time_as_it_always_has() {
        for (nanos, rest, _) in TIMES {
            let body = serde_json::to_value(change_at(nanos)).expect("JSON");

            assert_eq!(body["changedAt"], rest);
        }
    }

    #[tokio::test]
    async fn graphql_writes_a_time_and_describes_its_type_as_it_always_has() {
        let changes = TIMES.map(|(nanos, ..)| change_at(nanos)).to_vec();
        let schema = Schema::new(Query(changes), EmptyMutation, EmptySubscription);

        let response = schema
            .execute(
                r#"{ changes { changedAt } __type(name: "DateTime") { description specifiedByURL } }"#,
            )
            .await;

        assert!(response.errors.is_empty(), "{:?}", response.errors);
        assert_eq!(
            serde_json::to_value(&response.data).expect("JSON"),
            json!({
                "changes": TIMES.map(|(.., graphql)| json!({ "changedAt": graphql })),
                "__type": {
                    "description": "Implement the DateTime<Utc> scalar\n\nThe input/output is a string in RFC3339 format.",
                    "specifiedByURL": "https://datatracker.ietf.org/doc/html/rfc3339",
                },
            })
        );
    }

    #[test]
    fn a_change_reads_the_same_over_rest_and_graphql() {
        let (admin, ada) = (Uuid::now_v7(), Uuid::now_v7());
        let change = Change::new(
            &Actor::user(admin),
            Action::new("access:AssignRole"),
            "urn:bento::access:role/admin",
            Timestamp::from_timestamp(0, 0).expect("a time"),
        )
        .principal(ada);
        let id = change.id;

        let body = serde_json::to_value(ChangeDto::from(change)).expect("JSON");

        assert_eq!(
            body,
            json!({
                "id": id,
                "changedAt": "1970-01-01T00:00:00Z",
                "actorKind": "USER",
                "actorId": admin,
                "action": "access:AssignRole",
                "resource": "urn:bento::access:role/admin",
                "related": null,
                "principalId": ada,
            })
        );
        let system = Change::new(&Actor::system(), Action::new("a:B"), "r", Timestamp::now());
        let body = serde_json::to_value(ChangeDto::from(system)).expect("JSON");
        assert_eq!(body["actorKind"], "SYSTEM");
        assert_eq!(body["actorId"], json!(null));
    }
}
