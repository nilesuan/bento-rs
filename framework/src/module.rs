//! How a project's module plugs in (ADR 0134).
//!
//! A module's crates know nothing of the framework. One file of the
//! project's own, such as `server/src/orders.rs`, implements [`Module`] for
//! it: it says what the module declares, in a [`Manifest`], and builds it,
//! with the adapters that suit the [`Host`], into the [`Parts`] that the
//! framework then treats as it does those of its own modules.

use std::{
    any::{Any, type_name},
    num::NonZeroU32,
    sync::Arc,
};

use anyhow::{Context as _, ensure};
use async_graphql::{
    MergedObject, ObjectType,
    registry::{MetaType, Registry},
};
use kernel::{
    Actor, AppError, Authorizer, ChangeRecords, Clock, Feature, FeatureFlags, JobHandler, JobKind,
    Jobs, ModuleAccess, Schedule, Sweep, UserEraser, webhooks::IncomingWebhook,
};
use notifications_contracts::Notifier;
use platform::{
    cache::Cache,
    crypto::{EncryptedColumn, ModuleKeys, Protected, SignedTable},
    database::Database,
    environment::{Environment, ProjectSettings},
    switches::Runs,
    tenants::Table,
};
use sqlx::migrate::Migrator;
use users_contracts::UserDirectory;
use utoipa_axum::router::OpenApiRouter;

use crate::{
    graphql::{BuildSchema, FieldNames, Fields},
    switches::{OffModules, turned_on_by},
};

/// One module of a project's, which its program lists with
/// [`Bento::module`](crate::Bento::module).
pub trait Module: Send + Sync + 'static {
    /// The module's fields of GraphQL's `Query`: [`NoFields`] for none.
    type Query: ObjectType + 'static;
    /// The module's fields of GraphQL's `Mutation`: [`NoFields`] for none.
    type Mutation: ObjectType + 'static;

    /// What the framework has to know before it builds anything: it reads
    /// the module's settings and runs its migrations by it. The same
    /// however often it is asked.
    fn manifest(&self) -> Manifest;

    /// Builds the module, as every command that uses the modules starts,
    /// those that repair who may do what among them: so have it reach no
    /// service, whose outage would stop them too. An error stops the
    /// command, before it changes a stored role or policy. Write it as an
    /// `async fn`.
    fn build(
        &self,
        host: Host,
    ) -> impl Future<Output = anyhow::Result<Parts<Self::Query, Self::Mutation>>> + Send;
}

/// What a module declares: its name, and what its `domain` and
/// `infrastructure` crates list of it. Features, kinds of job, schedules and
/// webhooks add up over several calls. Of `access`, of `migrations`, of
/// `encrypted` and of `signed` a module has one: the last that it is given.
#[derive(Debug, Clone)]
#[must_use]
pub struct Manifest {
    pub(crate) name: &'static str,
    pub(crate) runs: Runs,
    pub(crate) built_while_off: bool,
    pub(crate) access: Option<ModuleAccess>,
    pub(crate) features: Vec<Feature>,
    pub(crate) jobs: Vec<JobKind>,
    pub(crate) incoming_webhooks: Vec<IncomingWebhook>,
    pub(crate) schedules: Vec<Schedule>,
    pub(crate) migrations: Option<&'static Migrator>,
    pub(crate) tables: &'static [Table],
    pub(crate) protected: Protected,
}

impl Manifest {
    /// A module that declares nothing but its name: lower-case letters,
    /// digits and underscores, and no other module's. It names the module's
    /// schema, what its actions and resources start with, and, in capitals,
    /// the settings of its own database and cache, such as
    /// `ORDERS_DATABASE_URL`.
    pub fn new(name: &'static str) -> Self {
        Self {
            name,
            runs: Runs::UnlessTurnedOff,
            built_while_off: false,
            access: None,
            features: Vec::new(),
            jobs: Vec::new(),
            incoming_webhooks: Vec::new(),
            schedules: Vec::new(),
            migrations: None,
            tables: &[],
            protected: Protected::default(),
        }
    }

    /// The module runs in every environment, and no switch turns it off:
    /// what the rest of the project cannot do without. A project's module
    /// runs otherwise unless its switch turns it off, `orders` under
    /// `[modules]` in `app.toml`, or `ORDERS_ENABLED` (ADR 0170).
    pub fn always_on(mut self) -> Self {
        self.runs = Runs::Always;
        self
    }

    /// The module runs only where its switch turns it on: what not every
    /// environment has, or not yet.
    pub fn off_until_turned_on(mut self) -> Self {
        self.runs = Runs::OnceTurnedOn;
        self
    }

    /// The module is built while it is off too, as one that ran before is,
    /// whatever its database says of it ([`Off::RanBefore`](crate::Off)): its
    /// jobs still run, and what it keeps is still erased and swept. So it
    /// needs its settings while it is off.
    ///
    /// For a module without [`migrations`](Self::migrations), which nothing
    /// tells of that it ran: one that keeps data all the same, such as with
    /// another service, has to say this, or [`always_on`](Self::always_on),
    /// or the program does not start. So does one whose
    /// [`contract`](Parts::contract) another module needs while both are off.
    pub fn built_while_off(mut self) -> Self {
        self.built_while_off = true;
        self
    }

    /// The actions, resource types and condition keys that policies may
    /// name, and the policies that ship with the module: its
    /// `authorization::MODULE_ACCESS`.
    pub fn access(mut self, access: ModuleAccess) -> Self {
        self.access = Some(access);
        self
    }

    /// The features that the module releases, each off until an admin turns
    /// it on: its `features::FEATURES`.
    pub fn features(mut self, features: &'static [Feature]) -> Self {
        self.features.extend_from_slice(features);
        self
    }

    /// The kinds of job that the module runs in the background: its
    /// `jobs::JOBS`. Each needs a handler ([`Parts::job_handlers`]).
    pub fn jobs(mut self, jobs: &'static [JobKind]) -> Self {
        self.jobs.extend_from_slice(jobs);
        self
    }

    /// The webhooks that the module takes from other systems (ADR 0227): its
    /// `webhooks::WEBHOOKS`. Each brings the feature that turns it on, which
    /// is not among the module's [`features`](Self::features) too.
    ///
    /// `orders:ParcelNews` is at `POST
    /// /api/v1/incoming-webhooks/orders:ParcelNews`, and takes nothing until
    /// an admin turns that feature on and
    /// `ORDERS_PARCEL_NEWS_WEBHOOK_SECRETS` holds its sender's secret: one,
    /// or two with a comma between them, while the sender changes from one to
    /// the other. A module that is off takes nothing either.
    pub fn incoming_webhooks(mut self, webhooks: &'static [IncomingWebhook]) -> Self {
        self.incoming_webhooks.extend_from_slice(webhooks);
        self
    }

    /// Which of those kinds run on a schedule, and when: its
    /// `jobs::SCHEDULES`. What turns one on is one of its
    /// [`features`](Self::features). While the module is off, none runs.
    pub fn schedules(mut self, schedules: &'static [Schedule]) -> Self {
        self.schedules.extend_from_slice(schedules);
        self
    }

    /// The module's migrations, in its own schema: its `MIGRATOR`. They run
    /// after the framework's, and after those of the modules listed before.
    /// A `MIGRATOR` that holds none is as good as none.
    ///
    /// Once the module is turned off, their history tells that it ran: its
    /// jobs then still run, and a deleted user's data is still erased.
    /// Nothing tells that of a module without any: turned off, it is not
    /// built, unless it says [`built_while_off`](Self::built_while_off).
    pub fn migrations(mut self, migrations: &'static Migrator) -> Self {
        let any = migrations.iter().next().is_some();
        self.migrations = any.then_some(migrations);
        self
    }

    /// Whose rows each table of the module's holds (ADR 0220): the `TABLES` of
    /// its `infrastructure` crate. Postgres then hides a tenant's rows from
    /// every other, once there are tenants. A module with
    /// [`migrations`](Self::migrations) that leaves one of its tables out
    /// stops the start of a program with tenants.
    ///
    /// One whose tables are all the deployment's serves everybody the same:
    /// its [cache](Host::cache) is one for all tenants too.
    pub fn tables(mut self, tables: &'static [Table]) -> Self {
        self.tables = tables;
        self
    }

    /// The columns that the module encrypts (ADR 0180): the `ENCRYPTED` of
    /// its `infrastructure` crate. The framework then keeps a key for the
    /// module, in its table `data_keys`, which one of its migrations makes,
    /// and hands it over with the database ([`Host::keys`]).
    pub fn encrypted(mut self, columns: &'static [EncryptedColumn]) -> Self {
        self.protected.encrypted = columns;
        self
    }

    /// The tables whose rows the module signs (ADR 0182), so that they count
    /// only as it wrote them: the `SIGNED` of its `infrastructure` crate. The
    /// key for it is the one of [`encrypted`](Self::encrypted).
    pub fn signed(mut self, tables: &'static [SignedTable]) -> Self {
        self.protected.signed = tables;
        self
    }

    /// Every feature of the module: those that it lists, and those that turn
    /// its webhooks on.
    pub(crate) fn every_feature(&self) -> impl Iterator<Item = Feature> {
        let webhooks = self.incoming_webhooks.iter();
        let turn_on = webhooks.map(IncomingWebhook::feature);
        self.features.iter().copied().chain(turn_on)
    }

    /// `keys`, the module's, told which migrations this program has: so they
    /// leave its rows alone once a newer release has changed their tables.
    pub(crate) fn told_of_migrations(&self, keys: ModuleKeys) -> ModuleKeys {
        match self.migrations {
            Some(migrations) => keys.with_migrations(migrations),
            None => keys,
        }
    }

    /// Whether what looks after the module's data runs for as long as there
    /// may be any.
    fn tells_that_it_ran(&self) -> bool {
        self.migrations.is_some() || self.built_while_off || self.runs == Runs::Always
    }
}

/// What the framework gives a module to build itself with. Other modules
/// are there as contracts alone: a module that needs one declares a port in
/// its own words, and its wiring answers it, in a bridge, with what is here.
#[non_exhaustive]
pub struct Host {
    /// The database that holds the module's schema: its own, where
    /// `ORDERS_DATABASE_URL` names one, or else the central one. `None`
    /// where there is none, as in tests and for the `routes` command: the
    /// module then keeps everything in memory, and reaches nothing.
    pub database: Option<Database>,
    /// The module's cache: its own, where `ORDERS_CACHE_URL` names one, or
    /// else the central one, or this process's memory.
    pub cache: Arc<dyn Cache>,
    /// Decides what a caller may do, by the policies.
    pub authorizer: Arc<dyn Authorizer>,
    /// Says which features are on for a caller. While the module is off,
    /// none of its own is.
    pub features: Arc<dyn FeatureFlags>,
    /// Queues work for the background.
    pub jobs: Arc<dyn Jobs>,
    pub clock: Arc<dyn Clock>,
    /// The people who have an account.
    pub users: Arc<dyn UserDirectory>,
    /// Queues an email, which a job then sends.
    pub notifier: Arc<dyn Notifier>,
    /// The web app that a link in an email points to (`APP_WEB_URL`).
    pub web_url: String,
    /// Whether the module is on. One that is off is built too where it ran
    /// before, so that its jobs still run and a deleted user's data is still
    /// erased, but nothing calls its API. A job that has nothing to do
    /// meanwhile, such as one that sends reminders, asks this.
    pub on: bool,
    pub(crate) environment: Environment,
    /// The module's key, if it encrypts or signs something and has a
    /// database.
    pub(crate) keys: Option<ModuleKeys>,
    /// What those of the project's modules that are listed before this one
    /// offer it.
    pub(crate) contracts: Vec<Offer>,
    /// Which of those would, if they were not off.
    pub(crate) off: Vec<&'static str>,
}

impl Host {
    /// The module's key, for its Postgres code, which encrypts and signs with
    /// it what is on the module's lists:
    ///
    /// ```ignore
    /// let customers: Arc<dyn CustomerRepository> = match &host.database {
    ///     Some(database) => Arc::new(PgCustomers::new(database.clone(), host.keys()?)),
    ///     None => Arc::new(InMemoryCustomers::default()),
    /// };
    /// ```
    ///
    /// Fails, and stops the program's start, unless the module's manifest
    /// has a list ([`Manifest::encrypted`] or [`Manifest::signed`]). Without a
    /// database there is no key either.
    pub fn keys(&self) -> anyhow::Result<ModuleKeys> {
        self.keys.clone().context(
            "the module has no key: either it has no database, or its manifest does not list \
             the columns that it encrypts, with `Manifest::encrypted`, or the tables that it \
             signs, with `Manifest::signed`",
        )
    }

    /// What another module of the project's offers
    /// ([`Parts::contract`]), such as
    /// `host.contract::<dyn InvoiceTotals>()?`: a trait of its `contracts`
    /// crate. Fails, and stops the program's start, unless a module that is
    /// listed before this one offers it, and is on. While this one is off
    /// too, that one has to be built, no more. A module that can do without
    /// goes on with `.ok()`.
    pub fn contract<Contract>(&self) -> anyhow::Result<Arc<Contract>>
    where
        Contract: ?Sized + Send + Sync + 'static,
    {
        self.contracts
            .iter()
            .find_map(|offer| offer.contract.downcast_ref::<Arc<Contract>>())
            .cloned()
            .with_context(|| {
                let turn_on = match (self.off.as_slice(), self.on) {
                    ([], _) => String::new(),
                    (off, true) => format!(
                        ", or turn it on, if it is one of those that are off: {}",
                        turned_on_by(off)
                    ),
                    (off, false) => format!(
                        ", or turn it on, or have its manifest say built_while_off(), if it is \
                         one of those that are off and never ran: {}",
                        turned_on_by(off)
                    ),
                };
                format!(
                    "no module that is listed before this one offers {}: list the one that does \
                     first{turn_on}",
                    type_name::<Contract>()
                )
            })
    }

    /// The settings whose names start with `prefix` and an underscore: with
    /// `ORDERS`, `ORDERS_PAGE_SIZE` and the like. Return the error of one
    /// that is missing or wrong from [`Module::build`]: it names the
    /// setting, and the program does not start. In a test, only what it
    /// gives is set ([`Settings::environment`](crate::Settings)).
    ///
    /// With the module's name in capitals, these suffixes are taken, by the
    /// module's switch, and its own database and cache: `ENABLED`,
    /// `DATABASE_URL`, `DATABASE_MAX_CONNECTIONS`,
    /// `DATABASE_MIN_CONNECTIONS`, `DATABASE_READ_URL`,
    /// `DATABASE_READ_MAX_CONNECTIONS`, `DATABASE_READ_MIN_CONNECTIONS`,
    /// `CACHE_URL` and `CACHE_READ_URL`. So are those that end in
    /// `_WEBHOOK_SECRETS`, by its webhooks
    /// ([`Manifest::incoming_webhooks`]).
    pub fn settings(&self, prefix: &str) -> ProjectSettings {
        self.environment.settings(prefix)
    }
}

/// What a module gives the framework once it is built. Each method adds to
/// what it was given before: a module that keeps users' data in two places
/// may give an eraser for each.
#[must_use]
pub struct Parts<Query, Mutation> {
    routes: OpenApiRouter,
    query: Query,
    mutation: Mutation,
    plugs: Plugs,
}

/// What a module gives besides its API.
#[derive(Default)]
struct Plugs {
    job_handlers: Vec<ModuleHandlers>,
    user_erasers: Vec<Arc<dyn UserEraser>>,
    change_records: Vec<Arc<dyn ChangeRecords>>,
    sweeps: Vec<(&'static str, Arc<dyn Sweep>)>,
    seeds: Vec<Arc<dyn Seed>>,
    contracts: Vec<Offer>,
}

impl Plugs {
    /// Whether the module keeps data: it gives what looks after some.
    fn keeps_data(&self) -> bool {
        !(self.user_erasers.is_empty() && self.change_records.is_empty() && self.sweeps.is_empty())
    }
}

/// What a module offers the project's others.
#[derive(Clone)]
pub(crate) struct Offer {
    /// The trait, as an error names it.
    name: &'static str,
    /// An `Arc` of what implements it, `Arc<dyn InvoiceTotals>`.
    contract: Arc<dyn Any + Send + Sync>,
}

impl Offer {
    /// Whether both are of the same trait.
    fn is_as(&self, other: &Self) -> bool {
        (*self.contract).type_id() == (*other.contract).type_id()
    }
}

/// The handlers of some of a module's kinds of job, and how many of their
/// jobs may run at once, if that is limited.
pub(crate) struct ModuleHandlers {
    pub handlers: Vec<(JobKind, Arc<dyn JobHandler>)>,
    pub at_once: Option<NonZeroU32>,
}

impl<Query, Mutation> Parts<Query, Mutation> {
    /// A module whose API is `routes`, with their entries in the OpenAPI
    /// document, and the fields of `query` and `mutation`.
    pub fn new(routes: OpenApiRouter, query: Query, mutation: Mutation) -> Self {
        Self {
            routes,
            query,
            mutation,
            plugs: Plugs::default(),
        }
    }

    /// The handler of each kind of job that the [`Manifest`] names. The
    /// program does not start while a kind has none, or two.
    pub fn job_handlers(
        mut self,
        handlers: impl IntoIterator<Item = (JobKind, Arc<dyn JobHandler>)>,
    ) -> Self {
        self.plugs.job_handlers.push(ModuleHandlers {
            handlers: handlers.into_iter().collect(),
            at_once: None,
        });
        self
    }

    /// As [`job_handlers`](Self::job_handlers), for those that hold
    /// something scarce while they run, such as a database connection:
    /// `at_once` of their jobs run at a time in one process, at most
    /// ([`Handlers::add_at_most`](crate::Handlers::add_at_most)).
    pub fn job_handlers_at_most(
        mut self,
        at_once: NonZeroU32,
        handlers: impl IntoIterator<Item = (JobKind, Arc<dyn JobHandler>)>,
    ) -> Self {
        self.plugs.job_handlers.push(ModuleHandlers {
            handlers: handlers.into_iter().collect(),
            at_once: Some(at_once),
        });
        self
    }

    /// What erases a deleted user's data in the module (ADR 0042). A module
    /// that keeps any about users has to give one: nothing else erases it.
    pub fn user_eraser(mut self, eraser: Arc<dyn UserEraser>) -> Self {
        self.plugs.user_erasers.push(eraser);
        self
    }

    /// The module's records of who changed what, for the admins' one list
    /// of every module's (ADR 0047).
    pub fn change_records(mut self, records: Arc<dyn ChangeRecords>) -> Self {
        self.plugs.change_records.push(records);
        self
    }

    /// Deletes `rows`, as the log names them, once the module has kept them
    /// for long enough (ADR 0039). Call it once for each kind of row. A
    /// batch that takes longer than a minute is stopped, and logged as one
    /// that failed is.
    pub fn sweep(mut self, rows: &'static str, sweep: Arc<dyn Sweep>) -> Self {
        self.plugs.sweeps.push((rows, sweep));
        self
    }

    /// What the `seed` command adds of the module's to an empty database
    /// (ADR 0129).
    pub fn seed(mut self, seed: Arc<dyn Seed>) -> Self {
        self.plugs.seeds.push(seed);
        self
    }

    /// Offers the modules listed after this one a trait of the module's
    /// `contracts` crate, which they ask for by it ([`Host::contract`]):
    /// `parts.contract::<dyn InvoiceTotals>(totals)`. The program does not
    /// start while two modules that are on offer one trait.
    pub fn contract<Contract>(mut self, contract: Arc<Contract>) -> Self
    where
        Contract: ?Sized + Send + Sync + 'static,
    {
        self.plugs.contracts.push(Offer {
            name: type_name::<Contract>(),
            contract: Arc::new(contract),
        });
        self
    }
}

/// Fills a module for development, once the `seed` command has signed up
/// an admin and some customers.
#[async_trait::async_trait]
pub trait Seed: Send + Sync {
    /// Makes what a developer should find, as `customers`, through the use
    /// cases that the API calls. There are five of them, always in the same
    /// order, and none has made anything yet.
    async fn seed(&self, customers: &[Actor]) -> Result<(), AppError>;
}

/// The GraphQL fields of a module that has none.
#[derive(Debug, Clone, Copy, Default, MergedObject)]
pub struct NoFields();

/// What a project's modules gave. Of one that is off, only its sweeps are
/// here.
#[derive(Clone)]
pub(crate) struct Plugged {
    /// Each module's routes.
    pub routes: Vec<OpenApiRouter>,
    /// Each module's fields of GraphQL's `Query`.
    pub queries: Vec<Arc<dyn Fields>>,
    /// Each module's fields of GraphQL's `Mutation`.
    pub mutations: Vec<Arc<dyn Fields>>,
    /// Makes the GraphQL schema that has them.
    pub schema: BuildSchema,
    /// The places, in the project's list, of the modules whose fields that
    /// schema leaves out.
    pub off: Vec<usize>,
    pub sweeps: Vec<ModuleSweep>,
    pub seeds: Vec<Arc<dyn Seed>>,
}

/// A module's rows that are kept for a while.
#[derive(Clone)]
pub(crate) struct ModuleSweep {
    pub module: &'static str,
    pub rows: &'static str,
    pub sweep: Arc<dyn Sweep>,
}

/// What the modules gave that the framework's own take, each with the
/// module's name.
#[derive(Default)]
pub(crate) struct Collected {
    pub job_handlers: Vec<(&'static str, ModuleHandlers)>,
    pub erasers: Vec<(&'static str, Arc<dyn UserEraser>)>,
    pub changes: Vec<(&'static str, Arc<dyn ChangeRecords>)>,
}

/// What makes the [`Host`] of the module that it is given the name of.
pub(crate) type Hosts<'a> = dyn Fn(&'static str) -> anyhow::Result<Host> + Send + Sync + 'a;

/// A project's modules, in the order of its list.
pub(crate) struct Project {
    pub modules: Vec<Box<dyn AnyModule>>,
    pub schema: BuildSchema,
}

impl Project {
    /// What each module declares.
    pub fn manifests(&self) -> impl Iterator<Item = Manifest> {
        self.modules.iter().map(|module| module.manifest())
    }

    /// The names of the GraphQL fields of each module, on or off.
    pub fn fields(&self) -> Vec<(&'static str, FieldNames)> {
        let modules = self.modules.iter();
        modules
            .map(|module| (module.manifest().name, module.fields()))
            .collect()
    }

    /// Builds the modules, one after the other, but for those that are `off`
    /// and never ran. Of one that ran before, it takes what looks after what
    /// the module kept, and leaves its API and its seeds.
    pub async fn build(
        &self,
        hosts: &Hosts<'_>,
        off: &OffModules,
    ) -> anyhow::Result<(Plugged, Collected)> {
        let mut plugged = Plugged {
            routes: Vec::new(),
            queries: Vec::new(),
            mutations: Vec::new(),
            schema: self.schema,
            off: Vec::new(),
            sweeps: Vec::new(),
            seeds: Vec::new(),
        };
        let mut collected = Collected::default();
        // What the modules built so far offer: those that are on, then those
        // that are off, which offer it to one another alone.
        let mut offered: Vec<Offer> = Vec::new();
        let mut offered_off: Vec<Offer> = Vec::new();
        let mut names_off: Vec<&str> = Vec::new();
        for (place, module) in self.modules.iter().enumerate() {
            let manifest = module.manifest();
            let name = manifest.name;
            let on = off.is_on(name);
            let mut turned_off = names_off.clone();
            if !on {
                turned_off.retain(|before| !off.is_built(before));
                plugged.off.push(place);
                names_off.push(name);
            }
            if !off.is_built(name) {
                continue;
            }
            let mut contracts = offered.clone();
            if !on {
                contracts.extend(offered_off.iter().cloned());
            }
            let host = Host {
                on,
                contracts,
                off: turned_off,
                ..hosts(name)?
            };
            let Built {
                routes,
                query,
                mutation,
                plugs,
            } = module.build(host).await.with_context(|| {
                let why = if on {
                    ""
                } else {
                    ", which is off, but ran before, and still erases a deleted user's data, so \
                     that it needs its settings"
                };
                format!("building the {name} module{why}")
            })?;
            // Said while the module is on, to whoever writes it: once it is
            // off, it is not built, and nothing could tell.
            ensure!(
                !plugs.keeps_data() || manifest.tells_that_it_ran(),
                "the {name} module gives an eraser, a sweep or records of changes, so it keeps \
                 data, but it has no migrations, which would tell that it ran: nothing would look \
                 after that data once the module is turned off. Have its manifest say \
                 built_while_off(), or always_on()"
            );
            if on {
                for offer in plugs.contracts {
                    ensure!(
                        !offered.iter().any(|before| before.is_as(&offer)),
                        "the {name} module offers {}, which it, or a module that is listed \
                         before it, offers already",
                        offer.name
                    );
                    offered.push(offer);
                }
                plugged.routes.push(routes);
                plugged.queries.push(query);
                plugged.mutations.push(mutation);
                plugged.seeds.extend(plugs.seeds);
            } else {
                offered_off.extend(plugs.contracts);
            }
            plugged
                .sweeps
                .extend(plugs.sweeps.into_iter().map(|(rows, sweep)| ModuleSweep {
                    module: name,
                    rows,
                    sweep,
                }));
            let handlers = plugs.job_handlers.into_iter();
            collected
                .job_handlers
                .extend(handlers.map(|handlers| (name, handlers)));
            let erasers = plugs.user_erasers.into_iter();
            collected
                .erasers
                .extend(erasers.map(|eraser| (name, eraser)));
            let records = plugs.change_records.into_iter();
            collected
                .changes
                .extend(records.map(|records| (name, records)));
        }
        Ok((plugged, collected))
    }
}

/// A [`Module`], whatever its types.
#[async_trait::async_trait]
pub(crate) trait AnyModule: Send + Sync {
    fn manifest(&self) -> Manifest;
    fn fields(&self) -> FieldNames;
    async fn build(&self, host: Host) -> anyhow::Result<Built>;
}

/// The [`Parts`] of a module, whatever the types of its GraphQL fields.
pub(crate) struct Built {
    routes: OpenApiRouter,
    query: Arc<dyn Fields>,
    mutation: Arc<dyn Fields>,
    plugs: Plugs,
}

#[async_trait::async_trait]
impl<M: Module> AnyModule for M {
    fn manifest(&self) -> Manifest {
        Module::manifest(self)
    }

    fn fields(&self) -> FieldNames {
        FieldNames::of::<M::Query, M::Mutation>()
    }

    async fn build(&self, host: Host) -> anyhow::Result<Built> {
        let parts = Module::build(self, host).await?;
        Ok(Built {
            routes: parts.routes,
            query: Arc::new(parts.query),
            mutation: Arc::new(parts.mutation),
            plugs: parts.plugs,
        })
    }
}

/// A project's list of modules, as a type: `()`, then the list so far with
/// one more, `((), Orders)`. async-graphql reads the fields of the roots off
/// their types, so the program has to name each module's. Nothing else about
/// a module needs its type.
pub trait List: 'static {
    /// The types of each module's GraphQL fields, in the order of the list.
    fn types() -> Vec<FieldTypes>;
}

/// The types of a module's GraphQL fields: each function enters one, and
/// those that its fields need, in a schema's types.
pub struct FieldTypes {
    pub(crate) query: fn(&mut Registry) -> MetaType,
    pub(crate) mutation: fn(&mut Registry) -> MetaType,
}

impl List for () {
    fn types() -> Vec<FieldTypes> {
        Vec::new()
    }
}

impl<L: List, M: Module> List for (L, M) {
    fn types() -> Vec<FieldTypes> {
        let mut types = L::types();
        types.push(FieldTypes {
            query: Registry::create_fake_output_type::<M::Query>,
            mutation: Registry::create_fake_output_type::<M::Mutation>,
        });
        types
    }
}

#[cfg(test)]
mod tests {
    use kernel::When;

    use super::*;

    #[test]
    fn features_kinds_of_job_and_schedules_given_in_two_parts_add_up() {
        const HOLDS: Feature = Feature::new("books:Holds", "Hold a book that is on loan.");
        const FINES: Feature = Feature::new("books:Fines", "Pay a fine online.");
        const REMIND: JobKind = JobKind::new("books:Remind");
        const COUNT: JobKind = JobKind::new("books:Count");
        const REMINDS: Schedule = Schedule::always(REMIND, When::every_minutes(5));
        const COUNTS: Schedule = Schedule::always(COUNT, When::monthly_on(1, 0, 0));

        let manifest = Manifest::new("books")
            .features(&[HOLDS])
            .jobs(&[REMIND])
            .schedules(&[REMINDS])
            .features(&[FINES])
            .jobs(&[COUNT])
            .schedules(&[COUNTS]);

        assert_eq!(manifest.features, [HOLDS, FINES]);
        assert_eq!(manifest.jobs, [REMIND, COUNT]);
        assert_eq!(manifest.schedules, [REMINDS, COUNTS]);
    }
}
