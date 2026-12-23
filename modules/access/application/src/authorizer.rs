use std::sync::Arc;

use access_domain::{
    CURRENT_TIME, CallerPolicies, Context, GLOBAL_KEYS, PRINCIPAL_GROUP, PRINCIPAL_ID,
    PRINCIPAL_ROLE, PolicySource, Principal, RoleName, SOURCE_IP, Verdict, evaluate,
};
use async_trait::async_trait;
use kernel::{AccessRequest, Actor, AppError, Authorizer, Clock, Decision, SecondsFormat, denied};

/// The access module's [`Authorizer`], which `server` gives to every module.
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
/// `principal:Id`, `principal:Role`, `principal:Group`,
/// `request:CurrentTime` and `request:SourceIp`.
pub struct PolicyAuthorizer {
    source: Arc<dyn PolicySource>,
    clock: Arc<dyn Clock>,
}

impl PolicyAuthorizer {
    pub fn new(source: Arc<dyn PolicySource>, clock: Arc<dyn Clock>) -> Self {
        Self { source, clock }
    }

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

    /// The groups, roles and policies that apply to `actor`, who is not the
    /// system.
    async fn caller(&self, actor: &Actor) -> Result<CallerPolicies, AppError> {
        let principal = Principal::of(actor);
        let implicit = principal.map_or_else(RoleName::anonymous, Principal::implicit_role);
        self.source
            .policies_for(principal.map(Principal::id), &implicit)
            .await
    }

    /// What the policies that apply to `actor` decide about `request`.
    fn decision(
        &self,
        actor: &Actor,
        request: &AccessRequest,
        caller: &CallerPolicies,
    ) -> Decision {
        let context = self.context(actor, request, caller);
        let verdict = evaluate(
            &caller.policies,
            request.action().name(),
            request.resource(),
            &context,
        );
        match verdict {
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
    /// and decides each as [`decide`](Self::decide) does: a list's asks
    /// about the items on its page cost one read, not one each.
    // authorization: the Authorizer itself, which use cases ask: it answers,
    // and has no one to ask (ADR 0080).
    async fn authorize_each(
        &self,
        actor: &Actor,
        requests: &[AccessRequest],
    ) -> Result<(), AppError> {
        if actor.is_system() || requests.is_empty() {
            return Ok(());
        }
        let caller = self.caller(actor).await?;
        for request in requests {
            match self.decision(actor, request, &caller) {
                Decision::Allow => {}
                decision => return Err(denied(actor, request, decision)),
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::{
        net::{IpAddr, Ipv4Addr},
        sync::atomic::{AtomicUsize, Ordering},
    };

    use access_infrastructure::InMemoryAccessStore;
    use kernel::{Action, ConditionKey, FixedClock, Timestamp};
    use serde_json::{Value, json};
    use uuid::Uuid;

    use super::*;
    use crate::testing::{CANCEL_ORDER, CUSTOMER_ID, GET_ORDER, Harness};

    async fn decide(harness: &Harness, actor: &Actor, request: &AccessRequest) -> Decision {
        harness
            .use_cases
            .authorizer
            .decide(actor, request)
            .await
            .unwrap()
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
    }

    #[tokio::test]
    async fn asking_about_each_of_many_requests_reads_the_policies_once_and_decides_alike() {
        let harness = Harness::new().await;
        let own_orders = json!({ "Statement": {
            "Effect": "Allow",
            "Action": "orders:GetOrder",
            "Resource": "urn:bento::orders:order/*",
            "Condition": { "StringEquals": { "orders:CustomerId": "${principal:Id}" } }
        } });
        grant(&harness, "authenticated", "OwnOrders", own_orders).await;
        let source = Arc::new(Counting {
            store: harness.store.clone(),
            reads: AtomicUsize::new(0),
        });
        let authorizer = PolicyAuthorizer::new(source.clone(), Arc::new(FixedClock(harness.now())));
        let ada = harness.user_with(&[]).await;
        let read = |customer: Uuid| {
            GET_ORDER
                .on("urn:bento::orders:order/*")
                .with(CUSTOMER_ID, customer)
        };
        let hers = vec![read(ada.user_id().unwrap()); 100];
        let mut with_another = hers.clone();
        with_another.insert(40, read(Uuid::now_v7()));
        with_another.insert(60, CANCEL_ORDER.on("urn:bento::orders:order/*"));

        for (actor, requests) in [
            (&ada, &hers),
            (&ada, &with_another),
            (&Actor::anonymous(), &hers),
        ] {
            let before = source.reads();
            let each = authorizer.authorize_each(actor, requests).await;
            assert_eq!(source.reads(), before + 1, "one read for them all");

            let mut one_at_a_time = Ok(());
            for request in requests {
                if let Err(err) = authorizer.authorize(actor, request).await {
                    one_at_a_time = Err(err);
                    break;
                }
            }
            match (each, one_at_a_time) {
                (Ok(()), Ok(())) => {}
                (Err(each), Err(one)) => {
                    assert_eq!(each.code(), one.code());
                    assert_eq!(each.message(), one.message());
                }
                (each, one) => panic!("{each:?} where one at a time gives {one:?}"),
            }
        }

        let before = source.reads();
        authorizer.authorize_each(&ada, &[]).await.unwrap();
        authorizer
            .authorize_each(&Actor::system(), &with_another)
            .await
            .unwrap();
        assert_eq!(source.reads(), before, "nothing to read for either");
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
}
