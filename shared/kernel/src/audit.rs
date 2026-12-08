//! Records of changes to who may do what (ADR 0041).
//!
//! A module that changes what callers may do, such as access, which keeps
//! policies, roles and groups, or identity, which keeps service accounts
//! and their client secrets, records each change as a [`Change`]: who made
//! it, which action, on which resource, and when. It writes the record in
//! the transaction of the change, in its own schema, so that neither exists
//! without the other; nothing ever updates or deletes one. Admins read them
//! a page at a time, newest first, narrowed by a [`ChangeFilter`]: each
//! module's own, or every module's in one list, which the audit module
//! merges from each module's [`ChangeRecords`] (ADR 0047).

use std::fmt;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::{AccessRequest, Action, Actor, AppError, Page, PageRequest, TimeAndId};

/// Who made a change: the actor of the request, without its address.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Author {
    /// A caller without an access token, which only a policy on `anonymous`
    /// can let change anything.
    Anonymous,
    User(Uuid),
    ServiceAccount(Uuid),
    /// The server itself: installing the built-ins at startup, a command
    /// such as `bento grant-role`, or a job, such as the erasure of a
    /// deleted user's data.
    System,
}

impl Author {
    /// Who `actor` is.
    pub fn of(actor: &Actor) -> Self {
        if let Some(id) = actor.user_id() {
            Self::User(id)
        } else if let Some(id) = actor.service_account_id() {
            Self::ServiceAccount(id)
        } else if actor.is_system() {
            Self::System
        } else {
            Self::Anonymous
        }
    }

    /// `anonymous`, `user`, `service_account` or `system`: how adapters
    /// store the kind.
    pub fn kind(self) -> &'static str {
        match self {
            Self::Anonymous => "anonymous",
            Self::User(_) => "user",
            Self::ServiceAccount(_) => "service_account",
            Self::System => "system",
        }
    }

    /// The user's or the service account's id: `None` for the others.
    pub fn id(self) -> Option<Uuid> {
        match self {
            Self::User(id) | Self::ServiceAccount(id) => Some(id),
            Self::Anonymous | Self::System => None,
        }
    }

    /// The author an adapter stored as [`kind`](Self::kind) and
    /// [`id`](Self::id), or `None` if they do not make one.
    pub fn from_parts(kind: &str, id: Option<Uuid>) -> Option<Self> {
        match (kind, id) {
            ("anonymous", None) => Some(Self::Anonymous),
            ("user", Some(id)) => Some(Self::User(id)),
            ("service_account", Some(id)) => Some(Self::ServiceAccount(id)),
            ("system", None) => Some(Self::System),
            _ => None,
        }
    }
}

impl fmt::Display for Author {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.id() {
            Some(id) => write!(f, "{} {id}", self.kind()),
            None => f.write_str(self.kind()),
        }
    }
}

/// A change, as a module records it: to who may do what (ADR 0041), or
/// another admin action, such as setting a rollout (ADR 0049).
///
/// It holds ids and resource names, never a secret: a client secret is
/// named by its id, never by its value. A policy, role or group is named by
/// what an admin called it, and a policy's name may be an email address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    /// A version 7 UUID, made with the record.
    pub id: Uuid,
    /// When the change was made.
    pub at: DateTime<Utc>,
    pub by: Author,
    /// The action the use case asked the authorizer about, such as
    /// `access:AssignRole`.
    pub action: String,
    /// What the action acted on, as the use case named it to the
    /// authorizer: `urn:bento::access:role/admin`. A resource that the
    /// change created is named by its own URN, not its collection's.
    pub resource: String,
    /// The other resource the change linked or unlinked, if any: the policy
    /// attached to a role, the group given a role, the client secret made.
    pub related: Option<String>,
    /// The user or service account the change gave something to or took
    /// something from, if any: the principal given a role, or added to a
    /// group, or whose client secret was revoked.
    pub principal: Option<Uuid>,
}

impl Change {
    /// `actor` did `action` on `resource` at `at`. Name the other resource
    /// and the principal, if any, with [`related`](Self::related) and
    /// [`principal`](Self::principal).
    pub fn new(
        actor: &Actor,
        action: Action,
        resource: impl Into<String>,
        at: DateTime<Utc>,
    ) -> Self {
        Self {
            id: Uuid::now_v7(),
            at,
            by: Author::of(actor),
            action: action.name().to_owned(),
            resource: resource.into(),
            related: None,
            principal: None,
        }
    }

    /// The same change, linking or unlinking `resource` too.
    #[must_use]
    pub fn related(mut self, resource: impl Into<String>) -> Self {
        self.related = Some(resource.into());
        self
    }

    /// The same change, giving to or taking from the principal `id`.
    #[must_use]
    pub fn principal(mut self, id: Uuid) -> Self {
        self.principal = Some(id);
        self
    }

    /// A change's place in the list, newest first: when it was made, then
    /// its id. Both adapters of a module page with it.
    pub fn sort_key(change: &Self) -> TimeAndId {
        TimeAndId::new(change.at, change.id)
    }

    /// Records the change as a `tracing` event too, once it is saved, so
    /// that a log backend that the database's owner cannot edit keeps a
    /// copy. Ids and resource names only.
    pub fn trace(&self) {
        tracing::info!(
            change.id = %self.id,
            actor.kind = self.by.kind(),
            actor.id = self.by.id().map(tracing::field::display),
            action = %self.action,
            resource = %self.resource,
            related = self.related.as_deref(),
            principal.id = self.principal.map(tracing::field::display),
            "change recorded"
        );
    }
}

/// Which changes to list: those that match every filter given. Each one
/// that is set narrows the list; none lists every change.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChangeFilter {
    /// Made by this user or service account.
    pub actor: Option<Uuid>,
    /// Given to or taken from this user or service account.
    pub principal: Option<Uuid>,
    /// On this resource, or linking it: a role's changes and the policies
    /// attached to it, a policy's changes and where it was attached.
    pub resource: Option<String>,
}

impl ChangeFilter {
    /// Whether `change` is one this filter lists: what an adapter in memory
    /// checks, as Postgres does in its `WHERE`.
    pub fn matches(&self, change: &Change) -> bool {
        self.actor.is_none_or(|actor| change.by.id() == Some(actor))
            && self
                .principal
                .is_none_or(|principal| change.principal == Some(principal))
            && self.resource.as_deref().is_none_or(|resource| {
                change.resource == resource || change.related.as_deref() == Some(resource)
            })
    }
}

/// A module's records of changes, as the admins' one list of every
/// module's reads them (ADR 0047). Each module that records changes
/// implements it in its application layer, over its own records, and
/// `server` gives every implementation to the audit module, which merges
/// their pages with [`PageRequest::merge`].
///
/// It takes no actor: the audit module has asked the authorizer whether
/// its caller may list every module's changes, and what
/// [`own_list`](Self::own_list) names, and a call between modules carries
/// none.
#[async_trait]
pub trait ChangeRecords: Send + Sync {
    /// The module's records that `filter` lists, the newest first: the page
    /// that `page` asks for, as the module's own list would return it.
    async fn list_changes(
        &self,
        filter: &ChangeFilter,
        page: &PageRequest,
    ) -> Result<Page<Change>, AppError>;

    /// What the module's own list of these records asks the authorizer, if
    /// the module has one. The one list asks it too, so that a caller whom
    /// a policy denies that list, even one it allows `*`, is refused the one
    /// list as well. A module with no list of its own names none.
    fn own_list(&self) -> Option<AccessRequest> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ASSIGN_ROLE: Action = Action::new("access:AssignRole");

    fn now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-12-06T09:00:00Z")
            .expect("a valid time")
            .to_utc()
    }

    #[test]
    fn names_who_made_it_without_their_address() {
        let id = Uuid::now_v7();
        let ip = "203.0.113.7".parse().expect("an address");

        assert_eq!(
            Author::of(&Actor::user(id).with_source_ip(ip)),
            Author::User(id)
        );
        assert_eq!(
            Author::of(&Actor::service_account(id)),
            Author::ServiceAccount(id)
        );
        assert_eq!(Author::of(&Actor::system()), Author::System);
        assert_eq!(Author::of(&Actor::anonymous()), Author::Anonymous);
        for author in [
            Author::User(id),
            Author::ServiceAccount(id),
            Author::System,
            Author::Anonymous,
        ] {
            assert_eq!(Author::from_parts(author.kind(), author.id()), Some(author));
        }
        assert_eq!(Author::from_parts("user", None), None);
        assert_eq!(Author::from_parts("system", Some(id)), None);
        assert_eq!(Author::from_parts("robot", Some(id)), None);
        assert_eq!(Author::User(id).to_string(), format!("user {id}"));
    }

    #[test]
    fn a_change_says_who_did_what_on_what_and_when() {
        let (admin, ada) = (Uuid::now_v7(), Uuid::now_v7());

        let change = Change::new(
            &Actor::user(admin),
            ASSIGN_ROLE,
            "urn:bento::access:role/admin",
            now(),
        )
        .principal(ada);

        assert_eq!(change.id.get_version_num(), 7);
        assert_eq!(change.at, now());
        assert_eq!(change.by, Author::User(admin));
        assert_eq!(change.action, "access:AssignRole");
        assert_eq!(change.resource, "urn:bento::access:role/admin");
        assert_eq!(change.related, None);
        assert_eq!(change.principal, Some(ada));
        assert_eq!(
            Change::sort_key(&change),
            TimeAndId::new(change.at, change.id)
        );
    }

    #[test]
    fn a_filter_lists_what_matches_every_part_it_sets() {
        let (admin, ada) = (Uuid::now_v7(), Uuid::now_v7());
        let change = Change::new(
            &Actor::user(admin),
            Action::new("access:AttachUserPolicy"),
            format!("urn:bento::users:user/{ada}"),
            now(),
        )
        .related("urn:bento::access:policy/Billing")
        .principal(ada);
        let filter = |actor, principal, resource: Option<&str>| ChangeFilter {
            actor,
            principal,
            resource: resource.map(ToOwned::to_owned),
        };

        for (matching, filter) in [
            (true, ChangeFilter::default()),
            (true, filter(Some(admin), None, None)),
            (false, filter(Some(ada), None, None)),
            (true, filter(None, Some(ada), None)),
            (false, filter(None, Some(admin), None)),
            (
                true,
                filter(None, None, Some("urn:bento::access:policy/Billing")),
            ),
            (true, filter(None, None, Some(&change.resource))),
            (
                false,
                filter(None, None, Some("urn:bento::access:policy/*")),
            ),
            (
                true,
                filter(Some(admin), Some(ada), Some(&change.resource.clone())),
            ),
            (
                false,
                filter(Some(admin), Some(admin), Some(&change.resource.clone())),
            ),
        ] {
            assert_eq!(filter.matches(&change), matching, "{filter:?}");
        }
        let by_system = Change::new(&Actor::system(), ASSIGN_ROLE, "r", now());
        assert!(!filter(Some(admin), None, None).matches(&by_system));
    }
}
