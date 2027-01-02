//! What the tests of several of this crate's modules use.

use std::{
    io,
    sync::{Arc, Mutex, PoisonError},
};

use kernel::{Clock, Feature, TimeDelta, Timestamp, testing::TracedErrors};
use platform::{
    config::{Config, ConfigError},
    telemetry::Service,
};
use tokio::time::Instant;
use tracing::subscriber::{DefaultGuard, set_default};
use tracing_subscriber::{filter::LevelFilter, fmt, layer::SubscriberExt as _};
use utoipa_axum::router::OpenApiRouter;

use crate::{Bento, Host, Manifest, Module, NoFields, Parts};

/// A project's program, to add modules to.
pub fn program() -> Bento {
    Bento::new(Service {
        name: "my-api",
        version: "1.2.3",
        commit: None,
    })
}

/// What [`program`] reads of an environment that holds `variables`, and,
/// unless they give one, a database URL, where nothing answers, and a root
/// key.
pub fn config(variables: &[(&str, &str)]) -> Result<Config, ConfigError> {
    let program = program().build();
    let (name, modules) = (program.service().name, program.module_names());
    let root_key = "root".repeat(8);
    let unless_given = [
        ("DATABASE_URL", "postgres://nobody@127.0.0.1:1/none"),
        ("APP_ENCRYPTION_KEY", root_key.as_str()),
    ];
    Config::from_lookup(name, &modules, |name| {
        let mut set = variables.iter().chain(&unless_given);
        set.find(|(variable, _)| *variable == name)
            .map(|(_, value)| (*value).to_owned())
    })
}

/// A project's module that only has a feature to release.
pub struct Books;

/// The feature of [`Books`].
pub const RESERVE: Feature = Feature::new("books:Reserve", "Reserve a book that is lent out.");

impl Module for Books {
    type Query = NoFields;
    type Mutation = NoFields;

    fn manifest(&self) -> Manifest {
        Manifest::new("books").features(&[RESERVE])
    }

    async fn build(&self, _: Host) -> anyhow::Result<Parts<NoFields, NoFields>> {
        Ok(Parts::new(OpenApiRouter::new(), NoFields(), NoFields()))
    }
}

/// The time, as the runtime of the test has it since this instant: it starts
/// at 06:31 UTC, and on a stopped clock moves only while every task waits.
pub struct RuntimesClock(pub Instant);

impl Clock for RuntimesClock {
    fn now(&self) -> Timestamp {
        let passed = TimeDelta::from_std(self.0.elapsed()).unwrap();
        Timestamp::UNIX_EPOCH + TimeDelta::minutes(6 * 60 + 31) + passed
    }
}

/// The lines that would go to stdout, for a `fmt` layer to write to.
#[derive(Clone, Default)]
pub struct Log(Arc<Mutex<Vec<u8>>>);

impl Log {
    pub fn text(&self) -> String {
        let lines = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        String::from_utf8_lossy(&lines).into_owned()
    }
}

impl io::Write for Log {
    fn write(&mut self, line: &[u8]) -> io::Result<usize> {
        let mut lines = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        lines.extend_from_slice(line);
        Ok(line.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Keeps what this thread logs until the guard drops.
pub fn logged() -> (Log, DefaultGuard) {
    // The test binary's own subscriber first. While tracing knows of one
    // only, it asks that one alone whether to log an event that a thread
    // reaches first, and keeps the answer, which a test beside this one
    // could make a no.
    drop(TracedErrors::start());
    let log = Log::default();
    let lines = log.clone();
    let layer = fmt::layer()
        .with_ansi(false)
        .with_writer(move || lines.clone());
    let subscriber = tracing_subscriber::registry()
        .with(LevelFilter::INFO)
        .with(layer);
    (log, set_default(subscriber))
}
