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
    env, fs, io,
    path::{Path, PathBuf},
    process::ExitCode,
    thread,
    time::Duration,
};

use anyhow::{Context, bail};

use crate::{
    report::About,
    run::Plan,
    server::{Program, Server},
    target::Target,
};

const USAGE: &str = "\
usage: cargo run --release -p load-tests -- [<options>]

Measures the program that `cargo build --release -p server` made.

options:
  --bento <program>    measure this one instead of target/release/bento
  --set <NAME=value>   start it with this setting too; may be given again
  --beside <program>   measure this one as well, such as the last release's,
                       in turns with the first, and fail if the first is worse
  --quick              measure for a few seconds only, to see that all works
  --report <file>      write the report there too

variables, which .env may hold:
  DATABASE_URL         a Postgres that it may make databases on; it drops them
";

struct Options {
    programs: Vec<Program>,
    plan: Plan,
    report: Option<PathBuf>,
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<ExitCode> {
    let Some(options) = options(env::args().skip(1))? else {
        print!("{USAGE}");
        return Ok(ExitCode::SUCCESS);
    };
    // For this one setting, which has to be there. The program is stricter.
    dotenvy::dotenv().ok();
    let database_url = env::var("DATABASE_URL").context("DATABASE_URL is not set")?;
    server::allow_many_connections()?;
    tokio::select! {
        done = run(&options, &database_url) => done,
        // What it started and made goes as this returns.
        told = told_to_stop() => {
            told?;
            bail!("stopped")
        }
    }
}

/// Waits for Ctrl-C, or for SIGTERM, which `timeout` sends.
async fn told_to_stop() -> io::Result<()> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};

        let mut terminate = signal(SignalKind::terminate())?;
        tokio::select! {
            told = tokio::signal::ctrl_c() => told,
            _ = terminate.recv() => Ok(()),
        }
    }
    #[cfg(not(unix))]
    tokio::signal::ctrl_c().await
}

/// What the arguments ask for: `None` for how to use it.
fn options(mut arguments: impl Iterator<Item = String>) -> anyhow::Result<Option<Options>> {
    let mut program = PathBuf::from("target/release/bento");
    let mut settings = Vec::new();
    let mut beside = None;
    let mut plan = Plan::FULL;
    let mut report = None;
    while let Some(argument) = arguments.next() {
        let mut value = || {
            let value = arguments.next();
            value.with_context(|| format!("{argument} needs a value"))
        };
        match argument.as_str() {
            "--bento" => program = value()?.into(),
            "--set" => {
                let setting = value()?;
                let (name, value) = setting
                    .split_once('=')
                    .context("--set takes a setting as NAME=value")?;
                // Where the server is, and how it logs, which they read. And
                // its databases, of which each module may have one of its
                // own: never one that people use.
                if ["APP_HOST", "APP_PORT", "LOG_FORMAT"].contains(&name)
                    || name.ends_with("DATABASE_URL")
                    || name.ends_with("DATABASE_READ_URL")
                {
                    bail!("the load tests choose {name} themselves");
                }
                settings.push((name.to_owned(), value.to_owned()));
            }
            "--beside" => beside = Some(value()?.into()),
            "--report" => report = Some(value()?.into()),
            "--quick" => plan = Plan::QUICK,
            "--help" | "-h" => return Ok(None),
            other => bail!("unknown option {other}\n\n{USAGE}"),
        }
    }
    let mut programs = vec![Program {
        path: program,
        settings,
    }];
    programs.extend(beside.map(|path| Program {
        path,
        settings: Vec::new(),
    }));
    Ok(Some(Options {
        programs,
        plan,
        report,
    }))
}

async fn run(options: &Options, database_url: &str) -> anyhow::Result<ExitCode> {
    let mut servers = Vec::new();
    let mut targets = Vec::new();
    let mut programs = Vec::new();
    for program in &options.programs {
        let name = program.name()?;
        eprintln!("Starting {name}, {}", program.path.display());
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
    let mut results = match run::measure(targets, options.plan).await {
        Ok(results) => results,
        Err(err) => {
            // Most likely, one of them has stopped, or is about to.
            tokio::time::sleep(Duration::from_millis(500)).await;
            for (server, program) in servers.iter_mut().zip(&programs) {
                if let Some(ended) = server.ended() {
                    return Err(err.context(format!("{program}: {ended}")));
                }
            }
            return Err(err);
        }
    };
    for (results, server) in results.iter_mut().zip(&mut servers) {
        results.faults.extend(server.ended());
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

    // What the other build does wrong is in the report: it is only there to
    // compare with, and may be a release, which nobody can change any more.
    let faults = results
        .first()
        .is_some_and(|results| !results.faults.is_empty());
    let worse = report::worse(&results);
    if faults {
        eprintln!("Failed: something went wrong under load, as the report says first.");
    }
    for worse in &worse {
        eprintln!("Failed: {worse}.");
    }
    Ok(if faults || !worse.is_empty() {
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
