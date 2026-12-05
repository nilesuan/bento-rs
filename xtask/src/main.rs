//! `cargo xtask <command>`. Run it without a command for the list.

use std::{path::Path, process::ExitCode};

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
    --github        print `packages`, `all` and `image` for $GITHUB_OUTPUT
  architecture    check crate dependencies and migrations against the rules
                  in docs/architecture.md (also runs as part of `cargo test`)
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
    let affected = if all {
        xtask::affected::Affected::all(&packages)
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
        explain(&packages, &changed, base);
        xtask::affected::affected(&packages, &changed)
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
            "The Docker image {}.",
            if affected.image {
                "is affected"
            } else {
                "is not affected"
            }
        );
    }

    if github {
        print!("{}", affected.github_output());
    } else if !affected.packages.is_empty() {
        println!("{}", affected.cargo_args().join(" "));
    }
    ExitCode::SUCCESS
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
