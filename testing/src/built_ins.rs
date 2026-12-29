//! The built-in roles and policies, committed as `server/built-ins.json`.

use std::path::Path;

use access_domain::{PolicyDocument, authorization::BUILT_IN_ROLES};
use framework::Program;
use kernel::{BuiltInPolicy, ModuleAccess};
use serde_json::{Map, Value, json};

use crate::snapshots;

/// The command that writes the snapshot anew.
const UPDATE: &str = "UPDATE_SNAPSHOTS=1 cargo test -p server --test api built_ins";

/// Fails unless `built-ins.json` in `folder`, which is the `server` crate's
/// own (`env!("CARGO_MANIFEST_DIR")`), holds the built-in policies that each
/// module of `program` ships, with the built-in roles among the access
/// module's, and the revision that its `MODULE_ACCESS` gives them. With
/// `UPDATE_SNAPSHOTS` set it writes the file instead, and so it does where
/// there is none yet, but not in CI.
///
/// Each stored built-in records the revision that wrote it, and an older
/// build leaves what a later one wrote as it is (ADR 0040), so two builds in
/// which a module ships different built-ins must never share a revision of
/// that module's. So it also fails, whatever is set, when a module's
/// built-ins change and its revision does not.
pub fn check_snapshot(program: &Program, folder: impl AsRef<Path>) {
    let current = render(program);
    let path = folder.as_ref().join("built-ins.json");
    let committed: Map<String, Value> = std::fs::read_to_string(&path)
        .ok()
        .map(|text| serde_json::from_str(&text).expect("built-ins.json holds an object"))
        .unwrap_or_default();
    if committed == current {
        return;
    }

    if let Some(refusal) = refusal(&committed, &current) {
        panic!("{refusal}");
    }
    let text = serde_json::to_string_pretty(&current).expect("render the built-ins");
    snapshots::check(
        &path,
        &(text + "\n"),
        &format!(
            "server/built-ins.json is out of date. Once the revision of each module whose \
             built-ins changed is right, run\n\n    {UPDATE}\n\nand commit the updated file."
        ),
    );
}

/// Why the snapshot may not go from `committed` to `current`, if it may not:
/// a module's revision is too low. A module that is gone has none any more.
fn refusal(committed: &Map<String, Value>, current: &Map<String, Value>) -> Option<String> {
    let revision = |built_ins: &Value| built_ins["revision"].as_u64().unwrap_or_default();
    let shipped = |built_ins: &Value| (built_ins["roles"].clone(), built_ins["policies"].clone());
    for (module, built_ins) in current {
        let now = revision(built_ins);
        let declared = format!("modules/{module}/domain/src/authorization.rs");
        if let Some(committed) = committed.get(module) {
            let before = revision(committed);
            if now < before {
                return Some(format!(
                    "the revision of {module}'s built-ins went down, from {before} to {now}, in \
                     {declared}: a revision only grows"
                ));
            }
            if now == before && shipped(committed) != shipped(built_ins) {
                return Some(format!(
                    "the built-ins of {module} changed, but their revision is still {before}. An \
                     older build would put its own versions back, and two builds of one revision \
                     would undo each other's. Raise `revision` to {} in {declared}, then \
                     run\n\n    {UPDATE}\n\nand commit server/built-ins.json.",
                    before + 1
                ));
            }
        }
        for (from, committed) in committed {
            let before = revision(committed);
            for policy in policies_of(built_ins) {
                let name = &policy["name"];
                let Some(was) = policies_of(committed).find(|was| was["name"] == *name) else {
                    continue;
                };
                let needed = if was == policy { before } else { before + 1 };
                if now < needed {
                    return Some(format!(
                        "the built-in policy {name} moved from {from}, whose revision is \
                         {before}, to {module}, whose revision is {now}. Raise `revision` to \
                         {needed} in {declared}, so that a start writes the policy, and an older \
                         build does not put its own version back"
                    ));
                }
            }
        }
    }
    None
}

/// The policies that a module ships, as the snapshot has them.
fn policies_of(built_ins: &Value) -> impl Iterator<Item = &Value> {
    built_ins["policies"].as_array().into_iter().flatten()
}

/// Every module that declares what it can be asked, by its name: the
/// revision of its built-ins, and each policy and role as the code ships it,
/// in the order of its name, with each document as it is stored.
fn render(program: &Program) -> Map<String, Value> {
    let catalog = program.catalog().expect("the catalog");
    let mut modules: Vec<&ModuleAccess> = catalog.modules().iter().collect();
    modules.sort_by_key(|module| module.module);
    let mut rendered = Map::new();
    for module in modules {
        let mut built_ins = Map::new();
        built_ins.insert("revision".to_owned(), json!(module.revision));
        if module.module == access_domain::authorization::MODULE_ACCESS.module {
            built_ins.insert("roles".to_owned(), roles());
        }
        built_ins.insert("policies".to_owned(), policies(module.policies));
        rendered.insert(module.module.to_owned(), Value::Object(built_ins));
    }
    rendered
}

fn roles() -> Value {
    let mut roles: Vec<_> = BUILT_IN_ROLES.iter().collect();
    roles.sort_by_key(|role| role.name);
    roles
        .iter()
        .map(|role| json!({ "name": role.name, "description": role.description }))
        .collect()
}

fn policies(policies: &[BuiltInPolicy]) -> Value {
    let mut policies: Vec<_> = policies.iter().collect();
    policies.sort_by_key(|policy| policy.name);
    policies
        .iter()
        .map(|policy| {
            let document = PolicyDocument::parse(policy.document)
                .unwrap_or_else(|err| panic!("the built-in policy {}: {err}", policy.name));
            json!({
                "name": policy.name,
                "description": policy.description,
                "attachTo": policy.attach_to,
                "document": document.to_value(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A start brings a stored policy in step, or takes back one that its
    /// module retired, only if the module's revision is no lower than the
    /// one that wrote it. So a module that ships no policy any more is
    /// compared as well, and so is a policy that moved to another module.
    #[test]
    fn a_revision_never_goes_down_nor_stays_while_the_built_ins_change() {
        let snapshot = |module: &str, revision: u32, policies: &[(&str, &str)]| {
            let policies: Vec<_> = policies
                .iter()
                .map(|(name, document)| json!({ "name": name, "document": document }))
                .collect();
            let built_ins = json!({ "revision": revision, "policies": policies });
            Map::from_iter([(module.to_owned(), built_ins)])
        };
        let (borrow, tighter) = (("Borrow", "any book"), ("Borrow", "one's own"));
        let committed = snapshot("loans", 3, &[borrow]);

        for (current, reason) in [
            (snapshot("loans", 1, &[]), "went down, from 3 to 1"),
            (snapshot("loans", 3, &[]), "Raise `revision` to 4"),
            (snapshot("loans", 3, &[tighter]), "Raise `revision` to 4"),
            (snapshot("books", 2, &[borrow]), "Raise `revision` to 3"),
            (snapshot("books", 3, &[tighter]), "Raise `revision` to 4"),
        ] {
            let said = refusal(&committed, &current).unwrap_or_default();
            assert!(said.contains(reason), "{reason}: {said}");
        }
        for current in [
            snapshot("loans", 3, &[borrow]),
            snapshot("loans", 4, &[]),
            snapshot("loans", 4, &[tighter]),
            snapshot("books", 3, &[borrow]),
            snapshot("books", 4, &[tighter]),
            snapshot("books", 1, &[("Lend", "any book")]),
        ] {
            assert_eq!(refusal(&committed, &current), None);
        }
    }
}
