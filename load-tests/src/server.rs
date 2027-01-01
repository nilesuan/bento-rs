//! Starts the program that is measured, with a database of its own.

use std::{
    fs::{self, File},
    net::{Ipv4Addr, SocketAddr, TcpListener},
    path::PathBuf,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

use anyhow::{Context, bail, ensure};
use hyper::Method;
use sqlx::{AssertSqlSafe, Connection as _, Executor, PgConnection, postgres::PgConnectOptions};
use tempfile::TempDir;

use crate::{client::Connection, target::random};

/// How many files the load tests and the server may each have open: several
/// times the connections of a flood.
#[cfg(unix)]
const OPEN_FILES: u64 = 4096;

/// How long the program may take to start, its migrations included.
const STARTS_WITHIN: Duration = Duration::from_secs(60);

/// Lets this program, and the servers that it starts, hold as many connections
/// as a flood has: a Mac lets a program open 256 files, unless it asks for
/// more.
#[cfg(unix)]
pub fn allow_many_connections() -> anyhow::Result<()> {
    use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};

    let limit = getrlimit(Resource::Nofile);
    let wanted = limit
        .maximum
        .map_or(OPEN_FILES, |most| most.min(OPEN_FILES));
    if limit.current.is_some_and(|files| files < wanted) {
        let current = Some(wanted);
        setrlimit(Resource::Nofile, Rlimit { current, ..limit })
            .context("could not raise the limit on open files")?;
    }
    Ok(())
}

/// Nothing to ask for where the system has no such limit.
#[cfg(not(unix))]
pub fn allow_many_connections() -> anyhow::Result<()> {
    Ok(())
}

/// A program to measure, and the settings that it gets beside those that each
/// does.
pub struct Program {
    pub path: PathBuf,
    pub settings: Vec<(String, String)>,
}

impl Program {
    /// What it says that it is, `bento 0.5.0 (commit …)`, and which settings
    /// it gets: not their values, one of which may be a secret.
    pub fn name(&self) -> anyhow::Result<String> {
        let output = Command::new(&self.path)
            .arg("--version")
            .output()
            .with_context(|| {
                format!(
                    "could not run {}: build it with `cargo build --release -p server`, or name \
                     another with --bento",
                    self.path.display()
                )
            })?;
        let mut name = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        for (setting, _) in &self.settings {
            name.push_str(&format!(", with {setting}"));
        }
        Ok(name)
    }
}

/// A `bento serve` of the load tests' own, which ends with it.
pub struct Server {
    process: Child,
    pub address: SocketAddr,
    pub database: Database,
    /// Where it runs, and its log.
    folder: TempDir,
}

impl Server {
    /// Starts `program` on a new database next to the one that
    /// `database_url` names, and waits until it is ready.
    pub async fn start(program: &Program, database_url: &str) -> anyhow::Result<Self> {
        let database = Database::create(database_url).await?;
        let folder = tempfile::tempdir()?;
        let log = File::create(folder.path().join("log"))?;
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, free_port()?));
        let path = fs::canonicalize(&program.path)
            .with_context(|| format!("no program at {}", program.path.display()))?;
        let process = Command::new(&path)
            // Nothing of this shell's, nor of a .env or an app.toml near by:
            // the settings are the program's own, but for those below.
            .env_clear()
            .current_dir(folder.path())
            .envs(std::env::var_os("PATH").map(|path| ("PATH", path)))
            .env("DATABASE_URL", &database.url)
            .env("APP_HOST", address.ip().to_string())
            .env("APP_PORT", address.port().to_string())
            .env("APP_GRAPHQL", "true")
            .env("APP_ENCRYPTION_KEY", random()?)
            .env("AUTH_JWT_SECRET", random()?)
            // Longer than a run, which signs its users in once.
            .env("AUTH_ACCESS_TOKEN_TTL_SECS", "3600")
            // Everyone is at one address here.
            .env("AUTH_LIMIT_SIGN_UP_PER_ADDRESS", "0")
            .env("AUTH_LIMIT_SIGN_IN_PER_ADDRESS", "0")
            .env("AUTH_LIMIT_SIGN_IN_PER_EMAIL", "0")
            .env("MAIL_TRANSPORT", "log")
            // As the image logs.
            .env("LOG_FORMAT", "json")
            .envs(program.settings.iter().cloned())
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log)
            .spawn()
            .with_context(|| format!("could not start {}", path.display()))?;
        let mut server = Self {
            process,
            address,
            database,
            folder,
        };
        server.wait_until_ready().await?;
        Ok(server)
    }

    async fn wait_until_ready(&mut self) -> anyhow::Result<()> {
        let deadline = Instant::now() + STARTS_WITHIN;
        loop {
            if let Some(ended) = self.ended() {
                bail!("the server did not start: {ended}");
            }
            if let Ok(mut connection) = Connection::open(self.address).await
                && let Ok(_) = connection
                    .json(Method::GET, "/health/ready", None, None)
                    .await
            {
                return Ok(());
            }
            if Instant::now() > deadline {
                bail!(
                    "the server was not ready within {} s: {}",
                    STARTS_WITHIN.as_secs(),
                    self.last_words()
                );
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    pub fn id(&self) -> u32 {
        self.process.id()
    }

    /// How it ended, if it has, and what it logged last.
    pub fn ended(&mut self) -> Option<String> {
        let status = self.process.try_wait().ok()??;
        Some(format!("it stopped, {status}: {}", self.last_words()))
    }

    /// The errors that it has logged.
    pub fn errors(&self) -> Vec<String> {
        self.log()
            .lines()
            .filter(|line| line.contains("\"level\":\"ERROR\""))
            .map(str::to_owned)
            .collect()
    }

    fn last_words(&self) -> String {
        let log = self.log();
        let lines: Vec<_> = log.lines().rev().take(5).collect();
        lines.into_iter().rev().collect::<Vec<_>>().join("\n")
    }

    fn log(&self) -> String {
        fs::read_to_string(self.folder.path().join("log")).unwrap_or_default()
    }
}

impl Drop for Server {
    /// Its database goes too: nothing in it is worth a shutdown in order.
    fn drop(&mut self) {
        // It fails only where the server has stopped by itself.
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

/// A database that lasts as long as this value.
pub struct Database {
    /// The one that it was made next to, whose URL says how to connect.
    next_to: String,
    name: String,
    pub url: String,
}

impl Database {
    async fn create(next_to: &str) -> anyhow::Result<Self> {
        let name = format!("load_test_{}", random()?);
        let url = sibling(next_to, &name)?;
        execute(next_to, format!("CREATE DATABASE {name}"))
            .await
            .context("could not make a database next to DATABASE_URL's")?;
        Ok(Self {
            next_to: next_to.to_owned(),
            name,
            url,
        })
    }

    /// Has Postgres count what the tables hold now, as it would by itself in
    /// a minute or so: a query's plan would else change in the middle.
    pub async fn analyze(&self) -> anyhow::Result<()> {
        execute(&self.url, "ANALYZE".to_owned()).await
    }

    /// The server's version of Postgres.
    pub async fn version(&self) -> anyhow::Result<String> {
        let mut connection = PgConnection::connect(&self.url).await?;
        Ok(sqlx::query_scalar("SHOW server_version")
            .fetch_one(&mut connection)
            .await?)
    }
}

impl Drop for Database {
    fn drop(&mut self) {
        let statement = format!("DROP DATABASE IF EXISTS {} WITH (FORCE)", self.name);
        let next_to = self.next_to.clone();
        // On a thread of its own, since this one may be tokio's, which may
        // not wait.
        let dropped = std::thread::spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?
                .block_on(execute(&next_to, statement))
        });
        if !matches!(dropped.join(), Ok(Ok(()))) {
            eprintln!("the database {} is still there: drop it by hand", self.name);
        }
    }
}

/// The URL of the database `name`, on the server that `url` names.
fn sibling(url: &str, name: &str) -> anyhow::Result<String> {
    let (base, query) = url.split_once('?').unwrap_or((url, ""));
    let (server, _) = base.rsplit_once('/').unwrap_or_default();
    let sibling = match query {
        "" => format!("{server}/{name}"),
        query => format!("{server}/{name}?{query}"),
    };
    // One of `query`, `dbname`, names a database too, and would come before
    // this one: that of people's that the load must never reach.
    let options: PgConnectOptions = sibling.parse().context("DATABASE_URL is not one")?;
    ensure!(
        options.get_database() == Some(name),
        "DATABASE_URL must name its database once, after the server's address: \
         postgres://localhost/app"
    );
    Ok(sibling)
}

/// Runs `statement`, made of names of the load tests' own, at `url`.
async fn execute(url: &str, statement: String) -> anyhow::Result<()> {
    let mut connection = PgConnection::connect(url).await?;
    connection.execute(AssertSqlSafe(statement)).await?;
    connection.close().await?;
    Ok(())
}

/// A port that nothing listens on. Not one that the system picks, for port 0:
/// it may give that to a connection of ours before the server listens on it.
/// It picks from 32768 up on Linux, and from 49152 up on macOS.
fn free_port() -> anyhow::Result<u16> {
    let first = u16::try_from(std::process::id() % 10_000)?;
    (0..10_000)
        .map(|number| 20_000 + (first + number) % 10_000)
        .find(|port| TcpListener::bind((Ipv4Addr::LOCALHOST, *port)).is_ok())
        .context("no port is free")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_load_never_goes_to_the_database_that_the_url_names() {
        let own = |url| sibling(url, "own").ok();

        assert_eq!(
            own("postgres://localhost:5433/app").as_deref(),
            Some("postgres://localhost:5433/own")
        );
        assert_eq!(
            own("postgres://localhost/app?sslmode=require").as_deref(),
            Some("postgres://localhost/own?sslmode=require")
        );
        for url in [
            "postgres://localhost/app?dbname=app",
            "postgres://localhost/app?sslmode=require&db%6Eame=app",
            "postgres://localhost",
            "localhost",
            "",
        ] {
            assert_eq!(own(url), None, "{url}");
        }
    }
}
