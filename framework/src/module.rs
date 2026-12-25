//! How a project's module plugs in (ADR 0134).
//!
//! A module's crates know nothing of the framework. One file of the
//! project's own, such as `server/src/orders.rs`, implements [`Module`] for
//! it: it says what the module declares, in a [`Manifest`], and builds it,
//! with the adapters that suit the [`Host`], into the [`Parts`] that the
//! framework then treats as it does those of its own modules.

use std::{
    any::{Any, type_name},
    borrow::Cow,
    num::NonZeroU32,
    sync::Arc,
};

use anyhow::{Context as _, ensure};
use async_graphql::{MergedObject, ObjectType, TypeName};
use kernel::{
    Actor, AppError, Authorizer, ChangeRecords, Clock, Feature, FeatureFlags, JobHandler, JobKind,
    Jobs, ModuleAccess, Sweep, UserEraser,
};
use notifications_contracts::Notifier;
use platform::{
    cache::Cache,
    database::Database,
    environment::{Environment, ProjectSettings},
};
use sqlx::migrate::Migrator;
use users_contracts::UserDirectory;
use utoipa_axum::router::OpenApiRouter;

use crate::graphql::{Fields, ProjectRoots, Roots};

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

    /// Builds the module, as every command that uses the modules starts.
    /// An error stops the command. Write it as an `async fn`.
    fn build(
        &self,
        host: Host,
    ) -> impl Future<Output = anyhow::Result<Parts<Self::Query, Self::Mutation>>> + Send;
}

/// What a module declares: its name, and what its `domain` and
/// `infrastructure` crates list of it.
#[derive(Debug, Clone)]
#[must_use]
pub struct Manifest {
    pub(crate) name: &'static str,
    pub(crate) access: Option<ModuleAccess>,
    pub(crate) features: &'static [Feature],
    pub(crate) jobs: &'static [JobKind],
    pub(crate) migrations: Option<&'static Migrator>,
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
            access: None,
            features: &[],
            jobs: &[],
            migrations: None,
        }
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
        self.features = features;
        self
    }

    /// The kinds of job that the module runs in the background: its
    /// `jobs::JOBS`. Each needs a handler ([`Parts::job_handlers`]).
    pub fn jobs(mut self, jobs: &'static [JobKind]) -> Self {
        self.jobs = jobs;
        self
    }

    /// The module's migrations, in its own schema: its `MIGRATOR`. They run
    /// after the framework's, and after those of the modules listed before.
    pub fn migrations(mut self, migrations: &'static Migrator) -> Self {
        self.migrations = Some(migrations);
        self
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
    /// Says which features are on for a caller.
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
    pub(crate) environment: Environment,
    /// Those of the project's modules that are listed before this one.
    pub(crate) contracts: Vec<Offer>,
}

impl Host {
    /// What another module of the project's offers
    /// ([`Parts::contract`]), such as
    /// `host.contract::<dyn InvoiceTotals>()?`: a trait of its `contracts`
    /// crate. Fails, and stops the program's start, unless a module that is
    /// listed before this one offers it.
    pub fn contract<Contract>(&self) -> anyhow::Result<Arc<Contract>>
    where
        Contract: ?Sized + Send + Sync + 'static,
    {
        self.contracts
            .iter()
            .find_map(|offer| offer.contract.downcast_ref::<Arc<Contract>>())
            .cloned()
            .with_context(|| {
                format!(
                    "no module that is listed before this one offers {}: list the one that does \
                     first",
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
    /// module's own database and cache: `DATABASE_URL`,
    /// `DATABASE_MAX_CONNECTIONS`, `DATABASE_READ_URL`,
    /// `DATABASE_READ_MAX_CONNECTIONS`, `CACHE_URL` and `CACHE_READ_URL`.
    pub fn settings(&self, prefix: &str) -> ProjectSettings {
        self.environment.settings(prefix)
    }
}

/// What a module gives the framework once it is built.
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
    user_eraser: Option<Arc<dyn UserEraser>>,
    change_records: Option<Arc<dyn ChangeRecords>>,
    sweeps: Vec<(&'static str, Arc<dyn Sweep>)>,
    seed: Option<Arc<dyn Seed>>,
    contracts: Vec<Offer>,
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
        self.plugs.user_eraser = Some(eraser);
        self
    }

    /// The module's records of who changed what, for the admins' one list
    /// of every module's (ADR 0047).
    pub fn change_records(mut self, records: Arc<dyn ChangeRecords>) -> Self {
        self.plugs.change_records = Some(records);
        self
    }

    /// Deletes `rows`, as the log names them, once the module has kept them
    /// for long enough (ADR 0039). Call it once for each kind of row.
    pub fn sweep(mut self, rows: &'static str, sweep: Arc<dyn Sweep>) -> Self {
        self.plugs.sweeps.push((rows, sweep));
        self
    }

    /// What the `seed` command adds of the module's to an empty database
    /// (ADR 0129).
    pub fn seed(mut self, seed: Arc<dyn Seed>) -> Self {
        self.plugs.seed = Some(seed);
        self
    }

    /// Offers the modules listed after this one a trait of the module's
    /// `contracts` crate, which they ask for by it ([`Host::contract`]):
    /// `parts.contract::<dyn InvoiceTotals>(totals)`. The program does not
    /// start while a trait is offered twice.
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

/// What a project's modules gave, but for the types of their GraphQL
/// fields, which no other code has to know.
#[derive(Clone)]
pub(crate) struct Plugged {
    /// Each module's routes.
    pub routes: Vec<OpenApiRouter>,
    /// The modules' GraphQL fields.
    pub roots: Arc<dyn Roots>,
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
    /// The names of the module's GraphQL fields.
    pub fields: Vec<(&'static str, Fields)>,
}

/// What makes the [`Host`] of the module that it is given the name of.
pub type Hosts<'a> = dyn Fn(&'static str) -> anyhow::Result<Host> + Send + Sync + 'a;

/// A project's modules, whatever their types.
#[async_trait::async_trait]
pub(crate) trait Project: Send + Sync {
    /// What each declares, in the order of the project's list.
    fn manifests(&self) -> Vec<Manifest>;

    /// Builds them, in the same order.
    async fn build(&self, hosts: &Hosts<'_>) -> anyhow::Result<(Plugged, Collected)>;
}

#[async_trait::async_trait]
impl<L: List> Project for L {
    fn manifests(&self) -> Vec<Manifest> {
        List::manifests(self)
    }

    async fn build(&self, hosts: &Hosts<'_>) -> anyhow::Result<(Plugged, Collected)> {
        let mut built = Vec::new();
        let (query, mutation) = List::build(self, hosts, &mut built).await?;
        let mut collected = Collected::default();
        let mut plugged = Plugged {
            routes: Vec::new(),
            roots: Arc::new(ProjectRoots::new(query, mutation)),
            sweeps: Vec::new(),
            seeds: Vec::new(),
        };
        for Built {
            module,
            fields,
            routes,
            plugs,
        } in built
        {
            collected.fields.push((module, fields));
            plugged.routes.push(routes);
            plugged
                .sweeps
                .extend(plugs.sweeps.into_iter().map(|(rows, sweep)| ModuleSweep {
                    module,
                    rows,
                    sweep,
                }));
            plugged.seeds.extend(plugs.seed);
            let handlers = plugs.job_handlers.into_iter();
            collected
                .job_handlers
                .extend(handlers.map(|handlers| (module, handlers)));
            collected
                .erasers
                .extend(plugs.user_eraser.map(|eraser| (module, eraser)));
            collected
                .changes
                .extend(plugs.change_records.map(|records| (module, records)));
        }
        Ok((plugged, collected))
    }
}

/// What one module gave, but for the types of its GraphQL fields.
pub struct Built {
    module: &'static str,
    fields: Fields,
    routes: OpenApiRouter,
    plugs: Plugs,
}

/// A project's list of modules, as a type: `()`, then the list so far with
/// one more, `((), Orders)`. async-graphql reads the fields of the roots off
/// their types, so the list has to keep each module's.
pub trait List: Send + Sync + 'static {
    type Query: ObjectType + 'static;
    type Mutation: ObjectType + 'static;

    fn manifests(&self) -> Vec<Manifest>;

    fn build(
        &self,
        hosts: &Hosts<'_>,
        built: &mut Vec<Built>,
    ) -> impl Future<Output = anyhow::Result<(Self::Query, Self::Mutation)>> + Send;
}

impl List for () {
    type Query = NoFields;
    type Mutation = NoFields;

    fn manifests(&self) -> Vec<Manifest> {
        Vec::new()
    }

    async fn build(
        &self,
        _: &Hosts<'_>,
        _: &mut Vec<Built>,
    ) -> anyhow::Result<(Self::Query, Self::Mutation)> {
        Ok((NoFields(), NoFields()))
    }
}

impl<L: List, M: Module> List for (L, M) {
    type Query = Both<L::Query, M::Query>;
    type Mutation = Both<L::Mutation, M::Mutation>;

    fn manifests(&self) -> Vec<Manifest> {
        let mut manifests = self.0.manifests();
        manifests.push(self.1.manifest());
        manifests
    }

    async fn build(
        &self,
        hosts: &Hosts<'_>,
        built: &mut Vec<Built>,
    ) -> anyhow::Result<(Self::Query, Self::Mutation)> {
        let (query, mutation) = self.0.build(hosts, built).await?;
        let module = self.1.manifest().name;
        let mut offered: Vec<Offer> = built
            .iter()
            .flat_map(|before| before.plugs.contracts.iter().cloned())
            .collect();
        let host = Host {
            contracts: offered.clone(),
            ..hosts(module)?
        };
        let parts = self
            .1
            .build(host)
            .await
            .with_context(|| format!("building the {module} module"))?;
        for offer in &parts.plugs.contracts {
            ensure!(
                !offered.iter().any(|before| before.is_as(offer)),
                "the {module} module offers {}, which it, or a module that is listed before it, \
                 offers already",
                offer.name
            );
            offered.push(offer.clone());
        }
        built.push(Built {
            module,
            fields: Fields::of::<M::Query, M::Mutation>(),
            routes: parts.routes,
            plugs: parts.plugs,
        });
        Ok((Both(query, parts.query), Both(mutation, parts.mutation)))
    }
}

/// The GraphQL fields of `A`, then those of `B`.
#[derive(MergedObject)]
#[graphql(name_type)]
pub struct Both<A: ObjectType, B: ObjectType>(A, B);

/// async-graphql refuses two types of one name in a schema, so each pair is
/// named after what it holds. The schema does not show it: the names of the
/// roots are `Query` and `Mutation`.
impl<A: ObjectType, B: ObjectType> TypeName for Both<A, B> {
    fn type_name() -> Cow<'static, str> {
        Cow::Owned(format!("Both_{}_{}", A::type_name(), B::type_name()))
    }
}
