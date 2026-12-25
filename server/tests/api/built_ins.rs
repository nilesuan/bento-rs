use std::path::Path;

use access_domain::{PolicyDocument, authorization::BUILT_IN_ROLES};
use kernel::{BuiltInPolicy, ModuleAccess};
use serde_json::{Map, Value, json};

/// The command that writes the snapshot anew.
const UPDATE: &str = "UPDATE_SNAPSHOTS=1 cargo test -p server --test api built_ins";

/// `server/built-ins.json` holds the built-in policies that each module
/// ships, with the built-in roles among the access module's, and the
/// revision that its `MODULE_ACCESS` gives them. Each stored built-in records
/// the revision that wrote it, and an older build leaves what a later one
/// wrote as it is (ADR 0040), so two builds in which a module ships different
/// built-ins must never share a revision of that module's. This test fails
/// when a module's built-ins change and its revision does not, and when the
/// snapshot is out of date.
#[test]
fn built_ins_match_their_revision_and_the_committed_snapshot() {
    let current = render();
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("built-ins.json");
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
    if std::env::var_os("UPDATE_SNAPSHOTS").is_some() {
        let text = serde_json::to_string_pretty(&current).expect("render the built-ins");
        std::fs::write(&path, text + "\n").expect("write built-ins.json");
        return;
    }
    panic!(
        "server/built-ins.json is out of date. Once the revision of each module whose built-ins \
         changed is right, run\n\n    {UPDATE}\n\nand commit the updated file."
    );
}

/// Why the snapshot may not go from `committed` to `current`, if it may not:
/// a module's revision is wrong. A module that is gone has none any more.
fn refusal(committed: &Map<String, Value>, current: &Map<String, Value>) -> Option<String> {
    let revision = |built_ins: &Value| built_ins["revision"].as_u64().unwrap_or_default();
    current.iter().find_map(|(module, built_ins)| {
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
            let shipped =
                |built_ins: &Value| (built_ins["roles"].clone(), built_ins["policies"].clone());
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
        committed.iter().find_map(|(from, committed)| {
            let before = revision(committed);
            let moved = names(built_ins).find(|name| names(committed).any(|was| was == *name))?;
            (before > now).then(|| {
                format!(
                    "the built-in policy {moved} moved from {from}, whose revision is {before}, \
                     to {module}, whose revision is {now}: a start would take the stored one for \
                     a later revision's, and leave it as it is. Raise `revision` to {before} in \
                     {declared}"
                )
            })
        })
    })
}

/// The names of the policies that a module ships, as the snapshot has them.
fn names(built_ins: &Value) -> impl Iterator<Item = &str> {
    let policies = built_ins["policies"].as_array().into_iter().flatten();
    policies.filter_map(|policy| policy["name"].as_str())
}

/// A start takes back a policy that its module retired only if the module's
/// revision is no lower than the one that wrote it. So a module that ships
/// no policy any more is compared as well.
#[test]
fn a_revision_never_goes_down_nor_stays_while_the_built_ins_change() {
    let snapshot = |module: &str, revision: u32, policies: &[&str]| {
        let policies: Vec<_> = policies
            .iter()
            .map(|name| json!({ "name": name }))
            .collect();
        let built_ins = json!({ "revision": revision, "policies": policies });
        Map::from_iter([(module.to_owned(), built_ins)])
    };
    let committed = snapshot("loans", 3, &["Borrow"]);
    let refused = |current| refusal(&committed, &current).unwrap_or_default();

    let lowered = refused(snapshot("loans", 1, &[]));
    let kept = refused(snapshot("loans", 3, &[]));
    let moved = refused(snapshot("books", 2, &["Lend", "Borrow"]));

    assert!(lowered.contains("went down, from 3 to 1"), "{lowered}");
    assert!(kept.contains("Raise `revision` to 4"), "{kept}");
    assert!(moved.contains("Borrow moved from loans"), "{moved}");
    for right in [
        snapshot("loans", 4, &[]),
        snapshot("loans", 3, &["Borrow"]),
        snapshot("books", 3, &["Borrow"]),
        snapshot("books", 1, &["Lend"]),
    ] {
        assert_eq!(refused(right), "");
    }
}

/// Every module that declares what it can be asked, by its name: the
/// revision of its built-ins, and each policy and role as the code ships it,
/// in the order of its name, with each document as it is stored.
fn render() -> Map<String, Value> {
    let catalog = server::program().catalog().expect("the catalog");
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
