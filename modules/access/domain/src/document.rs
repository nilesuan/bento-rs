//! Policy documents, in the grammar of AWS IAM identity-based policies:
//!
//! ```json
//! {
//!   "Version": "2012-10-17",
//!   "Statement": [
//!     {
//!       "Sid": "ReadOwnOrders",
//!       "Effect": "Allow",
//!       "Action": ["orders:GetOrder", "orders:ListOrders"],
//!       "Resource": "urn:bento::orders:order/*",
//!       "Condition": { "StringEquals": { "orders:CustomerId": "${principal:Id}" } }
//!     }
//!   ]
//! }
//! ```
//!
//! A statement applies to a request when its action, its resource and every
//! condition match. There is no `Principal`: a policy applies to the roles
//! it is attached to.

use kernel::{TenantId, URN_PREFIX};
use serde_json::{Map, Value};

use crate::{
    AccessError, Context, PRINCIPAL_ID, condition,
    condition::Condition,
    pattern::{Pattern, Syntax},
};

/// The only `Version` there is: the IAM grammar this one follows.
pub const VERSION: &str = "2012-10-17";

/// A parsed, structurally valid policy document. Whether the names in it
/// exist is checked separately, by [`Catalog::validate`](crate::Catalog::validate).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyDocument {
    statements: Vec<Statement>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    Allow,
    Deny,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Statement {
    pub(crate) sid: Option<String>,
    pub(crate) effect: Effect,
    pub(crate) actions: Targets,
    pub(crate) resources: Targets,
    pub(crate) conditions: Vec<Condition>,
}

/// `Action` or `NotAction`; `Resource` or `NotResource`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Targets {
    pub(crate) not: bool,
    pub(crate) patterns: Vec<Pattern>,
}

impl PolicyDocument {
    /// The largest document accepted, in bytes of compact JSON.
    pub const MAX_BYTES: usize = 16 * 1024;

    /// Parses a document from JSON text.
    pub fn parse(json: &str) -> Result<Self, AccessError> {
        let value: Value = serde_json::from_str(json)
            .map_err(|err| AccessError::InvalidPolicy(format!("not valid JSON: {err}")))?;
        Self::from_value(&value)
    }

    /// Parses a document from JSON.
    pub fn from_value(value: &Value) -> Result<Self, AccessError> {
        if value.to_string().len() > Self::MAX_BYTES {
            return Err(AccessError::InvalidPolicy(format!(
                "the document is larger than {} bytes",
                Self::MAX_BYTES
            )));
        }
        let document = parse_document(value).map_err(AccessError::InvalidPolicy)?;
        if document.to_value().to_string().len() > Self::MAX_BYTES {
            return Err(AccessError::InvalidPolicy(format!(
                "the canonical document is larger than {} bytes",
                Self::MAX_BYTES
            )));
        }
        Ok(document)
    }

    /// The document as JSON, in canonical form: `Version` first, then
    /// `Statement` as an array.
    pub fn to_value(&self) -> Value {
        let mut document = Map::new();
        document.insert("Version".to_owned(), Value::String(VERSION.to_owned()));
        document.insert(
            "Statement".to_owned(),
            Value::Array(self.statements.iter().map(Statement::to_value).collect()),
        );
        Value::Object(document)
    }

    pub(crate) fn statements(&self) -> &[Statement] {
        &self.statements
    }
}

impl Statement {
    /// Whether the statement applies to `action` on `resource`.
    ///
    /// Where the request has no value for a variable, as an anonymous caller
    /// has none for `${principal:Id}`, an `Allow` that uses it does not
    /// apply. In a `Deny`, the patterns that use it match nothing, so that
    /// one with `StringNotEquals` or `NotResource` denies (ADR 0140).
    pub(crate) fn applies(&self, action: &str, resource: &str, context: &Context) -> bool {
        (self.effect == Effect::Deny || self.variables_resolve(context))
            && self.actions.matches(action, context, true)
            && self.resources.matches(resource, context, false)
            && self
                .conditions
                .iter()
                .all(|condition| condition.holds(context))
    }

    fn variables_resolve(&self, context: &Context) -> bool {
        self.variables().all(|key| context.single(key).is_some())
    }

    /// Whether it is about `action`, on whatever and under whatever
    /// condition: an action has no variables, so no request matters.
    pub(crate) fn names(&self, action: &str) -> bool {
        self.actions.matches(action, &Context::new(), true)
    }

    /// Whether every resource that it is about has the caller's id in its
    /// name, `${principal:Id}`: their own account, and nobody else's.
    pub(crate) fn is_about_the_caller(&self) -> bool {
        let own = |resource: &Pattern| {
            let mut variables = resource.variables();
            variables.any(|key| key.eq_ignore_ascii_case(PRINCIPAL_ID))
        };
        !self.resources.not && self.resources.patterns.iter().all(own)
    }

    /// Whether it is about `rest`, such as `orders:order/1`, in `tenant`, by a
    /// pattern that names the tenant's place on its own: a tenant's id in
    /// `urn:bento:<id>:orders:order/*`, or any with `*` there. Neither `*`
    /// alone nor a `NotResource` names it: whoever wrote one said nothing of
    /// tenants (ADR 0221).
    pub(crate) fn names_in(&self, tenant: TenantId, rest: &str, context: &Context) -> bool {
        let tenant = tenant.to_string();
        let names = |resource: &Pattern| {
            let Some((place, after)) = tenants_place(resource.source()) else {
                return false;
            };
            let matches = |part: &str, text: &str| {
                Pattern::parse(part, RESOURCE)
                    .is_ok_and(|pattern| pattern.matches(text, context, false))
            };
            is_a_place(place) && matches(place, &tenant) && matches(after, rest)
        };
        !self.resources.not && self.resources.patterns.iter().any(names)
    }

    /// The keys of every variable the statement uses.
    pub(crate) fn variables(&self) -> impl Iterator<Item = &str> {
        let in_resources = self.resources.patterns.iter().flat_map(Pattern::variables);
        let in_conditions = self
            .conditions
            .iter()
            .flat_map(|condition| condition.values().iter().flat_map(Pattern::variables));
        in_resources.chain(in_conditions)
    }

    fn to_value(&self) -> Value {
        let mut statement = Map::new();
        if let Some(sid) = &self.sid {
            statement.insert("Sid".to_owned(), Value::String(sid.clone()));
        }
        let effect = match self.effect {
            Effect::Allow => "Allow",
            Effect::Deny => "Deny",
        };
        statement.insert("Effect".to_owned(), Value::String(effect.to_owned()));
        let (action, resource) = (
            if self.actions.not {
                "NotAction"
            } else {
                "Action"
            },
            if self.resources.not {
                "NotResource"
            } else {
                "Resource"
            },
        );
        statement.insert(action.to_owned(), self.actions.to_value());
        statement.insert(resource.to_owned(), self.resources.to_value());
        if !self.conditions.is_empty() {
            statement.insert(
                "Condition".to_owned(),
                condition::to_value(&self.conditions),
            );
        }
        Value::Object(statement)
    }
}

impl Targets {
    fn matches(&self, value: &str, context: &Context, ignore_case: bool) -> bool {
        let listed = self
            .patterns
            .iter()
            .any(|pattern| pattern.matches(value, context, ignore_case));
        listed != self.not
    }

    fn to_value(&self) -> Value {
        condition::one_or_many(self.patterns.iter().map(Pattern::source))
    }
}

fn parse_document(value: &Value) -> Result<PolicyDocument, String> {
    let document = value
        .as_object()
        .ok_or("a policy document is a JSON object with a Statement")?;
    for key in document.keys() {
        if !["Version", "Statement"].contains(&key.as_str()) {
            return Err(format!(
                "unknown element {key:?} in the document; it has a Version and a Statement"
            ));
        }
    }
    match document.get("Version") {
        None => {}
        Some(Value::String(version)) if version == VERSION => {}
        Some(other) => return Err(format!("Version must be {VERSION:?}, not {other}")),
    }
    let statements = match document.get("Statement") {
        Some(Value::Array(statements)) if !statements.is_empty() => statements
            .iter()
            .enumerate()
            .map(|(index, statement)| parse_statement(statement, &format!("Statement[{index}]")))
            .collect::<Result<Vec<_>, _>>()?,
        Some(statement @ Value::Object(_)) => vec![parse_statement(statement, "Statement")?],
        _ => {
            return Err(
                "Statement must be a statement object or a non-empty array of them".to_owned(),
            );
        }
    };
    Ok(PolicyDocument { statements })
}

fn parse_statement(value: &Value, path: &str) -> Result<Statement, String> {
    let statement = value
        .as_object()
        .ok_or_else(|| format!("{path} must be an object"))?;
    for key in statement.keys() {
        match key.as_str() {
            "Sid" | "Effect" | "Action" | "NotAction" | "Resource" | "NotResource"
            | "Condition" => {}
            "Principal" | "NotPrincipal" => {
                return Err(format!(
                    "{path}: {key} is not supported; a policy applies to the roles it is attached to"
                ));
            }
            other => {
                return Err(format!(
                    "{path}: unknown element {other:?}; a statement has Sid, Effect, Action or \
                     NotAction, Resource or NotResource, and Condition"
                ));
            }
        }
    }
    let sid = match statement.get("Sid") {
        None => None,
        Some(Value::String(sid)) if is_sid(sid) => Some(sid.clone()),
        Some(_) => {
            return Err(format!("{path}.Sid must be 1 to 128 letters and digits"));
        }
    };
    let effect = match statement.get("Effect").and_then(Value::as_str) {
        Some("Allow") => Effect::Allow,
        Some("Deny") => Effect::Deny,
        _ => return Err(format!("{path}.Effect must be \"Allow\" or \"Deny\"")),
    };
    let actions = targets(statement, path, ["Action", "NotAction"], check_action)?;
    let resources = targets(statement, path, ["Resource", "NotResource"], check_resource)?;
    let conditions = match statement.get("Condition") {
        None => Vec::new(),
        Some(conditions) => condition::parse(conditions, &format!("{path}.Condition"))?,
    };
    Ok(Statement {
        sid,
        effect,
        actions,
        resources,
        conditions,
    })
}

/// Reads exactly one of `[element, not_element]`.
fn targets(
    statement: &Map<String, Value>,
    path: &str,
    [element, not_element]: [&str; 2],
    check: fn(&str) -> Result<Syntax, String>,
) -> Result<Targets, String> {
    let (name, not, value) = match (statement.get(element), statement.get(not_element)) {
        (Some(value), None) => (element, false, value),
        (None, Some(value)) => (not_element, true, value),
        (Some(_), Some(_)) => {
            return Err(format!(
                "{path} has both {element} and {not_element}; keep one"
            ));
        }
        (None, None) => return Err(format!("{path} needs {element} or {not_element}")),
    };
    let path = format!("{path}.{name}");
    let sources: Vec<&str> = match value {
        Value::String(one) => vec![one.as_str()],
        Value::Array(many) if !many.is_empty() => many
            .iter()
            .map(|item| {
                item.as_str()
                    .ok_or_else(|| format!("{path} must hold strings"))
            })
            .collect::<Result<_, _>>()?,
        _ => {
            return Err(format!(
                "{path} must be a string or a non-empty array of strings"
            ));
        }
    };
    let patterns = sources
        .into_iter()
        .map(|source| {
            let syntax = check(source).map_err(|reason| format!("{path}: {reason}"))?;
            Pattern::parse(source, syntax).map_err(|reason| format!("{path}: {reason}"))
        })
        .collect::<Result<_, String>>()?;
    Ok(Targets { not, patterns })
}

/// `*`, or `<module>:<Operation>` with wildcards in the operation.
fn check_action(action: &str) -> Result<Syntax, String> {
    let wildcards = Syntax {
        wildcards: true,
        variables: false,
    };
    if action == "*" {
        return Ok(wildcards);
    }
    match action.split_once(':') {
        Some((module, operation))
            if is_module(module)
                && !operation.is_empty()
                && operation
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '*' || c == '?') =>
        {
            Ok(wildcards)
        }
        _ => Err(format!(
            "{action:?} is not an action; write `*` or `<module>:<Operation>`, such as \
             `orders:GetOrder` or `orders:Get*`"
        )),
    }
}

/// What a resource may hold: wildcards and variables.
pub(crate) const RESOURCE: Syntax = Syntax {
    wildcards: true,
    variables: true,
};

/// What `resource` has in the tenant's place, where that is written out, and
/// what comes after it: nothing and `orders:order/*` in
/// `urn:bento::orders:order/*`, and `*` in place of nothing in
/// `urn:bento:*:orders:order/*`. None where a wildcard stands for the place
/// and for what is around it, as in `*` and in `urn:bento:*`.
pub(crate) fn tenants_place(resource: &str) -> Option<(&str, &str)> {
    resource.strip_prefix(URN_PREFIX)?.split_once(':')
}

/// Whether `place` can stand for a tenant: an id or a part of one, with
/// wildcards, and nothing else. A variable cannot: nobody's facts are a
/// tenant's id but `principal:Tenant`, where `*` says the same, since a caller
/// reaches the things of one tenant alone.
pub(crate) fn is_a_place(place: &str) -> bool {
    !place.is_empty()
        && place
            .bytes()
            .all(|b| b.is_ascii_hexdigit() || b"-*?".contains(&b))
}

/// `*`, or a resource's name, a URN (`kernel::urn`), with wildcards and
/// variables. The catalog checks its parts.
fn check_resource(resource: &str) -> Result<Syntax, String> {
    match resource.strip_prefix("urn:") {
        _ if resource == "*" => Ok(RESOURCE),
        Some(rest) if !rest.is_empty() => Ok(RESOURCE),
        _ => Err(format!(
            "{resource:?} is not a resource; write `*` or a URN, \
             `urn:bento:<tenant>:<module>:<type>/<id>`, such as `urn:bento::orders:order/*`"
        )),
    }
}

/// A module prefix: lower-case letters, digits and underscores, starting
/// with a letter, like the module's directory.
pub(crate) fn is_module(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_lowercase())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

fn is_sid(sid: &str) -> bool {
    !sid.is_empty() && sid.len() <= 128 && sid.bytes().all(|b| b.is_ascii_alphanumeric())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn invalid(document: Value) -> String {
        match PolicyDocument::from_value(&document) {
            Err(AccessError::InvalidPolicy(reason)) => reason,
            other => panic!("expected an invalid policy, got {other:?}"),
        }
    }

    #[test]
    fn parses_and_writes_back_the_canonical_form() {
        let document = PolicyDocument::from_value(&json!({
            "Statement": {
                "Sid": "ReadOwnOrders",
                "Effect": "Allow",
                "Action": ["orders:GetOrder", "orders:ListOrders"],
                "Resource": "urn:bento::orders:order/*",
                "Condition": { "StringEquals": { "orders:CustomerId": "${principal:Id}" } }
            }
        }))
        .unwrap();

        assert_eq!(
            document.to_value(),
            json!({
                "Version": "2012-10-17",
                "Statement": [{
                    "Sid": "ReadOwnOrders",
                    "Effect": "Allow",
                    "Action": ["orders:GetOrder", "orders:ListOrders"],
                    "Resource": "urn:bento::orders:order/*",
                    "Condition": { "StringEquals": { "orders:CustomerId": "${principal:Id}" } }
                }]
            })
        );
        assert_eq!(
            PolicyDocument::from_value(&document.to_value()).unwrap(),
            document
        );
    }

    #[test]
    fn statements_apply_by_action_resource_and_condition() {
        let document = PolicyDocument::parse(
            r#"{ "Statement": [{
                "Effect": "Allow",
                "Action": "orders:Get*",
                "Resource": "urn:bento::orders:order/*",
                "Condition": { "StringEquals": { "orders:CustomerId": "${principal:Id}" } }
            }] }"#,
        )
        .unwrap();
        let statement = &document.statements()[0];
        let mut context = Context::new();
        context.set("principal:Id", vec!["ada".to_owned()]);
        context.set("orders:CustomerId", vec!["ada".to_owned()]);

        assert!(statement.applies("orders:GetOrder", "urn:bento::orders:order/1", &context));
        assert!(
            statement.applies("ORDERS:getorder", "urn:bento::orders:order/1", &context),
            "actions ignore case"
        );
        assert!(!statement.applies("orders:CancelOrder", "urn:bento::orders:order/1", &context));
        assert!(
            !statement.applies("orders:GetOrder", "ORDERS:order/1", &context),
            "resources do not"
        );

        context.set("orders:CustomerId", vec!["bob".to_owned()]);
        assert!(!statement.applies("orders:GetOrder", "urn:bento::orders:order/1", &context));
    }

    #[test]
    fn not_action_and_not_resource_apply_to_everything_else() {
        let document = PolicyDocument::from_value(&json!({ "Statement": [{
            "Effect": "Deny",
            "NotAction": "users:GetUser",
            "NotResource": "urn:bento::users:user/${principal:Id}"
        }] }))
        .unwrap();
        let statement = &document.statements()[0];
        let mut context = Context::new();
        context.set("principal:Id", vec!["ada".to_owned()]);

        assert!(statement.applies("orders:GetOrder", "urn:bento::orders:order/1", &context));
        assert!(!statement.applies("users:GetUser", "urn:bento::orders:order/1", &context));
        assert!(!statement.applies("orders:GetOrder", "urn:bento::users:user/ada", &context));
        assert!(
            statement.applies(
                "orders:GetOrder",
                "urn:bento::users:user/ada",
                &Context::new()
            ),
            "no resource is the caller's own"
        );
    }

    #[test]
    fn without_a_variables_value_an_allow_gives_nothing_and_a_deny_does_what_iams_does() {
        const ID: &str = "${principal:Id}";
        let customer = |operator: &str, values: Value| {
            json!({
                "Resource": "*",
                "Condition": { operator: { "orders:CustomerId": values } }
            })
        };
        let own = "urn:bento::users:user/${principal:Id}";
        let orders = "urn:bento::orders:order/*";
        let mut missing = Context::new();
        missing.set("orders:CustomerId", vec!["ada".to_owned()]);
        let mut several = missing.clone();
        several.set("principal:Id", vec!["ada".to_owned(), "bob".to_owned()]);
        let mut stranger = missing.clone();
        stranger.set("principal:Id", vec!["nobody".to_owned()]);

        for (rest, denies) in [
            // Nothing equals a value that is not there, or is like it.
            (customer("StringEquals", json!(ID)), false),
            (customer("StringEqualsIgnoreCase", json!(ID)), false),
            (customer("StringLike", json!("*${principal:Id}*")), false),
            (customer("ForAnyValue:StringEquals", json!(ID)), false),
            (customer("ForAllValues:StringEquals", json!(ID)), false),
            (customer("StringNotEquals", json!(ID)), true),
            (customer("StringNotEqualsIgnoreCase", json!(ID)), true),
            (customer("StringNotLike", json!("*${principal:Id}*")), true),
            (customer("ForAnyValue:StringNotEquals", json!(ID)), true),
            (customer("ForAllValues:StringNotEquals", json!(ID)), true),
            (json!({ "Resource": own }), false),
            (json!({ "NotResource": own }), true),
            // What stands beside it still counts.
            (customer("StringEquals", json!(["ada", ID])), true),
            (customer("StringEquals", json!(["bob", ID])), false),
            (customer("StringNotEquals", json!(["ada", ID])), false),
            (customer("StringNotEquals", json!(["bob", ID])), true),
            (json!({ "Resource": [orders, own] }), true),
            (json!({ "NotResource": [orders, own] }), false),
            // A pattern needs a value for each of its variables.
            (
                customer(
                    "StringNotEquals",
                    json!("${orders:CustomerId}${principal:Id}"),
                ),
                true,
            ),
            (
                json!({ "NotResource": "urn:bento::orders:order/${orders:CustomerId}${principal:Id}" }),
                true,
            ),
            // Where the request lacks the condition's key too, that decides.
            (
                json!({ "Resource": "*", "Condition": { "StringEquals": { "orders:Status": ID } } }),
                false,
            ),
            (
                json!({ "Resource": "*", "Condition": { "StringEqualsIfExists": { "orders:Status": ID } } }),
                true,
            ),
            (
                json!({ "Resource": "*", "Condition": { "ForAllValues:StringEquals": { "orders:Status": ID } } }),
                true,
            ),
        ] {
            let applies = |effect: &str, context: &Context| {
                let mut statement = rest.clone();
                statement["Effect"] = json!(effect);
                statement["Action"] = json!("*");
                parse_statement(&statement, "Statement").unwrap().applies(
                    "orders:GetOrder",
                    "urn:bento::orders:order/1",
                    context,
                )
            };
            for without in [&missing, &several] {
                assert_eq!(applies("Deny", without), denies, "{rest}");
                assert!(!applies("Allow", without), "{rest}");
            }
            for effect in ["Deny", "Allow"] {
                assert_eq!(applies(effect, &stranger), denies, "{effect} {rest}");
            }
        }
    }

    #[test]
    fn refuses_what_iam_would_refuse_and_says_why() {
        for (document, reason) in [
            (json!([]), "a JSON object"),
            (json!({ "Statement": [] }), "non-empty array"),
            (
                json!({ "Version": "2008-10-17", "Statement": {} }),
                "Version must be",
            ),
            (
                json!({ "Id": "x", "Statement": {} }),
                "unknown element \"Id\"",
            ),
            (
                json!({ "Statement": [{ "Effect": "Allow", "Action": "*", "Resource": "*", "Principal": "*" }] }),
                "Principal is not supported",
            ),
            (
                json!({ "Statement": [{ "Effect": "Allow", "Action": "*", "Resource": "*", "Condtion": {} }] }),
                "unknown element \"Condtion\"",
            ),
            (
                json!({ "Statement": [{ "Effect": "allow", "Action": "*", "Resource": "*" }] }),
                "Statement[0].Effect",
            ),
            (
                json!({ "Statement": [{ "Effect": "Allow", "Resource": "*" }] }),
                "needs Action or NotAction",
            ),
            (
                json!({ "Statement": [{ "Effect": "Allow", "Action": "*", "NotAction": "*", "Resource": "*" }] }),
                "both Action and NotAction",
            ),
            (
                json!({ "Statement": [{ "Effect": "Allow", "Action": "*" }] }),
                "needs Resource or NotResource",
            ),
            (
                json!({ "Statement": [{ "Effect": "Allow", "Action": [], "Resource": "*" }] }),
                "non-empty array of strings",
            ),
            (
                json!({ "Statement": [{ "Effect": "Allow", "Action": "GetOrder", "Resource": "*" }] }),
                "is not an action",
            ),
            (
                json!({ "Statement": [{ "Effect": "Allow", "Action": "Orders:GetOrder", "Resource": "*" }] }),
                "is not an action",
            ),
            (
                json!({ "Statement": [{ "Effect": "Allow", "Action": "*", "Resource": "order/1" }] }),
                "is not a resource",
            ),
            (
                json!({ "Statement": [{ "Effect": "Allow", "Action": "*", "Resource": "orders:order/1" }] }),
                "write `*` or a URN",
            ),
            (
                json!({ "Statement": [{ "Effect": "Allow", "Action": "*", "Resource": "urn:" }] }),
                "is not a resource",
            ),
            (
                json!({ "Statement": [{ "Effect": "Allow", "Action": "*", "Resource": "*", "Sid": "no spaces" }] }),
                "Sid must be",
            ),
            (
                json!({ "Statement": [{ "Effect": "Allow", "Action": "*", "Resource": "*", "Condition": { "Nope": { "k:K": "v" } } }] }),
                "Statement[0].Condition.Nope: unknown operator",
            ),
        ] {
            let reason_given = invalid(document.clone());
            assert!(reason_given.contains(reason), "{document}: {reason_given}");
        }
    }

    #[test]
    fn refuses_documents_that_are_too_large() {
        let actions: Vec<String> = (0..2_000).map(|n| format!("orders:Action{n}")).collect();

        let reason = invalid(
            json!({ "Statement": [{ "Effect": "Allow", "Action": actions, "Resource": "*" }] }),
        );

        assert!(reason.contains("larger than"), "{reason}");
    }

    #[test]
    fn invalid_json_text_is_reported() {
        assert!(matches!(
            PolicyDocument::parse("{ nope"),
            Err(AccessError::InvalidPolicy(reason)) if reason.starts_with("not valid JSON")
        ));
    }

    mod properties {
        use proptest::prelude::*;
        use proptest::string::string_regex;

        use super::*;

        /// Names that documents hold, so that any JSON often holds them too.
        const NAMES: &[&str] = &[
            "Version",
            "2012-10-17",
            "Statement",
            "Sid",
            "Effect",
            "Allow",
            "Deny",
            "Action",
            "NotAction",
            "Resource",
            "NotResource",
            "Condition",
            "Principal",
            "*",
            "orders:Get*",
            "urn:",
            "urn:bento::orders:order/*",
            "${principal:Id}",
            "${",
            "StringLike",
            "ForAllValues:NumericLessThanIfExists",
            "Null",
            "IpAddress",
            "DateEquals",
            "true",
            "::ffff:203.0.113.0/120",
            "2026-12-31T23:59:60Z",
            "-99999999999999",
        ];

        /// Any JSON, a few levels deep, often with the names of documents.
        fn any_json() -> impl Strategy<Value = Value> {
            let name = prop_oneof![
                prop::sample::select(NAMES).prop_map(str::to_owned),
                prop::collection::vec(any::<char>(), 0..12).prop_map(String::from_iter),
            ];
            let leaf = prop_oneof![
                Just(Value::Null),
                any::<bool>().prop_map(Value::from),
                any::<i64>().prop_map(Value::from),
                any::<f64>().prop_map(Value::from),
                name.clone().prop_map(Value::from),
            ];
            leaf.prop_recursive(3, 24, 4, move |inner| {
                prop_oneof![
                    prop::collection::vec(inner.clone(), 0..4).prop_map(Value::Array),
                    prop::collection::vec((name.clone(), inner), 0..4)
                        .prop_map(|entries| Value::Object(entries.into_iter().collect())),
                ]
            })
        }

        fn action() -> impl Strategy<Value = String> + Clone {
            prop_oneof![
                Just("*".to_owned()),
                string_regex("[a-z][a-z0-9_]{0,6}:[A-Za-z0-9*?]{1,10}").unwrap(),
            ]
        }

        fn resource() -> impl Strategy<Value = String> + Clone {
            prop_oneof![
                Just("*".to_owned()),
                string_regex("urn:[a-z0-9:/*?.-]{1,20}").unwrap(),
                string_regex(concat!(
                    "urn:bento::[a-z]{1,6}:[a-z]{1,6}/[a-z0-9]{0,4}",
                    "(\\$\\{principal:Id\\}|\\$\\{[*?$]\\}|\\*)?",
                ))
                .unwrap(),
            ]
        }

        /// A string, or an array of one or more.
        fn one_or_more(
            each: impl Strategy<Value = String> + Clone,
        ) -> impl Strategy<Value = Value> {
            prop_oneof![
                each.clone().prop_map(Value::from),
                prop::collection::vec(each, 1..4).prop_map(Value::from),
            ]
        }

        /// Conditions with operators of each kind, quantifiers, `IfExists`
        /// and a variable.
        fn condition() -> impl Strategy<Value = Value> {
            prop::sample::select(vec![
                json!({ "StringEquals": { "orders:CustomerId": "${principal:Id}" } }),
                json!({ "StringNotEquals": { "orders:CustomerId": "${principal:Id}" } }),
                json!({ "StringNotLike": { "orders:CustomerId": ["b*", "*${principal:Id}"] } }),
                json!({
                    "ForAnyValue:StringLike": { "principal:Group": ["ops_*", "admin?"] },
                    "Bool": { "test:Flag": true },
                }),
                json!({
                    "DateLessThan": { "request:CurrentTime": "2026-12-31T23:59:59Z" },
                    "NotIpAddressIfExists": {
                        "request:SourceIp": ["203.0.113.0/24", "::ffff:10.0.0.0/104"],
                    },
                }),
                json!({
                    "ForAllValues:NumericGreaterThanEquals": { "orders:Total": 100 },
                    "Null": { "orders:Coupon": "true" },
                }),
            ])
        }

        fn statement() -> impl Strategy<Value = Value> {
            (
                prop::option::of(string_regex("[A-Za-z0-9]{1,16}").unwrap()),
                any::<bool>(),
                (any::<bool>(), one_or_more(action())),
                (any::<bool>(), one_or_more(resource())),
                prop::option::of(condition()),
            )
                .prop_map(
                    |(sid, allow, (not_action, actions), (not_resource, resources), condition)| {
                        let mut statement = Map::new();
                        if let Some(sid) = sid {
                            statement.insert("Sid".to_owned(), Value::from(sid));
                        }
                        let effect = if allow { "Allow" } else { "Deny" };
                        statement.insert("Effect".to_owned(), Value::from(effect));
                        let action = if not_action { "NotAction" } else { "Action" };
                        statement.insert(action.to_owned(), actions);
                        let resource = if not_resource {
                            "NotResource"
                        } else {
                            "Resource"
                        };
                        statement.insert(resource.to_owned(), resources);
                        if let Some(condition) = condition {
                            statement.insert("Condition".to_owned(), condition);
                        }
                        Value::Object(statement)
                    },
                )
        }

        /// A document as an admin could write one: with or without its
        /// `Version`, and one statement or an array of them.
        fn document() -> impl Strategy<Value = Value> {
            let statements = prop_oneof![
                statement(),
                prop::collection::vec(statement(), 1..4).prop_map(Value::Array),
            ];
            (any::<bool>(), statements).prop_map(|(versioned, statements)| {
                let mut document = Map::new();
                if versioned {
                    document.insert("Version".to_owned(), Value::from(VERSION));
                }
                document.insert("Statement".to_owned(), statements);
                Value::Object(document)
            })
        }

        /// A document with one of its values, or itself, replaced by any
        /// JSON.
        fn edited_document() -> impl Strategy<Value = Value> {
            (document(), any::<prop::sample::Index>(), any_json()).prop_map(
                |(mut document, index, with)| {
                    let mut remaining = index.index(values_in(&document));
                    replace(&mut document, &mut remaining, &with);
                    document
                },
            )
        }

        /// How many values `value` holds, itself included.
        fn values_in(value: &Value) -> usize {
            1 + match value {
                Value::Array(items) => items.iter().map(values_in).sum(),
                Value::Object(entries) => entries.values().map(values_in).sum(),
                _ => 0,
            }
        }

        /// Replaces with `with` the value that comes `remaining` values
        /// after `value`, depth first.
        fn replace(value: &mut Value, remaining: &mut usize, with: &Value) -> bool {
            if *remaining == 0 {
                *value = with.clone();
                return true;
            }
            *remaining -= 1;
            match value {
                Value::Array(items) => items.iter_mut().any(|item| replace(item, remaining, with)),
                Value::Object(entries) => entries
                    .values_mut()
                    .any(|item| replace(item, remaining, with)),
                _ => false,
            }
        }

        proptest! {
            #[test]
            fn a_stored_document_reads_back_the_same(written in document()) {
                let document = PolicyDocument::from_value(&written).unwrap();

                let stored = document.to_value().to_string();
                let read = PolicyDocument::parse(&stored).unwrap();

                prop_assert!(stored.len() <= PolicyDocument::MAX_BYTES);
                prop_assert_eq!(read.to_value(), document.to_value());
                prop_assert_eq!(read, document);
            }

            /// `nobody` is in no name, fact or other pattern here, so a
            /// pattern that uses it matches nothing, as one without a value.
            #[test]
            fn without_an_id_a_caller_may_do_no_more_than_one_whose_id_nothing_has(
                written in statement(),
                customer in prop::option::of(prop::sample::select(&["ada", "bob"][..])),
            ) {
                let statement = parse_statement(&written, "Statement").unwrap();
                let mut anonymous = Context::new();
                if let Some(customer) = customer {
                    anonymous.set("orders:CustomerId", vec![customer.to_owned()]);
                }
                let mut stranger = anonymous.clone();
                stranger.set("principal:Id", vec!["nobody".to_owned()]);
                let applies = |context: &Context| {
                    statement.applies("orders:GetOrder", "urn:bento::orders:order/1", context)
                };

                let uses_the_id = statement.variables().next().is_some();
                let gives_nothing = statement.effect == Effect::Allow && uses_the_id;
                prop_assert_eq!(applies(&anonymous), applies(&stranger) && !gives_nothing);
            }

            #[test]
            fn reading_any_json_as_a_document_never_panics(
                value in prop_oneof![any_json(), edited_document()],
            ) {
                let _ = PolicyDocument::from_value(&value);
                let _ = PolicyDocument::parse(&value.to_string());
            }
        }
    }
}
