use kernel::{APP, Action, ModuleAccess};

use crate::{
    AccessError, PolicyDocument,
    document::{Statement, is_module},
    evaluation::{GLOBAL_KEYS, PRINCIPAL_GROUP, PRINCIPAL_ROLE},
    pattern::Pattern,
};

/// Every name a policy may use: the actions, resource types and condition
/// keys that the modules declare, plus the global keys.
///
/// Documents are checked against it when they are written, so that a typo
/// (`orders:GetOrdr`, `orders:CustomerID`) is an error instead of a
/// statement that silently never applies. That matters most in a `Deny`.
#[derive(Debug, Clone)]
pub struct Catalog {
    modules: Vec<ModuleAccess>,
    /// Those of modules that are gone ([`Catalog::retiring`]).
    retired_policies: Vec<&'static str>,
    /// Modules whose policies are not installed
    /// ([`Catalog::without_installing`]).
    not_installed: Vec<&'static str>,
}

/// Later than any revision that a module ever has.
const ANY_REVISION: u32 = u32::MAX;

impl Catalog {
    /// Fails when two modules share a prefix, a module names an action or a
    /// key outside its own prefix, two built-in policies share a name, or one
    /// is both shipped and retired.
    pub fn new(modules: impl IntoIterator<Item = ModuleAccess>) -> Result<Self, String> {
        let modules: Vec<ModuleAccess> = modules.into_iter().collect();
        for (index, module) in modules.iter().enumerate() {
            let prefix = module.module;
            if !is_module(prefix) {
                return Err(format!("{prefix:?} is not a valid module prefix"));
            }
            if modules
                .iter()
                .take(index)
                .any(|other| other.module == prefix)
            {
                return Err(format!("two modules declare the prefix {prefix:?}"));
            }
            let own = |name: &str| {
                name.strip_prefix(prefix)
                    .and_then(|rest| rest.strip_prefix(':'))
                    .is_some_and(|rest| !rest.is_empty())
            };
            for action in module.actions {
                if !own(action.name()) {
                    return Err(format!("{prefix} declares {action}, outside its prefix"));
                }
            }
            for key in module.condition_keys {
                if !own(key.name()) {
                    return Err(format!(
                        "{prefix} declares the key {key}, outside its prefix"
                    ));
                }
            }
        }
        let mut names: Vec<&str> = modules
            .iter()
            .flat_map(|module| module.policies)
            .map(|policy| policy.name)
            .collect();
        names.sort_unstable();
        if let Some([name, _]) = names
            .windows(2)
            .find(|pair| matches!(pair, [a, b] if a == b))
        {
            return Err(format!("two built-in policies are named {name:?}"));
        }
        let retired: Vec<&'static str> = modules
            .iter()
            .flat_map(|module| module.retired_policies)
            .copied()
            .collect();
        let catalog = Self {
            modules,
            retired_policies: Vec::new(),
            not_installed: Vec::new(),
        };
        catalog.check_not_shipped(&retired)?;
        Ok(catalog)
    }

    /// The same catalog, which also retires the built-in policies `names`:
    /// those of modules that the program no longer has, where a module that
    /// it has lists its own. Fails when one of them is still shipped.
    pub fn retiring(mut self, names: &[&'static str]) -> Result<Self, String> {
        self.check_not_shipped(names)?;
        self.retired_policies = names.to_vec();
        Ok(self)
    }

    /// The same catalog, for a process that runs without `modules`:
    /// `InstallBuiltIns` installs none of the policies that ship with them.
    /// What they declare stays, since another process may run them, now or
    /// later: their names are names that a policy may use, and their policies
    /// are known, stored or not ([`Catalog::ships`]).
    pub fn without_installing(mut self, modules: impl IntoIterator<Item = &'static str>) -> Self {
        self.not_installed = modules.into_iter().collect();
        self
    }

    /// Whether the policies that ship with `module` are installed.
    pub fn installs(&self, module: &str) -> bool {
        !self.not_installed.contains(&module)
    }

    /// Whether a module ships a built-in policy named `name`, installed or
    /// not. Nobody else's may take the name: with one that does, the module's
    /// own could not be installed.
    pub fn ships(&self, name: &str) -> bool {
        self.modules
            .iter()
            .flat_map(|module| module.policies)
            .any(|policy| policy.name == name)
    }

    fn check_not_shipped(&self, retired: &[&'static str]) -> Result<(), String> {
        match retired.iter().find(|name| self.ships(name)) {
            Some(name) => Err(format!(
                "the built-in policy {name:?} is both shipped and retired"
            )),
            None => Ok(()),
        }
    }

    /// The last revision of the built-in policy `name` that the code retires,
    /// so that `InstallBuiltIns` detaches and deletes it: the one of the
    /// module that lists it, and any for a module that is gone, whose
    /// revisions no code knows any more. None for a policy that the code does
    /// not retire: one that is not shipped either, such as one that a newer
    /// release installed, is left as it is.
    pub fn retires(&self, name: &str) -> Option<u32> {
        if self.retired_policies.contains(&name) {
            return Some(ANY_REVISION);
        }
        self.modules
            .iter()
            .filter(|module| module.retired_policies.contains(&name))
            .map(|module| module.revision)
            .max()
    }

    /// What each module declared, its built-in policies among it.
    pub fn modules(&self) -> &[ModuleAccess] {
        &self.modules
    }

    /// Every action that the modules declare.
    pub fn actions(&self) -> impl Iterator<Item = Action> {
        self.modules
            .iter()
            .flat_map(|module| module.actions)
            .copied()
    }

    /// Checks that every action, resource and condition key in `document`
    /// exists.
    pub fn validate(&self, document: &PolicyDocument) -> Result<(), AccessError> {
        for (index, statement) in document.statements().iter().enumerate() {
            self.validate_statement(statement).map_err(|reason| {
                AccessError::InvalidPolicy(format!("Statement[{index}]: {reason}"))
            })?;
        }
        Ok(())
    }

    fn validate_statement(&self, statement: &Statement) -> Result<(), String> {
        for pattern in &statement.actions.patterns {
            self.check_action(pattern)?;
        }
        for pattern in &statement.resources.patterns {
            self.check_resource(pattern)?;
        }
        for condition in &statement.conditions {
            self.check_key(condition.key())?;
        }
        for key in statement.variables() {
            self.check_key(key)?;
            // A variable stands for one value; these keys hold a list, so
            // what uses them would match nothing. Keys ignore case, here as
            // where they are checked and looked up.
            if [PRINCIPAL_ROLE, PRINCIPAL_GROUP]
                .iter()
                .any(|list| list.eq_ignore_ascii_case(key))
            {
                return Err(format!(
                    "${{{key}}} holds a list, so it cannot be a variable: test it in a \
                     Condition with ForAnyValue: instead"
                ));
            }
        }
        Ok(())
    }

    fn check_action(&self, pattern: &Pattern) -> Result<(), String> {
        let source = pattern.source();
        if source == "*" {
            return Ok(());
        }
        let module = self.module_of(source)?;
        let known = module
            .actions
            .iter()
            .any(|action| pattern.matches(action.name(), &crate::Context::new(), true));
        if known {
            Ok(())
        } else {
            let actions: Vec<&str> = module.actions.iter().map(|action| action.name()).collect();
            Err(format!(
                "the action {source:?} matches no action. {} has {}",
                module.module,
                list(&actions)
            ))
        }
    }

    /// A resource is `*`, or a pattern that matches the names of resources
    /// of a type that a module declares: `urn:<app>::<module>:<type>/<id>`
    /// ([`kernel::urn()`]). The app, tenant, module and type are checked in
    /// turn, wildcards and all. A `*` may stand for any run of characters,
    /// `:` and `/` included, so what comes after one is not checked.
    fn check_resource(&self, pattern: &Pattern) -> Result<(), String> {
        let source = pattern.source();
        if source == "*" {
            return Ok(());
        }
        let app = format!("urn:{APP}:");
        if !pattern.could_match_from(&app) {
            return Err(format!(
                "the resource {source:?} is not one of this application's, whose names start \
                 with `{app}`"
            ));
        }
        let tenant = format!("{app}:");
        if !pattern.could_match_from(&tenant) {
            return Err(format!(
                "the resource {source:?} names a tenant, and no resource belongs to one yet: \
                 leave the tenant empty, as in `{tenant}<module>:<type>/<id>`"
            ));
        }
        let shape = format!("names here are `{tenant}<module>:<type>/<id>`");
        let modules: Vec<&ModuleAccess> = self
            .modules
            .iter()
            .filter(|module| pattern.could_match_from(&format!("{tenant}{}:", module.module)))
            .collect();
        if modules.is_empty() {
            let prefixes: Vec<&str> = self.modules.iter().map(|module| module.module).collect();
            return Err(match written(source, &tenant, ':') {
                Some(name) => format!(
                    "the resource {source:?} names the module {name:?}, which does not exist. \
                     The modules are {}",
                    list(&prefixes)
                ),
                None => format!(
                    "the resource {source:?} matches no resource: {shape}, and the modules are {}",
                    list(&prefixes)
                ),
            });
        }
        let named = modules.iter().any(|module| {
            module
                .resource_types
                .iter()
                .any(|kind| pattern.could_match_past(&kernel::urn(module.module, kind, "")))
        });
        if named {
            return Ok(());
        }
        for module in &modules {
            if let Some(kind) = written(source, &format!("{tenant}{}:", module.module), '/')
                && !module.resource_types.contains(&kind)
            {
                return Err(format!(
                    "the resource {source:?} has no type {kind:?}. {} has {}",
                    module.module,
                    list(module.resource_types)
                ));
            }
        }
        let types: Vec<String> = modules
            .iter()
            .map(|module| format!("{} has {}", module.module, list(module.resource_types)))
            .collect();
        Err(format!(
            "the resource {source:?} matches no resource: {shape}, with an id after the type, \
             and {}",
            types.join("; ")
        ))
    }

    fn check_key(&self, key: &str) -> Result<(), String> {
        let known = GLOBAL_KEYS
            .iter()
            .copied()
            .chain(
                self.modules
                    .iter()
                    .flat_map(|module| module.condition_keys.iter().map(|key| key.name())),
            )
            .any(|known| known.eq_ignore_ascii_case(key));
        if known {
            return Ok(());
        }
        let mut keys: Vec<&str> = GLOBAL_KEYS.to_vec();
        keys.extend(
            self.modules
                .iter()
                .flat_map(|module| module.condition_keys.iter().map(|key| key.name())),
        );
        Err(format!(
            "unknown condition key {key:?}. The keys are {}",
            list(&keys)
        ))
    }

    fn module_of(&self, source: &str) -> Result<&ModuleAccess, String> {
        let prefix = source.split_once(':').map_or(source, |(prefix, _)| prefix);
        self.modules
            .iter()
            .find(|module| module.module == prefix)
            .ok_or_else(|| {
                let prefixes: Vec<&str> = self.modules.iter().map(|module| module.module).collect();
                format!(
                    "{source:?} names the module {prefix:?}, which does not exist. The modules are {}",
                    list(&prefixes)
                )
            })
    }
}

/// What `source` holds between `prefix` and the next `end`, if it is
/// written out, without wildcards or variables.
fn written<'a>(source: &'a str, prefix: &str, end: char) -> Option<&'a str> {
    let (name, _) = source.strip_prefix(prefix)?.split_once(end)?;
    (!name.contains(['*', '?', '$'])).then_some(name)
}

fn list(names: &[&str]) -> String {
    if names.is_empty() {
        "none".to_owned()
    } else {
        names.join(", ")
    }
}

#[cfg(test)]
mod tests {
    use kernel::{Action, BuiltInPolicy, ConditionKey};
    use serde_json::json;

    use super::*;

    const ORDERS: ModuleAccess = ModuleAccess {
        module: "orders",
        actions: &[
            Action::new("orders:GetOrder"),
            Action::new("orders:CancelOrder"),
        ],
        resource_types: &["order"],
        condition_keys: &[ConditionKey::new("orders:CustomerId")],
        policies: &[],
        revision: 2,
        retired_policies: &[],
    };

    fn catalog() -> Catalog {
        Catalog::new([ORDERS]).unwrap()
    }

    fn check(statement: serde_json::Value) -> Result<(), String> {
        let document = PolicyDocument::from_value(&json!({ "Statement": statement })).unwrap();
        catalog().validate(&document).map_err(|err| match err {
            AccessError::InvalidPolicy(reason) => reason,
            other => panic!("{other:?}"),
        })
    }

    #[test]
    fn accepts_known_names_wildcards_and_global_keys() {
        check(json!({
            "Effect": "Allow",
            "Action": ["orders:GetOrder", "orders:*", "orders:*Order", "*"],
            "Resource": ["urn:bento::orders:order/*", "urn:bento::orders:order?*", "urn:bento::orders:order/exact-id", "urn:bento::orders:*", "*"],
            "Condition": {
                "StringEquals": { "orders:customerid": "${principal:Id}" },
                "IpAddress": { "request:SourceIp": "10.0.0.0/8" }
            }
        }))
        .unwrap();
    }

    #[test]
    fn refuses_typos_and_unknown_modules() {
        for (statement, reason) in [
            (
                json!({ "Effect": "Deny", "Action": "orders:CancelOrdr", "Resource": "*" }),
                "matches no action. orders has orders:GetOrder, orders:CancelOrder",
            ),
            (
                json!({ "Effect": "Deny", "Action": "orders:List*", "Resource": "*" }),
                "matches no action",
            ),
            (
                json!({ "Effect": "Deny", "Action": "order:GetOrder", "Resource": "*" }),
                "module \"order\", which does not exist",
            ),
            (
                json!({ "Effect": "Deny", "Action": "*", "Resource": "urn:bento::orders:item*/*" }),
                "matches no resource",
            ),
            (
                json!({ "Effect": "Deny", "Action": "*", "Resource": "urn:bento::orders:ordr/*" }),
                "has no type \"ordr\"",
            ),
            (
                json!({ "Effect": "Deny", "Action": "*", "Resource": "urn:bento::billing:invoice/*" }),
                "module \"billing\"",
            ),
            (
                json!({ "Effect": "Deny", "Action": "*", "Resource": "*", "Condition": { "StringEquals": { "orders:Customer": "x" } } }),
                "unknown condition key \"orders:Customer\"",
            ),
            (
                json!({ "Effect": "Deny", "Action": "*", "Resource": "urn:bento::orders:order/${principal:Name}" }),
                "unknown condition key \"principal:Name\"",
            ),
        ] {
            let reason_given = check(statement.clone()).unwrap_err();
            assert!(reason_given.contains(reason), "{statement}: {reason_given}");
            assert!(reason_given.starts_with("Statement[0]: "), "{reason_given}");
        }
    }

    #[test]
    fn resources_are_urns_of_this_application_and_a_known_type() {
        for resource in [
            "urn:bento::orders:order/0193",
            "urn:bento::orders:*",
            "urn:bento::*",
            "urn:*",
            "urn:*:*:orders:order/*",
            "urn:bento::ord*:order/*",
            "urn:bento::orders:?rder/*",
            "urn:bento::*/${principal:Id}",
        ] {
            let statement = json!({ "Effect": "Allow", "Action": "*", "Resource": resource });
            assert_eq!(check(statement), Ok(()), "{resource}");
        }

        for (resource, reason) in [
            (
                "urn:other::orders:order/*",
                "is not one of this application's, whose names start with `urn:bento:`",
            ),
            (
                "urn:bento:acme:orders:order/*",
                "no resource belongs to one yet",
            ),
            (
                "urn:bento::bill*:invoice/*",
                "names here are `urn:bento::<module>:<type>/<id>`, and the modules are orders",
            ),
            ("urn:bento::orders", "the modules are orders"),
            (
                "urn:bento::orders:?rdr/*",
                "matches no resource: names here are `urn:bento::<module>:<type>/<id>`, with an \
                 id after the type, and orders has order",
            ),
            ("urn:bento::orders:order/", "with an id after the type"),
            ("urn:bento::orders:order", "with an id after the type"),
        ] {
            let statement = json!({ "Effect": "Deny", "Action": "*", "Resource": resource });
            let reason_given = check(statement).unwrap_err();
            assert!(reason_given.contains(reason), "{resource}: {reason_given}");
        }
    }

    #[test]
    fn modules_keep_to_their_own_prefix() {
        let duplicate = Catalog::new([ORDERS, ORDERS]).unwrap_err();
        assert!(duplicate.contains("two modules"), "{duplicate}");

        const STRAY: &[Action] = &[Action::new("users:GetUser")];
        let stray = Catalog::new([ModuleAccess {
            actions: STRAY,
            ..ORDERS
        }])
        .unwrap_err();
        assert!(stray.contains("outside its prefix"), "{stray}");
    }

    #[test]
    fn a_key_that_holds_a_list_is_no_variable() {
        for key in [
            "principal:Role",
            "principal:Group",
            "PRINCIPAL:ROLE",
            "principal:group",
        ] {
            let in_resource = check(json!({
                "Effect": "Deny",
                "Action": "orders:GetOrder",
                "Resource": format!("urn:bento::orders:order/${{{key}}}")
            }))
            .unwrap_err();
            assert!(in_resource.contains("holds a list"), "{in_resource}");
            let in_condition = check(json!({
                "Effect": "Deny",
                "Action": "orders:GetOrder",
                "Resource": "*",
                "Condition": { "StringEquals": { "orders:CustomerId": format!("${{{key}}}") } }
            }))
            .unwrap_err();
            assert!(in_condition.contains("holds a list"), "{in_condition}");
        }
    }

    #[test]
    fn a_built_in_policy_name_belongs_to_one_module_and_is_shipped_or_retired() {
        const SELF_SERVICE: &[BuiltInPolicy] = &[BuiltInPolicy {
            name: "SelfService",
            description: "",
            document: "{}",
            attach_to: &[],
        }];
        let users = ModuleAccess {
            module: "users",
            actions: &[],
            resource_types: &[],
            condition_keys: &[],
            policies: SELF_SERVICE,
            revision: 1,
            retired_policies: &[],
        };
        let orders = ModuleAccess {
            policies: SELF_SERVICE,
            ..ORDERS
        };

        let twice = Catalog::new([users, orders]).unwrap_err();
        assert!(
            twice.contains("two built-in policies are named \"SelfService\""),
            "{twice}"
        );

        let without = ModuleAccess {
            retired_policies: &["SelfService"],
            ..ORDERS
        };
        for both in [
            Catalog::new([users, without]),
            Catalog::new([users]).unwrap().retiring(&["SelfService"]),
        ] {
            let both = both.unwrap_err();
            assert!(both.contains("both shipped and retired"), "{both}");
        }
    }

    /// Another process may run the module.
    #[test]
    fn a_policy_may_name_what_is_of_a_module_whose_policies_are_not_installed() {
        let users = ModuleAccess {
            module: "users",
            actions: &[],
            resource_types: &[],
            condition_keys: &[],
            policies: &[],
            revision: 1,
            retired_policies: &[],
        };
        let statement = json!({
            "Effect": "Allow",
            "Action": "orders:GetOrder",
            "Resource": "urn:bento::orders:order/*",
            "Condition": { "StringEquals": { "orders:CustomerId": "${principal:Id}" } }
        });
        let document = PolicyDocument::from_value(&json!({ "Statement": statement })).unwrap();

        let catalog = Catalog::new([users, ORDERS])
            .unwrap()
            .without_installing(["orders"]);

        assert!(!catalog.installs("orders"));
        assert!(catalog.installs("users"));
        assert_eq!(catalog.validate(&document), Ok(()));
    }

    /// A module's own at its revision, so that one it ships again later
    /// stays, and those of a module that is gone at whatever revision that
    /// module had come to.
    #[test]
    fn a_policy_is_retired_by_its_module_or_for_a_module_that_is_gone() {
        let orders = ModuleAccess {
            retired_policies: &["OrdersAudit"],
            ..ORDERS
        };

        let catalog = Catalog::new([orders])
            .unwrap()
            .retiring(&["BillingSelfService"])
            .unwrap();

        assert_eq!(catalog.retires("OrdersAudit"), Some(2));
        assert_eq!(catalog.retires("BillingSelfService"), Some(u32::MAX));
        assert_eq!(catalog.retires("OrdersSelfService"), None);
    }
}
