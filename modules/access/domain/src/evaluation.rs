//! Evaluating policies for a request, with IAM's rules: everything is
//! denied unless a statement allows it, and a statement that denies it wins
//! over any that allows it.

use std::collections::BTreeMap;

use crate::{Effect, Policy};

/// The id of the signed-in user making the request. Missing for anonymous
/// callers. `urn:bento::users:user/${principal:Id}` is the caller's own user.
pub const PRINCIPAL_ID: &str = "principal:Id";
/// Every role the caller holds, the implicit `authenticated` or
/// `anonymous` included, and those of its groups. Multivalued.
pub const PRINCIPAL_ROLE: &str = "principal:Role";
/// Every group the caller is a member of. Multivalued; missing for a
/// caller in no group.
pub const PRINCIPAL_GROUP: &str = "principal:Group";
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

/// Evaluates `policies` for `action` on `resource`.
pub fn evaluate<'a>(
    policies: impl IntoIterator<Item = &'a Policy>,
    action: &str,
    resource: &str,
    context: &Context,
) -> Verdict {
    let mut allowed = None;
    for policy in policies {
        for statement in policy.document().statements() {
            if !statement.applies(action, resource, context) {
                continue;
            }
            match statement.effect {
                Effect::Deny => {
                    return Verdict::Denied {
                        policy: policy.name().to_string(),
                        statement: statement.sid.clone(),
                    };
                }
                Effect::Allow => {
                    allowed
                        .get_or_insert_with(|| (policy.name().to_string(), statement.sid.clone()));
                }
            }
        }
    }
    match allowed {
        Some((policy, statement)) => Verdict::Allowed { policy, statement },
        None => Verdict::NotAllowed,
    }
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
    fn a_deny_with_a_variable_does_not_stop_anonymous_callers_and_one_with_null_does() {
        let denies = |condition: serde_json::Value, context: &Context| {
            let everything = policy(
                "Everything",
                json!({ "Statement": [{ "Effect": "Allow", "Action": "*", "Resource": "*" }] }),
            );
            let deny = policy(
                "Deny",
                json!({ "Statement": [{
                    "Effect": "Deny",
                    "Action": "*",
                    "Resource": "*",
                    "Condition": condition
                }] }),
            );
            let verdict = evaluate(
                &[everything, deny],
                "orders:GetOrder",
                "urn:bento::orders:order/1",
                context,
            );
            matches!(verdict, Verdict::Denied { .. })
        };
        let mut anonymous = Context::new();
        anonymous.set("orders:CustomerId", vec!["ada".to_owned()]);

        let of_others = json!({ "StringNotEquals": { "orders:CustomerId": "${principal:Id}" } });
        assert!(denies(of_others.clone(), &context("bob")));
        assert!(!denies(of_others.clone(), &context("ada")));
        assert!(
            !denies(of_others, &anonymous),
            "IAM's would: docs/architecture.md says that this one does not"
        );

        let without_an_id = json!({ "Null": { "principal:Id": "true" } });
        assert!(denies(without_an_id.clone(), &anonymous));
        assert!(!denies(without_an_id, &context("bob")));
    }
}
