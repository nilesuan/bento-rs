//! `cargo xtask <command>`. Run it without a command for the list.

use std::{
    path::Path,
    process::{Command, ExitCode},
};

const USAGE: &str = "\
usage: cargo xtask <command>

commands:
  affected        the packages a change can affect, which CI checks: prints
                  the arguments that select them, or nothing when none is
                  affected, and explains the choice on stderr. Test them with
                  `if packages=$(cargo xtask affected); then
                  [ -z \"$packages\" ] || cargo test $packages; fi`: a bare
                  `cargo test` would test the whole workspace
    --base <ref>    the change is what differs from <ref>, from where this
                    branch left it, uncommitted and new files included
                    (default: origin/main)
    --all           every package, whatever changed
    --github        print, for $GITHUB_OUTPUT, `packages`, `all`, `image`
                    and `msrv`, and the integration tests the change calls
                    for: `integrations`, `services` and `runs`
                    (xtask/src/integrations.rs)
  architecture    check crate dependencies and migrations against the rules
                  in docs/architecture.md (also runs as part of `cargo test`)
  integrations    list the integrations: the services that some tests need,
                  and the files whose change calls for their tests
    --check [<cargo test options>]
                    check that each ignored test of the packages the options
                    select (default: --workspace) is in a module named after
                    its integration, and ignored for that integration's
                    reason, as CI selects it by both
  migrations      check that merged migrations are unchanged, and that new
                  ones keep the running release working
                  (docs/guides/change-the-database-schema.md)
    --base <ref>    the branch releases are built from: a migration that
                    is on it is merged, and never changes; the others are
                    new (default: origin/main)
    --all           check every migration against the rules, without git
  rename <name>   rename the project: binary, database, URLs and docs";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let root = xtask::workspace_root();

    match args.as_slice() {
        ["affected", options @ ..] => affected(&root, options),
        ["integrations"] => {
            list_integrations();
            ExitCode::SUCCESS
        }
        ["integrations", "--check", options @ ..] => check_integrations(&root, options),
        ["migrations", options @ ..] => migrations(&root, options),
        ["architecture"] => match xtask::architecture::check(&root) {
            Ok(violations) if violations.is_empty() => {
                println!("architecture: ok");
                ExitCode::SUCCESS
            }
            Ok(violations) => {
                for violation in &violations {
                    eprintln!("- {violation}\n");
                }
                eprintln!("{} architecture violation(s)", violations.len());
                ExitCode::FAILURE
            }
            Err(err) => {
                eprintln!("error: {err}");
                ExitCode::FAILURE
            }
        },
        ["rename", name] => match xtask::rename::run(&root, name) {
            Ok(renamed) if renamed.files.is_empty() => {
                println!("nothing to do: the project is already called {name}");
                ExitCode::SUCCESS
            }
            Ok(renamed) => {
                for file in &renamed.files {
                    println!("  {}", file.display());
                }
                println!(
                    "\nrenamed {} -> {name} in {} files. Next: review `git diff`, rewrite \
                     README.md for your project, then commit.",
                    renamed.from,
                    renamed.files.len()
                );
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("error: {err}");
                ExitCode::FAILURE
            }
        },
        _ => usage(),
    }
}

fn usage() -> ExitCode {
    eprintln!("{USAGE}");
    ExitCode::FAILURE
}

fn migrations(root: &Path, options: &[&str]) -> ExitCode {
    let mut base = "origin/main";
    let mut all = false;
    let mut options = options.iter();
    while let Some(option) = options.next() {
        match *option {
            "--base" => match options.next() {
                Some(value) => base = value,
                None => return usage(),
            },
            "--all" => all = true,
            _ => return usage(),
        }
    }
    let checked = if all {
        xtask::migrations::all(root).map(|added| xtask::migrations::Changes {
            added,
            edited: Vec::new(),
        })
    } else {
        xtask::migrations::changes(root, base)
    };
    let (changes, modules) = match checked
        .and_then(|changes| xtask::migrations::modules(root).map(|modules| (changes, modules)))
    {
        Ok(found) => found,
        Err(err) => {
            eprintln!(
                "error: {err}\nPass --base <ref>, the branch releases are built from, or --all."
            );
            return ExitCode::FAILURE;
        }
    };

    let mut problems = 0;
    for path in &changes.edited {
        problems += 1;
        eprintln!(
            "- {}: this migration is merged already, on {base}, and merged migrations never \
             change: a server whose database ran the old one refuses to start, and one that \
             did not runs something else. Restore it from {base}, and make the change in a \
             new migration.\n",
            path.display()
        );
    }
    for migration in &changes.added {
        let sql = match std::fs::read_to_string(root.join(&migration.path)) {
            Ok(sql) => sql,
            Err(err) => {
                eprintln!("error: {}: {err}", migration.path.display());
                return ExitCode::FAILURE;
            }
        };
        for finding in xtask::migrations::lint(&migration.module, &modules, &sql) {
            problems += 1;
            eprintln!(
                "- {}:{}: {}\n",
                migration.path.display(),
                finding.line,
                finding.message
            );
        }
    }
    if problems == 0 {
        println!("migrations: ok ({} checked)", changes.added.len());
        ExitCode::SUCCESS
    } else {
        eprintln!(
            "{problems} migration problem(s). The rules and their reasons: \
             docs/guides/change-the-database-schema.md"
        );
        ExitCode::FAILURE
    }
}

fn affected(root: &Path, options: &[&str]) -> ExitCode {
    let mut base = "origin/main";
    let mut all = false;
    let mut github = false;
    let mut options = options.iter();
    while let Some(option) = options.next() {
        match *option {
            "--base" => match options.next() {
                Some(value) => base = value,
                None => return usage(),
            },
            "--all" => all = true,
            "--github" => github = true,
            _ => return usage(),
        }
    }

    let packages = match xtask::affected::load(root) {
        Ok(packages) => packages,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };
    let (affected, selection) = if all {
        (
            xtask::affected::Affected::all(&packages),
            xtask::integrations::Selection::everywhere(),
        )
    } else {
        let changed = match xtask::affected::changed_files(root, base) {
            Ok(changed) => changed,
            Err(err) => {
                eprintln!(
                    "error: {err}\nPass --base <ref>, the branch the change will be merged into, \
                     or --all."
                );
                return ExitCode::FAILURE;
            }
        };
        let held = match xtask::integrations::held_by(root, &packages) {
            Ok(held) => held,
            Err(err) => {
                eprintln!("error: {err}");
                return ExitCode::FAILURE;
            }
        };
        explain(&packages, &changed, base);
        (
            xtask::affected::affected(&packages, &changed),
            xtask::integrations::select(&packages, &changed, &held, |path| {
                std::fs::read_to_string(root.join(path)).ok()
            }),
        )
    };

    if affected.everything {
        eprintln!("Every package is affected, and the Docker image.");
    } else if affected.packages.is_empty() {
        eprintln!("No package is affected: nothing to build or test.");
    } else {
        eprintln!(
            "{} of {} packages are affected: {}.",
            affected.packages.len(),
            packages.len(),
            affected
                .packages
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    if !affected.everything {
        eprintln!(
            "The Docker image {}, and the minimum Rust version {}.",
            if affected.image {
                "is affected"
            } else {
                "is not affected"
            },
            if affected.msrv {
                "is affected"
            } else {
                "is not"
            }
        );
    }
    if selection.everywhere {
        eprintln!("Every integration test runs, in every package.");
    } else if selection.names.is_empty() {
        eprintln!("No integration test is called for.");
    } else {
        let runs: Vec<String> = selection
            .runs
            .iter()
            .map(|run| {
                format!(
                    "those of {} in {}",
                    run.names.iter().copied().collect::<Vec<_>>().join(", "),
                    run.packages
                        .iter()
                        .map(String::as_str)
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            })
            .collect();
        eprintln!(
            "The integration tests run with {}: {}.",
            selection
                .services()
                .into_iter()
                .collect::<Vec<_>>()
                .join(", "),
            runs.join("; ")
        );
    }
    if let Some(commands) = selection.commands() {
        eprintln!("To run them as a pull request does:");
        for command in commands.lines() {
            eprintln!("  {command}");
        }
    }

    if github {
        print!("{}{}", affected.github_output(), selection.github_output());
    } else if !affected.packages.is_empty() {
        println!("{}", affected.cargo_args().join(" "));
    }
    ExitCode::SUCCESS
}

/// Prints each integration: its name, its services, its tests' reason and
/// its files.
fn list_integrations() {
    for integration in xtask::integrations::INTEGRATIONS {
        println!(
            "{}: services {}; tests ignored as \"{}…\"{}",
            integration.name,
            integration.services.join(", "),
            integration.reason,
            if integration.follows_code {
                ""
            } else {
                "; runs for its files alone"
            }
        );
        for file in integration.files {
            println!("  {file}");
        }
    }
    println!(
        "every integration: {}",
        xtask::integrations::EVERY_INTEGRATION.join(", ")
    );
}

/// Lists the ignored tests that `options` select, with `cargo test`, and
/// checks their names.
fn check_integrations(root: &Path, options: &[&str]) -> ExitCode {
    let options = if options.is_empty() {
        &["--workspace"][..]
    } else {
        options
    };
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let output = match Command::new(&cargo)
        .arg("test")
        .args(options)
        .args(["--", "--list", "--ignored"])
        .current_dir(root)
        .output()
    {
        Ok(output) => output,
        Err(err) => {
            eprintln!("error: could not run cargo test: {err}");
            return ExitCode::FAILURE;
        }
    };
    if !output.status.success() {
        eprintln!(
            "error: `cargo test {} -- --list --ignored` failed:\n{}",
            options.join(" "),
            String::from_utf8_lossy(&output.stderr)
        );
        return ExitCode::FAILURE;
    }
    let list = String::from_utf8_lossy(&output.stdout);
    let mut problems = xtask::integrations::misnamed(&list);
    let (tests, unread) = match declared_in(root, options) {
        Ok(declared) => declared,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };
    problems.extend(xtask::integrations::mispaired(&tests));
    problems.extend(xtask::integrations::undeclared(&list, &tests, &unread));
    for problem in &problems {
        eprintln!("- {problem}\n");
    }
    if problems.is_empty() {
        let listed = xtask::integrations::listed_tests(&list).count();
        println!(
            "integrations: ok, {listed} ignored tests, each named after its integration and \
             ignored for its reason"
        );
        ExitCode::SUCCESS
    } else {
        eprintln!(
            "{} problem(s): a pull request would not select those tests as their changes \
             call for",
            problems.len()
        );
        ExitCode::FAILURE
    }
}

/// The ignored tests that the Rust files of the packages `options` select
/// declare, and the files whose syntax could not be read: every package for
/// `--workspace` or no `-p`, and otherwise those that `-p` names, as
/// `cargo test` takes them.
fn declared_in(
    root: &Path,
    options: &[&str],
) -> Result<(Vec<xtask::integrations::Declared>, Vec<std::path::PathBuf>), String> {
    let packages = xtask::affected::load(root)?;
    let mut named = std::collections::BTreeSet::new();
    let mut options = options.iter();
    while let Some(option) = options.next() {
        match *option {
            "-p" | "--package" => named.extend(options.next().copied()),
            option => named.extend(
                option
                    .strip_prefix("--package=")
                    .or_else(|| option.strip_prefix("-p")),
            ),
        }
    }
    named.retain(|name: &&str| !name.is_empty());
    let (mut tests, mut unread) = xtask::integrations::declared(root, &packages)?;
    if !named.is_empty() {
        tests.retain(|test| named.contains(test.package.as_str()));
        unread.retain(|path| {
            matches!(
                xtask::affected::owner(&packages, path),
                xtask::affected::Owner::Code(name) | xtask::affected::Owner::Tests(name)
                    if named.contains(name)
            )
        });
    }
    Ok((tests, unread))
}

/// Lists the changed files and what each belongs to, on stderr.
fn explain(packages: &[xtask::affected::Package], changed: &[std::path::PathBuf], base: &str) {
    use xtask::affected::Owner;
    eprintln!("{} files differ from {base}:", changed.len());
    for path in changed {
        let owner = match xtask::affected::owner(packages, path) {
            Owner::Everything => "every package: every build reads it".to_owned(),
            Owner::Image => "the Docker image".to_owned(),
            Owner::Code(name) => name.to_owned(),
            Owner::Tests(name) => format!("{name}, its tests only"),
            Owner::Nothing => "no package".to_owned(),
        };
        eprintln!("  {}  ->  {owner}", xtask::affected::printable(path));
    }
}
