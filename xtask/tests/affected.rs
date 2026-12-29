//! What CI would check for a change to each crate of this workspace: a
//! change to a module checks that module, what wires it, down to `server`,
//! and the checks, never another module, and leaves the image to the run on
//! `main`.

use std::path::{Component, Path, PathBuf};

use checks::affected::{affected, load};

/// The module a package belongs to: `users` for `modules/users/domain`.
fn module(dir: &Path) -> Option<&str> {
    let mut components = dir.components();
    match (components.next(), components.next()) {
        (Some(Component::Normal(first)), Some(Component::Normal(module))) if first == "modules" => {
            module.to_str()
        }
        _ => None,
    }
}

#[test]
fn a_change_to_a_module_checks_no_other_module() {
    let packages = load(&checks::workspace_root()).expect("could not inspect the workspace");
    let modules: Vec<_> = packages
        .iter()
        .filter_map(|package| Some((package, module(&package.dir)?)))
        .collect();
    assert!(
        modules.len() > 10,
        "expected the modules' crates, found {}",
        modules.len()
    );

    for (package, changed_module) in modules {
        let selection = affected(&packages, &[package.dir.join("src/lib.rs")]);
        for name in &selection.packages {
            let other = packages
                .iter()
                .find(|candidate| &candidate.name == name)
                .expect("an affected package is a workspace package");
            if let Some(other_module) = module(&other.dir) {
                assert_eq!(
                    other_module, changed_module,
                    "a change to {} would check {name}, in another module",
                    package.name
                );
            }
        }
        for expected in [package.name.as_str(), "server", "bento-checks"] {
            assert!(
                selection.packages.contains(expected),
                "a change to {} would not check {expected}",
                package.name
            );
        }
        assert!(
            !selection.image,
            "a change to {} builds the image on a pull request",
            package.name
        );
        assert!(!selection.everything);
    }
}

#[test]
fn a_change_to_the_docs_checks_their_links_alone() {
    let packages = load(&checks::workspace_root()).expect("could not inspect the workspace");
    let selection = affected(
        &packages,
        &[
            PathBuf::from("README.md"),
            PathBuf::from("docs/architecture.md"),
        ],
    );
    assert_eq!(
        selection.packages.iter().collect::<Vec<_>>(),
        ["bento-checks"],
        "only its architecture test reads them"
    );
    assert!(!selection.image && !selection.msrv && !selection.fuzz);
}
