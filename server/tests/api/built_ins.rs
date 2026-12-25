use std::path::Path;

use access_domain::{PolicyDocument, authorization::BUILT_IN_ROLES};
use kernel::{BuiltInPolicy, ModuleAccess};
use serde_json::{Map, Value, json};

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
    let committed: Option<Map<String, Value>> = std::fs::read_to_string(&path)
        .ok()
        .map(|text| serde_json::from_str(&text).expect("built-ins.json holds an object"));
    if committed.as_ref() == Some(&current) {
        return;
    }

    let update = "UPDATE_SNAPSHOTS=1 cargo test -p server --test api built_ins";
    for (module, current) in &current {
        let Some(committed) = committed.as_ref().and_then(|modules| modules.get(module)) else {
            continue;
        };
        let revision = |built_ins: &Value| built_ins["revision"].as_u64().unwrap_or_default();
        let (before, now) = (revision(committed), revision(current));
        let declared = format!("modules/{module}/domain/src/authorization.rs");
        assert!(
            now >= before,
            "the revision of {module}'s built-ins went down, from {before} to {now}, in \
             {declared}: a revision only grows"
        );
        let shipped =
            |built_ins: &Value| (built_ins["roles"].clone(), built_ins["policies"].clone());
        assert!(
            now > before || shipped(committed) == shipped(current),
            "the built-ins of {module} changed, but their revision is still {before}. An older \
             build would put its own versions back, and two builds of one revision would undo \
             each other's. Raise `revision` to {} in {declared}, then run\n\n    {update}\n\nand \
             commit server/built-ins.json.",
            before + 1
        );
    }
    if std::env::var_os("UPDATE_SNAPSHOTS").is_some() {
        let text = serde_json::to_string_pretty(&current).expect("render the built-ins");
        std::fs::write(&path, text + "\n").expect("write built-ins.json");
        return;
    }
    panic!(
        "server/built-ins.json is out of date. Once the revision of each module whose built-ins \
         changed is right, run\n\n    {update}\n\nand commit the updated file."
    );
}

/// Every module that ships built-ins, by its name: their revision, and each
/// policy and role as the code ships it, in the order of its name, with each
/// document as it is stored.
fn render() -> Map<String, Value> {
    let catalog = server::program().catalog().expect("the catalog");
    let mut modules: Vec<&ModuleAccess> = catalog
        .modules()
        .iter()
        .filter(|module| !module.policies.is_empty())
        .collect();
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
