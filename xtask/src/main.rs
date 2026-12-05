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
  rename <name>   rename the project: binary, database, URLs and docs";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let root = xtask::workspace_root();

    match args.as_slice() {
        ["affected", options @ ..] => affected(&root, options),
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
