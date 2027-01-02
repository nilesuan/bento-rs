use std::sync::Arc;

use access_domain::{
    Admins, Asked, CURRENT_TIME, CallerPolicies, Catalog, Context, GLOBAL_KEYS, Layer, Layers,
    PRINCIPAL_GROUP, PRINCIPAL_ID, PRINCIPAL_ROLE, PRINCIPAL_TENANT, PolicySource, Principal,
    RoleName, SOURCE_IP, Verdict,
};
use async_trait::async_trait;
use kernel::{AccessRequest, Actor, AppError, Authorizer, Clock, Decider, Decision, SecondsFormat};

/// The access module's [`Authorizer`], which `framework` gives to every module.
///
/// It evaluates the policies that apply to the caller the way AWS IAM does:
/// everything is denied unless a statement allows it, and a statement that
/// denies it wins over any that allows it. The system is allowed everything.
/// The policies that apply are those attached to the caller, to its groups,
/// and to its roles: those it was given, those of its groups, and the
/// implicit one: `authenticated` for a user, `service` for a service
/// account, `anonymous` for a caller without a token.
///
/// The facts a policy can test come from the use case's request, plus the
/// global keys, which come from here so that no request can forge them:
/// `principal:Id`, `principal:Role`, `principal:Group`, `principal:Tenant`,
/// `request:CurrentTime` and `request:SourceIp`.
///
/// Where the settings list who may be an admin, policies give an admin's
/// power to those alone ([`Admins`], ADR 0183).
///
/// In a deployment [with tenants](Self::with_tenants), a caller in one holds
/// what the deployment gives them, and what the tenant does, and each of the
/// two has a say in what is its own ([`Whose`](access_domain::Whose),
/// ADR 0221).
pub struct PolicyAuthorizer {
    source: Arc<dyn PolicySource>,
    clock: Arc<dyn Clock>,
    admins: Option<Arc<Admins>>,
    tenants: Option<Arc<Catalog>>,
}

impl PolicyAuthorizer {
    /// Without a list of who may be an admin: policies alone decide. And
    /// without tenants: who is in one may do nothing.
    pub fn new(source: Arc<dyn PolicySource>, clock: Arc<dyn Clock>) -> Self {
        Self {
            source,
            clock,
            admins: None,
            tenants: None,
        }
    }

    /// The same, with the list of the settings, if they have one.
    #[must_use]
    pub fn with_admins(mut self, admins: Option<Arc<Admins>>) -> Self {
        self.admins = admins;
        self
    }

    /// The same, for a deployment that has tenants if `catalog`
    /// [says so](Catalog::with_tenants), which then says whose each thing is.
    #[must_use]
    pub fn with_tenants(mut self, catalog: Arc<Catalog>) -> Self {
        self.tenants = Some(catalog).filter(|catalog| catalog.has_tenants());
        self
    }

    /// The facts that the policies of one layer test, where the caller holds
    /// what `caller` says.
    fn context(&self, actor: &Actor, request: &AccessRequest, caller: &CallerPolicies) -> Context {
        let mut context = Context::new();
        for (key, values) in request.context() {
            let global = GLOBAL_KEYS
                .iter()
                .any(|global| global.eq_ignore_ascii_case(key.name()));
            if !global {
                context.set(key.name(), values.clone());
            }
        }
        if let Some(id) = actor.principal_id() {
            context.set(PRINCIPAL_ID, vec![id.to_string()]);
        }
        if let Some(tenant) = actor.tenant() {
            context.set(PRINCIPAL_TENANT, vec![tenant.to_string()]);
        }
        context.set(
            PRINCIPAL_ROLE,
            caller
                .roles
                .iter()
                .map(|role| role.as_str().to_owned())
                .collect(),
        );
        if !caller.groups.is_empty() {
            context.set(
                PRINCIPAL_GROUP,
                caller
                    .groups
                    .iter()
                    .map(|group| group.as_str().to_owned())
                    .collect(),
            );
        }
        context.set(
            CURRENT_TIME,
            vec![
                self.clock
                    .now()
                    .to_rfc3339_opts(SecondsFormat::AutoSi, true),
            ],
        );
        if let Some(ip) = actor.source_ip() {
            context.set(SOURCE_IP, vec![ip.to_string()]);
        }
        context
    }

    /// What applies to `actor`, who is not the system, in the deployment, and
    /// in the tenant that they are in. Who visits one holds nothing of its.
    async fn caller(&self, actor: &Actor) -> Result<Layers, AppError> {
        let principal = Principal::of(actor);
        let implicit = principal.map_or_else(RoleName::anonymous, Principal::implicit_role);
        let id = principal.map(Principal::id);
        match (actor.tenant(), id) {
            (Some(_), _) if self.tenants.is_none() => Err(AppError::internal(
                "the caller is in a tenant, and the deployment has none",
            )),
            (Some(tenant), Some(id)) if !actor.is_visiting() => {
                self.source.policies_in(tenant, id, &implicit).await
            }
            _ => Ok(Layers {
                deployments: self.source.policies_for(id, &implicit).await?,
                tenants: CallerPolicies::default(),
            }),
        }
    }

    /// What [`caller`](Self::caller) gives, for as many requests as there
    /// are. It reads nothing for the system, which needs no policy.
    async fn held<'a>(&'a self, actor: &'a Actor) -> Result<HeldPolicies<'a>, AppError> {
        let caller = if actor.is_system() {
            Layers::default()
        } else {
            self.caller(actor).await?
        };
        Ok(HeldPolicies {
            authorizer: self,
            actor,
            caller,
        })
    }

    /// What the policies that apply to `actor` decide about `request`.
    fn decision(&self, actor: &Actor, request: &AccessRequest, caller: &Layers) -> Decision {
        let asked = match &self.tenants {
            None => Asked::without_tenants(actor, request),
            Some(catalog) => Asked::of(catalog, actor, request),
        };
        let above = self.context(actor, request, &caller.deployments);
        let within = actor
            .tenant()
            .map(|tenant| (tenant, self.context(actor, request, &caller.tenants)));
        let deployments = Layer {
            of: None,
            policies: caller.deployments.policies.iter().map(Arc::as_ref),
            context: &above,
        };
        let tenants = within.as_ref().map(|(tenant, context)| Layer {
            of: Some(*tenant),
            policies: caller.tenants.policies.iter().map(Arc::as_ref),
            context,
        });
        let layers = [Some(deployments), tenants].into_iter().flatten();
        match asked.evaluate(layers, self.admins.as_deref()) {
            Verdict::Allowed { .. } => Decision::Allow,
            Verdict::Denied { .. } => Decision::ExplicitDeny,
            Verdict::NotAllowed => Decision::ImplicitDeny,
        }
    }
}

#[async_trait]
impl Authorizer for PolicyAuthorizer {
    // authorization: the Authorizer itself, which use cases ask: it answers,
    // and has no one to ask (ADR 0080).
    async fn decide(&self, actor: &Actor, request: &AccessRequest) -> Result<Decision, AppError> {
        if actor.is_system() {
            return Ok(Decision::Allow);
        }
        let caller = self.caller(actor).await?;
        Ok(self.decision(actor, request, &caller))
    }

    /// Reads the caller's policies once, however many requests there are,
    /// and decides each as [`decide`](Self::decide) does.
    // authorization: the Authorizer itself, which use cases ask: it answers,
    // and has no one to ask (ADR 0080).
    async fn first_denied<'a>(
        &self,
        actor: &Actor,
        requests: &'a [AccessRequest],
    ) -> Result<Option<(&'a AccessRequest, Decision)>, AppError> {
        if requests.is_empty() {
            return Ok(None);
        }
        self.held(actor).await?.first_denied(requests).await
    }

    /// Reads the caller's policies here, and never again for what it gives:
    /// a list's asks, about itself and then about each item on its page, cost
    /// one read.
    // authorization: the Authorizer itself, which use cases ask: it answers,
    // and has no one to ask (ADR 0080).
    async fn decider_for<'a>(
        &'a self,
        actor: &'a Actor,
    ) -> Result<Box<dyn Decider + 'a>, AppError> {
        Ok(Box::new(self.held(actor).await?))
    }
}

/// The policies that apply to one caller, as they were when they were read,
/// and who the caller is, so that they decide no one else's requests.
struct HeldPolicies<'a> {
    authorizer: &'a PolicyAuthorizer,
    actor: &'a Actor,
    caller: Layers,
}

#[async_trait]
impl Decider for HeldPolicies<'_> {
    // authorization: what the Authorizer itself answers with, which has no
    // one to ask (ADR 0080).
    async fn first_denied<'a>(
        &self,
        requests: &'a [AccessRequest],
    ) -> Result<Option<(&'a AccessRequest, Decision)>, AppError> {
        if self.actor.is_system() {
            return Ok(None);
        }
        let decide = |request| {
            let (actor, caller) = (self.actor, &self.caller);
            self.authorizer.decision(actor, request, caller)
        };
        Ok(requests
            .iter()
            .map(|request| (request, decide(request)))
            .find(|(_, decision)| !decision.is_allowed()))
    }
}

#[cfg(test)]
mod tests {
    use std::{
        net::{IpAddr, Ipv4Addr},
        slice,
        sync::{
            Mutex,
            atomic::{AtomicUsize, Ordering},
        },
    };

    use access_infrastructure::InMemoryAccessStore;
    use kernel::{Action, ConditionKey, FixedClock, TenantId, Timestamp};
    use serde_json::{Value, json};
    use uuid::Uuid;

    use super::*;
    use crate::testing::{CANCEL_ORDER, CUSTOMER_ID, GET_ORDER, Harness};

    /// What it decides about `request`, alike whether it is asked about it
    /// alone, as one of many, or with what it read for an earlier one.
    async fn decide(harness: &Harness, actor: &Actor, request: &AccessRequest) -> Decision {
        let authorizer = &harness.use_cases.authorizer;
        let decision = authorizer.decide(actor, request).await.unwrap();

        let many = slice::from_ref(request);
        let one_of_many = authorizer.first_denied(actor, many).await.unwrap();
        let held = authorizer.decider_for(actor).await.unwrap();
        let later = held.first_denied(many).await.unwrap();
        for denied in [one_of_many, later] {
            let same = denied.map_or(Decision::Allow, |(_, decision)| decision);
            assert_eq!(same, decision, "{request:?}");
        }
        decision
    }

    /// Creates a policy and attaches it to `role`.
    async fn grant(harness: &Harness, role: &str, name: &str, document: Value) {
        harness.put_policy(name, document).await;
        harness
            .use_cases
            .attach_role_policy
            .execute(&Actor::system(), role, name)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn denies_what_no_policy_allows_except_to_the_system() {
        let harness = Harness::new().await;
        let request = GET_ORDER.on("urn:bento::orders:order/1");

        assert_eq!(
            decide(&harness, &Actor::system(), &request).await,
            Decision::Allow
        );
        let user = harness.user_with(&[]).await;
        assert_eq!(
            decide(&harness, &user, &request).await,
            Decision::ImplicitDeny
        );
        assert_eq!(
            decide(&harness, &Actor::anonymous(), &request).await,
            Decision::ImplicitDeny
        );
    }

    #[tokio::test]
    async fn admins_may_do_anything_through_administrator_access() {
        let harness = Harness::new().await;
        let admin = harness.user_with(&["admin"]).await;

        for request in [
            GET_ORDER.on("urn:bento::orders:order/1"),
            Action::new("access:PutPolicy").on("urn:bento::access:policy/Anything"),
        ] {
            assert_eq!(decide(&harness, &admin, &request).await, Decision::Allow);
        }
    }

    #[tokio::test]
    async fn the_policies_of_every_held_role_apply_implicit_ones_included() {
        let harness = Harness::new().await;
        let reads = json!({ "Statement": { "Effect": "Allow", "Action": "orders:GetOrder", "Resource": "*" } });
        grant(&harness, "anonymous", "PublicOrders", reads).await;
        let request = GET_ORDER.on("urn:bento::orders:order/1");

        assert_eq!(
            decide(&harness, &Actor::anonymous(), &request).await,
            Decision::Allow
        );
        let user = harness.user_with(&[]).await;
        assert_eq!(
            decide(&harness, &user, &request).await,
            Decision::ImplicitDeny,
            "signed-in users hold authenticated, not anonymous"
        );
    }

    #[tokio::test]
    async fn a_deny_wins_over_any_allow() {
        let harness = Harness::new().await;
        harness
            .use_cases
            .put_role
            .execute(&Actor::system(), "careful", "")
            .await
            .unwrap();
        let no_cancelling = json!({ "Statement": { "Effect": "Deny", "Action": "orders:CancelOrder", "Resource": "*" } });
        grant(&harness, "careful", "NoCancelling", no_cancelling).await;
        let careful_admin = harness.user_with(&["admin", "careful"]).await;

        assert_eq!(
            decide(
                &harness,
                &careful_admin,
                &CANCEL_ORDER.on("urn:bento::orders:order/1")
            )
            .await,
            Decision::ExplicitDeny
        );
        assert_eq!(
            decide(
                &harness,
                &careful_admin,
                &GET_ORDER.on("urn:bento::orders:order/1")
            )
            .await,
            Decision::Allow
        );
    }

    #[tokio::test]
    async fn conditions_test_the_requests_facts_and_variables_name_the_caller() {
        let harness = Harness::new().await;
        let own_orders = json!({ "Statement": {
            "Effect": "Allow",
            "Action": "orders:GetOrder",
            "Resource": "urn:bento::orders:order/*",
            "Condition": { "StringEquals": { "orders:CustomerId": "${principal:Id}" } }
        } });
        grant(&harness, "authenticated", "OwnOrders", own_orders).await;
        let ada = harness.user_with(&[]).await;
        let ada_id = ada.user_id().unwrap();
        let order = |customer: Uuid| {
            GET_ORDER
                .on("urn:bento::orders:order/1")
                .with(CUSTOMER_ID, customer)
        };

        assert_eq!(
            decide(&harness, &ada, &order(ada_id)).await,
            Decision::Allow
        );
        assert_eq!(
            decide(&harness, &ada, &order(Uuid::now_v7())).await,
            Decision::ImplicitDeny
        );
        assert_eq!(
            decide(&harness, &ada, &GET_ORDER.on("urn:bento::orders:order/1")).await,
            Decision::ImplicitDeny,
            "a fact the request lacks fails the condition"
        );
    }

    #[tokio::test]
    async fn a_group_gives_its_members_its_roles_and_policies() {
        let harness = Harness::new().await;
        harness
            .put_policy(
                "CancelOrders",
                json!({ "Statement": { "Effect": "Allow", "Action": "orders:CancelOrder", "Resource": "*" } }),
            )
            .await;
        grant(&harness, "support", "ReadOrders", json!({ "Statement": { "Effect": "Allow", "Action": "orders:GetOrder", "Resource": "*" } })).await;
        harness.group("ops", &["support"], &["CancelOrders"]).await;
        let member = harness.member_of(&["ops"]).await;
        let outsider = harness.user_with(&[]).await;

        for request in [
            GET_ORDER.on("urn:bento::orders:order/1"),
            CANCEL_ORDER.on("urn:bento::orders:order/1"),
        ] {
            assert_eq!(
                decide(&harness, &member, &request).await,
                Decision::Allow,
                "{request:?}"
            );
            assert_eq!(
                decide(&harness, &outsider, &request).await,
                Decision::ImplicitDeny
            );
        }
    }

    #[tokio::test]
    async fn policies_can_test_the_callers_groups() {
        let harness = Harness::new().await;
        let on_call = json!({ "Statement": {
            "Effect": "Allow",
            "Action": "orders:CancelOrder",
            "Resource": "*",
            "Condition": { "ForAnyValue:StringEquals": { "principal:Group": "on_call" } }
        } });
        grant(&harness, "authenticated", "OnCallCancels", on_call).await;
        harness.group("on_call", &[], &[]).await;
        harness.group("ops", &[], &[]).await;
        let paged = harness.member_of(&["ops", "on_call"]).await;
        let other = harness.member_of(&["ops"]).await;
        let request = CANCEL_ORDER.on("urn:bento::orders:order/1");

        assert_eq!(decide(&harness, &paged, &request).await, Decision::Allow);
        assert_eq!(
            decide(&harness, &other, &request).await,
            Decision::ImplicitDeny
        );
        let forged = request.with(ConditionKey::new("principal:Group"), "on_call");
        assert_eq!(
            decide(&harness, &other, &forged).await,
            Decision::ImplicitDeny,
            "a request cannot name the caller's groups"
        );
    }

    #[tokio::test]
    async fn a_service_account_holds_service_and_is_named_by_principal_id() {
        let harness = Harness::new().await;
        let own_orders = json!({ "Statement": {
            "Effect": "Allow",
            "Action": "orders:GetOrder",
            "Resource": "urn:bento::orders:order/*",
            "Condition": { "StringEquals": { "orders:CustomerId": "${principal:Id}" } }
        } });
        grant(&harness, "service", "OwnOrders", own_orders).await;
        let everyone = json!({ "Statement": { "Effect": "Allow", "Action": "orders:CancelOrder", "Resource": "*" } });
        grant(&harness, "authenticated", "UsersCancel", everyone).await;
        let robot = harness.service_account_with(&[]).await;
        let robot_id = robot.service_account_id().unwrap();
        let order = |customer: Uuid| {
            GET_ORDER
                .on("urn:bento::orders:order/1")
                .with(CUSTOMER_ID, customer)
        };

        assert_eq!(
            decide(&harness, &robot, &order(robot_id)).await,
            Decision::Allow
        );
        assert_eq!(
            decide(&harness, &robot, &order(Uuid::now_v7())).await,
            Decision::ImplicitDeny
        );
        assert_eq!(
            decide(
                &harness,
                &robot,
                &CANCEL_ORDER.on("urn:bento::orders:order/1")
            )
            .await,
            Decision::ImplicitDeny,
            "a service account does not hold authenticated"
        );
        let user = harness.user_with(&[]).await;
        assert_eq!(
            decide(&harness, &user, &order(user.user_id().unwrap())).await,
            Decision::ImplicitDeny,
            "nor does a user hold service"
        );
    }

    /// The store's policies, counting how often they are read.
    struct Counting {
        store: InMemoryAccessStore,
        reads: AtomicUsize,
    }

    impl Counting {
        fn reads(&self) -> usize {
            self.reads.load(Ordering::SeqCst)
        }
    }

    #[async_trait]
    impl PolicySource for Counting {
        async fn policies_for(
            &self,
            principal_id: Option<Uuid>,
            implicit: &RoleName,
        ) -> Result<CallerPolicies, AppError> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            self.store.policies_for(principal_id, implicit).await
        }

        async fn policies_in(
            &self,
            tenant: TenantId,
            principal_id: Uuid,
            implicit: &RoleName,
        ) -> Result<Layers, AppError> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            self.store.policies_in(tenant, principal_id, implicit).await
        }
    }

    /// What `asked` tells the caller: nothing, or an error's code and message.
    fn told<T>(asked: Result<T, AppError>) -> Result<(), (String, String)> {
        let told = |err: AppError| (err.code().to_owned(), err.message().to_owned());
        asked.map(drop).map_err(told)
    }

    #[tokio::test]
    async fn asking_about_many_requests_reads_the_policies_once_and_decides_alike() {
        let harness = Harness::new().await;
        let own_orders = json!({ "Statement": {
            "Effect": "Allow",
            "Action": "orders:GetOrder",
            "Resource": "urn:bento::orders:order/*",
            "Condition": { "StringEquals": { "orders:CustomerId": "${principal:Id}" } }
        } });
        grant(&harness, "authenticated", "OwnOrders", own_orders).await;
        harness
            .use_cases
            .attach_role_policy
            .execute(&Actor::system(), "service", "OwnOrders")
            .await
            .unwrap();
        let source = Arc::new(Counting {
            store: harness.store.clone(),
            reads: AtomicUsize::new(0),
        });
        let authorizer = PolicyAuthorizer::new(source.clone(), Arc::new(FixedClock(harness.now())));
        let ada = harness.user_with(&[]).await;
        let robot = harness.service_account_with(&[]).await;
        let read = |customer: Uuid| {
            GET_ORDER
                .on("urn:bento::orders:order/*")
                .with(CUSTOMER_ID, customer)
        };
        let of = |actor: &Actor| vec![read(actor.principal_id().unwrap()); 100];
        let (hers, its) = (of(&ada), of(&robot));
        let mut with_another = hers.clone();
        with_another.insert(40, read(Uuid::now_v7()));
        with_another.insert(60, CANCEL_ORDER.on("urn:bento::orders:order/*"));

        for (case, actor, requests, allowed) in [
            ("a user and their own", &ada, &hers, true),
            (
                "a user and another's among theirs",
                &ada,
                &with_another,
                false,
            ),
            ("a user and the robot's", &ada, &its, false),
            ("the robot and its own", &robot, &its, true),
            ("the robot and a user's", &robot, &hers, false),
            ("nobody and a user's", &Actor::anonymous(), &hers, false),
        ] {
            let before = source.reads();
            let each = told(authorizer.authorize_each(actor, requests).await);
            assert_eq!(source.reads(), before + 1, "one read for them all");

            // As a list asks: about itself, then about each item on its page.
            let (first, others) = requests.split_first().unwrap();
            let listed = match authorizer.authorize_first(actor, first).await {
                Ok(permissions) => told(permissions.authorize_each(others).await),
                refused => told(refused),
            };
            assert_eq!(source.reads(), before + 2, "one read for it and them");

            let mut one_at_a_time = Ok(());
            for request in requests {
                one_at_a_time = told(authorizer.authorize(actor, request).await);
                if one_at_a_time.is_err() {
                    break;
                }
            }
            assert_eq!(one_at_a_time.is_ok(), allowed, "{case}");
            assert_eq!(each, one_at_a_time, "{case}");
            assert_eq!(listed, one_at_a_time, "{case}");
        }

        let before = source.reads();
        authorizer.authorize_each(&ada, &[]).await.unwrap();
        let system = Actor::system();
        let each = authorizer.authorize_each(&system, &with_another).await;
        each.unwrap();
        let listed = authorizer.authorize_first(&system, &with_another[0]).await;
        listed.unwrap().authorize_each(&with_another).await.unwrap();
        assert_eq!(source.reads(), before, "nothing to read for either");
    }

    #[tokio::test]
    async fn what_a_caller_loses_while_a_page_is_read_counts_from_their_next_request() {
        let harness = Harness::new().await;
        let ada = harness.user_with(&["admin"]).await;
        let authorizer = &harness.use_cases.authorizer;
        let list = GET_ORDER.on("urn:bento::orders:order/*");
        let item = slice::from_ref(&list);

        let permissions = authorizer.authorize_first(&ada, &list).await.unwrap();
        let revoke = &harness.use_cases.revoke_role;
        let principal = Principal::User(ada.user_id().unwrap());
        let revoked = revoke.execute(&Actor::system(), principal, "admin").await;
        revoked.unwrap();

        // The policies that let them list still decide about that page, as
        // they do about a page that was read a moment sooner (ADR 0234).
        permissions.authorize_each(item).await.unwrap();
        let next = authorizer.authorize_first(&ada, &list).await;
        assert_eq!(next.unwrap_err().code(), "authorization.denied");
    }

    /// A clock that a test sets.
    struct SetClock(Mutex<Timestamp>);

    impl Clock for SetClock {
        fn now(&self) -> Timestamp {
            *self.0.lock().unwrap()
        }
    }

    #[tokio::test]
    async fn what_is_held_of_a_caller_decides_by_the_time_of_each_request() {
        let harness = Harness::new().await;
        let until_noon = json!({ "Statement": {
            "Effect": "Allow",
            "Action": "orders:GetOrder",
            "Resource": "*",
            "Condition": {
                "DateLessThan": { "request:CurrentTime": "2027-01-02T12:00:00Z" }
            }
        } });
        grant(&harness, "authenticated", "UntilNoon", until_noon).await;
        let ada = harness.user_with(&[]).await;
        let at = |time: &str| Timestamp::parse_from_rfc3339(time).unwrap();
        let clock = Arc::new(SetClock(Mutex::new(at("2027-01-02T11:59:59Z"))));
        let source = Arc::new(harness.store.clone());
        let authorizer = PolicyAuthorizer::new(source, clock.clone());
        let list = GET_ORDER.on("urn:bento::orders:order/*");
        let item = slice::from_ref(&list);

        let permissions = authorizer.authorize_first(&ada, &list).await.unwrap();
        permissions.authorize_each(item).await.unwrap();
        *clock.0.lock().unwrap() = at("2027-01-02T12:00:00Z");

        // Only what was read of the caller is shared (ADR 0234).
        let refused = permissions.authorize_each(item).await;
        assert_eq!(refused.unwrap_err().code(), "authorization.denied");
    }

    #[test]
    fn the_current_time_reads_as_it_always_has() {
        // Policies read `request:CurrentTime` as a date, and a string
        // operator can test its text, so a new time type writes it the same:
        // with `Z`, and the fewest of 0, 3, 6 or 9 digits that hold the time
        // (#114).
        for (nanos, text) in [
            (0, "2026-12-09T09:48:11Z"),
            (120_000_000, "2026-12-09T09:48:11.120Z"),
            (123_450_000, "2026-12-09T09:48:11.123450Z"),
            (123_456_789, "2026-12-09T09:48:11.123456789Z"),
        ] {
            let now = Timestamp::from_timestamp(1_796_809_691, nanos).unwrap();
            let authorizer = PolicyAuthorizer::new(
                Arc::new(InMemoryAccessStore::default()),
                Arc::new(FixedClock(now)),
            );

            let context = authorizer.context(
                &Actor::anonymous(),
                &GET_ORDER.on("urn:bento::orders:order/1"),
                &CallerPolicies::default(),
            );

            assert_eq!(
                context.get(CURRENT_TIME),
                Some([text.to_owned()].as_slice())
            );
        }
    }

    #[tokio::test]
    async fn global_keys_come_from_the_caller_and_cannot_be_forged() {
        let harness = Harness::new().await;
        let office_hours = json!({ "Statement": {
            "Effect": "Allow",
            "Action": "orders:GetOrder",
            "Resource": "*",
            "Condition": {
                "IpAddress": { "request:SourceIp": "10.0.0.0/8" },
                "ForAnyValue:StringEquals": { "principal:Role": "support" },
                "DateLessThan": { "request:CurrentTime": "2030-01-01T00:00:00Z" }
            }
        } });
        // On `authenticated`, so that every user below holds the policy, and
        // only the facts about the caller decide.
        grant(&harness, "authenticated", "OfficeOnly", office_hours).await;
        let support = harness.user_with(&["support"]).await;
        let office = support
            .clone()
            .with_source_ip(IpAddr::V4(Ipv4Addr::new(10, 1, 2, 3)));
        let request = GET_ORDER.on("urn:bento::orders:order/1");

        assert_eq!(decide(&harness, &office, &request).await, Decision::Allow);
        assert_eq!(
            decide(&harness, &support, &request).await,
            Decision::ImplicitDeny,
            "no source address, so the IpAddress condition fails"
        );
        let forged = request
            .clone()
            .with(ConditionKey::new("request:SourceIp"), "10.0.0.1")
            .with(ConditionKey::new("Principal:Role"), "support");
        let stranger = harness
            .user_with(&[])
            .await
            .with_source_ip(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1)));
        assert_eq!(
            decide(&harness, &support, &forged).await,
            Decision::ImplicitDeny
        );
        assert_eq!(
            decide(&harness, &stranger, &forged).await,
            Decision::ImplicitDeny,
            "the stranger holds the policy, but not the role it tests"
        );
        assert_eq!(
            decide(&harness, &stranger, &request).await,
            Decision::ImplicitDeny
        );

        // An anonymous caller has no id, so a statement on its own resources
        // never applies to it, whatever id the request claims.
        let own_orders = json!({ "Statement": {
            "Effect": "Allow",
            "Action": "orders:GetOrder",
            "Resource": "urn:bento::orders:order/${principal:Id}"
        } });
        grant(&harness, "anonymous", "OwnOrders", own_orders).await;
        let claims_an_id = GET_ORDER
            .on("urn:bento::orders:order/1")
            .with(ConditionKey::new("principal:Id"), "1");
        assert_eq!(
            decide(&harness, &Actor::anonymous(), &claims_an_id).await,
            Decision::ImplicitDeny
        );
    }

    const PUT_POLICY: Action = access_domain::authorization::PUT_POLICY;

    #[tokio::test]
    async fn only_who_the_settings_list_is_an_admin_and_the_list_alone_makes_none() {
        let harness = Harness::new().await;
        let ada = harness.user_with(&["admin"]).await;
        let bob = harness.user_with(&["admin"]).await;
        let eve = harness.user_with(&[]).await;
        let robot = harness.service_account_with(&["admin"]).await;
        let order = GET_ORDER.on("urn:bento::orders:order/1");
        let change = PUT_POLICY.on("urn:bento::access:policy/Any");

        let listing = harness.with_admins(&[&ada, &eve]).await;

        let (yes, no) = (Decision::Allow, Decision::ImplicitDeny);
        for (who, actor, before, after) in [
            ("an admin on the list", &ada, yes, yes),
            ("an admin who is not", &bob, yes, no),
            ("a service account that is not", &robot, yes, no),
            ("whoever is on the list alone", &eve, no, no),
            ("nobody", &Actor::anonymous(), no, no),
            ("the system", &Actor::system(), yes, yes),
        ] {
            for request in [&order, &change] {
                assert_eq!(decide(&harness, actor, request).await, before, "{who}");
                assert_eq!(decide(&listing, actor, request).await, after, "{who}");
            }
        }
        let both = [order, change];
        let denied = |actor: &Actor| {
            let (listing, both, actor) = (&listing, &both, actor.clone());
            async move {
                let denied = listing.use_cases.authorizer.first_denied(&actor, both);
                denied.await.unwrap().map(|(request, _)| request.clone())
            }
        };
        assert_eq!(denied(&ada).await, None);
        assert_eq!(
            denied(&bob).await.as_ref(),
            both.first(),
            "each, on its own"
        );
    }

    #[tokio::test]
    async fn an_admin_on_the_list_loses_everything_with_the_role_and_at_once() {
        let harness = Harness::new().await;
        let ada = harness.user_with(&["admin"]).await;
        let listing = harness.with_admins(&[&ada]).await;
        let request = PUT_POLICY.on("urn:bento::access:policy/Any");
        assert_eq!(decide(&listing, &ada, &request).await, Decision::Allow);

        listing
            .use_cases
            .revoke_role
            .execute(
                &Actor::system(),
                Principal::User(ada.user_id().unwrap()),
                "admin",
            )
            .await
            .unwrap();

        assert_eq!(
            decide(&listing, &ada, &request).await,
            Decision::ImplicitDeny,
            "without a restart"
        );
    }

    #[tokio::test]
    async fn whoever_is_not_on_the_list_keeps_what_their_other_policies_give() {
        let harness = Harness::new().await;
        let support = json!({ "Statement": [
            { "Effect": "Allow", "Action": ["orders:*", "access:*"], "Resource": "*" },
            { "Effect": "Deny", "Action": "orders:CancelOrder", "Resource": "*" },
        ] });
        grant(&harness, "support", "Support", support).await;
        let bob = harness.user_with(&["support", "admin"]).await;
        let listing = harness.with_admins(&[]).await;

        for (request, decision) in [
            (GET_ORDER.on("urn:bento::orders:order/1"), Decision::Allow),
            (
                CANCEL_ORDER.on("urn:bento::orders:order/1"),
                Decision::ExplicitDeny,
            ),
            (
                access_domain::authorization::LIST_ROLES
                    .on(access_domain::authorization::ALL_ROLES),
                Decision::Allow,
            ),
            (
                PUT_POLICY.on("urn:bento::access:policy/Any"),
                Decision::ImplicitDeny,
            ),
        ] {
            let found = decide(&listing, &bob, &request).await;
            assert_eq!(found, decision, "{request:?}");
        }
    }
}
