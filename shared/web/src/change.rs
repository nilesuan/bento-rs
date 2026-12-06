//! Records of changes to who may do what, as every module's API returns
//! them (ADR 0041): the same wire type for each module that records them,
//! over REST and GraphQL.

use async_graphql::{Enum, SimpleObject};
use chrono::{DateTime, Utc};
use kernel::{AppError, Author, Change, ChangeFilter, PageRequest};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Who made a change: `USER`, `SERVICE_ACCOUNT`, `SYSTEM` (startup, a
/// command such as `bento grant-role`, or a job such as a deleted user's
/// erasure) or `ANONYMOUS`, the same in JSON and GraphQL.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Enum)]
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
#[derive(Debug, Clone, Serialize, SimpleObject)]
#[serde(rename_all = "camelCase")]
#[graphql(name = "Change")]
pub struct ChangeDto {
    pub id: Uuid,
    pub changed_at: DateTime<Utc>,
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
            changed_at: change.at,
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
#[derive(Debug, Deserialize)]
pub struct ChangeQuery {
    actor: Option<Uuid>,
    principal: Option<Uuid>,
    resource: Option<String>,
    /// As sent, so that any value out of range is `page.invalid_limit`.
    limit: Option<String>,
    after: Option<String>,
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
    use kernel::{Action, Actor};
    use serde_json::json;

    use super::*;

    #[test]
    fn a_change_reads_the_same_over_rest_and_graphql() {
        let (admin, ada) = (Uuid::now_v7(), Uuid::now_v7());
        let change = Change::new(
            &Actor::user(admin),
            Action::new("access:AssignRole"),
            "urn:bento::access:role/admin",
            DateTime::from_timestamp(0, 0).expect("a time"),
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
        let system = Change::new(&Actor::system(), Action::new("a:B"), "r", Utc::now());
        let body = serde_json::to_value(ChangeDto::from(system)).expect("JSON");
        assert_eq!(body["actorKind"], "SYSTEM");
        assert_eq!(body["actorId"], json!(null));
    }
}
