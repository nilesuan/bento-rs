//! The authorization port every module uses.
//!
//! A use case describes what its caller is trying to do as an
//! [`AccessRequest`]: an [`Action`] (`orders:CancelOrder`), the resource it
//! acts on, named by a URN ([`urn()`]: `urn:bento::orders:order/0193…`), and
//! facts that policies may test, under [`ConditionKey`]s
//! (`orders:CustomerId`). The [`Authorizer`] answers.
//!
//! The access module implements the port with policies in the grammar of
//! AWS IAM, attached to roles, and denies whatever no policy allows. Each
//! module tells it which actions, resource types and condition keys exist,
//! and which policies ship with the code, in a [`ModuleAccess`].

use std::fmt;

use async_trait::async_trait;

use crate::{Actor, AppError, ErrorKind, actor::authentication_required};

/// An operation that policies allow or deny, named `<module>:<Operation>`
/// like an IAM action: `orders:CancelOrder`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Action(&'static str);

impl Action {
    pub const fn new(name: &'static str) -> Self {
        Self(name)
    }

    pub const fn name(self) -> &'static str {
        self.0
    }

    /// A request to perform this action on `resource`.
    pub fn on(self, resource: impl Into<String>) -> AccessRequest {
        AccessRequest::new(self, resource)
    }
}

impl fmt::Display for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

/// A fact about a request that a policy can test in its `Condition`, named
/// `<module>:<Name>`: `orders:CustomerId`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ConditionKey(&'static str);

impl ConditionKey {
    pub const fn new(name: &'static str) -> Self {
        Self(name)
    }

    pub const fn name(self) -> &'static str {
        self.0
    }
}

impl fmt::Display for ConditionKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

/// The application's name, the second part of every resource's name: the
/// project's name, which `cargo xtask rename` sets.
pub const APP: &str = "bento";

/// The name of a resource, a URN: `urn:<app>:<tenant>:<module>:<type>/<id>`,
/// such as `urn:bento::orders:order/0193…` (ADR 0029).
///
/// - `<app>` is [`APP`], so that names from two applications never meet.
/// - `<tenant>` is empty: no resource belongs to a tenant yet. The slot is
///   kept so that one can, without renaming every resource.
/// - `<module>` and `<type>` are a module's prefix and one of the resource
///   types it declares in its [`ModuleAccess`].
/// - `<id>` is the resource's id or name, or `*` for every resource of the
///   type: what listing and creating act on.
///
/// Policies match these names with `*` and `?` wildcards anywhere:
/// `urn:bento::orders:order/*`, `urn:bento::orders:*`.
pub fn urn(module: &str, kind: &str, id: impl fmt::Display) -> String {
    format!("urn:{APP}::{module}:{kind}/{id}")
}

/// [`urn()`] as a `&'static str`, for a name known when the code is
/// written: `kernel::urn!("orders", "order", "*")`.
#[macro_export]
macro_rules! urn {
    ($module:literal, $kind:literal, $id:literal) => {
        concat!("urn:bento::", $module, ":", $kind, "/", $id)
    };
}

/// What a use case asks the [`Authorizer`]: may the actor perform `action`
/// on `resource`, given these facts?
///
/// Resources are named by [`urn()`], such as
/// `urn:bento::orders:order/0193…`. An action on no particular resource
/// (listing, creating) names the collection: `urn:bento::orders:order/*`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessRequest {
    action: Action,
    resource: String,
    context: Vec<(ConditionKey, Vec<String>)>,
}

impl AccessRequest {
    pub fn new(action: Action, resource: impl Into<String>) -> Self {
        Self {
            action,
            resource: resource.into(),
            context: Vec::new(),
        }
    }

    /// Adds a fact for policies to test. Adding the same key again adds a
    /// value: the key becomes multivalued.
    #[must_use]
    pub fn with(mut self, key: ConditionKey, value: impl ToString) -> Self {
        let value = value.to_string();
        match self.context.iter_mut().find(|(known, _)| *known == key) {
            Some((_, values)) => values.push(value),
            None => self.context.push((key, vec![value])),
        }
        self
    }

    pub fn action(&self) -> Action {
        self.action
    }

    pub fn resource(&self) -> &str {
        &self.resource
    }

    /// Every fact, in the order they were added.
    pub fn context(&self) -> &[(ConditionKey, Vec<String>)] {
        &self.context
    }

    /// The values of `key`, if the request has it.
    pub fn values(&self, key: ConditionKey) -> Option<&[String]> {
        self.context
            .iter()
            .find(|(known, _)| *known == key)
            .map(|(_, values)| values.as_slice())
    }
}

/// The answer to an [`AccessRequest`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// A policy allows the request and none denies it.
    Allow,
    /// No policy allows the request. This is the default.
    ImplicitDeny,
    /// A policy denies the request. No other policy can allow it.
    ExplicitDeny,
}

impl Decision {
    pub fn is_allowed(self) -> bool {
        self == Self::Allow
    }
}

/// Decides what callers may do. The access module implements it with
/// IAM-style policies; `framework` gives the implementation to every module.
///
/// Implementations must allow [`Actor::system`] everything, and must deny
/// anything their policies do not allow.
#[async_trait]
pub trait Authorizer: Send + Sync {
    /// Whether `actor` may make `request`. It only answers: use cases ask
    /// with [`authorize`](Self::authorize) and the methods after it, which
    /// refuse.
    async fn decide(&self, actor: &Actor, request: &AccessRequest) -> Result<Decision, AppError>;

    /// The first of `requests` that `actor` may not make, and the decision
    /// about it, or `None` if they may make them all. It decides nothing
    /// after that one.
    ///
    /// This default decides each in turn. An implementation that reads what
    /// it decides from, such as the caller's policies, may read it once for
    /// them all, and must decide each request as [`decide`](Self::decide)
    /// would.
    async fn first_denied<'a>(
        &self,
        actor: &Actor,
        requests: &'a [AccessRequest],
    ) -> Result<Option<(&'a AccessRequest, Decision)>, AppError> {
        for request in requests {
            let decision = self.decide(actor, request).await?;
            if !decision.is_allowed() {
                return Ok(Some((request, decision)));
            }
        }
        Ok(None)
    }

    /// Told of each request of `actor`'s that a method below refuses, once,
    /// whatever the caller is told: a 401, a 403, or an error that hides
    /// what the request acts on, or that it does not exist. It does nothing
    /// by default; `framework`'s implementation counts them (ADR 0133).
    ///
    /// It is not told of a question whose answer only chooses that error,
    /// such as whether the caller may read what they may not change.
    fn record_denial(&self, _actor: &Actor, _request: &AccessRequest) {}

    /// Succeeds if `actor` may make `request`. Otherwise anonymous callers
    /// get `authentication.required` (401) and anyone else
    /// `authorization.denied` (403).
    async fn authorize(&self, actor: &Actor, request: &AccessRequest) -> Result<(), AppError> {
        match self.decide(actor, request).await? {
            Decision::Allow => Ok(()),
            decision => {
                self.record_denial(actor, request);
                Err(denied(actor, request, decision))
            }
        }
    }

    /// Succeeds if `actor` may make every one of `requests`. Otherwise it
    /// fails as [`authorize`](Self::authorize) does, for the
    /// [first that is denied](Self::first_denied). Asking about none
    /// succeeds.
    ///
    /// A list asks it about each item on the page it read, before returning
    /// the page (ADR 0071).
    async fn authorize_each(
        &self,
        actor: &Actor,
        requests: &[AccessRequest],
    ) -> Result<(), AppError> {
        match self.first_denied(actor, requests).await? {
            None => Ok(()),
            Some((request, decision)) => {
                self.record_denial(actor, request);
                Err(denied(actor, request, decision))
            }
        }
    }

    /// Like [`authorize`](Self::authorize), but a signed-in caller who is
    /// denied gets `hidden` instead of a 403. Pass the resource's not-found
    /// error, so that nobody can tell other people's data from missing data.
    async fn authorize_or_hide(
        &self,
        actor: &Actor,
        request: &AccessRequest,
        hidden: AppError,
    ) -> Result<(), AppError> {
        self.authorize(actor, request).await.map_err(|err| {
            if err.kind() == ErrorKind::Forbidden {
                hidden
            } else {
                err
            }
        })
    }

    /// For changing someone's data. Like
    /// [`authorize_or_hide`](Self::authorize_or_hide), except that a caller
    /// who may make `read` (reading the same resource) is told they may not
    /// make `request` (403) instead of getting `hidden`: they can already
    /// see that it exists. Pass `None` for `read` when the resource does not
    /// exist.
    ///
    /// Support staff who may read an order but not cancel it get a 403; to
    /// other customers the order does not exist.
    async fn authorize_or_hide_unless_readable(
        &self,
        actor: &Actor,
        request: &AccessRequest,
        read: Option<&AccessRequest>,
        hidden: AppError,
    ) -> Result<(), AppError> {
        let decision = self.decide(actor, request).await?;
        if decision.is_allowed() {
            return Ok(());
        }
        self.record_denial(actor, request);
        let may_read = match read {
            Some(read) => self.decide(actor, read).await?.is_allowed(),
            None => false,
        };
        Err(if may_read || actor.is_anonymous() {
            denied(actor, request, decision)
        } else {
            hidden
        })
    }
}

/// The error for a request that was not allowed: `authentication.required`
/// (401) for anonymous callers, `authorization.denied` (403) for others.
/// Only the [`Authorizer`]'s methods make it, each once it has
/// [recorded](Authorizer::record_denial) the denial.
fn denied(actor: &Actor, request: &AccessRequest, decision: Decision) -> AppError {
    if actor.is_anonymous() {
        return authentication_required();
    }
    let reason = match decision {
        Decision::ExplicitDeny => "a policy denies it",
        Decision::Allow | Decision::ImplicitDeny => "no policy allows it",
    };
    AppError::forbidden(
        "authorization.denied",
        format!(
            "you may not perform {} on {}: {reason}",
            request.action(),
            request.resource()
        ),
    )
}

/// A policy that ships with the code, like an AWS managed policy. The access
/// module installs it at startup and keeps it in step with the code; nobody
/// can change or delete it through the API.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuiltInPolicy {
    pub name: &'static str,
    pub description: &'static str,
    /// The policy document: JSON in the IAM grammar (docs/architecture.md#security).
    pub document: &'static str,
    /// The roles it is attached to when it is first installed. Admins may
    /// detach it later; it then stays detached.
    pub attach_to: &'static [&'static str],
}

/// What a module tells the access module about itself: the actions its use
/// cases ask about, the resource types and condition keys their requests
/// carry, and the policies it ships. Policies are checked against these
/// names, so a typo is an error rather than a silently useless statement.
#[derive(Debug, Clone, Copy)]
pub struct ModuleAccess {
    /// The prefix of its actions and keys, and the `<module>` in its
    /// resources' names: `orders`.
    pub module: &'static str,
    pub actions: &'static [Action],
    /// The `<type>` in its resources' names ([`urn()`]): `order`.
    pub resource_types: &'static [&'static str],
    pub condition_keys: &'static [ConditionKey],
    pub policies: &'static [BuiltInPolicy],
    /// The revision of `policies`, 1 for a new module's: it goes up by one
    /// whenever one of them is added, changed or retired. Each stored policy
    /// records the revision that wrote it, and an older build, during a
    /// rollout or after a rollback, leaves what a later revision wrote as it
    /// is (ADR 0040). So a policy that moves here from another module needs a
    /// revision no lower than that one's, and a higher one if it changes too.
    pub revision: u32,
    /// The built-in policies that the module no longer ships, by name, never
    /// to be reused: the access module detaches and deletes them at startup
    /// (ADR 0032).
    pub retired_policies: &'static [&'static str],
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use uuid::Uuid;

    use super::*;

    const CANCEL_ORDER: Action = Action::new("orders:CancelOrder");
    const CUSTOMER_ID: ConditionKey = ConditionKey::new("orders:CustomerId");

    #[test]
    fn resources_are_named_by_urns_in_the_app_without_a_tenant() {
        let id = Uuid::nil();

        assert_eq!(
            urn("orders", "order", id),
            "urn:bento::orders:order/00000000-0000-0000-0000-000000000000"
        );
        assert_eq!(
            crate::urn!("orders", "order", "*"),
            urn("orders", "order", "*"),
            "the macro spells the app as APP does: a rename changes both"
        );
    }

    struct Answer(Decision);

    #[async_trait]
    impl Authorizer for Answer {
        async fn decide(&self, _: &Actor, _: &AccessRequest) -> Result<Decision, AppError> {
            Ok(self.0)
        }
    }

    fn not_found() -> AppError {
        AppError::not_found("orders.not_found", "order not found")
    }

    #[test]
    fn requests_collect_facts_by_key() {
        let request = CANCEL_ORDER
            .on("urn:bento::orders:order/1")
            .with(CUSTOMER_ID, "a")
            .with(CUSTOMER_ID, "b");

        assert_eq!(request.action(), CANCEL_ORDER);
        assert_eq!(request.resource(), "urn:bento::orders:order/1");
        assert_eq!(
            request.values(CUSTOMER_ID),
            Some(&["a".to_owned(), "b".to_owned()][..])
        );
        assert_eq!(request.values(ConditionKey::new("orders:Status")), None);
    }

    #[tokio::test]
    async fn anonymous_callers_must_sign_in_and_users_are_denied() {
        let request = CANCEL_ORDER.on("urn:bento::orders:order/1");
        let user = Actor::user(Uuid::now_v7());

        let anonymous = Answer(Decision::ImplicitDeny)
            .authorize(&Actor::anonymous(), &request)
            .await
            .unwrap_err();
        assert_eq!(anonymous.code(), "authentication.required");

        let implicit = Answer(Decision::ImplicitDeny)
            .authorize(&user, &request)
            .await
            .unwrap_err();
        assert_eq!(implicit.kind(), ErrorKind::Forbidden);
        assert_eq!(implicit.code(), "authorization.denied");
        assert!(implicit.message().contains("no policy allows it"));

        let explicit = Answer(Decision::ExplicitDeny)
            .authorize(&user, &request)
            .await
            .unwrap_err();
        assert!(explicit.message().contains("a policy denies it"));

        assert!(
            Answer(Decision::Allow)
                .authorize(&user, &request)
                .await
                .is_ok()
        );
    }

    /// Allows reading orders and nothing else.
    struct ReadOnly;

    #[async_trait]
    impl Authorizer for ReadOnly {
        async fn decide(&self, _: &Actor, request: &AccessRequest) -> Result<Decision, AppError> {
            Ok(if request.action() == GET_ORDER {
                Decision::Allow
            } else {
                Decision::ImplicitDeny
            })
        }
    }

    const GET_ORDER: Action = Action::new("orders:GetOrder");

    #[tokio::test]
    async fn readers_are_told_no_and_everyone_else_gets_the_hidden_error() {
        let cancel = CANCEL_ORDER.on("urn:bento::orders:order/1");
        let read = GET_ORDER.on("urn:bento::orders:order/1");
        let user = Actor::user(Uuid::now_v7());

        let reader = ReadOnly
            .authorize_or_hide_unless_readable(&user, &cancel, Some(&read), not_found())
            .await
            .unwrap_err();
        assert_eq!(reader.code(), "authorization.denied");

        let stranger = Answer(Decision::ImplicitDeny)
            .authorize_or_hide_unless_readable(&user, &cancel, Some(&read), not_found())
            .await
            .unwrap_err();
        assert_eq!(stranger.code(), "orders.not_found");

        let missing = ReadOnly
            .authorize_or_hide_unless_readable(&user, &cancel, None, not_found())
            .await
            .unwrap_err();
        assert_eq!(missing.code(), "orders.not_found");

        let anonymous = Answer(Decision::ImplicitDeny)
            .authorize_or_hide_unless_readable(&Actor::anonymous(), &cancel, None, not_found())
            .await
            .unwrap_err();
        assert_eq!(anonymous.code(), "authentication.required");

        assert!(
            Answer(Decision::Allow)
                .authorize_or_hide_unless_readable(&user, &cancel, None, not_found())
                .await
                .is_ok()
        );
    }

    /// Allows reading orders and nothing else, and records what it is asked
    /// and what it is told was denied, to whom.
    #[derive(Default)]
    struct Recording {
        asked: Mutex<Vec<AccessRequest>>,
        denied: Mutex<Vec<(Actor, AccessRequest)>>,
    }

    impl Recording {
        fn asked(&self) -> Vec<AccessRequest> {
            self.asked.lock().unwrap().clone()
        }

        /// The denials recorded since this was last called.
        fn denied(&self) -> Vec<(Actor, AccessRequest)> {
            std::mem::take(&mut *self.denied.lock().unwrap())
        }
    }

    #[async_trait]
    impl Authorizer for Recording {
        async fn decide(
            &self,
            actor: &Actor,
            request: &AccessRequest,
        ) -> Result<Decision, AppError> {
            self.asked.lock().unwrap().push(request.clone());
            ReadOnly.decide(actor, request).await
        }

        fn record_denial(&self, actor: &Actor, request: &AccessRequest) {
            let denial = (actor.clone(), request.clone());
            self.denied.lock().unwrap().push(denial);
        }
    }

    #[tokio::test]
    async fn each_request_is_asked_in_turn_until_one_is_refused() {
        let read = |customer: &str| {
            GET_ORDER
                .on("urn:bento::orders:order/*")
                .with(CUSTOMER_ID, customer)
        };
        let cancel = CANCEL_ORDER.on("urn:bento::orders:order/*");
        let user = Actor::user(Uuid::now_v7());

        let reads = Recording::default();
        reads
            .authorize_each(&user, &[read("a"), read("b")])
            .await
            .unwrap();
        assert_eq!(reads.asked(), [read("a"), read("b")]);

        let refused = Recording::default();
        let err = refused
            .authorize_each(&user, &[read("a"), cancel.clone(), read("b")])
            .await
            .unwrap_err();
        assert_eq!(err.code(), "authorization.denied");
        assert!(
            err.message()
                .contains("orders:CancelOrder on urn:bento::orders:order/*"),
            "it names the refused request: {}",
            err.message()
        );
        assert_eq!(
            refused.asked(),
            [read("a"), cancel.clone()],
            "nothing after it"
        );

        let anonymous = ReadOnly
            .authorize_each(&Actor::anonymous(), &[cancel])
            .await
            .unwrap_err();
        assert_eq!(anonymous.code(), "authentication.required");
        let none = Recording::default();
        none.authorize_each(&user, &[]).await.unwrap();
        assert!(none.asked().is_empty());
        assert_eq!(none.denied(), []);
    }

    #[tokio::test]
    async fn each_denial_is_recorded_once_whatever_the_caller_is_told() {
        let order = |action: Action, id: u8| action.on(format!("urn:bento::orders:order/{id}"));
        let (read, cancel) = (order(GET_ORDER, 1), order(CANCEL_ORDER, 1));
        // What it denies, asked only to choose the error.
        let hidden = order(CANCEL_ORDER, 2);
        let orders = Recording::default();

        for actor in [
            Actor::user(Uuid::now_v7()),
            Actor::service_account(Uuid::now_v7()),
            Actor::anonymous(),
        ] {
            let once = [(actor.clone(), cancel.clone())];
            orders.authorize(&actor, &read).await.unwrap();
            orders.authorize(&actor, &cancel).await.unwrap_err();
            assert_eq!(orders.denied(), once, "a 401 or a 403");
            orders
                .authorize_each(&actor, &[read.clone(), cancel.clone(), hidden.clone()])
                .await
                .unwrap_err();
            assert_eq!(orders.denied(), once, "one item of a page");
            orders
                .authorize_or_hide(&actor, &cancel, not_found())
                .await
                .unwrap_err();
            assert_eq!(orders.denied(), once, "someone else's");
            for may_read in [Some(&read), Some(&hidden), None] {
                orders
                    .authorize_or_hide_unless_readable(&actor, &cancel, may_read, not_found())
                    .await
                    .unwrap_err();
                assert_eq!(orders.denied(), once, "{may_read:?} is no denial");
            }
            let decision = orders.decide(&actor, &cancel).await.unwrap();
            assert_eq!(decision, Decision::ImplicitDeny);
            assert_eq!(orders.denied(), [], "a question refuses nothing");
        }
    }

    #[tokio::test]
    async fn hiding_turns_a_403_into_the_given_error_but_keeps_a_401() {
        let request = CANCEL_ORDER.on("urn:bento::orders:order/1");
        let deny = Answer(Decision::ImplicitDeny);

        let user = deny
            .authorize_or_hide(&Actor::user(Uuid::now_v7()), &request, not_found())
            .await
            .unwrap_err();
        assert_eq!(user.code(), "orders.not_found");

        let anonymous = deny
            .authorize_or_hide(&Actor::anonymous(), &request, not_found())
            .await
            .unwrap_err();
        assert_eq!(anonymous.code(), "authentication.required");
    }
}
