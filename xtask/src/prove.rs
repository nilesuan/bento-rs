//! Proves the contracts that crates state in `verus!` blocks, with
//! [Verus](https://github.com/verus-lang/verus), as the Proofs job of CI
//! does ([ADR 0091](../../docs/adr/0091-prove-what-tests-cannot-cover-with-verus.md)).
//! How to write one is in the
//! [guide](../../docs/guides/prove-a-function.md).
//!
//! A crate that depends on [`LIBRARY`], Verus's library, has contracts.
//! [`check`] holds such a crate to what a passing proof does not show: that
//! Verus reads the crate at all, that no attribute switches part of the
//! proof off, and that no other check has to read what is inside `verus!`.
//! It is part of the architecture check, so that `cargo test` runs it.
//!
//! [`run`] makes the same check, fetches the Verus release that the root
//! `Cargo.toml` names in `[workspace.metadata.prove]`, checks it against its
//! SHA-256, and has it prove each crate. The release is named there, not
//! here, so that a new one affects every package
//! ([`affected`](crate::affected)), and CI proves every contract again.

use std::{
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use proc_macro2::{Delimiter, TokenStream, TokenTree};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::{
    architecture::{Layer, Role, role_of},
    integrations::rust_files,
    metadata::{Metadata, Package, cargo_metadata},
};

/// Verus's library, which gives a crate `verus!`: a crate that depends on
/// it has contracts to prove.
pub const LIBRARY: &str = "vstd";

/// Verus's attributes that a crate with contracts may use: each helps the
/// prover, and leaves it as much to prove.
///
/// [`check`] refuses the others, since some of them leave it less, and it
/// still passes, `--no-cheating` or not: it skips a function marked
/// `verifier::external`, takes `assume` for a proof in one marked
/// `verus::trusted`, and lets one marked
/// `verifier::exec_allows_no_decreases_clause`, which its own message
/// suggests, run for ever.
pub const ATTRIBUTES: &[&str] = &[
    "verifier::loop_isolation",
    "verifier::nonlinear",
    "verifier::opaque",
    "verifier::rlimit",
    "verifier::spinoff_prover",
];

/// Where `cargo verus focus` builds, in the target folder: apart from the
/// ordinary build, which it leaves as it is.
const BUILD: &str = "verus-partial";

/// The Verus release that proves the contracts, as the root `Cargo.toml`
/// names it.
#[derive(Deserialize)]
struct Pin {
    /// The release, such as `0.2026.12.20.7c69201`.
    verus: String,
    /// The version of Rust that the release was built with, the only one
    /// it runs on.
    rust: String,
    /// The SHA-256 of the release's archive for each platform, under
    /// Verus's name for it.
    sha256: BTreeMap<String, String>,
}

/// A crate whose contracts all hold.
#[derive(Debug, PartialEq, Eq)]
pub struct Proved {
    pub name: String,
    /// How many functions and lemmas Verus proved, or `None` when nothing
    /// they are built from has changed since it last did.
    pub verified: Option<u32>,
}

/// Checks each crate that has contracts. Returns one message per problem;
/// each says how to fix it.
///
/// - It asks for its proofs. Verus skips a crate that does not, and passes.
/// - It is `kernel` or a module's domain. Checks that read the code, such as
///   the one that each use case asks its authorizer, take `verus! { … }` for
///   a macro like any other, and do not see what is inside.
/// - Its code uses no attribute of Verus's but [`ATTRIBUTES`].
pub(crate) fn check(metadata: &Metadata) -> Result<Vec<String>, String> {
    let mut violations = check_manifests(metadata);
    let root = &metadata.workspace_root;
    let sources: Vec<PathBuf> = metadata
        .packages
        .iter()
        .filter(|package| has_contracts(package))
        .filter_map(|package| package.manifest_path.parent())
        .map(|dir| dir.strip_prefix(root).unwrap_or(dir).join("src"))
        .collect();
    if sources.is_empty() {
        return Ok(violations);
    }
    for file in rust_files(root)? {
        if !sources.iter().any(|source| file.starts_with(source)) {
            continue;
        }
        let text = fs::read_to_string(root.join(&file))
            .map_err(|err| format!("could not read {}: {err}", file.display()))?;
        violations.extend(check_attributes(&file, &text));
    }
    Ok(violations)
}

/// What is wrong with the manifests of the crates that have contracts, and
/// with where these crates are.
fn check_manifests(metadata: &Metadata) -> Vec<String> {
    let mut violations = Vec::new();
    for package in metadata.packages.iter().filter(|it| has_contracts(it)) {
        let name = &package.name;
        let dir = package.manifest_path.parent().unwrap_or(Path::new(""));
        let role = role_of(dir.strip_prefix(&metadata.workspace_root).unwrap_or(dir));
        if !matches!(
            role,
            Some(
                Role::Kernel
                    | Role::Module {
                        layer: Layer::Domain,
                        ..
                    }
            )
        ) {
            violations.push(format!(
                "{name} depends on {LIBRARY}, Verus's library, but only kernel and the modules' \
                 domain crates have contracts (ADR 0091): the checks that read the code, such as \
                 the one that each use case asks its authorizer, do not see inside `verus!`. Move \
                 the function to the domain, prove it there, and call it from here."
            ));
        }
        if package.metadata["verus"]["verify"] != true {
            violations.push(format!(
                "{name} depends on {LIBRARY}, Verus's library, but does not ask for its contracts \
                 to be proved, so Verus would skip them and pass. Add to its Cargo.toml:\n\n  \
                 [package.metadata.verus]\n  verify = true"
            ));
        }
    }
    violations
}

/// Each attribute of Verus's in `file`, which holds `text`, that is not on
/// [`ATTRIBUTES`].
fn check_attributes(file: &Path, text: &str) -> Vec<String> {
    let Ok(tokens) = text.parse::<TokenStream>() else {
        return vec![format!(
            "{file} does not parse as Rust, so the check of its contracts cannot read it. Fix its \
             syntax: `cargo build` shows where.",
            file = file.display(),
        )];
    };
    let mut named = Vec::new();
    in_attributes(tokens, &mut named);
    named
        .into_iter()
        .filter(|(_, name)| !ATTRIBUTES.contains(&name.as_str()))
        .map(|(line, name)| {
            format!(
                "{file}:{line}: an attribute names `{name}`, which code with a contract may not \
                 use: with some of Verus's attributes, it passes and leaves part of the code \
                 unproved. Remove it, and prove what it left out \
                 (docs/guides/prove-a-function.md). If this one leaves Verus as much to prove, \
                 add it to ATTRIBUTES in xtask/src/prove.rs, in the pull request that needs it, \
                 and say there why it does.",
                file = file.display(),
            )
        })
        .collect()
}

/// Adds to `named` what the attributes in `tokens` name of Verus's, each
/// with its line. A macro's tokens are read like any other, `verus!`'s
/// among them.
fn in_attributes(tokens: TokenStream, named: &mut Vec<(usize, String)>) {
    // Whether the token before this one starts an attribute: `#`, or `#!`.
    let mut starts = false;
    for token in tokens {
        if let TokenTree::Group(group) = &token {
            if starts && group.delimiter() == Delimiter::Bracket {
                of_verus(group.stream(), named);
            } else {
                in_attributes(group.stream(), named);
            }
        }
        starts = matches!(
            &token,
            TokenTree::Punct(mark) if mark.as_char() == '#' || starts && mark.as_char() == '!'
        );
    }
}

/// Adds to `named` what an attribute made of `tokens` names of Verus's:
/// `verifier::external`, say, by itself or in a `cfg_attr`. A `cfg` that
/// tells Verus's build from the ordinary one, such as `verus_only`, is one
/// too: what is proved must be what ships.
fn of_verus(tokens: TokenStream, named: &mut Vec<(usize, String)>) {
    let tokens: Vec<TokenTree> = tokens.into_iter().collect();
    for (at, token) in tokens.iter().enumerate() {
        match token {
            TokenTree::Group(group) => of_verus(group.stream(), named),
            TokenTree::Ident(tool) => {
                let mut name = tool.to_string();
                if name != "verifier" && name != "verus" && !name.starts_with("verus_") {
                    continue;
                }
                if let Some(
                    [
                        TokenTree::Punct(first),
                        TokenTree::Punct(second),
                        TokenTree::Ident(attribute),
                    ],
                ) = tokens.get(at + 1..at + 4)
                    && first.as_char() == ':'
                    && second.as_char() == ':'
                {
                    name = format!("{name}::{attribute}");
                }
                named.push((tool.span().start().line, name));
            }
            _ => {}
        }
    }
}

/// Proves the contracts of the packages that `options` select, as `cargo
/// xtask affected` prints them: `--workspace`, the default, or `-p <name>`
/// for each. A package without contracts is left out, so the result is empty
/// when none has any, and then nothing is fetched.
///
/// Fails before it proves anything if [`check`] finds a problem, so that a
/// pass means that nothing was hidden from Verus.
pub fn run(root: &Path, options: &[&str]) -> Result<Vec<Proved>, String> {
    let metadata = cargo_metadata(root)?;
    let names = select(&metadata.packages, options)?;
    if names.is_empty() {
        return Ok(Vec::new());
    }
    let violations = check(&metadata)?;
    if !violations.is_empty() {
        return Err(violations.join("\nerror: "));
    }
    let pin = Pin::deserialize(&metadata.metadata["prove"]).map_err(|err| {
        format!("could not read [workspace.metadata.prove] in the root Cargo.toml: {err}")
    })?;
    let verus = install_verus(&pin, &metadata.target_directory)?;
    install_rust(&pin.rust)?;

    let mut proved = Vec::new();
    let mut failures = Vec::new();
    for name in names {
        match prove(root, &pin, &verus, name) {
            Ok(Some(0)) => {
                // Cargo has noted that the crate passed, and would skip it
                // the next time: that run must fail as well.
                let _ = fs::remove_dir_all(metadata.target_directory.join(BUILD));
                failures.push(format!(
                    "{name} depends on {LIBRARY}, Verus's library, but Verus found nothing in it \
                     to prove. Put the function and its contract in a `verus!` block, or, if the \
                     crate no longer has a contract, remove {LIBRARY} and \
                     [package.metadata.verus] from its Cargo.toml."
                ));
            }
            Ok(verified) => proved.push(Proved {
                name: name.to_owned(),
                verified,
            }),
            Err(err) => failures.push(err),
        }
    }
    if failures.is_empty() {
        Ok(proved)
    } else {
        Err(failures.join("\nerror: "))
    }
}

fn has_contracts(package: &Package) -> bool {
    package.dependencies.iter().any(|it| it.name == LIBRARY)
}

/// The packages with contracts among those that `options` select.
fn select<'a>(packages: &'a [Package], options: &[&str]) -> Result<Vec<&'a str>, String> {
    let mut chosen = Vec::new();
    let mut rest = options;
    while let [option, others @ ..] = rest {
        rest = match (*option, others) {
            ("--workspace", _) => {
                chosen.extend(packages);
                others
            }
            ("-p" | "--package", [name, others @ ..]) => {
                let package = packages.iter().find(|package| package.name == *name);
                chosen.push(package.ok_or_else(|| format!("no package is called {name}"))?);
                others
            }
            _ => {
                return Err(format!(
                    "`{option}` selects no package: pass --workspace, or -p <package> for each"
                ));
            }
        };
    }
    if options.is_empty() {
        chosen.extend(packages);
    }
    let mut names: Vec<&str> = chosen
        .into_iter()
        .filter(|package| has_contracts(package))
        .map(|package| package.name.as_str())
        .collect();
    names.sort_unstable();
    names.dedup();
    Ok(names)
}

/// Whether Verus has a release for this machine.
pub(crate) fn runs_here() -> bool {
    platform(env::consts::OS, env::consts::ARCH).is_some()
}

/// Verus's name for a platform that it releases for, and that this command
/// runs on.
fn platform(os: &str, arch: &str) -> Option<&'static str> {
    match (os, arch) {
        ("linux", "x86_64") => Some("x86-linux"),
        ("linux", "aarch64") => Some("arm64-linux"),
        ("macos", "x86_64") => Some("x86-macos"),
        ("macos", "aarch64") => Some("arm64-macos"),
        _ => None,
    }
}

/// The folder of the release that `pin` names, fetched into the target
/// folder unless an earlier run did.
fn install_verus(pin: &Pin, target: &Path) -> Result<PathBuf, String> {
    let Pin { verus, sha256, .. } = pin;
    let releases = target.join("verus");
    let installed = releases.join(verus);
    // What `prove` runs, not the folder: CI's cache of the target folder
    // keeps the folders that it does not know, and none of their files.
    if ["cargo-verus", "z3"]
        .iter()
        .all(|program| installed.join(program).is_file())
    {
        return Ok(installed);
    }
    let platform = platform(env::consts::OS, env::consts::ARCH).ok_or(
        "Verus runs on Linux and macOS, on x86-64 and arm64: run this there, or leave it to CI",
    )?;
    let expected = sha256.get(platform).ok_or_else(|| {
        format!("[workspace.metadata.prove.sha256] in the root Cargo.toml has no {platform}")
    })?;
    eprintln!("Fetching Verus {verus} into {}", installed.display());

    // Into a folder of this run's own, and moved whole: a run that stops
    // halfway leaves nothing that the next would take for the release.
    let own = releases.join(format!("fetching-{}", std::process::id()));
    fs::create_dir_all(&own).map_err(|err| format!("could not create {}: {err}", own.display()))?;
    let url = format!(
        "https://github.com/verus-lang/verus/releases/download/release%2F{verus}/verus-{verus}-{platform}.zip"
    );
    let fetched = fetch(&url, expected, &own).and_then(|()| {
        // What is left of an earlier one, which would be in the way.
        let _ = fs::remove_dir_all(&installed);
        fs::rename(own.join(format!("verus-{platform}")), &installed)
            .map_err(|err| format!("could not move Verus to {}: {err}", installed.display()))
    });
    let _ = fs::remove_dir_all(&own);
    fetched.map(|()| installed)
}

/// Downloads the archive at `url`, checks it, and unpacks it into `dir`.
fn fetch(url: &str, sha256: &str, dir: &Path) -> Result<(), String> {
    let archive = dir.join("verus.zip");
    succeed(
        Command::new("curl")
            .args(["--fail", "--silent", "--show-error", "--location"])
            .args(["--proto", "=https", "--tlsv1.2", "--retry", "3", "--output"])
            .arg(&archive)
            .arg(url),
    )?;
    check_sha256(&archive, sha256)?;
    succeed(
        Command::new("unzip")
            .arg("-q")
            .arg(&archive)
            .arg("-d")
            .arg(dir),
    )
}

/// Fails unless `file` has the SHA-256 `expected`, in lowercase hex.
fn check_sha256(file: &Path, expected: &str) -> Result<(), String> {
    let bytes =
        fs::read(file).map_err(|err| format!("could not read {}: {err}", file.display()))?;
    let actual: String = Sha256::digest(&bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    if actual == expected {
        Ok(())
    } else {
        Err(format!(
            "the Verus release that was downloaded is not the one the root Cargo.toml names: its \
             SHA-256 is {actual}, not {expected}. Nothing of it was run. If you are moving to a \
             new release, write its hashes there (docs/guides/prove-a-function.md); otherwise, \
             find out why the file changed before you do."
        ))
    }
}

/// Installs the version of Rust that Verus runs on, unless rustup has it.
fn install_rust(version: &str) -> Result<(), String> {
    let found = Command::new("rustup")
        .args(["run", version, "rustc", "--version"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|err| {
            format!("could not run `rustup`, which Verus finds its Rust {version} with: {err}")
        })?;
    if found.success() {
        return Ok(());
    }
    eprintln!("Installing Rust {version}, which Verus runs on");
    succeed(
        Command::new("rustup")
            .args(["toolchain", "install", version])
            .args(["--profile", "minimal", "--no-self-update"]),
    )
}

/// Has Verus prove the crate `name`. Returns how many functions and lemmas
/// it proved, or `None` when nothing has changed since it last did. Its
/// errors go to stderr as they come.
fn prove(root: &Path, pin: &Pin, verus: &Path, name: &str) -> Result<Option<u32>, String> {
    let output = Command::new("rustup")
        .args(["run", &pin.rust])
        .arg(verus.join("cargo-verus"))
        .args(["verus", "focus", "--package", name, "--locked"])
        // The release and the library must be made for each other.
        .arg("--check-toolchain")
        // Refuses `assume`, `admit` and what else would pass for a proof.
        .args(["--", "--no-cheating"])
        .current_dir(root)
        // `cargo run` sets it, to the cargo that runs this command, which
        // may be of another version.
        .env_remove("CARGO")
        // Without it, cargo builds Verus's library again on every run.
        .env("VERUS_Z3_PATH", verus.join("z3"))
        .stderr(Stdio::inherit())
        .output()
        .map_err(|err| format!("could not run Verus: {err}"))?;
    if output.status.success() {
        Ok(verified(&String::from_utf8_lossy(&output.stdout)))
    } else {
        Err(format!(
            "{name}: Verus did not accept it, for the reasons above. When a proof fails, fix the \
             code or the proof. Never weaken the contract to pass: it is the maintainer's to \
             change (docs/guides/prove-a-function.md)."
        ))
    }
}

/// How many functions and lemmas Verus says that it proved, in a line such
/// as `verification results:: 12 verified, 0 errors`, if there is one: cargo
/// does not run it on a crate that has not changed.
fn verified(output: &str) -> Option<u32> {
    output
        .lines()
        .find_map(|line| line.strip_prefix("verification results:: "))?
        .split_once(" verified")?
        .0
        .parse()
        .ok()
}

/// Runs `command`, and fails unless it succeeds.
fn succeed(command: &mut Command) -> Result<(), String> {
    let program = command.get_program().to_string_lossy().into_owned();
    match command.status() {
        Ok(status) if status.success() => Ok(()),
        Ok(status) => Err(format!("`{program}` failed: {status}")),
        Err(err) => Err(format!("could not run `{program}`: {err}")),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::{Fixture, affected::git};

    /// What `cargo metadata` says of a workspace in `/repo`: each package's
    /// directory, its dependencies and its `[package.metadata]`. A package is
    /// named after its directory: `users-domain` for `modules/users/domain`.
    fn workspace(packages: &[(&str, &[&str], Value)]) -> Metadata {
        workspace_in(Path::new("/repo"), packages)
    }

    /// The same, of a workspace in `root`.
    fn workspace_in(root: &Path, packages: &[(&str, &[&str], Value)]) -> Metadata {
        let packages: Vec<Value> = packages
            .iter()
            .map(|(dir, dependencies, metadata)| {
                let dependencies: Vec<Value> = dependencies
                    .iter()
                    .map(|name| json!({ "name": name, "kind": null }))
                    .collect();
                json!({
                    "name": dir.trim_start_matches("modules/").replace('/', "-"),
                    "manifest_path": root.join(dir).join("Cargo.toml"),
                    "dependencies": dependencies,
                    "metadata": metadata,
                })
            })
            .collect();
        serde_json::from_value(json!({
            "workspace_root": root,
            "target_directory": root.join("target"),
            "build_directory": root.join("target"),
            "packages": packages,
            "metadata": null,
        }))
        .expect("cargo's own shape")
    }

    fn asks() -> Value {
        json!({ "verus": { "verify": true } })
    }

    #[test]
    fn kernel_and_the_domains_may_have_contracts() {
        let metadata = workspace(&[
            ("shared/kernel", &["uuid", "vstd"], asks()),
            ("modules/users/domain", &["kernel", "vstd"], asks()),
            ("modules/users/application", &["users-domain"], Value::Null),
        ]);
        assert_eq!(check_manifests(&metadata), Vec::<String>::new());
    }

    #[test]
    fn no_other_crate_has_contracts() {
        for dir in [
            "modules/users/contracts",
            "modules/users/application",
            "modules/users/infrastructure",
            "modules/users/api",
            "shared/web",
            "server",
        ] {
            let violations = check_manifests(&workspace(&[(dir, &["vstd"], asks())]));
            assert_eq!(violations.len(), 1, "{dir}: {violations:?}");
            assert!(violations[0].contains("Move the function to the domain"));
        }
    }

    #[test]
    fn a_crate_with_contracts_asks_for_its_proofs() {
        for metadata in [
            Value::Null,
            json!({ "verus": {} }),
            json!({ "verus": { "verify": false } }),
        ] {
            let violations = check_manifests(&workspace(&[(
                "modules/users/domain",
                &["vstd"],
                metadata.clone(),
            )]));
            assert_eq!(violations.len(), 1, "{metadata}: {violations:?}");
            assert!(violations[0].starts_with("users-domain depends on vstd"));
            assert!(violations[0].ends_with("[package.metadata.verus]\n  verify = true"));
        }
    }

    #[test]
    fn reads_the_code_of_the_crates_with_contracts_alone() {
        let fixture = Fixture::new();
        git(&fixture.0, &["init", "--quiet"]).expect("a repository");
        let skipped = "#[verifier::external]\nfn skipped() {}\n";
        fixture.write("modules/users/domain/src/user.rs", skipped);
        fixture.write("modules/orders/domain/src/order.rs", skipped);
        let metadata = workspace_in(
            &fixture.0,
            &[
                ("modules/users/domain", &["kernel", "vstd"], asks()),
                ("modules/orders/domain", &["kernel"], Value::Null),
            ],
        );

        let violations = check(&metadata).expect("the files");

        assert_eq!(violations.len(), 1, "{violations:?}");
        assert!(violations[0].starts_with(
            "modules/users/domain/src/user.rs:1: an attribute names `verifier::external`"
        ));
    }

    /// The lines and names of the attributes refused in `text`.
    fn refused(text: &str) -> Vec<String> {
        check_attributes(Path::new("src/glob.rs"), text)
            .into_iter()
            .map(|violation| {
                let (place, rest) = violation.split_once(": an attribute names `").unwrap();
                let (name, _) = rest.split_once('`').unwrap();
                format!("{} {name}", place.strip_prefix("src/glob.rs:").unwrap())
            })
            .collect()
    }

    #[test]
    fn refuses_the_attributes_that_leave_code_unproved() {
        assert_eq!(
            refused(
                "#![verus::trusted]
                 verus! {
                     #[verifier::external]
                     fn skipped() {}

                     #[inline]
                     #[verifier::exec_allows_no_decreases_clause]
                     fn endless() { loop { #[verifier(external_body)] let x = 1; } }

                     #[cfg_attr(all(), verifier::external)]
                     fn skipped_too() {}

                     #[cfg(not(verus_only))]
                     fn what_ships() {}
                 }"
            ),
            [
                "1 verus::trusted",
                "3 verifier::external",
                "7 verifier::exec_allows_no_decreases_clause",
                "8 verifier",
                "10 verifier::external",
                "13 verus_only",
            ]
        );
    }

    #[test]
    fn accepts_the_attributes_that_leave_as_much_to_prove() {
        assert_eq!(
            refused(
                "//! Never `#[verifier::external]`.
                 use vstd::prelude::*;

                 verus! {
                     #[derive(Clone, Copy, PartialEq, Eq, Structural)]
                     enum Kind { A }

                     /// Not `#[verus::trusted]` either.
                     #[verifier::loop_isolation(false)]
                     #[verifier::rlimit(50)]
                     fn proved(text: &[char]) -> (found: bool)
                         ensures found == exists|n: int| #[trigger] text[n] == '#',
                     { verifier::external([verus::trusted, text]) }
                 }"
            ),
            Vec::<String>::new()
        );
    }

    #[test]
    fn a_file_that_does_not_parse_is_a_problem() {
        let violations = check_attributes(Path::new("src/glob.rs"), "verus! { fn open(");
        assert_eq!(violations.len(), 1);
        assert!(violations[0].starts_with("src/glob.rs does not parse as Rust"));
    }

    #[test]
    fn selects_the_packages_with_contracts() {
        let Metadata { packages, .. } = workspace(&[
            ("modules/users/domain", &["vstd"], asks()),
            ("modules/users/api", &["users-domain"], Value::Null),
            ("modules/access/domain", &["vstd"], asks()),
        ]);
        let all = Ok(vec!["access-domain", "users-domain"]);
        assert_eq!(select(&packages, &[]), all);
        assert_eq!(select(&packages, &["--workspace"]), all);
        assert_eq!(
            select(&packages, &["-p", "users-api", "-p", "users-domain"]),
            Ok(vec!["users-domain"])
        );
        assert_eq!(select(&packages, &["--package", "users-api"]), Ok(vec![]));
    }

    #[test]
    fn refuses_options_that_select_no_package() {
        let Metadata { packages, .. } = workspace(&[("modules/users/domain", &["vstd"], asks())]);
        for (options, message) in [
            (
                &["-p", "user-domain"][..],
                "no package is called user-domain",
            ),
            (&["-p"][..], "`-p` selects no package"),
            (&["users-domain"][..], "`users-domain` selects no package"),
        ] {
            let error = select(&packages, options).expect_err("no such option or package");
            assert!(error.starts_with(message), "{options:?}: {error}");
        }
    }

    #[test]
    fn reads_how_much_verus_proved() {
        assert_eq!(
            verified("verification results:: 12 verified, 0 errors\n"),
            Some(12)
        );
        assert_eq!(
            verified("a note\nverification results:: 0 verified, 0 errors\n"),
            Some(0)
        );
        // Cargo did not run Verus: the crate has not changed.
        assert_eq!(verified(""), None);
    }

    #[test]
    fn a_release_whose_files_are_gone_is_not_installed() {
        let fixture = Fixture::new();
        fixture.write("verus/1.2.3/cargo-verus", "");
        fixture.write("verus/1.2.3/z3", "");
        // Without a hash, a release that has to be fetched is an error.
        let pin = Pin {
            verus: "1.2.3".to_owned(),
            rust: "1.100.1".to_owned(),
            sha256: BTreeMap::new(),
        };
        let installed = fixture.0.join("verus/1.2.3");
        assert_eq!(install_verus(&pin, &fixture.0), Ok(installed.clone()));

        fs::remove_file(installed.join("cargo-verus")).expect("a file of the fixture");
        fs::remove_file(installed.join("z3")).expect("a file of the fixture");
        assert!(installed.is_dir());
        assert!(install_verus(&pin, &fixture.0).is_err());
    }

    #[test]
    fn refuses_a_release_with_another_hash() {
        const EMPTY: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
        let fixture = Fixture::new();
        fixture.write("empty.zip", "");
        fixture.write("other.zip", "not the release");
        assert_eq!(check_sha256(&fixture.0.join("empty.zip"), EMPTY), Ok(()));
        let error = check_sha256(&fixture.0.join("other.zip"), EMPTY).expect_err("another file");
        assert!(error.contains(&format!("not {EMPTY}. Nothing of it was run.")));
    }

    #[test]
    fn a_program_that_fails_is_an_error() {
        let git = |arg: &str| {
            let mut git = crate::git_command(&crate::workspace_root());
            git.arg(arg).stdout(Stdio::null()).stderr(Stdio::null());
            git
        };
        assert_eq!(succeed(&mut git("--version")), Ok(()));
        let error = succeed(&mut git("--no-such-option")).expect_err("it has no such option");
        assert!(error.starts_with("`git` failed: "), "{error}");
        let error = succeed(&mut Command::new("no-such-program")).expect_err("there is none");
        assert!(
            error.starts_with("could not run `no-such-program`: "),
            "{error}"
        );
    }

    #[test]
    fn the_root_manifest_names_the_release_for_each_platform() {
        let metadata = cargo_metadata(&crate::workspace_root()).expect("cargo metadata");
        let pin = Pin::deserialize(&metadata.metadata["prove"]).expect("the release");
        for os in ["linux", "macos"] {
            for arch in ["x86_64", "aarch64"] {
                let platform = platform(os, arch).expect("a platform that Verus releases for");
                let sha256 = &pin.sha256[platform];
                assert!(
                    sha256.len() == 64
                        && sha256.chars().all(|it| matches!(it, '0'..='9' | 'a'..='f')),
                    "{platform}: {sha256}"
                );
            }
        }
        assert_eq!(platform("windows", "x86_64"), None);
    }
}
