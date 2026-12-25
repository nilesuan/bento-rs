use std::path::Path;

use access_domain::{PolicyDocument, authorization::BUILT_IN_ROLES};
use framework::BUILT_INS_REVISION;
use serde_json::{Value, json};

/// `server/built-ins.json` holds the built-in roles and policies that the
/// code ships, and their revision, `BUILT_INS_REVISION`. Each stored
/// built-in records the revision that wrote it, and an older build leaves
/// what a later one wrote as it is (ADR 0040), so two builds that ship
/// different built-ins must never share a revision. This test fails when the
/// built-ins change and the revision does not, and when the snapshot is out
/// of date.
#[test]
fn built_ins_match_their_revision_and_the_committed_snapshot() {
    let current = render();
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("built-ins.json");
    let committed: Option<Value> = std::fs::read_to_string(&path)
        .ok()
        .map(|text| serde_json::from_str(&text).expect("built-ins.json holds JSON"));
    if committed.as_ref() == Some(&current) {
        return;
    }

    let update = "UPDATE_SNAPSHOTS=1 cargo test -p server --test api built_ins";
    if let Some(committed) = &committed {
        let revision = committed["revision"].as_u64().unwrap_or_default();
        let shipped =
            |built_ins: &Value| (built_ins["roles"].clone(), built_ins["policies"].clone());
        assert!(
            u64::from(BUILT_INS_REVISION) >= revision,
            "BUILT_INS_REVISION went down, from {revision} to {BUILT_INS_REVISION}: a revision \
             only grows"
        );
        assert!(
            u64::from(BUILT_INS_REVISION) > revision || shipped(committed) == shipped(&current),
            "the built-in roles or policies changed, but BUILT_INS_REVISION is still {revision}. \
             An older build would put its own versions back, and two builds of one revision \
             would undo each other's. Raise it to {} in server/src/modules.rs, then run\n\n    \
             {update}\n\nand commit server/built-ins.json.",
            revision + 1
        );
    }
    if std::env::var_os("UPDATE_SNAPSHOTS").is_some() {
        let text = serde_json::to_string_pretty(&current).expect("render the built-ins");
        std::fs::write(&path, text + "\n").expect("write built-ins.json");
        return;
    }
    panic!(
        "server/built-ins.json is out of date. Once BUILT_INS_REVISION is right, run\n\n    \
         {update}\n\nand commit the updated file."
    );
}

/// The revision, and every built-in role and policy as the code ships it,
/// each in the order of its name, with each document as it is stored.
fn render() -> Value {
    let catalog = server::program().catalog().expect("the catalog");
    let mut roles: Vec<_> = BUILT_IN_ROLES.iter().collect();
    roles.sort_by_key(|role| role.name);
    let mut policies: Vec<_> = catalog.built_in_policies().collect();
    policies.sort_by_key(|policy| policy.name);
    json!({
        "revision": catalog.revision(),
        "roles": roles
            .iter()
            .map(|role| json!({ "name": role.name, "description": role.description }))
            .collect::<Vec<_>>(),
        "policies": policies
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
            .collect::<Vec<_>>(),
    })
}
