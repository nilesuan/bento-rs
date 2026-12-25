//! What the tests of several of this crate's modules use.

use std::{
    io,
    sync::{Arc, Mutex, PoisonError},
};

use kernel::Feature;
use platform::{
    config::{Config, ConfigError},
    telemetry::Service,
};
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

/// What [`program`] reads of an environment that holds `variables`, and a
/// database URL, where nothing answers, unless they give one.
pub fn config(variables: &[(&str, &str)]) -> Result<Config, ConfigError> {
    let program = program().build();
    let (name, modules) = (program.service().name, program.module_names());
    Config::from_lookup(name, &modules, |name| {
        let set = variables.iter().find(|(variable, _)| *variable == name);
        set.map(|(_, value)| (*value).to_owned()).or_else(|| {
            (name == "DATABASE_URL").then(|| "postgres://nobody@127.0.0.1:1/none".to_owned())
        })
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
