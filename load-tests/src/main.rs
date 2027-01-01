//! The load tests: how many requests the program handles, where it slows
//! down, and whether it stays right with more than it can take (ADR 0241).
//!
//! `cargo run --release -p load-tests -- --help` says how to run them, and
//! docs/guides/measure-load.md how to read what they say.

mod client;
mod operations;
mod report;
mod run;
mod server;
mod target;
#[cfg(test)]
mod tests;
mod traffic;

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::ExitCode,
    thread,
};

use anyhow::{Context, bail};

use crate::{report::About, run::Plan, server::Server, target::Target};

const USAGE: &str = "\
usage: cargo run --release -p load-tests -- [<options>]

Measures the program that `cargo build --release -p server` made.

options:
  --bento <program>    measure this one instead of target/release/bento
  --beside <program>   measure this one too, such as the last release's, in
                       turns with the first, and fail if the first is slower
  --quick              measure for a few seconds only, to see that all works
  --report <file>      write the report there too

variables, which .env may hold:
  DATABASE_URL         a Postgres that it may make databases on; it drops them
";

struct Options {
    programs: Vec<PathBuf>,
    plan: Plan,
    report: Option<PathBuf>,
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<ExitCode> {
    let Some(options) = options(env::args().skip(1))? else {
        print!("{USAGE}");
        return Ok(ExitCode::SUCCESS);
    };
    // As the program reads it.
    dotenvy::dotenv().ok();
    let database_url = env::var("DATABASE_URL").context("DATABASE_URL is not set")?;
    tokio::select! {
        done = run(&options, &database_url) => done,
        // What it started and made goes as this returns.
        _ = tokio::signal::ctrl_c() => bail!("stopped"),
    }
}

/// What the arguments ask for: `None` for how to use it.
fn options(mut arguments: impl Iterator<Item = String>) -> anyhow::Result<Option<Options>> {
    let mut program = PathBuf::from("target/release/bento");
    let mut beside = None;
    let mut plan = Plan::FULL;
    let mut report = None;
    while let Some(argument) = arguments.next() {
        let mut value = || {
            let value = arguments.next().map(PathBuf::from);
            value.with_context(|| format!("{argument} needs a value"))
        };
        match argument.as_str() {
            "--bento" => program = value()?,
            "--beside" => beside = Some(value()?),
            "--report" => report = Some(value()?),
            "--quick" => plan = Plan::QUICK,
            "--help" | "-h" => return Ok(None),
            other => bail!("unknown option {other}\n\n{USAGE}"),
        }
    }
    Ok(Some(Options {
        programs: [program].into_iter().chain(beside).collect(),
        plan,
        report,
    }))
}

async fn run(options: &Options, database_url: &str) -> anyhow::Result<ExitCode> {
    let mut servers = Vec::new();
    let mut targets = Vec::new();
    let mut programs = Vec::new();
    for program in &options.programs {
        let name = server::version(program)?;
        eprintln!("Starting {name}, {}", program.display());
        let server = Server::start(program, database_url).await?;
        let target = Target::new(server.address, Some(server.id())).await?;
        server.database.analyze().await?;
        servers.push(server);
        targets.push(target);
        programs.push(name);
    }
    let postgres = match servers.first() {
        Some(server) => server.database.version().await?,
        None => bail!("no program to measure"),
    };
    let mut results = run::measure(targets, options.plan).await?;
    for (results, server) in results.iter_mut().zip(&servers) {
        let errors = server.errors();
        if let Some(first) = errors.first() {
            let count = errors.len();
            results
                .faults
                .push(format!("it logged {count} errors, first {first}"));
        }
    }

    let about = About {
        programs,
        when: now(),
        machine: machine(&postgres),
    };
    let mut text = String::new();
    report::write(&about, &results, &mut text)?;
    print!("{text}");
    if let Some(file) = &options.report {
        fs::write(file, &text).with_context(|| format!("could not write {}", file.display()))?;
    }

    let faults = results.iter().any(|results| !results.faults.is_empty());
    let slower = report::slower(&results);
    if faults {
        eprintln!("Failed: something went wrong under load, as the report says first.");
    }
    for slower in &slower {
        eprintln!("Failed: {slower}.");
    }
    Ok(if faults || !slower.is_empty() {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

/// The date and the time, in UTC.
fn now() -> String {
    let now = time::OffsetDateTime::now_utc();
    let (date, hour, minute) = (now.date(), now.hour(), now.minute());
    format!("{date} {hour:02}:{minute:02}Z")
}

/// What it all ran on, without which its numbers say nothing.
fn machine(postgres: &str) -> String {
    let field = |file: &str, name: &str| {
        let text = fs::read_to_string(Path::new("/proc").join(file)).ok()?;
        let line = text.lines().find(|line| line.starts_with(name))?;
        Some(line.split_once(':')?.1.trim().to_owned())
    };
    let cores = thread::available_parallelism().map_or(0, usize::from);
    let processor = field("cpuinfo", "model name").unwrap_or_else(|| env::consts::ARCH.to_owned());
    let memory = field("meminfo", "MemTotal")
        .and_then(|memory| memory.strip_suffix(" kB")?.parse::<u64>().ok())
        .map(|memory| format!(" and {} GB of memory", memory / 1_000_000))
        .unwrap_or_default();
    format!(
        "one machine with {cores} cores ({processor}){memory}, {}, which the server, Postgres \
         {postgres} and the load shared",
        env::consts::OS
    )
}
