use std::sync::Arc;

use access_domain::{
    CURRENT_TIME, Context, GLOBAL_KEYS, PRINCIPAL_ID, PRINCIPAL_ROLE, PolicySource, RoleName,
    SOURCE_IP, Verdict, evaluate,
};
use async_trait::async_trait;
use chrono::SecondsFormat;
use kernel::{AccessRequest, Actor, AppError, Authorizer, Clock, Decision};

/// The access module's [`Authorizer`], which `server` gives to every module.
///
/// It evaluates the policies attached to the caller's roles (those they
/// were given, plus `authenticated` or `anonymous`) the way AWS IAM does:
/// everything is denied unless a statement allows it, and a statement that
/// denies it wins over any that allows it. The system is allowed everything.
///
/// The facts a policy can test come from the use case's request, plus the
/// global keys, which come from here so that no request can forge them:
/// `principal:Id`, `principal:Role`, `request:CurrentTime` and
/// `request:SourceIp`.
pub struct PolicyAuthorizer {
    source: Arc<dyn PolicySource>,
    clock: Arc<dyn Clock>,
}

impl PolicyAuthorizer {
    pub fn new(source: Arc<dyn PolicySource>, clock: Arc<dyn Clock>) -> Self {
        Self { source, clock }
    }

    fn context(&self, actor: &Actor, request: &AccessRequest, roles: &[RoleName]) -> Context {
        let mut context = Context::new();
        for (key, values) in request.context() {
            let global = GLOBAL_KEYS
                .iter()
                .any(|global| global.eq_ignore_ascii_case(key.name()));
            if !global {
                context.set(key.name(), values.clone());
            }
        }
        if let Some(id) = actor.user_id() {
            context.set(PRINCIPAL_ID, vec![id.to_string()]);
        }
        context.set(
            PRINCIPAL_ROLE,
            roles.iter().map(|role| role.as_str().to_owned()).collect(),
        );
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
}

#[async_trait]
impl Authorizer for PolicyAuthorizer {
    async fn decide(&self, actor: &Actor, request: &AccessRequest) -> Result<Decision, AppError> {
        if actor.is_system() {
            return Ok(Decision::Allow);
        }
        let implicit = if actor.user_id().is_some() {
            RoleName::authenticated()
        } else {
            RoleName::anonymous()
        };
        let caller = self.source.policies_for(actor.user_id(), &implicit).await?;
        let context = self.context(actor, request, &caller.roles);
        let verdict = evaluate(
            &caller.policies,
            request.action().name(),
            request.resource(),
            &context,
        );
        Ok(match verdict {
            Verdict::Allowed { .. } => Decision::Allow,
            Verdict::Denied { .. } => Decision::ExplicitDeny,
            Verdict::NotAllowed => Decision::ImplicitDeny,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr};

    use kernel::{Action, ConditionKey};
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
        let request = GET_ORDER.on("orders:order/1");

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
            GET_ORDER.on("orders:order/1"),
            Action::new("access:PutPolicy").on("access:policy/Anything"),
        ] {
            assert_eq!(decide(&harness, &admin, &request).await, Decision::Allow);
        }
    }

    #[tokio::test]
    async fn the_policies_of_every_held_role_apply_implicit_ones_included() {
        let harness = Harness::new().await;
        let reads = json!({ "Statement": { "Effect": "Allow", "Action": "orders:GetOrder", "Resource": "*" } });
        grant(&harness, "anonymous", "PublicOrders", reads).await;
        let request = GET_ORDER.on("orders:order/1");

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
            decide(&harness, &careful_admin, &CANCEL_ORDER.on("orders:order/1")).await,
            Decision::ExplicitDeny
        );
        assert_eq!(
            decide(&harness, &careful_admin, &GET_ORDER.on("orders:order/1")).await,
            Decision::Allow
        );
    }

    #[tokio::test]
    async fn conditions_test_the_requests_facts_and_variables_name_the_caller() {
        let harness = Harness::new().await;
        let own_orders = json!({ "Statement": {
            "Effect": "Allow",
            "Action": "orders:GetOrder",
            "Resource": "orders:order/*",
            "Condition": { "StringEquals": { "orders:CustomerId": "${principal:Id}" } }
        } });
        grant(&harness, "authenticated", "OwnOrders", own_orders).await;
        let ada = harness.user_with(&[]).await;
        let ada_id = ada.user_id().unwrap();
        let order = |customer: Uuid| GET_ORDER.on("orders:order/1").with(CUSTOMER_ID, customer);

        assert_eq!(
            decide(&harness, &ada, &order(ada_id)).await,
            Decision::Allow
        );
        assert_eq!(
            decide(&harness, &ada, &order(Uuid::now_v7())).await,
            Decision::ImplicitDeny
        );
        assert_eq!(
            decide(&harness, &ada, &GET_ORDER.on("orders:order/1")).await,
            Decision::ImplicitDeny,
            "a fact the request lacks fails the condition"
        );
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
        grant(&harness, "support", "OfficeOnly", office_hours).await;
        let support = harness.user_with(&["support"]).await;
        let office = support
            .clone()
            .with_source_ip(IpAddr::V4(Ipv4Addr::new(10, 1, 2, 3)));
        let request = GET_ORDER.on("orders:order/1");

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
            Decision::ImplicitDeny
        );
    }
}
