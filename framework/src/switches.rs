//! What the switches of [`platform::switches`] mean for a program's modules
//! (ADR 0170).
//!
//! While a module is off, its API, its features and what it seeds are not
//! there. Whether anything else of it is depends on whether it ever ran on
//! its database ([`Off`]), which only that database knows: so a start asks it
//! first, and then builds what is left.

use std::{collections::BTreeMap, sync::Arc};

use anyhow::{Context as _, bail, ensure};
use jobs_domain::{UNKNOWN_KIND_PATIENCE, pass_over_delay};
use kernel::{Actor, AppError, Clock, ErasedUser, Feature, FeatureFlags, Job, UserEraser};
use platform::{
    database::{self, Database},
    resources::Resources,
    switches::{Runs, SwitchError, Switches, module_variable},
};

use crate::{Program, invoked_as::invoked_as};

/// What there is of a module that is off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Off {
    /// Nothing: it never ran on its database. It is not built, so it needs
    /// none of its settings, and no schema is made for it. A module without
    /// migrations counts as one that never ran, since nothing tells, unless
    /// it says [`built_while_off`](crate::Manifest::built_while_off).
    NeverRan,
    /// What it kept from when it ran, and what looks after that. Its tables
    /// are still migrated, its jobs still run, what it keeps for a while
    /// only is still deleted, and so is the data of a user who is deleted.
    /// The records of its changes stay in the admins' list, and its policies
    /// as they were.
    RanBefore,
}

/// The modules that are off, each with what there is of it. The others are
/// on.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OffModules(BTreeMap<&'static str, Off>);

impl OffModules {
    /// The same, and `module` off too.
    pub fn and(mut self, module: &'static str, off: Off) -> Self {
        self.0.insert(module, off);
        self
    }

    /// Whether `module` is on.
    pub fn is_on(&self, module: &str) -> bool {
        !self.0.contains_key(module)
    }

    /// Whether anything of `module` is built: it is on, or ran before.
    pub(crate) fn is_built(&self, module: &str) -> bool {
        self.0.get(module) != Some(&Off::NeverRan)
    }

    /// Those that are off and `off`, by name.
    pub(crate) fn that(&self, off: Off) -> impl Iterator<Item = &'static str> {
        let modules = self.0.iter().filter(move |(_, is)| **is == off);
        modules.map(|(module, _)| *module)
    }
}

impl Program {
    /// Which of the program's APIs and modules are on, as the environment
    /// and the file of switches say. Every command goes by them, `migrate`
    /// and `routes` too.
    pub(crate) fn switches(&self) -> Result<Switches, SwitchError> {
        Switches::from_env(self.runs())
    }

    /// Each module, with when it runs, for [`Switches::from_lookup`].
    pub fn runs(&self) -> Vec<(&'static str, Runs)> {
        let manifests = self.manifests().into_iter();
        manifests
            .map(|manifest| (manifest.name, manifest.runs))
            .collect()
    }

    /// The modules that `switches` turns off, each as its database says it
    /// ran there or did not. Reaches the databases of those alone.
    pub(crate) async fn off(
        &self,
        switches: &Switches,
        resources: &Resources,
    ) -> anyhow::Result<OffModules> {
        let mut off = OffModules::default();
        for manifest in self.manifests() {
            let module = manifest.name;
            if switches.module(module) {
                continue;
            }
            let ran = manifest.built_while_off
                || manifest.migrations.is_some() && has_run(module, resources).await?;
            off = off.and(module, if ran { Off::RanBefore } else { Off::NeverRan });
        }
        Ok(off)
    }

    /// Fails while a module that is built has no tables, as where `migrate`
    /// ran with it off: its API would answer each request with an internal
    /// error, or its jobs would fail. It asks of those that `migrate` would
    /// migrate, with the same switches.
    pub(crate) async fn check_migrated(
        &self,
        off: &OffModules,
        resources: &Resources,
    ) -> anyhow::Result<()> {
        let mut missing = Vec::new();
        for (module, _) in self.migrations_without(off) {
            if !has_run(module, resources).await? {
                missing.push(module);
            }
        }
        ensure!(
            missing.is_empty(),
            "the database has no tables of {}, and this command does not make them \
             (DATABASE_RUN_MIGRATIONS=false): run `{} migrate` first, with the same switches",
            missing.join(", "),
            invoked_as()
        );
        Ok(())
    }

    /// Fails where `off` names a module that always runs, or that the
    /// program does not have: no [`Switches`] do.
    pub(crate) fn check_off(&self, off: &OffModules) -> anyhow::Result<()> {
        let runs = self.runs();
        for module in off.0.keys() {
            match runs.iter().find(|(name, _)| name == module) {
                None => bail!("the program has no module called {module} to turn off"),
                Some((_, Runs::Always)) => bail!("the {module} module always runs"),
                Some(_) => {}
            }
        }
        Ok(())
    }
}

async fn has_run(module: &str, resources: &Resources) -> anyhow::Result<bool> {
    database::has_migrated(resources.module(module)?.database.writer(), module)
        .await
        .with_context(|| format!("asking the {module} module's database whether it ran there"))
}

/// What stands in for the eraser of `module`, which is off and never ran on
/// `database`.
pub(crate) fn not_built(module: &'static str, database: Database) -> Arc<dyn UserEraser> {
    Arc::new(NotBuilt { module, database })
}

/// Several modules that are off, each with the variable that turns it on,
/// for an error.
pub(crate) fn turned_on_by(modules: &[&str]) -> String {
    let named: Vec<String> = modules
        .iter()
        .map(|module| format!("{module} ({})", module_variable(module)))
        .collect();
    named.join(", ")
}

/// The features of a module that is off, for the jobs that it still runs:
/// each is off, whatever its rollout says, which counts again once the module
/// is on. The features module knows none of them meanwhile, and would warn of
/// a mistake each time that one is asked for.
pub(crate) struct FeaturesOff {
    clock: Arc<dyn Clock>,
}

impl FeaturesOff {
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Self { clock }
    }
}

#[async_trait::async_trait]
impl FeatureFlags for FeaturesOff {
    async fn is_on(&self, _: &Actor, _: Feature) -> bool {
        false
    }

    async fn is_on_for_anyone(&self, _: Feature) -> bool {
        false
    }

    async fn check(&self, _: &Actor, _: Feature) -> Result<bool, AppError> {
        Ok(false)
    }

    /// Only a process that has the module on queues work for its features.
    /// So work that was queued a moment ago shows that one had it on then,
    /// and may still, as while servers restart one after another to turn it
    /// on again. This one has no say in what that one began: it leaves the
    /// job to it for a day, as it does those of a module that it does not
    /// have at all.
    async fn still_on(&self, _: &Actor, feature: Feature, job: &Job) -> Result<bool, AppError> {
        let waited = self.clock.now() - job.enqueued_at();
        if waited < UNKNOWN_KIND_PATIENCE {
            return Err(AppError::too_many_requests(
                "feature.module_off",
                format!("the module of {feature} is off here, and may be on in another process"),
                pass_over_delay(waited).to_std().unwrap_or_default(),
            ));
        }
        tracing::info!(
            feature = feature.name(),
            queued_at = %job.enqueued_at(),
            "the feature's module is off, and no process that has it on took this work in a day: \
             it is dropped"
        );
        Ok(false)
    }
}

/// Stands in for what would erase a deleted user's data in a module that is
/// off and, as this process started, had never run on its database.
///
/// Another process may turn the module on while this one runs, as where a
/// worker lacks the switch that the server has. This one would then erase the
/// user everywhere but there, and nothing would say so. It fails instead, and
/// the job that erases the user is tried again, then waits for an admin:
/// started again, this process finds the module's tables, and erases them.
struct NotBuilt {
    module: &'static str,
    database: Database,
}

#[async_trait::async_trait]
impl UserEraser for NotBuilt {
    async fn erase_user(&self, _: &ErasedUser) -> Result<(), AppError> {
        let module = self.module;
        if !database::has_migrated(self.database.writer(), module)
            .await
            .map_err(AppError::internal)?
        {
            return Ok(());
        }
        Err(AppError::internal(format!(
            "the {module} module has run since this process started without it: start this \
             process again, with {} as the other processes have it",
            module_variable(module)
        )))
    }
}

#[cfg(test)]
mod tests {
    use std::{path::Path, time::Duration};

    use files_domain::features::SWEEP_UNUSED_CONTENT;
    use files_infrastructure::MIGRATOR;
    use kernel::{JobKind, SystemClock, TimeDelta};
    use platform::resources::Opening;
    use sqlx::migrate::Migrator;
    use utoipa_axum::router::OpenApiRouter;
    use uuid::Uuid;

    use super::*;
    use crate::{
        Host, Manifest, Module, NoFields, Parts,
        testing::{config, program},
    };

    /// As a generated module's, once its first migration is deleted.
    static NO_MIGRATIONS: Migrator = Migrator::DEFAULT;

    /// A module that is only what it declares.
    struct Declared(fn() -> Manifest);

    impl Module for Declared {
        type Query = NoFields;
        type Mutation = NoFields;

        fn manifest(&self) -> Manifest {
            (self.0)()
        }

        async fn build(&self, _: Host) -> anyhow::Result<Parts<NoFields, NoFields>> {
            Ok(Parts::new(OpenApiRouter::new(), NoFields(), NoFields()))
        }
    }

    /// The jobs that it left still run, and ask for them.
    #[tokio::test]
    async fn the_features_of_a_module_that_is_off_are_off() {
        let flags = FeaturesOff::new(Arc::new(SystemClock));
        let system = Actor::system();

        assert!(!flags.is_on(&system, SWEEP_UNUSED_CONTENT).await);
        assert!(!flags.is_on_for_anyone(SWEEP_UNUSED_CONTENT).await);
        assert!(!flags.check(&system, SWEEP_UNUSED_CONTENT).await.unwrap());
        assert!(!flags.may_be_on(&system, SWEEP_UNUSED_CONTENT).await);
    }

    /// A process that has the module on queued it, and may still run.
    #[tokio::test]
    async fn work_for_a_feature_of_a_module_that_is_off_is_left_to_others_for_a_day() {
        let flags = FeaturesOff::new(Arc::new(SystemClock));
        let still_on = async |waited| {
            let queued_at = SystemClock.now() - waited;
            let kind = JobKind::new("files:RemoveUnused");
            let job = Job::new(Uuid::now_v7(), kind, "{}", 1, queued_at);
            let system = Actor::system();
            flags.still_on(&system, SWEEP_UNUSED_CONTENT, &job).await
        };

        for (waited, seconds) in [(TimeDelta::zero(), 15), (TimeDelta::hours(23), 300)] {
            let err = still_on(waited).await.unwrap_err();
            assert_eq!(err.code(), "feature.module_off");
            assert_eq!(err.retry_after(), Some(Duration::from_secs(seconds)));
        }
        assert!(!still_on(TimeDelta::hours(24)).await.unwrap(), "dropped");
    }

    /// Nothing answers at the database, so none of them asks it.
    #[tokio::test]
    async fn a_module_that_no_history_tells_of_counts_as_one_that_ran_only_if_it_says_so() {
        let program = program()
            .module(Declared(|| Manifest::new("maps")))
            .module(Declared(|| {
                Manifest::new("pins").migrations(&NO_MIGRATIONS)
            }))
            .module(Declared(|| Manifest::new("crm").built_while_off()))
            .module(Declared(|| {
                Manifest::new("ledger")
                    .built_while_off()
                    .migrations(&MIGRATOR)
            }))
            .build();
        let variables = [
            ("MAPS_ENABLED", "false"),
            ("PINS_ENABLED", "false"),
            ("CRM_ENABLED", "false"),
            ("LEDGER_ENABLED", "false"),
            ("FILES_ENABLED", "true"),
        ];
        let lookup = |name: &str| {
            let set = variables.iter().find(|(variable, _)| *variable == name);
            set.map(|(_, value)| (*value).to_owned())
        };
        // It holds no file of switches.
        let dir = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src"));
        let switches = Switches::from_lookup(program.runs(), lookup, dir).unwrap();
        let config = config(&[]).unwrap();
        let resources = Resources::new(&config, Opening::OnFirstUse).unwrap();

        let off = program.off(&switches, &resources).await.unwrap();

        let expected = OffModules::default()
            .and("maps", Off::NeverRan)
            .and("pins", Off::NeverRan)
            .and("crm", Off::RanBefore)
            .and("ledger", Off::RanBefore);
        assert_eq!(off, expected);
        // So `migrate` makes the ledger's tables, and `serve` does not start
        // without them.
        let migrated = program.migrations_without(&off);
        assert_eq!(migrated.last().map(|(module, _)| *module), Some("ledger"));
    }
}
