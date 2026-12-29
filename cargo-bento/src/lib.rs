//! What `cargo bento <command>` runs: it starts a project on Bento, and takes
//! one to a newer release.
//!
//! A project is written from the files of the release that it takes Bento
//! from ([`release`]), as that release's recipe says ([`recipe`]). So an
//! update can write it again as each of two releases does, and merge what
//! differs into it ([`update`]). See [AGENTS.md](../AGENTS.md),
//! [ADR 0202](../../docs/adr/0202-start-a-project-from-a-recipe-that-each-release-holds.md)
//! and
//! [ADR 0204](../../docs/adr/0204-update-a-project-by-a-three-way-merge.md).

// It reads files of Bento's own, on the machine of the person who runs it,
// and serves no request: a panic here stops the command, and nothing else
// (ADR 0063).
#![allow(clippy::indexing_slicing, clippy::string_slice)]

mod addresses;
mod codemods;
mod edit;
mod git;
mod lock;
mod manifest;
mod merge;
mod new;
pub mod pack;
mod package;
mod project;
mod raise;
mod recipe;
mod record;
mod release;
mod report;
#[cfg(test)]
mod sample;
mod source;
mod standalone;
mod take;
mod target;
mod template;
mod update;

use std::process::ExitCode;

use update::Done;

const USAGE: &str = "\
usage: cargo bento <command>

commands:
  new <name>      start a project called <name>, in a new folder of that name:
                  an API with accounts, access, emails and background jobs,
                  which your own modules plug into
    --no-example    leave out the example, the module `orders`
    --tag <tag>     take Bento as this release has it, such as `v0.5.0`
                    (default: the release that this command is from)
    --rev <commit>  take Bento as it is at this commit
    --path <folder>
                    take Bento from a checkout on this machine, to try a
                    change to Bento itself

  update          take the project that you are in to a newer release of Bento:
                  its dependencies, and what has changed since in the files
                  that it started with, which it merges with your changes. It
                  shows what each release on the way asks of you. It wants all
                  your changes committed, and commits none of its own. Where
                  something is left of it, such as a conflict, it exits with 1
    --tag <tag>     go to this release (default: the newest that one deploy
                    can safely go to from the one on `main`)
    --rev <commit>  go to this commit

  take <package>  copy one of Bento's packages, such as `bento-files-domain`,
                  into the project that you are in, to change it there. The
                  project uses the copy from then on, and each update merges
                  the new release into it. It wants all your changes
                  committed, and commits none of its own

options:
  --help          show this
  --version       show the command's version

Bento is not on crates.io yet. Cargo takes it from its repository, by the tag
of a release:";

/// The program: `cargo bento new` has Cargo run it with the words `bento new`.
pub fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let called = env!("CARGO_PKG_NAME").trim_start_matches("cargo-");
    let args = match args.as_slice() {
        [first, rest @ ..] if *first == called => rest,
        all => all,
    };
    let misread = |why| format!("{why}. `cargo {called} --help` says how");
    let whole = |said| Done { said, whole: true };
    let done = match args {
        ["--version" | "-V"] => Ok(whole(format!(
            "{} {}",
            env!("CARGO_PKG_NAME"),
            env!("CARGO_PKG_VERSION")
        ))),
        ["--help" | "-h" | "help"] | ["new" | "update" | "take", "--help" | "-h"] => {
            Ok(whole(usage()))
        }
        ["new", words @ ..] => new::Order::parse(words)
            .map_err(misread)
            .and_then(|order| new::run(order, &new::here()?))
            .map(whole),
        ["update", words @ ..] => update::Order::parse(words)
            .map_err(misread)
            .and_then(|order| update::run(order, &new::here()?)),
        ["take", package] if !package.starts_with('-') => new::here()
            .and_then(|here| take::run(package, &here))
            .map(whole),
        _ => {
            eprintln!("{}", usage());
            return ExitCode::FAILURE;
        }
    };
    match done {
        Ok(Done { said, whole }) => {
            println!("{said}");
            if whole {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(why) => {
            eprintln!("error: {why}");
            ExitCode::FAILURE
        }
    }
}

fn usage() -> String {
    format!("{USAGE}\n{}", source::REPOSITORY)
}
