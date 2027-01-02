//! Evaluating policies for a request, with IAM's rules: everything is
//! denied unless a statement allows it, and a statement that denies it wins
//! over any that allows it.
//!
//! Where the deployment has tenants, two layers of policies apply to a caller
//! in one, the deployment's and the tenant's, and which of them has a say
//! depends on whose the thing is that the request is about ([`Asked`],
//! ADR 0221).

use std::{borrow::Cow, collections::BTreeMap};

use kernel::{AccessRequest, Actor, TenantId, URN_PREFIX};
use uuid::Uuid;

use crate::{
    Admins, Catalog, Effect, Policy, Whose,
    document::Statement,
    layers::{Answer, Said, decide},
};

/// The id of the signed-in user making the request. Missing for anonymous
/// callers. `urn:bento::users:user/${principal:Id}` is the caller's own user.
pub const PRINCIPAL_ID: &str = "principal:Id";
/// Every role the caller holds, the implicit `authenticated` or
/// `anonymous` included, and those of its groups. Multivalued.
pub const PRINCIPAL_ROLE: &str = "principal:Role";
/// Every group the caller is a member of. Multivalued; missing for a
/// caller in no group.
pub const PRINCIPAL_GROUP: &str = "principal:Group";
/// The tenant that the caller is in, by its id. Missing for who is in none.
pub const PRINCIPAL_TENANT: &str = "principal:Tenant";
/// When the request is made (RFC 3339), for the `Date…` operators.
pub const CURRENT_TIME: &str = "request:CurrentTime";
/// The address the request comes from, for `IpAddress` and `NotIpAddress`.
/// Missing when the server does not know it.
pub const SOURCE_IP: &str = "request:SourceIp";

/// The condition keys every request has, whatever the module.
pub const GLOBAL_KEYS: &[&str] = &[
    PRINCIPAL_ID,
    PRINCIPAL_ROLE,
    PRINCIPAL_GROUP,
    PRINCIPAL_TENANT,
    CURRENT_TIME,
    SOURCE_IP,
];

/// The facts about one request that variables and conditions read: the
/// keys the use case supplied, and the global ones. Keys are
/// case-insensitive, as in IAM.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Context {
    values: BTreeMap<String, Vec<String>>,
}

impl Context {
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets `key` to `values`, replacing anything it had.
    pub fn set(&mut self, key: &str, values: Vec<String>) {
        self.values.insert(key.to_ascii_lowercase(), values);
    }

    /// The values of `key`, if the request has it.
    pub fn get(&self, key: &str) -> Option<&[String]> {
        self.values
            .get(&key.to_ascii_lowercase())
            .map(Vec::as_slice)
    }

    /// The value of `key` when it has exactly one.
    pub(crate) fn single(&self, key: &str) -> Option<&str> {
        match self.get(key)? {
            [value] => Some(value),
            _ => None,
        }
    }
}

/// What the policies say about one request, and which statement said it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// A statement allows the request and none denies it.
    Allowed {
        policy: String,
        statement: Option<String>,
    },
    /// A statement denies the request.
    Denied {
        policy: String,
        statement: Option<String>,
    },
    /// No statement allows the request.
    NotAllowed,
}

/// The policies of one layer that apply to a caller, and the facts that they
/// test: an admin of a tenant's is none of the deployment's (ADR 0221).
pub struct Layer<'a, P> {
    /// The tenant whose policies they are, or none for the deployment's.
    pub of: Option<TenantId>,
    pub policies: P,
    pub context: &'a Context,
}

/// A request, as the policies of each layer see what it is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asked<'a> {
    action: &'a str,
    /// The name of what it is about, as the use case gave it, and as each
    /// policy of a tenant's names it.
    name: &'a str,
    /// The same with the tenant's place filled in, where it is a tenant's: as
    /// the deployment's policies name it.
    whole: Cow<'a, str>,
    whose: Whose,
    /// The tenant that the caller is in.
    tenant: Option<TenantId>,
    caller: Option<Uuid>,
    changes_access: bool,
}

impl<'a> Asked<'a> {
    /// What `actor` asks by `request`, where `catalog` says whose each type of
    /// resource is ([`Catalog::whose`]).
    pub fn of(catalog: &Catalog, actor: &Actor, request: &'a AccessRequest) -> Self {
        let (whose, tenant) = (catalog.whose(actor, request), actor.tenant());
        let name = request.resource();
        let whole = match (whose, tenant, after_the_tenant(name)) {
            (Whose::Tenants, Some(tenant), Some(rest)) => {
                Cow::Owned(format!("{URN_PREFIX}{tenant}:{rest}"))
            }
            _ => Cow::Borrowed(name),
        };
        Self {
            whole,
            whose,
            tenant,
            ..Self::without_tenants(actor, request)
        }
    }

    /// As [`of`](Self::of), in a deployment without tenants: everything is its
    /// own.
    pub fn without_tenants(actor: &Actor, request: &'a AccessRequest) -> Self {
        Self {
            caller: actor.principal_id(),
            changes_access: request.changes_access(),
            ..Self::by_name(request.action().name(), request.resource())
        }
    }

    fn by_name(action: &'a str, name: &'a str) -> Self {
        Self {
            action,
            name,
            whole: Cow::Borrowed(name),
            whose: Whose::Deployments,
            tenant: None,
            caller: None,
            changes_access: false,
        }
    }

    /// Evaluates the policies of `layers`, each of which has a say as far as
    /// whose the thing is gives it one. Where the settings list who may be an
    /// admin, `admins`, the deployment's policies give nobody else an admin's
    /// power ([`Admins`]): the list is about them alone, and not about a
    /// tenant's.
    pub fn evaluate<'c, 'p, P>(
        &self,
        layers: impl IntoIterator<Item = Layer<'c, P>>,
        admins: Option<&Admins>,
    ) -> Verdict
    where
        P: IntoIterator<Item = &'p Policy>,
    {
        let (mut said, mut by) = (Vec::new(), Vec::new());
        for layer in layers {
            for policy in layer.policies {
                for statement in policy.document().statements() {
                    if let Some(heard) = self.hear(layer.of, statement, layer.context, admins) {
                        said.push(heard);
                        by.push((policy, statement));
                    }
                }
            }
        }
        let found = |at: usize| by.get(at).expect("one for each that was said");
        match decide(self.tenant.map(as_number), self.whose, &said) {
            Answer::Allowed(at) => {
                let (policy, statement) = found(at);
                Verdict::Allowed {
                    policy: policy.name().to_string(),
                    statement: statement.sid.clone(),
                }
            }
            Answer::Denied(at) => {
                let (policy, statement) = found(at);
                Verdict::Denied {
                    policy: policy.name().to_string(),
                    statement: statement.sid.clone(),
                }
            }
            Answer::NotAllowed => Verdict::NotAllowed,
        }
    }

    /// What `statement` says of the request, in a policy of the tenant `of` or
    /// of the deployment. None if it does not apply, or if it allows what the
    /// list of admins does not let it.
    fn hear(
        &self,
        of: Option<TenantId>,
        statement: &Statement,
        context: &Context,
        admins: Option<&Admins>,
    ) -> Option<Said> {
        let name = if of.is_some() { self.name } else { &self.whole };
        if !statement.applies(self.action, name, context) {
            return None;
        }
        let denies = statement.effect == Effect::Deny;
        let listed = |admins: &Admins| admins.heed(self.caller, self.changes_access, statement);
        if of.is_none() && !denies && !admins.is_none_or(listed) {
            return None;
        }
        let in_the_tenant = self.tenant.zip(after_the_tenant(self.name));
        Some(Said {
            by: of.map(as_number),
            denies,
            names_tenants: in_the_tenant
                .is_some_and(|(tenant, rest)| statement.names_in(tenant, rest, context)),
        })
    }
}

fn as_number(tenant: TenantId) -> u128 {
    tenant.as_uuid().as_u128()
}

/// What comes after the tenant's place in the name of a resource, which a use
/// case leaves empty: `orders:order/1` of `urn:bento::orders:order/1`.
pub(crate) fn after_the_tenant(name: &str) -> Option<&str> {
    name.strip_prefix(URN_PREFIX)?.strip_prefix(':')
}

/// Evaluates `policies` for `action` on `resource`, where everything is the
/// deployment's and anybody may be an admin.
pub fn evaluate<'a>(
    policies: impl IntoIterator<Item = &'a Policy>,
    action: &str,
    resource: &str,
    context: &Context,
) -> Verdict {
    let only = Layer {
        of: None,
        policies,
        context,
    };
    Asked::by_name(action, resource).evaluate([only], None)
}

#[cfg(test)]
mod tests {
    use kernel::Timestamp;
    use serde_json::json;

    use super::*;
    use crate::{PolicyDocument, PolicyName};

    fn policy(name: &str, document: serde_json::Value) -> Policy {
        Policy::create(
            PolicyName::parse(name).unwrap(),
            "",
            PolicyDocument::from_value(&document).unwrap(),
            Timestamp::from_timestamp(0, 0).unwrap(),
        )
        .unwrap()
    }

    fn own_orders() -> Policy {
        policy(
            "OwnOrders",
            json!({ "Statement": [{
                "Sid": "Own",
                "Effect": "Allow",
                "Action": "orders:*",
                "Resource": "urn:bento::orders:order/*",
                "Condition": { "StringEquals": { "orders:CustomerId": "${principal:Id}" } }
            }] }),
        )
    }

    fn context(customer: &str) -> Context {
        let mut context = Context::new();
        context.set(PRINCIPAL_ID, vec!["ada".to_owned()]);
        context.set("orders:CustomerId", vec![customer.to_owned()]);
        context
    }

    #[test]
    fn everything_is_denied_unless_allowed() {
        assert_eq!(
            evaluate(
                &[],
                "orders:GetOrder",
                "urn:bento::orders:order/1",
                &context("ada")
            ),
            Verdict::NotAllowed
        );
        assert_eq!(
            evaluate(
                &[own_orders()],
                "orders:GetOrder",
                "urn:bento::orders:order/1",
                &context("bob")
            ),
            Verdict::NotAllowed
        );
        assert_eq!(
            evaluate(
                &[own_orders()],
                "orders:GetOrder",
                "urn:bento::orders:order/1",
                &context("ada")
            ),
            Verdict::Allowed {
                policy: "OwnOrders".to_owned(),
                statement: Some("Own".to_owned()),
            }
        );
    }

    #[test]
    fn a_deny_beats_any_allow() {
        let no_cancelling = policy(
            "NoCancelling",
            json!({ "Statement": [{ "Effect": "Deny", "Action": "orders:CancelOrder", "Resource": "*" }] }),
        );
        let everything = policy(
            "Everything",
            json!({ "Statement": [{ "Effect": "Allow", "Action": "*", "Resource": "*" }] }),
        );
        let policies = [everything, own_orders(), no_cancelling];

        assert!(matches!(
            evaluate(&policies, "orders:GetOrder", "urn:bento::orders:order/1", &context("ada")),
            Verdict::Allowed { policy, .. } if policy == "Everything"
        ));
        assert_eq!(
            evaluate(
                &policies,
                "orders:CancelOrder",
                "urn:bento::orders:order/1",
                &context("ada")
            ),
            Verdict::Denied {
                policy: "NoCancelling".to_owned(),
                statement: None,
            }
        );
    }

    #[test]
    fn a_deny_of_what_is_not_the_callers_own_stops_anonymous_callers_too() {
        let policies = [
            policy(
                "Everything",
                json!({ "Statement": [{ "Effect": "Allow", "Action": "*", "Resource": "*" }] }),
            ),
            policy(
                "NotOfOthers",
                json!({ "Statement": [{
                    "Effect": "Deny",
                    "Action": "orders:*",
                    "Resource": "*",
                    "Condition": { "StringNotEquals": { "orders:CustomerId": "${principal:Id}" } }
                }] }),
            ),
        ];
        let denied = |context: &Context| {
            let verdict = evaluate(
                &policies,
                "orders:GetOrder",
                "urn:bento::orders:order/1",
                context,
            );
            matches!(verdict, Verdict::Denied { .. })
        };
        let mut anonymous = Context::new();
        anonymous.set("orders:CustomerId", vec!["ada".to_owned()]);

        assert!(!denied(&context("ada")));
        assert!(denied(&context("bob")));
        assert!(denied(&anonymous));
    }
}
