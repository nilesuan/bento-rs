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

use std::{
    cmp::Ordering,
    fmt,
    hash::{Hash, Hasher},
    slice,
};

use async_trait::async_trait;

use crate::{Actor, AppError, ErrorKind, actor::authentication_required};

/// An operation that policies allow or deny, named `<module>:<Operation>`
/// like an IAM action: `orders:CancelOrder`.
///
/// Its name is what it is: two of one name are equal, whatever they are
/// marked with.
#[derive(Clone, Copy)]
pub struct Action {
    name: &'static str,
    decides: Decides,
    within_tenant: bool,
}

/// Whose access an action decides.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Decides {
    Nobodys,
    Others,
    Anybodys,
}

impl Action {
    pub const fn new(name: &'static str) -> Self {
        Self {
            name,
            decides: Decides::Nobodys,
            within_tenant: false,
        }
    }

    /// Marks an action that changes who may do what, such as giving a role or
    /// writing a policy. Where the settings list who may be an admin
    /// (`ACCESS_ADMINS`), nobody else may do it, whatever a policy says
    /// (ADR 0183). Mark one of your own where whoever may do it could give
    /// themselves, or somebody else, more than they have:
    ///
    /// ```
    /// use kernel::Action;
    ///
    /// const PUT_POLICY: Action = Action::new("access:PutPolicy").decides_access();
    /// ```
    #[must_use]
    pub const fn decides_access(mut self) -> Self {
        self.decides = Decides::Anybodys;
        self
    }

    /// As [`decides_access`](Self::decides_access), but for a request
    /// [on the caller's own account](AccessRequest::on_own_account), which
    /// gives nobody anything new: a service account that makes itself a new
    /// client secret is who it was.
    #[must_use]
    pub const fn decides_access_of_others(mut self) -> Self {
        self.decides = Decides::Others;
        self
    }

    /// Marks an action that, for a caller in a tenant, is about what is that
    /// tenant's, though its requests name something of the deployment's.
    /// Giving somebody a policy names their account, which is the
    /// deployment's ([`ResourceType::of_the_deployment`]), and is about what
    /// they hold in the tenant, which is the tenant's (ADR 0223).
    #[must_use]
    pub const fn within_tenant(mut self) -> Self {
        self.within_tenant = true;
        self
    }

    pub const fn name(self) -> &'static str {
        self.name
    }

    /// Whether it is marked as one [within a tenant](Self::within_tenant).
    pub const fn is_within_tenant(self) -> bool {
        self.within_tenant
    }

    /// Whether it is marked as one that changes who may do what: for
    /// everybody, or, with `own_account`, also when the caller does it to
    /// their own account.
    pub const fn changes_access(self, own_account: bool) -> bool {
        match self.decides {
            Decides::Nobodys => false,
            Decides::Others => !own_account,
            Decides::Anybodys => true,
        }
    }

    /// A request to perform this action on `resource`.
    pub fn on(self, resource: impl Into<String>) -> AccessRequest {
        AccessRequest::new(self, resource)
    }
}

impl fmt::Debug for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Action").field(&self.name).finish()
    }
}

impl PartialEq for Action {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
    }
}

impl Eq for Action {}

impl Hash for Action {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.name.hash(state);
    }
}

impl PartialOrd for Action {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Action {
    fn cmp(&self, other: &Self) -> Ordering {
        self.name.cmp(other.name)
    }
}

impl fmt::Display for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name)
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

/// What every resource's name starts with, whatever the project is called,
/// as those of Amazon's start with `arn:aws:`. The built-in policies are part
/// of Bento, which no project rewrites (ADR 0117).
pub const URN_PREFIX: &str = "urn:bento:";

/// The name of a resource, a URN: `urn:bento:<tenant>:<module>:<type>/<id>`,
/// such as `urn:bento::orders:order/0193…` (ADR 0029).
///
/// - `<tenant>` is empty here, whosever the resource is. For a caller in a
///   tenant, the [`Authorizer`] fills in that tenant where the resource is a
///   tenant's ([`ResourceType`]), so that no use case can name another
///   tenant's (ADR 0221).
/// - `<module>` and `<type>` are a module's prefix and one of the resource
///   types it declares in its [`ModuleAccess`].
/// - `<id>` is the resource's id or name, or `*` for every resource of the
///   type: what listing and creating act on.
///
/// Policies match these names with `*` and `?` wildcards anywhere:
/// `urn:bento::orders:order/*`, `urn:bento::orders:*`.
pub fn urn(module: &str, kind: &str, id: impl fmt::Display) -> String {
    format!("{URN_PREFIX}:{module}:{kind}/{id}")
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
    own_account: bool,
}

impl AccessRequest {
    pub fn new(action: Action, resource: impl Into<String>) -> Self {
        Self {
            action,
            resource: resource.into(),
            context: Vec::new(),
            own_account: false,
        }
    }

    /// The same request, which acts on the account of whoever makes it. The
    /// use case says so once it has compared the two, the account with its
    /// [`Actor`], and never because a request says so. It matters to an action
    /// that [decides the access of others](Action::decides_access_of_others);
    /// and to a caller in a tenant, whose admin decides what people do with
    /// their own account there (ADR 0221). There, a request that names the
    /// caller, `urn:bento::users:user/<their id>`, is about their own account
    /// without this.
    #[must_use]
    pub fn on_own_account(mut self) -> Self {
        self.own_account = true;
        self
    }

    /// Whether the use case said that it is
    /// [on the caller's own account](Self::on_own_account).
    pub fn is_on_own_account(&self) -> bool {
        self.own_account
    }

    /// Whether it would change who may do what: its action is
    /// [marked](Action::decides_access) as one that does.
    pub fn changes_access(&self) -> bool {
        self.action.changes_access(self.own_account)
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

    /// What decides `actor`'s requests where a use case has several to make,
    /// one after another, as a list has.
    ///
    /// This default asks the authorizer itself each time. An implementation
    /// that reads what it decides from, such as the caller's policies, may
    /// read it here, once for all that follow, and must decide each request
    /// as [`decide`](Self::decide) would.
    ///
    /// One that wraps another gives the other's only if it allows whatever
    /// the other does. One that refuses more keeps this default, and refuses
    /// in `decide`: [`authorize_first`](Self::authorize_first) asks neither
    /// `authorize` nor `authorize_each`.
    async fn decider_for<'a>(
        &'a self,
        actor: &'a Actor,
    ) -> Result<Box<dyn Decider + 'a>, AppError> {
        Ok(Box::new(AskAgain {
            authorizer: self,
            actor,
        }))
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

    /// Like [`authorize`](Self::authorize), for the first of several
    /// requests, where the others are known only once it is allowed. What it
    /// gives asks about those, with what was read of the caller for the first
    /// ([`Permissions`]), so that the caller's policies are read once.
    ///
    /// A list asks it about itself before it reads the page, and then about
    /// each item on the page before it returns any (ADR 0071, ADR 0234):
    ///
    /// ```
    /// use kernel::{AccessRequest, Action, Actor, AppError, Authorizer};
    ///
    /// const LIST_ORDERS: Action = Action::new("orders:ListOrders");
    /// const ALL_ORDERS: &str = kernel::urn!("orders", "order", "*");
    ///
    /// async fn list(authorizer: &dyn Authorizer, actor: &Actor) -> Result<Vec<u64>, AppError> {
    ///     let permissions = authorizer
    ///         .authorize_first(actor, &LIST_ORDERS.on(ALL_ORDERS))
    ///         .await?;
    ///     let orders = vec![1, 2]; // read from the repository
    ///     let each: Vec<AccessRequest> = orders
    ///         .iter()
    ///         .map(|_order| LIST_ORDERS.on(ALL_ORDERS))
    ///         .collect();
    ///     permissions.authorize_each(&each).await?;
    ///     Ok(orders)
    /// }
    /// ```
    async fn authorize_first<'a>(
        &'a self,
        actor: &'a Actor,
        request: &AccessRequest,
    ) -> Result<Permissions<'a>, AppError> {
        let permissions = Permissions {
            actor,
            decider: self.decider_for(actor).await?,
            record_denial: Box::new(move |denied| self.record_denial(actor, denied)),
        };
        permissions.authorize_each(slice::from_ref(request)).await?;
        Ok(permissions)
    }

    /// Succeeds if `actor` may make every one of `requests`. Otherwise it
    /// fails as [`authorize`](Self::authorize) does, for the
    /// [first that is denied](Self::first_denied). Asking about none
    /// succeeds.
    ///
    /// A use case that knows all that it asks before it reads anything asks
    /// it so, as the one list of every module's changes does. One that learns
    /// some of it from what the first request let it read, as a list does
    /// from its page, asks with [`authorize_first`](Self::authorize_first).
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

/// Decides one caller's requests, from what an [`Authorizer`] read of them
/// when it gave this ([`Authorizer::decider_for`]).
#[async_trait]
pub trait Decider: Send + Sync {
    /// The first of `requests` that the caller may not make, and the decision
    /// about it, or `None` if they may make them all, as
    /// [`Authorizer::first_denied`] says. It only answers.
    async fn first_denied<'a>(
        &self,
        requests: &'a [AccessRequest],
    ) -> Result<Option<(&'a AccessRequest, Decision)>, AppError>;
}

/// The [`Decider`] of an authorizer that gives none of its own: it asks the
/// authorizer again each time.
struct AskAgain<'a, A: ?Sized> {
    authorizer: &'a A,
    actor: &'a Actor,
}

#[async_trait]
impl<A: Authorizer + ?Sized> Decider for AskAgain<'_, A> {
    async fn first_denied<'a>(
        &self,
        requests: &'a [AccessRequest],
    ) -> Result<Option<(&'a AccessRequest, Decision)>, AppError> {
        self.authorizer.first_denied(self.actor, requests).await
    }
}

/// What one caller may do, as an [`Authorizer`] read it when it allowed their
/// first request ([`Authorizer::authorize_first`]): what a use case asks
/// about the requests that follow from that one with.
///
/// It is about that caller alone, and goes with the use case's call: it
/// borrows the caller's [`Actor`], so it cannot be kept for another request.
///
/// ```compile_fail
/// fn keep(permissions: kernel::Permissions<'_>) -> kernel::Permissions<'static> {
///     permissions
/// }
/// ```
///
/// What is taken from the caller once it was read, such as a role, counts
/// from their next request. So ask with it at once, as a list does about the
/// page that it has just read, and ask the authorizer itself after anything
/// that may take long, such as an upload.
#[must_use = "ask it about each item that the first request led to, or call `authorize` where there is none"]
pub struct Permissions<'a> {
    actor: &'a Actor,
    decider: Box<dyn Decider + 'a>,
    /// Tells the authorizer that the use case asked of each request that is
    /// refused ([`Authorizer::record_denial`]).
    record_denial: Box<dyn Fn(&AccessRequest) + Send + Sync + 'a>,
}

impl Permissions<'_> {
    /// Succeeds if the caller may make every one of `requests`. Otherwise it
    /// fails as [`Authorizer::authorize_each`] does, for the first that is
    /// denied. Asking about none succeeds.
    pub async fn authorize_each(&self, requests: &[AccessRequest]) -> Result<(), AppError> {
        match self.decider.first_denied(requests).await? {
            None => Ok(()),
            Some((request, decision)) => {
                (self.record_denial)(request);
                Err(denied(self.actor, request, decision))
            }
        }
    }
}

/// Written by hand: what was read of the caller has no `Debug` of its own.
impl fmt::Debug for Permissions<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Permissions")
            .field("actor", self.actor)
            .finish_non_exhaustive()
    }
}

/// The error for a request that was not allowed: `authentication.required`
/// (401) for anonymous callers, `authorization.denied` (403) for others.
/// Only the methods of [`Authorizer`] and [`Permissions`] make it, each once
/// the denial is [recorded](Authorizer::record_denial).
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

/// A type of resource that a module has: the `<type>` in its resources' names
/// ([`urn()`]), and whose they are in a deployment with tenants (ADR 0221).
///
/// ```
/// use kernel::ResourceType;
///
/// // Each order is one tenant's.
/// const ORDER: ResourceType = ResourceType::new("order");
/// // A person has one account, whichever tenants they belong to.
/// const USER: ResourceType = ResourceType::new("user").of_the_deployment();
/// // Each tenant has roles of its own, and so has the deployment.
/// const ROLE: ResourceType = ResourceType::new("role").of_both();
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResourceType {
    name: &'static str,
    whose: Whose,
}

/// Whose the resources of a type are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Whose {
    Tenants,
    Deployments,
    Both,
}

impl ResourceType {
    /// A type whose resources are each a tenant's, where there are tenants:
    /// outside of a tenant nobody reaches them. It is the default, since it
    /// is the safe side: what one tenant has shows in no other.
    pub const fn new(name: &'static str) -> Self {
        Self {
            name,
            whose: Whose::Tenants,
        }
    }

    /// Says that its resources are the whole deployment's: no tenant's policy
    /// has a say in them, and each tenant sees the same ones, as far as the
    /// deployment's policies let them.
    #[must_use]
    pub const fn of_the_deployment(mut self) -> Self {
        self.whose = Whose::Deployments;
        self
    }

    /// Says that each tenant has resources of this type, and the deployment
    /// has its own: a caller in a tenant acts on the tenant's, and a caller
    /// in none on the deployment's.
    #[must_use]
    pub const fn of_both(mut self) -> Self {
        self.whose = Whose::Both;
        self
    }

    pub const fn name(self) -> &'static str {
        self.name
    }

    /// Whether what a caller in a tenant names is the tenant's.
    pub const fn is_a_tenants(self) -> bool {
        matches!(self.whose, Whose::Tenants | Whose::Both)
    }

    /// Whether the deployment has any, which a caller in no tenant names.
    pub const fn is_the_deployments(self) -> bool {
        matches!(self.whose, Whose::Deployments | Whose::Both)
    }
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
    /// The types of its resources, and whose each type's are: `order`, each a
    /// tenant's.
    pub resource_types: &'static [ResourceType],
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
    fn resources_are_named_by_urns_without_a_tenant() {
        let id = Uuid::nil();

        assert_eq!(
            urn("orders", "order", id),
            "urn:bento::orders:order/00000000-0000-0000-0000-000000000000"
        );
        assert_eq!(
            crate::urn!("orders", "order", "*"),
            urn("orders", "order", "*"),
            "the macro starts a name as the function does"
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

    #[test]
    fn a_mark_says_whose_access_an_action_decides_and_changes_nothing_else() {
        use std::collections::HashSet;

        let plain = Action::new("access:PutPolicy");
        let marked = plain.decides_access();
        let of_others = plain.decides_access_of_others();

        for (action, by_anybody, on_own_account) in [
            (plain, false, false),
            (of_others, true, false),
            (marked, true, true),
        ] {
            let request = action.on("urn:bento::access:policy/*");
            assert_eq!(request.changes_access(), by_anybody, "{by_anybody}");
            assert_eq!(request.on_own_account().changes_access(), on_own_account);
        }
        assert_eq!([marked, of_others], [plain; 2]);
        assert_eq!(HashSet::from([plain, marked, of_others]).len(), 1);
        assert_eq!(marked.cmp(&plain), Ordering::Equal);
        assert!(marked < Action::new("access:PutRole"));
        assert_eq!(format!("{marked:?}"), r#"Action("access:PutPolicy")"#);
        assert_eq!(marked.to_string(), "access:PutPolicy");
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

    /// Reads once whom it answers, and only them, as the access module's
    /// authorizer does, and records as [`Recording`] does.
    #[derive(Default)]
    struct ReadsOnce {
        recording: Recording,
        read: Mutex<Vec<Actor>>,
    }

    struct Read<'a> {
        from: &'a ReadsOnce,
        actor: Actor,
    }

    #[async_trait]
    impl Decider for Read<'_> {
        async fn first_denied<'a>(
            &self,
            requests: &'a [AccessRequest],
        ) -> Result<Option<(&'a AccessRequest, Decision)>, AppError> {
            let recording = &self.from.recording;
            recording.first_denied(&self.actor, requests).await
        }
    }

    #[async_trait]
    impl Authorizer for ReadsOnce {
        async fn decide(&self, _: &Actor, _: &AccessRequest) -> Result<Decision, AppError> {
            panic!("it is asked through what it read")
        }

        async fn decider_for<'a>(
            &'a self,
            actor: &'a Actor,
        ) -> Result<Box<dyn Decider + 'a>, AppError> {
            self.read.lock().unwrap().push(actor.clone());
            Ok(Box::new(Read {
                from: self,
                actor: actor.clone(),
            }))
        }

        fn record_denial(&self, actor: &Actor, request: &AccessRequest) {
            self.recording.record_denial(actor, request);
        }
    }

    #[tokio::test]
    async fn the_first_request_gives_what_asks_about_those_that_follow_from_it() {
        let read = |customer: &str| {
            GET_ORDER
                .on("urn:bento::orders:order/*")
                .with(CUSTOMER_ID, customer)
        };
        let cancel = CANCEL_ORDER.on("urn:bento::orders:order/*");
        // One that gives no decider of its own, as a project's may not, asks
        // itself each time. One that does is asked through that alone.
        let (each_time, once) = (Recording::default(), ReadsOnce::default());
        let asked_by: [(&dyn Authorizer, &Recording); 2] =
            [(&each_time, &each_time), (&once, &once.recording)];

        for actor in [
            Actor::user(Uuid::now_v7()),
            Actor::service_account(Uuid::now_v7()),
            Actor::anonymous(),
        ] {
            let refusal = if actor.is_anonymous() {
                "authentication.required"
            } else {
                "authorization.denied"
            };
            for (authorizer, recording) in asked_by {
                recording.asked.lock().unwrap().clear();
                let once = [(actor.clone(), cancel.clone())];

                let refused = authorizer.authorize_first(&actor, &cancel).await;
                assert_eq!(refused.unwrap_err().code(), refusal, "the first");
                assert_eq!(recording.asked(), slice::from_ref(&cancel));
                assert_eq!(recording.denied(), once, "once");

                let allowed = authorizer.authorize_first(&actor, &read("a")).await;
                let permissions = allowed.unwrap();
                permissions.authorize_each(&[]).await.unwrap();
                permissions.authorize_each(&[read("b")]).await.unwrap();
                assert_eq!(recording.denied(), [], "none was refused");
                let refused = permissions
                    .authorize_each(&[read("c"), cancel.clone(), read("d")])
                    .await
                    .unwrap_err();
                assert_eq!(refused.code(), refusal, "one of the others");
                assert_eq!(recording.denied(), once, "once");
                assert_eq!(
                    recording.asked(),
                    [
                        cancel.clone(),
                        read("a"),
                        read("b"),
                        read("c"),
                        cancel.clone()
                    ],
                    "each in turn, and nothing after the one refused"
                );
            }
        }
        let read = once.read.lock().unwrap();
        assert_eq!(read.len(), 6, "once for each first request");
    }

    #[tokio::test]
    async fn no_permissions_come_of_an_authorizer_that_cannot_answer() {
        struct Down;

        #[async_trait]
        impl Authorizer for Down {
            async fn decide(&self, _: &Actor, _: &AccessRequest) -> Result<Decision, AppError> {
                Err(AppError::internal("the policies cannot be read"))
            }

            fn record_denial(&self, _: &Actor, _: &AccessRequest) {
                panic!("a failure is no denial")
            }
        }
        let read = GET_ORDER.on("urn:bento::orders:order/*");
        let user = Actor::user(Uuid::now_v7());

        let asked = Down.authorize_first(&user, &read).await;

        assert_eq!(asked.unwrap_err().code(), "internal");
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
