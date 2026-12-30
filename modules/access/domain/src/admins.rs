//! Who may be an admin, where the settings list them, and which policies make
//! one (ADR 0183).
//!
//! An admin is whoever may do everything, or change who may do what: write a
//! policy, give a role, make another service account's client secret. The
//! modules mark the actions that do ([`Action::decides_access`]), and a
//! statement that allows every action that they declare gives everything,
//! however it is written: `*`, a list of them all, or a `NotAction` that
//! leaves none out.

use std::collections::BTreeSet;

use kernel::{AccessRequest, Action};
use uuid::Uuid;

use crate::{
    Catalog, Context, Effect, Policy, PolicyDocument, Verdict, document::Statement, evaluate,
    evaluation::evaluate_with,
};

/// What of an admin's power a policy gives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Power {
    /// Every action there is, by one statement.
    Everything,
    /// These, which change who may do what. At least one.
    Over(Vec<Action>),
}

/// Tells which policies give an admin's power, by every action that the
/// modules declare.
#[derive(Debug, Clone)]
pub struct Powers {
    actions: Vec<Action>,
}

impl Powers {
    pub fn new(catalog: &Catalog) -> Self {
        Self {
            actions: catalog.actions().collect(),
        }
    }

    /// What of an admin's power `document` gives whoever it applies to, by
    /// what it allows alone: what it denies, and its conditions, may leave
    /// less. None for a policy that gives nothing of it.
    pub fn of(&self, document: &PolicyDocument) -> Option<Power> {
        let statements = document.statements();
        if statements.iter().any(|allow| self.gives_everything(allow)) {
            return Some(Power::Everything);
        }
        let given = |action: &Action| {
            statements.iter().any(|statement| {
                statement.effect == Effect::Allow
                    && statement.names(action.name())
                    && action.changes_access(statement.is_about_the_caller())
            })
        };
        let actions: Vec<_> = self.actions.iter().copied().filter(given).collect();
        (!actions.is_empty()).then_some(Power::Over(actions))
    }

    fn gives_everything(&self, statement: &Statement) -> bool {
        let names = |action: &Action| statement.names(action.name());
        statement.effect == Effect::Allow && self.actions.iter().all(names)
    }
}

/// The users and service accounts that may be admins, as the settings list
/// them.
#[derive(Debug, Clone)]
pub struct Admins {
    listed: BTreeSet<Uuid>,
    powers: Powers,
}

impl Admins {
    pub fn new(listed: impl IntoIterator<Item = Uuid>, catalog: &Catalog) -> Self {
        Self {
            listed: listed.into_iter().collect(),
            powers: Powers::new(catalog),
        }
    }

    /// The ids on the list, in their order.
    pub fn ids(&self) -> impl Iterator<Item = Uuid> {
        self.listed.iter().copied()
    }

    /// Whether the user or service account `id` is on the list.
    pub fn lists(&self, id: Uuid) -> bool {
        self.listed.contains(&id)
    }

    /// Evaluates `policies` for a request of the user or service account
    /// `caller`, or of nobody known, as [`evaluate`] does,
    /// and whoever is not on the list gets nothing of an admin's power from
    /// them:
    ///
    /// - a statement that allows every action does not count, whatever its
    ///   resources and its conditions;
    /// - nothing allows a request that
    ///   [changes who may do what](AccessRequest::changes_access).
    ///
    /// What denies counts for everybody. Being on the list gives nothing.
    pub fn evaluate<'a>(
        &self,
        caller: Option<Uuid>,
        policies: impl IntoIterator<Item = &'a Policy>,
        request: &AccessRequest,
        context: &Context,
    ) -> Verdict {
        let (action, resource) = (request.action().name(), request.resource());
        if caller.is_some_and(|id| self.lists(id)) {
            return evaluate(policies, action, resource, context);
        }
        let verdict = evaluate_with(policies, action, resource, context, |statement| {
            !self.powers.gives_everything(statement)
        });
        match verdict {
            Verdict::Allowed { .. } if request.changes_access() => Verdict::NotAllowed,
            verdict => verdict,
        }
    }
}

#[cfg(test)]
mod tests {
    use kernel::{ModuleAccess, Timestamp};
    use serde_json::{Value, json};

    use super::*;
    use crate::{PRINCIPAL_ID, PolicyName, authorization};

    const GET_ORDER: Action = Action::new("orders:GetOrder");
    const CANCEL_ORDER: Action = Action::new("orders:CancelOrder");
    const MAKE_KEY: Action = Action::new("robots:MakeKey").decides_access_of_others();

    fn module(module: &'static str, actions: &'static [Action]) -> ModuleAccess {
        ModuleAccess {
            module,
            actions,
            resource_types: &["thing"],
            condition_keys: &[],
            policies: &[],
            revision: 1,
            retired_policies: &[],
        }
    }

    fn catalog() -> Catalog {
        Catalog::new([
            authorization::MODULE_ACCESS,
            module("orders", &[GET_ORDER, CANCEL_ORDER]),
            module("robots", &[MAKE_KEY]),
        ])
        .unwrap()
    }

    fn policy(document: &Value) -> Policy {
        Policy::create(
            PolicyName::parse("Tested").unwrap(),
            "",
            PolicyDocument::from_value(document).unwrap(),
            Timestamp::from_timestamp(0, 0).unwrap(),
        )
        .unwrap()
    }

    fn allow(fields: Value) -> Policy {
        let mut statement = json!({ "Effect": "Allow", "Resource": "*" });
        let Value::Object(fields) = fields else {
            panic!("the fields of a statement");
        };
        statement.as_object_mut().unwrap().extend(fields);
        if statement.get("NotResource").is_some() {
            statement.as_object_mut().unwrap().remove("Resource");
        }
        policy(&json!({ "Statement": statement }))
    }

    /// Every action that a module of the tests declares, by name.
    fn every_action() -> Vec<&'static str> {
        catalog().actions().map(Action::name).collect()
    }

    /// What `policy` lets `caller` do, where the list has `listed`.
    fn verdict(
        listed: &[Uuid],
        caller: Option<Uuid>,
        policy: &Policy,
        request: &AccessRequest,
    ) -> Verdict {
        let mut context = Context::new();
        if let Some(id) = caller {
            context.set(PRINCIPAL_ID, vec![id.to_string()]);
        }
        Admins::new(listed.iter().copied(), &catalog()).evaluate(
            caller,
            [policy],
            request,
            &context,
        )
    }

    fn allows(verdict: &Verdict) -> bool {
        matches!(verdict, Verdict::Allowed { .. })
    }

    #[test]
    fn what_allows_every_action_counts_for_the_listed_alone_however_it_is_written() {
        let (ada, bob) = (Uuid::now_v7(), Uuid::now_v7());
        for whole in [
            allow(json!({ "Action": "*" })),
            allow(json!({ "Action": every_action() })),
            allow(json!({ "Action": ["access:*", "orders:*", "robots:make?ey"] })),
            allow(json!({ "NotAction": "orders:NoSuchAction" })),
            // Whatever it is about, and whenever it applies.
            allow(json!({ "Action": "*", "Resource": "urn:bento::orders:*" })),
            allow(json!({ "Action": "*", "NotResource": "urn:bento::orders:thing/2" })),
            allow(json!({ "Action": "*", "Condition": { "Bool": { "robots:Is": "false" } } })),
        ] {
            let written = whole.document().to_value();
            assert_eq!(
                Powers::new(&catalog()).of(whole.document()),
                Some(Power::Everything),
                "{written}"
            );
            let request = GET_ORDER.on("urn:bento::orders:thing/1");
            let conditional = written["Statement"][0].get("Condition").is_some();
            assert_eq!(
                allows(&verdict(&[ada], Some(ada), &whole, &request)),
                !conditional,
                "{written}"
            );
            for caller in [Some(bob), None] {
                assert_eq!(
                    verdict(&[ada], caller, &whole, &request),
                    Verdict::NotAllowed,
                    "{written}"
                );
            }
        }
    }

    #[test]
    fn what_allows_all_but_one_action_is_a_policy_like_any_other() {
        let (ada, bob) = (Uuid::now_v7(), Uuid::now_v7());
        let mut all_but_one = every_action();
        all_but_one.retain(|action| *action != "orders:CancelOrder");
        for most in [
            allow(json!({ "NotAction": "orders:CancelOrder" })),
            allow(json!({ "Action": all_but_one })),
        ] {
            let read = GET_ORDER.on("urn:bento::orders:thing/1");
            let write = authorization::PUT_POLICY.on("urn:bento::access:policy/Any");

            assert!(allows(&verdict(&[ada], Some(bob), &most, &read)));
            assert!(allows(&verdict(&[ada], Some(ada), &most, &write)));
            assert_eq!(
                verdict(&[ada], Some(bob), &most, &write),
                Verdict::NotAllowed,
                "it still changes who may do what"
            );
            assert!(matches!(
                Powers::new(&catalog()).of(most.document()),
                Some(Power::Over(actions)) if actions.contains(&authorization::PUT_POLICY)
                    && !actions.contains(&GET_ORDER)
            ));
        }
    }

    #[test]
    fn nothing_lets_others_change_who_may_do_what_but_their_own_account_where_that_gives_nothing() {
        let (ada, bob) = (Uuid::now_v7(), Uuid::now_v7());
        let own = "urn:bento::robots:thing/${principal:Id}";
        let keys = allow(
            json!({ "Action": ["robots:MakeKey", "access:AttachUserPolicy"],
                                 "Resource": ["*", own] }),
        );
        let own_account = |id: Uuid| MAKE_KEY.on(kernel::urn("robots", "thing", id));
        let attach = |id: Uuid| {
            authorization::ATTACH_USER_POLICY
                .on(kernel::urn("users", "user", id))
                .on_own_account()
        };

        for (what, request, others) in [
            ("a key", own_account(bob), false),
            ("their own key", own_account(bob).on_own_account(), true),
            // Whoever gives themselves a policy has more than before.
            ("a policy of their own", attach(bob), false),
        ] {
            assert_eq!(
                allows(&verdict(&[ada], Some(bob), &keys, &request)),
                others,
                "{what}"
            );
            assert!(allows(&verdict(&[ada, bob], Some(bob), &keys, &request)));
        }
    }

    #[test]
    fn a_deny_counts_for_everybody_and_the_list_gives_nothing() {
        let (ada, bob) = (Uuid::now_v7(), Uuid::now_v7());
        let deny = policy(&json!({ "Statement": [
            { "Effect": "Allow", "Action": "orders:*", "Resource": "*" },
            { "Effect": "Deny", "Action": "*", "Resource": "*" },
        ] }));
        let nothing = policy(&json!({ "Statement": {
            "Effect": "Allow", "Action": "orders:CancelOrder", "Resource": "*",
        } }));
        let request = GET_ORDER.on("urn:bento::orders:thing/1");
        let change = authorization::PUT_POLICY.on("urn:bento::access:policy/Any");

        for caller in [Some(ada), Some(bob), None] {
            for asked in [&request, &change] {
                assert!(
                    matches!(
                        verdict(&[ada], caller, &deny, asked),
                        Verdict::Denied { .. }
                    ),
                    "a denial stays one"
                );
                assert_eq!(
                    verdict(&[ada], caller, &nothing, asked),
                    Verdict::NotAllowed
                );
            }
        }
    }

    #[test]
    fn a_policys_power_is_what_it_allows_of_what_changes_who_may_do_what() {
        let powers = Powers::new(&catalog());
        let own = "urn:bento::robots:thing/${principal:id}";
        let over = |actions: &[Action]| Some(Power::Over(actions.to_vec()));
        for (document, power) in [
            (json!({ "Action": "orders:*" }), None),
            (json!({ "Action": "access:List*" }), None),
            (
                json!({ "Action": ["orders:GetOrder", "access:assignrole"] }),
                over(&[authorization::ASSIGN_ROLE]),
            ),
            (json!({ "Action": "robots:MakeKey" }), over(&[MAKE_KEY])),
            // A robot that makes a key for itself.
            (json!({ "Action": "robots:MakeKey", "Resource": own }), None),
            (
                json!({ "Action": "robots:MakeKey", "Resource": [own, "urn:bento::robots:*"] }),
                over(&[MAKE_KEY]),
            ),
            (
                json!({ "Action": "robots:MakeKey", "NotResource": own }),
                over(&[MAKE_KEY]),
            ),
            // A user who gives themselves a policy.
            (
                json!({ "Action": "access:AttachUserPolicy",
                        "Resource": "urn:bento::users:user/${principal:Id}" }),
                over(&[authorization::ATTACH_USER_POLICY]),
            ),
        ] {
            assert_eq!(
                powers.of(allow(document.clone()).document()),
                power,
                "{document}"
            );
        }
        let denied = policy(&json!({ "Statement": {
            "Effect": "Deny", "Action": "*", "Resource": "*",
        } }));
        assert_eq!(powers.of(denied.document()), None);
    }
}
