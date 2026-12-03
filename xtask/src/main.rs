//! `cargo xtask <command>`. Run it without a command for the list.

use std::process::ExitCode;

const USAGE: &str = "\
usage: cargo xtask <command>

commands:
  architecture    check crate dependencies and migrations against the rules
                  in docs/architecture.md (also runs as part of `cargo test`)
  rename <name>   rename the project: binary, database, URLs and docs";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let root = xtask::workspace_root();

    match args.as_slice() {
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
        _ => {
            eprintln!("{USAGE}");
            ExitCode::FAILURE
        }
    }
}
