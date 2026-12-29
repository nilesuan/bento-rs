//! What `cargo bento <command>` runs: it starts a project on Bento.
//!
//! A project is written from the files of the release that it takes Bento
//! from ([`release`]), as that release's recipe says ([`recipe`]). See
//! [AGENTS.md](../AGENTS.md), and
//! [ADR 0202](../../docs/adr/0202-start-a-project-from-a-recipe-that-each-release-holds.md).

// It reads files of Bento's own, on the machine of the person who runs it,
// and serves no request: a panic here stops the command, and nothing else
// (ADR 0063).
#![allow(clippy::indexing_slicing, clippy::string_slice)]

mod addresses;
mod lock;
mod manifest;
mod new;
pub mod pack;
mod project;
mod recipe;
mod release;
#[cfg(test)]
mod sample;
mod source;
mod template;

use std::process::ExitCode;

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
    let done = match args {
        ["--version" | "-V"] => Ok(format!(
            "{} {}",
            env!("CARGO_PKG_NAME"),
            env!("CARGO_PKG_VERSION")
        )),
        ["--help" | "-h" | "help"] | ["new", "--help" | "-h"] => Ok(usage()),
        ["new", words @ ..] => new::Order::parse(words)
            .map_err(|why| format!("{why}. `cargo {called} --help` says how"))
            .and_then(|order| new::run(order, &new::here()?)),
        _ => {
            eprintln!("{}", usage());
            return ExitCode::FAILURE;
        }
    };
    match done {
        Ok(said) => {
            println!("{said}");
            ExitCode::SUCCESS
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
