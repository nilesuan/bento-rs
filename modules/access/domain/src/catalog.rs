use kernel::{BuiltInPolicy, ModuleAccess};

use crate::{
    AccessError, PolicyDocument,
    document::{Statement, is_module},
    evaluation::GLOBAL_KEYS,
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
}

impl Catalog {
    /// Fails when two modules share a prefix, or a module names an action or
    /// a key outside its own prefix.
    pub fn new(modules: impl IntoIterator<Item = ModuleAccess>) -> Result<Self, String> {
        let modules: Vec<ModuleAccess> = modules.into_iter().collect();
        for (index, module) in modules.iter().enumerate() {
            let prefix = module.module;
            if !is_module(prefix) {
                return Err(format!("{prefix:?} is not a valid module prefix"));
            }
            if modules[..index].iter().any(|other| other.module == prefix) {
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
        Ok(Self { modules })
    }

    /// The policies that ship with the modules.
    pub fn built_in_policies(&self) -> impl Iterator<Item = &BuiltInPolicy> {
        self.modules.iter().flat_map(|module| module.policies)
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

    fn check_resource(&self, pattern: &Pattern) -> Result<(), String> {
        let source = pattern.source();
        if source == "*" {
            return Ok(());
        }
        let module = self.module_of(source)?;
        let rest = source.split_once(':').map_or("", |(_, rest)| rest);
        let resource_type = rest.split('/').next().unwrap_or_default();
        let selector = Pattern::parse(
            resource_type,
            crate::pattern::Syntax {
                wildcards: true,
                variables: true,
            },
        )?;
        if !module
            .resource_types
            .iter()
            .any(|ty| selector.could_match(ty))
        {
            return Err(format!(
                "the resource {source:?} has no type {resource_type:?}. {} has {}",
                module.module,
                list(module.resource_types)
            ));
        }
        Ok(())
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

fn list(names: &[&str]) -> String {
    if names.is_empty() {
        "none".to_owned()
    } else {
        names.join(", ")
    }
}

#[cfg(test)]
mod tests {
    use kernel::{Action, ConditionKey};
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
            "Resource": ["orders:order/*", "orders:*", "*"],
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
                json!({ "Effect": "Deny", "Action": "*", "Resource": "orders:item*/*" }),
                "has no type",
            ),
            (
                json!({ "Effect": "Deny", "Action": "*", "Resource": "orders:ordr/*" }),
                "has no type \"ordr\"",
            ),
            (
                json!({ "Effect": "Deny", "Action": "*", "Resource": "billing:invoice/*" }),
                "module \"billing\"",
            ),
            (
                json!({ "Effect": "Deny", "Action": "*", "Resource": "*", "Condition": { "StringEquals": { "orders:Customer": "x" } } }),
                "unknown condition key \"orders:Customer\"",
            ),
            (
                json!({ "Effect": "Deny", "Action": "*", "Resource": "orders:order/${principal:Name}" }),
                "unknown condition key \"principal:Name\"",
            ),
        ] {
            let reason_given = check(statement.clone()).unwrap_err();
            assert!(reason_given.contains(reason), "{statement}: {reason_given}");
            assert!(reason_given.starts_with("Statement[0]: "), "{reason_given}");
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
}
