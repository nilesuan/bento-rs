//! A project's program: what it is called, which modules it adds to the
//! framework's, and what it answers in the framework's place (ADR 0134).

use std::{
    collections::{BTreeMap, BTreeSet},
    marker::PhantomData,
    panic::resume_unwind,
    pin::Pin,
    sync::Arc,
    thread,
};

use access_domain::{Catalog, Shipped};
use anyhow::{Context as _, bail, ensure};
use axum::Router;
use features_domain::FeatureCatalog;
use files_domain::BlobStore;
use identity_domain::IdentityMailer;
use jobs_domain::JobCatalog;
use kernel::{Feature, Schedule};
use notifications_contracts::Notifier;
use notifications_domain::EmailSender;
use platform::{
    crypto::{EncryptedColumn, Encryption, ModuleKeys, SignedList},
    environment::{Environment, ProjectSettings},
    resources::Resources,
    telemetry::Service,
};
use sqlx::migrate::Migrator;

use crate::{
    RouteLimit,
    graphql::schema_of,
    module::{AnyModule, List, Manifest, Module, Project},
    modules,
    switches::OffModules,
    terminal::printable,
    webhooks,
};

/// Puts a project's program together: its name first, then a line for each
/// of its modules, and for each thing that it answers in the framework's
/// place. The lines add up, but a program has one sender of email, one file
/// store and one [`IdentityMailer`]: the last that it is given. A project's
/// `src/lib.rs` returns what this [builds](Self::build), so that its
/// `main.rs` runs it and its tests call it:
///
/// ```
/// use framework::{Bento, Program, Service, commit};
///
/// pub fn program() -> Program {
///     Bento::new(Service {
///         name: "my-api",
///         version: env!("CARGO_PKG_VERSION"),
///         commit: commit(option_env!("GIT_COMMIT")),
///     })
///     // .module(Orders::default())
///     .build()
/// }
/// # assert_eq!(program().service().name, "my-api");
/// ```
#[must_use = "a program does nothing until it is built and run"]
pub struct Bento<Modules = ()> {
    hooks: Hooks,
    modules: Vec<Box<dyn AnyModule>>,
    /// Their types, for GraphQL.
    list: PhantomData<fn() -> Modules>,
}

/// Makes something of the project's, from its settings.
type Make<T> = Box<
    dyn Fn(Environment) -> Pin<Box<dyn Future<Output = anyhow::Result<T>> + Send>> + Send + Sync,
>;

/// What a program answers in the framework's place, or adds to it, besides
/// its modules.
pub(crate) struct Hooks {
    pub service: Service,
    pub retired_policies: Vec<&'static str>,
    pub route_limits: Vec<RouteLimit>,
    pub email_sender: Option<Make<Arc<dyn EmailSender>>>,
    pub blob_store: Option<Make<Arc<dyn BlobStore>>>,
    pub identity_mailer: Option<Box<IdentityMailers>>,
    pub router: Option<Arc<Outermost>>,
}

/// Makes the project's own [`IdentityMailer`].
type IdentityMailers = dyn Fn(MailerHost) -> anyhow::Result<Arc<dyn IdentityMailer>> + Send + Sync;

/// Wraps the finished router.
pub(crate) type Outermost = dyn Fn(Router) -> Router + Send + Sync;

/// What the framework gives [`Bento::identity_mailer`] to make a mailer
/// with.
#[non_exhaustive]
pub struct MailerHost {
    /// Queues an email, which a job then sends. Name the account that it is
    /// about: its erasure then takes the email too (ADR 0042).
    pub notifier: Arc<dyn Notifier>,
    /// The web app that links in emails point to (`APP_WEB_URL`).
    pub web_url: String,
    pub(crate) environment: Environment,
}

impl MailerHost {
    /// The project's settings whose names start with `prefix` and an
    /// underscore, as [`Host::settings`](crate::Host::settings) reads a
    /// module's.
    pub fn settings(&self, prefix: &str) -> ProjectSettings {
        self.environment.settings(prefix)
    }
}

impl Bento {
    /// A program called `service.name`, with the framework's own modules.
    ///
    /// The name is letters, digits, `-`, `_` and `.`. Write it out, rather
    /// than take it from the package's: it is the `service.name` that
    /// telemetry tells programs apart by, the title of the REST API's
    /// document, the realm of the token endpoint, and the default of two
    /// settings, the issuer of access tokens (`AUTH_JWT_ISSUER`) and the
    /// job queue on RabbitMQ (`JOBS_RABBITMQ_QUEUE`, `<name>-jobs`). So a
    /// new name refuses the access tokens issued under the old one, and
    /// leaves the jobs in the old queue, unless those two are set.
    pub fn new(service: Service) -> Self {
        Self {
            hooks: Hooks {
                service,
                retired_policies: Vec::new(),
                route_limits: Vec::new(),
                email_sender: None,
                blob_store: None,
                identity_mailer: None,
                router: None,
            },
            modules: Vec::new(),
            list: PhantomData,
        }
    }
}

impl<Modules: List> Bento<Modules> {
    /// Adds a module of the project's. What modules have in common, such as
    /// migrations and the erasure of a user's data, runs in the order of
    /// this list, after the framework's own.
    pub fn module<M: Module>(mut self, module: M) -> Bento<(Modules, M)> {
        self.modules.push(Box::new(module));
        Bento {
            hooks: self.hooks,
            modules: self.modules,
            list: PhantomData,
        }
    }

    /// Names built-in policies of modules that the project no longer has,
    /// never to be used again: the next start detaches each from every role,
    /// group and principal, and deletes it. Name a module's in the release
    /// after the one that removes it, since the release before that still
    /// needs them (ADR 0126). A policy that a module drops while it stays
    /// goes in that module's `MODULE_ACCESS` instead.
    pub fn retired_policies(mut self, names: impl IntoIterator<Item = &'static str>) -> Self {
        self.hooks.retired_policies.extend(names);
        self
    }

    /// Counts the requests to some routes apart, against limits of their
    /// own, in place of the default that `APP_RATE_LIMIT_PER_PRINCIPAL` and
    /// `APP_RATE_LIMIT_PER_ADDRESS` set for every route (ADR 0084). Name
    /// each by its method and its route as the router declares it, such as
    /// uploads, which cost the most:
    ///
    /// ```
    /// # use std::time::Duration;
    /// # use axum::http::Method;
    /// # use framework::{Bento, RouteLimit, Service};
    /// # let service = Service { name: "my-api", version: "1.0.0", commit: None };
    /// Bento::new(service).route_limits([RouteLimit {
    ///     method: Method::POST,
    ///     route: "/api/v1/files",
    ///     per_principal: 10,
    ///     per_address: 10,
    ///     window: Duration::from_secs(60),
    /// }])
    /// # .build();
    /// ```
    ///
    /// Both of the default's limits stop applying to the route, so one left
    /// at `0` lifts the default's there: nothing counts those callers'
    /// requests to it. It applies whatever the settings say. One whose
    /// method or route is no route's would apply to no request, so test
    /// that each names one, as `server/tests/api/rate_limits.rs` does.
    pub fn route_limits(mut self, limits: impl IntoIterator<Item = RouteLimit>) -> Self {
        self.hooks.route_limits.extend(limits);
        self
    }

    /// Sends email through the project's own [`EmailSender`], whatever
    /// `MAIL_TRANSPORT` says: a provider that the framework has no adapter
    /// for, say. `make` gets the environment, for its settings, and runs as
    /// a process that sends email starts, which its error stops. The other
    /// commands start whatever the sender would refuse (ADR 0101).
    pub fn email_sender<Made>(
        mut self,
        make: impl Fn(Environment) -> Made + Send + Sync + 'static,
    ) -> Self
    where
        Made: Future<Output = anyhow::Result<Arc<dyn EmailSender>>> + Send + 'static,
    {
        self.hooks.email_sender = Some(Box::new(move |environment| Box::pin(make(environment))));
        self
    }

    /// Keeps file contents in the project's own [`BlobStore`], whatever
    /// `FILES_STORAGE` says. `make` gets the environment, for its settings,
    /// and runs as each command that uses the modules starts, which its
    /// error stops, so have it reach nothing. While the files module is off,
    /// it runs only where files are left from when it was on.
    pub fn blob_store<Made>(
        mut self,
        make: impl Fn(Environment) -> Made + Send + Sync + 'static,
    ) -> Self
    where
        Made: Future<Output = anyhow::Result<Arc<dyn BlobStore>>> + Send + 'static,
    {
        self.hooks.blob_store = Some(Box::new(move |environment| Box::pin(make(environment))));
        self
    }

    /// Writes the emails that verify an address and reset a password with
    /// the project's own [`IdentityMailer`]: in its words, or its language.
    /// `make` runs as each command that uses the modules starts, which its
    /// error stops. Behind an identity provider, which sends its own, it
    /// never does.
    pub fn identity_mailer(
        mut self,
        make: impl Fn(MailerHost) -> anyhow::Result<Arc<dyn IdentityMailer>> + Send + Sync + 'static,
    ) -> Self {
        self.hooks.identity_mailer = Some(Box::new(make));
        self
    }

    /// Changes the finished router: adds a route outside any module, such
    /// as `/robots.txt`, or a layer around every request. A second call
    /// changes what the first one returned.
    ///
    /// What it adds is outermost, so it gets nothing of what the framework
    /// does for its own routes: the caller, the request id, the time limit,
    /// the check of the host that a request names (`APP_ALLOWED_HOSTS`),
    /// the limits on requests and on a body's size, the log and the
    /// metrics. A layer sees each request before the framework does, the
    /// health probes included. Neither is in the OpenAPI document. A route
    /// that a caller of the API uses belongs in a module, and what another
    /// system sends when something happens there is a module's webhook
    /// ([`Manifest::incoming_webhooks`]).
    ///
    /// Told to stop, `serve` waits for a request of such a route for as long
    /// as it runs, so a grace period covers the longest. A route that reads a
    /// body needs a time limit of its own: a client that never sends the rest
    /// would keep its connection, and hold the stop, for ever. So does one
    /// whose answer never ends, such as a stream of events: a client that has
    /// stopped reading is noticed only once 64 KiB wait for it ([ADR 0147]).
    ///
    /// [ADR 0147]: ../../docs/adr/0147-close-a-connection-whose-client-takes-nothing.md
    pub fn router(mut self, change: impl Fn(Router) -> Router + Send + Sync + 'static) -> Self {
        self.hooks.router = Some(match self.hooks.router.take() {
            Some(before) => Arc::new(move |router| change(before(router))),
            None => Arc::new(change),
        });
        self
    }

    /// The program, whole.
    pub fn build(self) -> Program {
        Program {
            hooks: self.hooks,
            project: Project {
                modules: self.modules,
                schema: schema_of::<Modules>,
            },
        }
    }
}

/// The stack of the thread that runs a command, in bytes: what Linux and
/// macOS give a program's first thread. Windows gives that one 1 MiB, which
/// a debug build overflows before it reaches the database. To box the
/// framework's futures would not be enough for every project: its modules
/// are built on this stack too, with whatever their code takes of it.
const STACK: usize = 8 * 1024 * 1024;

/// Does `work` on a thread of its own, which has [`STACK`], and returns its
/// answer. A panic there goes on here, once it has printed its message.
fn on_its_own_thread(
    work: impl FnOnce() -> anyhow::Result<()> + Send + 'static,
) -> anyhow::Result<()> {
    let thread = thread::Builder::new()
        // What the message of a panic there calls it.
        .name("main".to_owned())
        .stack_size(STACK)
        .spawn(work)
        .context("starting the thread that runs the command")?;
    thread.join().unwrap_or_else(|panic| resume_unwind(panic))
}

/// A project's program: the framework's modules and its own. `main` [runs]
/// its commands, and tests build it [in memory].
///
/// [runs]: Self::run
/// [in memory]: Self::in_memory
pub struct Program {
    pub(crate) hooks: Hooks,
    pub(crate) project: Project,
}

impl Program {
    /// Reads the command line and does what it asks: serves the API, unless
    /// it names another command. See `commands.rs`. `main` returns the error,
    /// which prints it: nothing in it is obeyed by a terminal.
    ///
    /// It does so on a thread of its own, with the same stack on every
    /// system.
    pub fn run(self) -> anyhow::Result<()> {
        on_its_own_thread(move || crate::commands::run(&self).map_err(printable))
    }

    /// What the program is called, and which build of it this is.
    pub fn service(&self) -> Service {
        self.hooks.service
    }

    /// The limits that the project set on routes of their own.
    pub fn route_limits(&self) -> &[RouteLimit] {
        &self.hooks.route_limits
    }

    /// What each module declares: the framework's first, then the
    /// project's, in the order of its list.
    pub(crate) fn manifests(&self) -> Vec<Manifest> {
        let mut manifests = modules::own_manifests();
        manifests.extend(self.project.manifests());
        manifests
    }

    /// Every module that has a database of its own to name, and a cache:
    /// what the configuration reads `<MODULE>_DATABASE_URL` and the like
    /// for. The framework's that keep nothing are not among them.
    pub fn module_names(&self) -> Vec<&'static str> {
        let own = modules::own_manifests()
            .into_iter()
            .filter(|manifest| manifest.migrations.is_some());
        own.chain(self.project.manifests())
            .map(|manifest| manifest.name)
            .collect()
    }

    /// Every module that has migrations, by name, in the order they run.
    /// Modules share no tables, so none waits for another's.
    pub fn migrations(&self) -> Vec<(&'static str, &'static Migrator)> {
        self.manifests()
            .into_iter()
            .filter_map(|manifest| Some((manifest.name, manifest.migrations?)))
            .collect()
    }

    /// The key of each module that encrypts or signs something, as it is in
    /// the module's database, whatever state that is in: `start` would not
    /// go on without the right root key, or beside rows that do not count.
    /// One that is `off` and never ran has none.
    pub(crate) fn unread_keys(
        &self,
        off: &OffModules,
        resources: &Resources,
        encryption: &Encryption,
    ) -> anyhow::Result<Vec<ModuleKeys>> {
        let manifests = self.manifests().into_iter();
        manifests
            .filter(|manifest| !manifest.protected.is_empty() && off.is_built(manifest.name))
            .map(|manifest| {
                let (name, protected) = (manifest.name, manifest.protected);
                let database = resources.module(name)?.database;
                let keys = ModuleKeys::unread(name, database, protected, encryption);
                Ok(manifest.told_of_migrations(keys))
            })
            .collect()
    }

    /// The policies that ship with the role called `role`: a start attaches
    /// each when it makes the policy or the role, and never again. Those of a
    /// module that is `off` are left out, since a start does not make them.
    pub(crate) fn ships_with(&self, off: &OffModules, role: &str) -> Vec<&'static str> {
        let modules = self.manifests().into_iter();
        modules
            .filter(|manifest| off.is_on(manifest.name))
            .filter_map(|manifest| manifest.access)
            .flat_map(|access| access.policies)
            .filter(|policy| policy.attach_to.contains(&role))
            .map(|policy| policy.name)
            .collect()
    }

    /// [`Self::migrations`], but for the modules that are `off` and never
    /// ran. Those of one that ran are applied still, so that what it keeps
    /// goes on fitting this build, which erases a deleted user's data there.
    pub(crate) fn migrations_without(
        &self,
        off: &OffModules,
    ) -> Vec<(&'static str, &'static Migrator)> {
        let mut migrations = self.migrations();
        migrations.retain(|(module, _)| off.is_built(module));
        migrations
    }

    /// What the modules declare about authorization: the actions, resource
    /// types and condition keys that policies may name, and the policies
    /// that ship with them.
    pub fn catalog(&self) -> anyhow::Result<Catalog> {
        let declared = self.manifests().into_iter();
        Catalog::new(declared.filter_map(|manifest| manifest.access))
            .and_then(|catalog| catalog.retiring(&self.hooks.retired_policies))
            .map_err(anyhow::Error::msg)
            .context("the modules' authorization declarations are inconsistent")
    }

    /// [`Self::catalog`], which installs no policy of a module that is `off`
    /// and never ran. Those of one that ran are brought in step with the code
    /// still.
    pub(crate) fn catalog_without(&self, off: &OffModules) -> anyhow::Result<Catalog> {
        let not_built = self.not_built(off).map(|manifest| manifest.name);
        let catalog = self.catalog()?.without_installing(not_built);
        Ok(if self.has_tenants(off) {
            catalog.with_tenants()
        } else {
            catalog
        })
    }

    /// The built-in policies that hold in each tenant without a row there, if
    /// the deployment has tenants (ADR 0221).
    pub(crate) fn shipped_to_tenants(
        &self,
        off: &OffModules,
    ) -> anyhow::Result<Option<Arc<Shipped>>> {
        if !self.has_tenants(off) {
            return Ok(None);
        }
        let shipped = Shipped::new(&self.catalog_without(off)?);
        let shipped = shipped.context("a policy that ships with a module is none")?;
        Ok(Some(Arc::new(shipped)))
    }

    /// Every feature that the modules are releasing, each off until an
    /// admin turns it on.
    pub fn feature_catalog(&self) -> anyhow::Result<FeatureCatalog> {
        self.feature_catalog_without(&OffModules::default())
    }

    /// [`Self::feature_catalog`], but for the modules that are `off`: no
    /// admin sees or changes their features.
    pub(crate) fn feature_catalog_without(
        &self,
        off: &OffModules,
    ) -> anyhow::Result<FeatureCatalog> {
        let declared = self.manifests().into_iter();
        let on = declared.filter(|manifest| off.is_on(manifest.name));
        FeatureCatalog::new(on.flat_map(|manifest| manifest.every_feature().collect::<Vec<_>>()))
            .map_err(anyhow::Error::msg)
            .context("the modules' feature declarations are inconsistent")
    }

    /// Every kind of job that the modules run in the background.
    pub fn job_catalog(&self) -> anyhow::Result<JobCatalog> {
        let manifests = self.manifests();
        let schedules: Vec<Schedule> = manifests
            .iter()
            .flat_map(|manifest| manifest.schedules.iter().copied())
            .collect();
        JobCatalog::new(manifests.into_iter().flat_map(|manifest| manifest.jobs))
            .map(|catalog| catalog.with_schedules(schedules))
            .map_err(anyhow::Error::msg)
            .context("the modules' job declarations are inconsistent")
    }

    /// [`Self::job_catalog`], without those of the modules that are `off` and
    /// never ran. The jobs of one that ran still run.
    pub(crate) fn job_catalog_without(&self, off: &OffModules) -> anyhow::Result<JobCatalog> {
        let not_built = self.not_built(off).flat_map(|manifest| manifest.jobs);
        Ok(self.job_catalog()?.without(not_built))
    }

    /// The schedules of the modules that are on: one that is `off` queues
    /// nothing, and what it cannot do without waits with the rest of it.
    pub(crate) fn schedules_without(&self, off: &OffModules) -> Vec<Schedule> {
        let manifests = self.manifests().into_iter();
        let on = manifests.filter(|manifest| off.is_on(manifest.name));
        on.flat_map(|manifest| manifest.schedules).collect()
    }

    /// What each module that is `off` and never ran declares. Another process
    /// may run it.
    fn not_built(&self, off: &OffModules) -> impl Iterator<Item = Manifest> {
        let manifests = self.manifests().into_iter();
        manifests.filter(|manifest| !off.is_built(manifest.name))
    }

    /// Fails where the project's name, or one of its modules', could not be
    /// used for what it names. Every command starts with it.
    pub(crate) fn check(&self) -> anyhow::Result<()> {
        let name = self.hooks.service.name;
        let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
        ensure!(
            !name.is_empty() && name.chars().all(allowed),
            "the program is called {name:?}: a name is letters, digits, `-`, `_` and `.`"
        );
        let mut names = BTreeSet::new();
        // The setting of each webhook's secrets, and the webhook.
        let mut webhook_settings = BTreeMap::new();
        for manifest in self.manifests() {
            let name = manifest.name;
            let valid = name.starts_with(|c: char| c.is_ascii_lowercase())
                && name
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
            ensure!(
                valid,
                "a module is called {name:?}: a name is lower-case letters, digits and \
                 underscores, and starts with a letter"
            );
            ensure!(names.insert(name), "two modules are called {name}");
            if let Some(access) = manifest.access
                && access.module != name
            {
                bail!(
                    "the {name} module declares the actions of {}: MODULE_ACCESS names another \
                     module than its manifest",
                    access.module
                );
            }
            for webhook in &manifest.incoming_webhooks {
                let (feature, webhook) = (webhook.feature(), webhooks::variable(webhook));
                ensure!(
                    feature.name().split(':').next() == Some(name),
                    "the {name} module takes the webhook {feature}, whose name is not its own: \
                     name its feature `{name}:<Feature>`"
                );
                let listed = |listed: &Feature| listed.name() == feature.name();
                ensure!(
                    !manifest.features.iter().any(listed),
                    "the {name} module has {feature} among its features and its webhooks: a \
                     webhook brings its feature, so leave it out of FEATURES"
                );
                if let Some(other) = webhook_settings.insert(webhook.clone(), feature) {
                    ensure!(
                        other.name() != feature.name(),
                        "the webhook {feature} is declared twice"
                    );
                    bail!(
                        "the webhooks {other} and {feature} would both have their secrets in \
                         {webhook}: give one of them another name"
                    );
                }
            }
            let mut scheduled = BTreeSet::new();
            for schedule in &manifest.schedules {
                let kind = schedule.kind();
                ensure!(
                    manifest.jobs.iter().any(|job| job.name() == kind.name()),
                    "the {name} module runs {kind} on a schedule, and does not declare that job: \
                     name it in the module's JOBS"
                );
                // As declared there: whether it is all or nothing counts too.
                if let Some(feature) = schedule.feature() {
                    ensure!(
                        manifest.features.contains(&feature),
                        "the {name} module turns the schedule of {kind} on with {feature}, and \
                         does not declare that feature: name it in the module's FEATURES"
                    );
                }
                ensure!(
                    scheduled.insert(kind.name()),
                    "the {name} module has two schedules of {kind}: a time of one would be left \
                     out while a job of the other ran, so give each a kind of its own"
                );
            }
            // Its key is made for the module, and is in its database.
            let is_its_own = |table: &str| {
                table
                    .strip_prefix(name)
                    .is_some_and(|table| table.starts_with('.'))
            };
            check_tables(&manifest)?;
            // It has one `key_version` in each row, for its values or for its
            // signature.
            for column in manifest.protected.encrypted {
                let mut signed = manifest.protected.signed.iter();
                ensure!(
                    !signed.any(|table| table.name() == column.table()),
                    "the {name} module encrypts {column} and signs its table: one or the other"
                );
            }
            for column in manifest.protected.encrypted {
                ensure!(
                    is_its_own(column.table()),
                    "the {name} module encrypts {column}, which is not in its own schema: write \
                     the table as `{name}.<table>`"
                );
            }
            let mut signed = BTreeSet::new();
            for table in manifest.protected.signed {
                let owner = table.name();
                let lists = table.lists().iter().map(SignedList::table);
                for table in lists.clone().chain([owner]) {
                    ensure!(
                        is_its_own(table),
                        "the {name} module signs {table}, which is not in its own schema: write \
                         the table as `{name}.<table>`"
                    );
                }
                // A row has one signature, for one set of columns.
                ensure!(
                    signed.insert(owner),
                    "the {name} module signs {owner} twice: name all that a signature covers in \
                     one SignedTable"
                );
                // The signature names each list by its table, so what is on
                // one would count as on the other.
                let mut link_tables = BTreeSet::new();
                for list in lists {
                    ensure!(
                        link_tables.insert(list),
                        "the {name} module signs two lists of {list} for a row of {owner}: give \
                         each a link table of its own"
                    );
                }
            }
            // By them its key tells that a newer release encrypts more.
            ensure!(
                manifest.protected.is_empty() || manifest.migrations.is_some(),
                "the {name} module encrypts or signs something, and has no migrations: name \
                 those that make its tables, with Manifest::migrations"
            );
        }
        Ok(())
    }
}

/// Fails where the tables that `manifest` lists are not the module's own, or
/// one is there twice, or its rows could not be gone over after a change of
/// the module's key.
fn check_tables(manifest: &Manifest) -> anyhow::Result<()> {
    let (name, protected) = (manifest.name, manifest.protected);
    let encrypted = protected.encrypted.iter().map(EncryptedColumn::table);
    let signed = protected.signed.iter().flat_map(|table| {
        let lists = table.lists().iter().map(SignedList::table);
        lists.chain([table.name()])
    });
    let has_a_key: BTreeSet<&str> = encrypted.chain(signed).collect();
    let mut listed = BTreeSet::new();
    for table in manifest.tables {
        let whose = table.name();
        ensure!(
            whose
                .split_once('.')
                .is_some_and(|(schema, _)| schema == name),
            "the {name} module lists {whose} among its tables, which is not in its own schema: \
             write the table as `{name}.<table>`"
        );
        ensure!(
            listed.insert(whose),
            "the {name} module lists {whose} twice among its tables"
        );
        // The renewal of a key goes over everybody's rows.
        ensure!(
            !table.is_of_tenants() || table.is_looked_up_across() || !has_a_key.contains(whose),
            "the {name} module encrypts or signs rows of {whose}, and keeps each tenant's from \
             everybody else: say that they are looked up across tenants, with \
             Table::looked_up_across, or a change of the module's key would miss them"
        );
    }
    Ok(())
}

/// `GIT_COMMIT` as the build set it, unless it was blank, as a build
/// argument that was not given leaves it. Read it in the project's own
/// crate, with `option_env!`, so that a new commit compiles that crate
/// alone.
pub const fn commit(value: Option<&'static str>) -> Option<&'static str> {
    match value {
        Some(commit) if !commit.is_empty() => Some(commit),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::panic::catch_unwind;

    use files_domain::{authorization::GET_FILE, jobs::ERASE_OWNER_FILES_UNTIL};
    use platform::{crypto::SignedTable, tenants::Table};

    use super::*;
    use crate::{Off, modules::FILES, testing::program};

    /// Another process may run it: this one keeps its hands off the dead
    /// jobs that only that one can finish, and takes a policy that names what
    /// it has.
    #[test]
    fn a_program_without_a_module_still_knows_what_the_module_declares() {
        let program = program().build();
        let erases = ERASE_OWNER_FILES_UNTIL.name();

        for (is, built) in [(Off::NeverRan, false), (Off::RanBefore, true)] {
            let off = OffModules::default().and(FILES, is);
            let jobs = program.job_catalog_without(&off).expect("the jobs");
            let access = program.catalog_without(&off).expect("the names");

            assert_eq!(jobs.find(erases).is_some(), built, "{is:?}");
            assert_eq!(access.installs(FILES), built, "{is:?}");
            assert!(jobs.never_swept().any(|kind| kind == erases), "{is:?}");
            assert!(access.actions().any(|action| action == GET_FILE), "{is:?}");
        }
    }

    /// Else a module would say of another's rows whose they are, and a change
    /// of its key would go over the deployment's rows alone.
    #[test]
    fn a_module_lists_its_own_tables_and_has_its_key_reach_every_tenants_rows() {
        const TEAMS: Table = Table::of_tenants("clubs.teams");
        const PLAYERS: Table = Table::of_tenants("clubs.players");
        const MEMBERS: SignedList = SignedList::new("clubs.members", "team_id", "player_id");
        const SIGNED: &[SignedTable] =
            &[SignedTable::new("clubs.teams", &["name", "tenant_id"]).with_lists(&[MEMBERS])];
        const ENCRYPTED: &[EncryptedColumn] = &[EncryptedColumn::new("clubs.players", "name")];
        let wrong = |tables: &'static [Table]| {
            let clubs = Manifest::new("clubs").tables(tables);
            let checked = check_tables(&clubs.signed(SIGNED).encrypted(ENCRYPTED));
            checked.err().map(|error| error.to_string())
        };

        let right = wrong(
            &const {
                [
                    TEAMS.looked_up_across(),
                    PLAYERS.looked_up_across(),
                    Table::of_tenants("clubs.members").looked_up_across(),
                    Table::of_tenants("clubs.matches"),
                    Table::of_the_deployment("clubs.data_keys", "one key for all"),
                ]
            },
        );
        assert_eq!(right, None);
        assert_eq!(
            wrong(&[]),
            None,
            "one that says nothing is asked at the start"
        );
        for (tables, why) in [
            (
                &[TEAMS] as &'static [Table],
                "encrypts or signs rows of clubs.teams",
            ),
            (&[PLAYERS], "encrypts or signs rows of clubs.players"),
            (
                &const { [Table::of_tenants("clubs.members")] },
                "rows of clubs.members",
            ),
            (
                &const { [Table::of_tenants("users.users")] },
                "not in its own schema",
            ),
            (
                &const { [Table::of_tenants("teams")] },
                "not in its own schema",
            ),
            (
                &const { [TEAMS.looked_up_across(), TEAMS.looked_up_across()] },
                "lists clubs.teams twice",
            ),
        ] {
            let said = wrong(tables).expect("it is refused");
            assert!(said.contains(why), "{said}");
        }
    }

    /// Or a migration that panicked would end as one that had run, and a
    /// deployment would go on after it.
    #[test]
    fn a_panic_of_a_command_goes_on_in_the_program() {
        let ended = catch_unwind(|| on_its_own_thread(|| panic!("it stops here")));

        let message = ended.expect_err("the program panics too");
        assert_eq!(message.downcast_ref(), Some(&"it stops here"));
    }

    #[test]
    fn a_build_that_was_given_a_blank_commit_names_none() {
        assert_eq!(commit(Some("1f3870b")), Some("1f3870b"));
        assert_eq!(commit(Some("")), None);
        assert_eq!(commit(None), None);
    }
}
