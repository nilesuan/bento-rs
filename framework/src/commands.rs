//! The commands of a program ([`Program::run`]).
//!
//! - `serve`, or no command, serves the API, and runs the background
//!   workers (jobs, emails among them, what runs on a schedule, and the sweep
//!   of old rows) unless `APP_RUN_WORKERS` is `false`. Told to stop, it answers
//!   readiness with 503 for `APP_SHUTDOWN_DELAY_SECS` while it still serves.
//!   Then it stops accepting connections, and waits for the requests in
//!   flight, and for `APP_REQUEST_TIMEOUT_SECS` and 10 seconds at most for
//!   their clients to take the answers.
//! - `work` runs only the background workers, for deployments that scale
//!   them apart from the API, and answers the health probes on
//!   `APP_HEALTH_PORT` when that is set.
//! - `migrate` applies pending migrations and exits.
//! - `migrations` lists each module's migrations, and which have run. It
//!   only reads, and fails where `migrate` would refuse what it finds.
//! - `routes` lists the REST routes and the GraphQL fields of what is on.
//!   It reads no configuration but the switches and the settings of the
//!   project's own modules, and reaches nothing.
//! - `grant-role <user-id> <role>` gives a user a role, such as the first
//!   `admin`. The person reads their id with their own token, from
//!   `GET /api/v1/users/me`. Where `ACCESS_ADMINS` lists who may be an admin,
//!   it refuses anybody else a role that has an admin's power.
//! - `attach-policy <role> <policy>` and `detach-policy <role> <policy>`:
//!   the way back when admins have locked themselves out, by detaching
//!   `AdministratorAccess` from `admin` or attaching a `Deny`. The first
//!   also makes a built-in role again that somebody deleted from the
//!   database, with that policy alone. With `--tenant <id>` first, they
//!   change the role as it is in that tenant (ADR 0221).
//! - `dead-jobs` lists the jobs that died, and shows, retries or deletes
//!   one ([`DeadJobs`]). It never migrates.
//! - `set-rollout <feature> '<rollout>'` sets who a feature is on for
//!   ([`SetRollout`]). It never migrates either.
//! - `keys` lists the versions of the modules' keys, makes a new one and
//!   writes the rows anew with it, locks them all with another root key, or
//!   names the rows that do not count ([`Keys`]). It never migrates, and
//!   wires no module: it runs where one would not start.
//! - `clear-grants <table> <id>` empties what a user or a service account, a
//!   role or a group holds whose row does not count, so that it counts again
//!   ([`ClearGrants`]), whichever tenant's it is. It never migrates, and
//!   wires no module either.
//! - `admins` lists everyone who may do everything, or change who may do
//!   what, and through which policies, whether `ACCESS_ADMINS` lists them, and
//!   what of it does not count (ADR 0183). With `--tenant <id>`, those of that
//!   tenant. It never migrates.
//! - `users find` finds a person's account by their address, or shows whose
//!   an id is, and `users correct <id>` gives a person another address or
//!   name ([`UsersCommand`]), which it reads from standard input. With another
//!   address, the sessions that they had end. It never migrates.
//! - `emails list` shows what became of the emails to an address, which it
//!   reads from standard input, of the one with an id, or with `--failing` of
//!   those whose last try failed ([`EmailsCommand`]). It never migrates.
//! - `seed` fills an empty development database with an admin, some
//!   customers and what the project's modules add ([`seed()`]).
//!   `SEED_PASSWORD` is the password of each account.
//!
//! Each goes by the switches (`switches.rs`): `migrate` makes no table for a
//! module that is off and never ran.
//!
//! `--help` lists them ([`HELP`]), and after a command says how to use that
//! one. `--version` names the build. Neither reads a setting, or reaches
//! anything.
//!
//! The wiring lives in `modules.rs`, so that tests build the same app. This
//! file reads configuration, builds the adapters that it chooses
//! (`blob_store`, `email_sender`, `job_queue`: rule 5), and runs the process.

use std::{
    collections::BTreeSet,
    error::Error as _,
    ffi::OsString,
    fmt::{self, Display},
    fs,
    future::pending,
    io::{self, Write as _},
    net::SocketAddr,
    path::Path,
    sync::Arc,
    time::Duration,
};

use access_application::{AdminsView, ListAdmins, Principal};
use access_domain::RoleName;
use anyhow::{Context, bail};
use axum::http::{HeaderName, HeaderValue};
use files_api::FileLimits;
use files_domain::BlobStore;
use files_infrastructure::{LocalBlobStore, S3BlobStore, S3Settings};
use identity_domain::AttemptKeys;
use jobs_domain::JobQueue;
use jobs_infrastructure::{PgJobQueue, RabbitJobQueue, SqsJobQueue};
use kernel::{Actor, AppError, Clock, SystemClock, TenantId};
use notifications_domain::EmailSender;
use notifications_infrastructure::{
    ApiEmailSender, EmailApi, EmailApiSettings, LogEmailSender, RefusingEmailSender,
    SesEmailSender, SesSettings, SmtpEmailSender,
};
use platform::{
    config::{
        self, AuthConfig, Config, ConfigError, EncryptionMode, FileStorage, FilesConfig,
        JobQueueConfig, MailProvider, MailTransport,
    },
    crypto::{Encryption, ModuleKeys},
    database,
    environment::Environment,
    resources::{Opening, Resources},
    switches::Switches,
    telemetry::{self, LogOutput, Service},
    tenants::working_for,
};
use tokio::{net::TcpListener, runtime::Runtime, sync::watch, task::JoinHandle};
use uuid::Uuid;

use crate::{
    App, ClearGrants, ClientIp, ConnectionLimits, DeadJobs, EmailsCommand, Health, Heartbeat,
    InMemory, Keys, Modules, Off, OffModules, Program, RequestCounters, RequestLimits, Scheduler,
    SetRollout, Settings, Sweeper, UsersCommand, Worker, admins, check_attempt_script,
    check_attempt_table, check_eviction_policy, check_request_script, check_revocation_reads,
    check_revocation_script, check_revocation_table,
    invoked_as::invoked_as,
    modules::{FILES, clear_grants},
    report_backlogs, report_pools, routes, seed,
    tenants::for_the_deployment,
    time_limit::within,
    webhooks::report_those_without_a_secret,
};

/// What `--help` prints, below a line on how to call the program: a line for
/// each command, by its name, and the options.
const HELP: &str = "\
commands:
  serve           serve the API, and run the background workers (the default)
  work            run only the background workers, to scale them apart
  migrate         apply the pending migrations
  migrations      list each module's migrations, and which have run
  routes          list the REST routes and the GraphQL fields of what is on
  grant-role      give a user a role: how the first admin is made
  attach-policy   attach a policy to a role: the way back after a lockout
  detach-policy   take a policy off a role
  dead-jobs       list the jobs that died, or show, retry or delete one
  set-rollout     set who a feature is on for
  keys            show or change the keys that encrypt and sign, or check rows
  users           find a person's account, or correct their address or name
  emails          show what became of the emails to an address, or that failed
  clear-grants    empty what a user, role or group has whose row does not count
  admins          list who may do everything, or change who may do what
  seed            fill an empty development database with an admin and customers

options:
  --help          show this, or how to use the command that it follows
  --version       show the version, and the commit that it was built from";

/// The name of each command, and its line of [`HELP`]. No other can be run
/// ([`Command::from_args`]), so the help lists every one that can.
fn commands() -> impl Iterator<Item = (&'static str, &'static str)> {
    let lines = HELP.lines().skip(1).take_while(|line| !line.is_empty());
    lines.filter_map(|line| Some((line.split_whitespace().next()?, line)))
}

/// How to call `command`, one of [`commands`], where the program was started as
/// `program`.
fn usage(program: &str, command: &str) -> String {
    let takes = match command {
        "serve" => " (its settings are environment variables, such as APP_PORT)",
        "work" => " (its settings are environment variables, such as JOBS_CONCURRENCY)",
        "migrate" => &format!(" (to list the migrations instead: {program} migrations)"),
        "grant-role" => {
            " <user-id> <role>, where the id is what the person reads, with their own token, at \
             GET /api/v1/users/me"
        }
        "attach-policy" => {
            " [--tenant <id>] <role> <policy>, such as admin AdministratorAccess, or <role> -- \
             <policy> where the policy is called --help or -h"
        }
        "detach-policy" => {
            " [--tenant <id>] <role> <policy>, or <role> -- <policy> where the policy is called \
             --help or -h"
        }
        "admins" => " [--tenant <id>], for the admins of one tenant",
        "dead-jobs" => return DeadJobs::usage(program),
        "set-rollout" => return SetRollout::usage(program),
        "keys" => return Keys::usage(program),
        "users" => return UsersCommand::usage(program),
        "emails" => return EmailsCommand::usage(program),
        "clear-grants" => return ClearGrants::usage(program),
        "seed" => " (SEED_PASSWORD is the password of the accounts it makes)",
        _ => "",
    };
    format!("usage: {program} {command}{takes}")
}

/// What to print, and nothing else to do, where `words`, what follows the
/// program's name on its command line, ask how to use it, or which build it
/// is. It was started as `program`.
fn about(program: &str, service: Service, words: &[String]) -> Option<String> {
    let (first, rest) = words.split_first()?;
    // After `--`, a word is a name, whatever it looks like: a policy may be
    // called `--help`.
    let mut options = rest.iter().take_while(|word| *word != "--");
    let asks = options.any(|word| word == "--help" || word == "-h");
    match first.as_str() {
        "--help" | "-h" | "help" => Some(format!("usage: {program} [<command>]\n\n{HELP}")),
        "--version" | "-V" | "version" => Some(format!(
            "{} {} (commit {})",
            service.name,
            service.version,
            // As the log says it at each start.
            service.commit.unwrap_or("unknown")
        )),
        command if asks => {
            let (_, line) = commands().find(|(name, _)| *name == command)?;
            Some(format!("{}\n\n{line}", usage(program, command)))
        }
        _ => None,
    }
}

enum Command {
    Serve,
    Work,
    Migrate,
    Migrations,
    Routes,
    GrantRole {
        user: Uuid,
        role: RoleName,
    },
    AttachPolicy(RoleOf, String),
    DetachPolicy(RoleOf, String),
    DeadJobs(DeadJobs),
    SetRollout(SetRollout),
    Keys(Keys),
    Users(UsersCommand),
    Emails(EmailsCommand),
    ClearGrants(ClearGrants),
    /// Those of a tenant, or of the deployment.
    Admins(Option<TenantId>),
    Seed,
}

/// A role, as it is in a tenant, or in the deployment.
struct RoleOf {
    tenant: Option<TenantId>,
    name: String,
}

impl Command {
    /// Where it logs: `serve` and `work` on standard output, and the others,
    /// which print what they answer there, on standard error.
    fn log_output(&self) -> LogOutput {
        match self {
            Self::Serve | Self::Work => LogOutput::Stdout,
            _ => LogOutput::Stderr,
        }
    }

    /// Whether it applies the pending migrations as it starts: `migrate`,
    /// and, while `DATABASE_RUN_MIGRATIONS` is true, the others, but for
    /// `migrations`, which only reads, and `dead-jobs`, `set-rollout`,
    /// `keys`, `clear-grants`, `admins`, `users` and `emails`, which may run while a
    /// deployment migrates. Those need the tables of the modules' keys all
    /// the same: until `migrate` has made them, the release before runs them.
    fn migrates(&self, config: &Config) -> bool {
        match self {
            Self::Migrate => true,
            Self::Migrations
            | Self::DeadJobs(_)
            | Self::SetRollout(_)
            | Self::Keys(_)
            | Self::ClearGrants(_)
            | Self::Admins(_)
            | Self::Users(_)
            | Self::Emails(_) => false,
            _ => config.database.run_migrations,
        }
    }

    /// Whether it uses the modules' keys, which the root key locks: all but
    /// those that only migrate or list.
    fn uses_module_keys(&self) -> bool {
        !matches!(self, Self::Migrate | Self::Migrations | Self::Routes)
    }

    /// Whether its pools keep connections open, as `*_MIN_CONNECTIONS` say:
    /// `serve`, which opens them as it starts, so that a flood of requests
    /// finds them open (ADR 0136). Its workers, where it runs them, share
    /// its pools. The others open a connection as a query first needs one:
    /// `work`, whose jobs are tried again when they fail, and the commands
    /// that do their work once.
    fn keeps_connections_open(&self) -> bool {
        matches!(self, Self::Serve)
    }

    /// Whether it answers requests, and so checks tokens: only `serve`.
    /// The others start while the identity provider cannot be reached.
    fn checks_tokens(&self) -> bool {
        matches!(self, Self::Serve)
    }

    /// Whether it claims jobs, or queues them for as long as it runs:
    /// `work` and `serve`. The others start while the job queue cannot be
    /// reached. `dead-jobs retry`, `seed` and `users correct` reach it only
    /// once they have a job to queue, and `seed` goes on without it: its
    /// emails wait in the outbox. `users correct` has one only where the list
    /// of revoked access tokens refuses, and then fails whether or not the job
    /// is queued.
    fn uses_job_queue(&self) -> bool {
        matches!(self, Self::Serve | Self::Work)
    }

    /// Whether it sends email: `work`, and `serve` while it runs the
    /// workers (`APP_RUN_WORKERS`), since only the job worker sends it. They
    /// make the configured sender as they start, and stop where it refuses
    /// a mail setting; the others start whatever it would refuse. A new
    /// command that sends email says so here: otherwise a sender that
    /// refuses each one gets it.
    fn sends_email(&self, config: &Config) -> bool {
        match self {
            Self::Work => true,
            Self::Serve => config.workers.with_server,
            _ => false,
        }
    }

    /// Whether it writes files, or deletes them: `serve`, which takes uploads,
    /// and `work`, whose jobs delete contents.
    fn stores_files(&self) -> bool {
        matches!(self, Self::Serve | Self::Work)
    }

    /// Whether it uses the list of revoked access tokens: `serve`, which
    /// asks it about each access token it signed, and `work`, whose erasure
    /// of a deleted user puts the user on it. They ask the identity
    /// module's cache server, as they start, whether it may evict the
    /// list's entries, and run the list's script once, and, where this
    /// server keeps the accounts, what reads the list, and, where a limit on
    /// attempts is on too (`BuiltinAuthConfig::counts_attempts`), the
    /// script that counts attempts once, to stop where the server refuses
    /// one of them; the others send it no `CONFIG`, `EVAL` or `INFO` as they
    /// start. `seed`'s sign-ups ask it whether the list has begun, and go on
    /// where it refuses to say. `users correct` puts the sessions that it ends
    /// on the list, and fails where it refuses them.
    fn uses_revoked_tokens(&self) -> bool {
        matches!(self, Self::Serve | Self::Work)
    }

    /// Reads `words`, what follows the program's name on its command line,
    /// where it was started as `program`. Anything but a whole call gets the
    /// command's usage: a word that is passed over would look as if it had
    /// been heeded.
    fn from_args(program: &str, words: &[String]) -> anyhow::Result<Self> {
        let Some((command, rest)) = words.split_first() else {
            return Ok(Self::Serve);
        };
        if !commands().any(|(name, _)| name == command) {
            let names: Vec<&str> = commands().map(|(name, _)| name).collect();
            bail!(
                "unknown command {command:?}; expected one of {}. What each does: `{program} \
                 --help`",
                names.join(", ")
            );
        }
        let usage = || usage(program, command);
        let args = rest.iter().cloned();
        let rest: Vec<&str> = rest.iter().map(String::as_str).collect();
        let (tenant, rest) = match (command.as_str(), rest.as_slice()) {
            ("attach-policy" | "detach-policy" | "admins", ["--tenant", tenant, rest @ ..]) => {
                (Some(tenant_id(tenant)?), rest)
            }
            (_, rest) => (None, rest),
        };
        let role_of = |name: &str| RoleOf {
            tenant,
            name: name.to_owned(),
        };
        Ok(match (command.as_str(), rest) {
            ("serve", []) => Self::Serve,
            ("work", []) => Self::Work,
            ("migrate", []) => Self::Migrate,
            ("migrations", []) => Self::Migrations,
            ("routes", []) => Self::Routes,
            ("grant-role", [user, role]) => Self::GrantRole {
                user: user_id(user)?,
                role: RoleName::parse(role)
                    .context("the second argument is not the name of a role")?,
            },
            ("attach-policy", [role, policy] | [role, "--", policy]) => {
                Self::AttachPolicy(role_of(role), (*policy).to_owned())
            }
            ("detach-policy", [role, policy] | [role, "--", policy]) => {
                Self::DetachPolicy(role_of(role), (*policy).to_owned())
            }
            ("dead-jobs", _) => Self::DeadJobs(DeadJobs::from_args(args).with_context(usage)?),
            ("set-rollout", _) => Self::SetRollout(SetRollout::from_args(program, args)?),
            ("keys", _) => Self::Keys(Keys::from_args(args).with_context(usage)?),
            ("users", _) => Self::Users(UsersCommand::from_args(args).with_context(usage)?),
            ("emails", _) => Self::Emails(EmailsCommand::from_args(args).with_context(usage)?),
            ("clear-grants", _) => Self::ClearGrants(ClearGrants::from_args(program, args)?),
            ("admins", []) => Self::Admins(tenant),
            ("seed", []) => Self::Seed,
            _ => bail!(usage()),
        })
    }
}

/// Sets what a `.env` holds, but for what the environment sets already: the
/// one in `started_in`, or in the nearest directory above that has one.
/// Having none is fine: deployments set real environment variables.
///
/// One that cannot be read, or not to its end, stops every command. What is
/// not read counts as unset, and nothing would say so: without its line of
/// `APP_ALLOWED_HOSTS`, the server would answer for any host.
fn read_env_file(started_in: &Path) -> anyhow::Result<()> {
    for file in started_in.ancestors().map(|dir| dir.join(".env")) {
        match fs::symlink_metadata(&file).map_err(|err| err.kind()) {
            Err(io::ErrorKind::NotFound) => continue,
            // Nobody can tell whether there is one in a directory that is
            // closed to this user, as the one that the image starts in is to
            // every user but the image's own.
            Err(io::ErrorKind::PermissionDenied) => break,
            // Any other error comes again below.
            _ => {}
        }
        let reading = || format!("reading {}", file.display());
        // Else it is something else of that name, such as a directory.
        if fs::metadata(&file).with_context(reading)?.is_file() {
            let text = fs::read_to_string(&file).with_context(reading)?;
            let unreadable = not_utf_8();
            set_line_by_line(&text, &file)?;
            // dotenvy takes one of these for unset, and sets it.
            if let Some(name) = unreadable.difference(&not_utf_8()).next() {
                bail!(
                    "the value of {} is not UTF-8, and {} sets it too: write it in UTF-8 in the \
                     environment, or take it out there",
                    name.to_string_lossy(),
                    file.display()
                );
            }
            return Ok(());
        }
    }
    Ok(())
}

/// The variables that the environment sets to what is not UTF-8.
fn not_utf_8() -> BTreeSet<OsString> {
    let variables = std::env::vars_os().filter(|(_, value)| value.to_str().is_none());
    variables.map(|(name, _)| name).collect()
}

/// Sets what each line of `text`, which `file` holds, sets, but for what the
/// environment sets already.
///
/// dotenvy gets one line at a time. Given them all, it takes what follows a
/// quote that nothing closes, up to the next quote, for a part of the same
/// value, and says nothing of what those lines set. An apostrophe can be such
/// a quote, as in `APP_PORT=8080  # the server's port`.
fn set_line_by_line(text: &str, file: &Path) -> anyhow::Result<()> {
    for (number, line) in (1..).zip(text.lines()) {
        // Without what dotenvy says of it: that repeats the value, which may
        // be a secret, as its panic at a NUL does.
        if line.contains('\0') || dotenvy::from_read(format!("{line}\n").as_bytes()).is_err() {
            bail!(
                "line {number} of {} cannot be read: write NAME=value on one line, with quotes \
                 around a value that holds a space, a quote, a backslash or a dollar sign, as in \
                 NAME='a value', and a comment on a line of its own",
                file.display()
            );
        }
    }
    Ok(())
}

/// The user that `text` names, by id. An address is refused, and the user
/// who has it is never looked up: anyone can sign up with an address before
/// its owner does, so it does not say whose account it is (ADR 0100). The
/// error does not quote `text`, which a log may keep: it could be the
/// person's access token, given by mistake.
fn user_id(text: &str) -> anyhow::Result<Uuid> {
    Uuid::parse_str(text).ok().context(
        "the first argument is not a user's id. Roles are given by id, never by address, \
         since anyone can sign up with an address before its owner does. The person reads \
         their id with their own token, from GET /api/v1/users/me",
    )
}

/// The tenant that `text`, what follows `--tenant`, names.
fn tenant_id(text: &str) -> anyhow::Result<TenantId> {
    let id = Uuid::parse_str(text).ok();
    id.and_then(TenantId::from_uuid)
        .context("what follows --tenant is not the id of a tenant")
}

/// Does `work` for `tenant`, or, where there is none, for the deployment.
async fn for_whom<T>(
    resources: &Resources,
    tenant: Option<TenantId>,
    work: impl Future<Output = anyhow::Result<T>>,
) -> anyhow::Result<T> {
    if tenant.is_some() && !resources.has_tenants() {
        bail!("--tenant names a tenant, and this deployment has none: tenants are off");
    }
    working_for(tenant, work).await
}

/// What a start goes by, but the switches, which `routes` needs alone.
struct Configured {
    switches: Switches,
    config: Config,
    /// The files module's settings, where it is on.
    files: Option<FilesConfig>,
}

impl Configured {
    /// Reads the settings of what `switches` turn on, through `lookup`, as
    /// [`Config::from_lookup`] does.
    fn from_lookup(
        program: &Program,
        switches: Switches,
        lookup: impl Fn(&str) -> Option<String>,
    ) -> Result<Self, ConfigError> {
        let (name, modules) = (program.service().name, program.module_names());
        let files = switches.module(FILES);
        Ok(Self {
            switches,
            config: Config::from_lookup(name, &modules, &lookup)?,
            files: files
                .then(|| FilesConfig::from_lookup(&lookup))
                .transpose()?,
        })
    }
}

/// Does what the command line asks of `program`.
pub(crate) fn run(program: &Program) -> anyhow::Result<()> {
    let started_as = invoked_as();
    let words: Vec<String> = std::env::args().skip(1).collect();
    // First, so that asking takes no setting, and starts nothing.
    if let Some(answer) = about(&started_as, program.service(), &words) {
        // Whoever reads it may stop, as `head` does.
        let _ = writeln!(io::stdout(), "{answer}");
        return Ok(());
    }
    let command = Command::from_args(&started_as, &words)?;
    program.check()?;
    read_env_file(&std::env::current_dir().unwrap_or_default())?;
    let reading = "reading configuration";
    let switches = program.switches().context(reading)?;
    // Before the rest of the configuration, which it does not need.
    if matches!(command, Command::Routes) {
        return list_routes(program, &switches);
    }

    let service = program.service();
    let configured =
        config::from_process(|lookup| Configured::from_lookup(program, switches, lookup))
            .context(reading)?;
    let config = &configured.config;

    // It comes first because telemetry's exporters connect with rustls too.
    choose_crypto_provider();

    // Telemetry starts before the async runtime, so that every thread of it
    // reports errors, and stops after it, so that what was recorded until
    // the end is sent.
    let telemetry = telemetry::init(
        &config.log,
        command.log_output(),
        &config.telemetry,
        service,
    )
    .context("setting up telemetry")?;
    tracing::info!(
        version = service.version,
        commit = service.commit.unwrap_or("unknown"),
        "starting"
    );
    tracing::info!(
        on = said_on(&configured.switches),
        "the APIs and modules that are on, beside those that always are"
    );
    let runtime = runtime()?;
    // What a command does, it does for the deployment itself. A request and a
    // job say otherwise.
    let result = runtime.block_on(for_the_deployment(run_with(program, command, &configured)));
    drop(runtime);
    drop(telemetry);
    result
}

/// Makes aws-lc-rs the process's crypto provider for rustls, unless one is
/// set already. The Redis client asks rustls for the process's own, as a
/// client that a project's module makes may. Where none is set, rustls takes
/// the one that is compiled in, and panics if there are two, as where a crate
/// of the project's brings ring beside Bento's aws-lc-rs. So this runs before
/// anything of a project's is made, in tests too.
pub(crate) fn choose_crypto_provider() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
}

/// What has a switch and is on, each with what said so, for the log: where a
/// variable that was misspelt shows, since nothing can tell one from another
/// program's.
fn said_on(switches: &Switches) -> String {
    let on = switches.on();
    let on: Vec<String> = on.map(|(name, by)| format!("{name} ({by})")).collect();
    if on.is_empty() {
        return "none".to_owned();
    }
    on.join(", ")
}

/// The runtime that every command does its work on.
fn runtime() -> anyhow::Result<Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("starting the async runtime")
}

async fn run_with(
    program: &Program,
    command: Command,
    configured: &Configured,
) -> anyhow::Result<()> {
    let Configured {
        config,
        switches,
        files,
    } = configured;
    // Only `serve` serves GraphQL: the other commands run whatever
    // APP_GRAPHIQL says.
    if matches!(command, Command::Serve) {
        config.check_graphiql(switches.graphql())?;
    }
    if command.stores_files()
        && let Some(files) = files
    {
        check_file_storage(program, files)?;
    }
    // Before it migrates a database that it could not fill.
    if matches!(command, Command::Seed) {
        seed_password(config)?;
    }
    // Before it migrates too: a release that then does not start would leave
    // its tables to the one that serves. The modules read the settings again.
    if command.uses_module_keys() {
        Encryption::new(&config.encryption)?;
    }
    let migrates = command.migrates(config);
    let opening = if command.keeps_connections_open() {
        Opening::KeepMinimum
    } else {
        Opening::OnFirstUse
    };
    let resources = Resources::connect(config, migrates, opening)
        .await
        .context("connecting to the databases")?;
    let off = program.off(switches, &resources).await?;
    let resources = program.resources(resources, &off);

    if migrates {
        // Each module's migrations run on its database: the central one,
        // unless the module has one of its own.
        for (module, migrator) in program.migrations_without(&off) {
            database::migrate(
                resources.module(module)?.database.writer().pool(),
                &[migrator],
            )
            .await
            .with_context(|| format!("running the {module} module's migrations"))?;
        }
        if resources.has_tenants() {
            program.keep_tenants_apart(&off, &resources).await?;
        }
        tracing::info!("migrations applied");
    } else if matches!(command, Command::Serve | Command::Work) {
        program.check_migrated(&off, &resources).await?;
    }
    // Before anything reads a row: `migrate` reads none, and nor does the
    // list of migrations.
    if resources.has_tenants() && !matches!(command, Command::Migrate | Command::Migrations) {
        program.check_tenants_apart(&off, &resources).await?;
    }
    // Before readiness can say yes, and before any request: a flood that
    // keeps the cores busy leaves no time to open them later (ADR 0136).
    let keeping = if command.keeps_connections_open() {
        resources
            .open_minimums()
            .await
            .context("opening the connections that each database pool keeps open")?;
        // It logs the end of each pool's task, which only a panic ends.
        Some(tokio::spawn(resources.keep_minimums()))
    } else {
        None
    };

    // Once, as a command that uses the list of revoked tokens starts. What
    // asks a cache server asks nothing without one: the list, and the counts
    // of attempts, are in the module's database then.
    if command.uses_revoked_tokens() {
        let identity = resources.module("identity")?;
        check_eviction_policy(identity.cache_server.as_ref()).await;
        check_revocation_script(identity.cache_server.as_ref())
            .await
            .context(concat!(
                "the identity module's cache server must run the script that lists revoked \
                 access tokens: allow EVAL, and PTTL and SET on identity:revoked:*, to the user \
                 that its URL signs in as. What else it needs: ",
                kernel::document!("docs/guides/run-the-image.md#3-run-it-in-kubernetes")
            ))?;
        // Behind an identity provider, nothing reads the list, and nothing
        // counts attempts, nor where every limit is off.
        if let AuthConfig::Builtin(auth) = &config.auth {
            check_revocation_reads(identity.cache_server.as_ref())
                .await
                .context(concat!(
                    "the identity module's cache server must run what reads the list of revoked \
                     access tokens, and say which run of the server answers: use one without \
                     cluster mode, whose INFO has a run_id, and allow INFO, and EVAL, MGET, GET \
                     and SET on identity:revoked:*, to the user that its URL signs in as. What \
                     else it needs: ",
                    kernel::document!("docs/guides/run-the-image.md#3-run-it-in-kubernetes")
                ))?;
            if auth.counts_attempts() {
                check_attempt_script(identity.cache_server.as_ref())
                    .await
                    .context(concat!(
                        "the identity module's cache server must run the script that counts \
                         attempts: allow EVAL, and GET, INCR, PTTL and PEXPIRE on \
                         identity:attempts:*, to the user that its URL signs in as. What else \
                         it needs: ",
                        kernel::document!("docs/guides/run-the-image.md#3-run-it-in-kubernetes")
                    ))?;
            }
            if identity.cache_server.is_none() {
                check_revocation_table(&identity.database)
                    .await
                    .context(concat!(
                        "without a cache server, the list of revoked access tokens is in the \
                         identity module's database: the role that this server connects as must \
                         have SELECT, INSERT, UPDATE and DELETE on identity.revoked_tokens. How \
                         to give them: ",
                        kernel::document!(
                            "docs/product/build-and-deployment.md#two-database-roles"
                        )
                    ))?;
                if auth.counts_attempts() {
                    check_attempt_table(&identity.database)
                        .await
                        .context(concat!(
                            "without a cache server, attempts are counted in the identity \
                             module's database: the role that this server connects as must have \
                             SELECT, INSERT, UPDATE and DELETE on identity.attempt_counts. How \
                             to give them: ",
                            kernel::document!(
                                "docs/product/build-and-deployment.md#two-database-roles"
                            )
                        ))?;
                }
            }
        }
    }

    match &command {
        // Done by now: the one above, the other in `run`.
        Command::Migrate | Command::Routes => Ok(()),
        Command::Migrations => list_migrations(program, &off, &resources).await,
        Command::GrantRole { user, role } => {
            grant_role(
                &modules(program, configured, off, &resources, &command).await?,
                *user,
                role,
            )
            .await
        }
        Command::AttachPolicy(role, policy) => {
            let modules = modules(program, configured, off, &resources, &command).await?;
            let attached = attach_policy(&modules, role, policy);
            for_whom(&resources, role.tenant, attached).await
        }
        Command::DetachPolicy(role, policy) => {
            let modules = modules(program, configured, off, &resources, &command).await?;
            let detached = detach_policy(&modules, role, policy);
            for_whom(&resources, role.tenant, detached).await
        }
        Command::DeadJobs(call) => {
            let modules = modules(program, configured, off, &resources, &command).await?;
            let answer = call.run(&modules.jobs, config.http.request_timeout).await;
            print!("{}", answer.map_err(Failure)?);
            Ok(())
        }
        Command::SetRollout(call) => {
            let modules = modules(program, configured, off, &resources, &command).await?;
            let answer = call
                .run(&modules.features, config.http.request_timeout)
                .await;
            print!("{}", answer.map_err(Failure)?);
            Ok(())
        }
        Command::Keys(call) => {
            let encryption = Encryption::new(&config.encryption)?;
            let keys = program.unread_keys(&off, &resources, &encryption)?;
            let limit = config.http.request_timeout;
            // Whoever reads it may stop, as `head` does: `println` would then
            // stop the change of the keys half way.
            let mut say = |line| {
                let _ = writeln!(io::stdout(), "{line}");
            };
            let done = call.run(&keys, limit, &mut say).await;
            Ok(done.map_err(Failure)?)
        }
        Command::Users(call) => {
            // First: whoever types it may take a while.
            let typed = call.read()?;
            let modules = modules(program, configured, off, &resources, &command).await?;
            let limit = config.http.request_timeout;
            let answer = call.run(typed, &modules, limit).await;
            // The job that ends sessions where the list of revoked access
            // tokens refused to.
            modules.queue.settled().await;
            print!("{}", answer.map_err(Failure)?);
            Ok(())
        }
        Command::Emails(call) => {
            // First: whoever types it may take a while.
            let typed = call.read()?;
            let modules = modules(program, configured, off, &resources, &command).await?;
            let limit = config.http.request_timeout;
            let answer = call.run(typed, &modules.notifications, limit).await;
            // Whoever reads it may stop, as `head` does.
            let _ = write!(io::stdout(), "{}", answer.map_err(Failure)?);
            Ok(())
        }
        Command::ClearGrants(call) => {
            let encryption = Encryption::new(&config.encryption)?;
            let keys = program.unread_keys(&off, &resources, &encryption)?;
            let mut keys = keys.into_iter().filter(|keys| keys.module() == "access");
            let keys = keys.next().context("the access module signs its rows")?;
            let shipped = program.shipped_to_tenants(&off)?;
            let clear = clear_grants(resources.module("access")?.database, keys, shipped);
            let ships_with = |role: &str| program.ships_with(&off, role);
            let limit = config.http.request_timeout;
            let answer = call.run(&clear, ships_with, &invoked_as(), limit).await;
            print!("{}", answer.map_err(Failure)?);
            Ok(())
        }
        Command::Admins(tenant) => {
            let modules = modules(program, configured, off, &resources, &command).await?;
            let access = &modules.access.list_admins;
            let of_whom = tenant.map_or_else(|| access.clone(), |_| access.of_a_tenant());
            let listed = list_admins(&of_whom, config.http.request_timeout);
            for_whom(&resources, *tenant, listed).await
        }
        Command::Seed => {
            let modules = modules(program, configured, off, &resources, &command).await?;
            let seeded = seed(&modules, seed_password(config)?).await;
            // The jobs of the emails that its sign-ups queued.
            modules.queue.settled().await;
            print!("{}", seeded.map_err(Failure)?);
            Ok(())
        }
        Command::Serve => {
            // First, so that limits it refuses, such as a window out of
            // range, or a cache server that refuses to count requests, stop
            // `serve` before its workers, or anything else, start.
            let request_limits = request_limits(program, config, &resources).await?;
            let modules = modules(program, configured, off, &resources, &command).await?;
            let served = serve(modules, Arc::new(resources), configured, request_limits).await;
            if let Some(keeping) = keeping {
                keeping.abort();
            }
            served
        }
        Command::Work => {
            let modules = modules(program, configured, off, &resources, &command).await?;
            work(&modules, Arc::new(resources), config).await
        }
    }
}

/// The modules that are on, and what there is of those that are `off`, wired
/// to their databases and caches, and to the configured mail transport, file
/// storage and job queue. Installs the built-in roles and policies once they
/// are built. Reaches the identity provider and the job queue, and makes the
/// configured email sender, only for a `command` that uses them, so that
/// `work` and the commands that repair access run while a service that they
/// do not use is down, and those commands while the sender would refuse a
/// mail setting.
async fn modules(
    program: &Program,
    configured: &Configured,
    off: OffModules,
    resources: &Resources,
    command: &Command,
) -> anyhow::Result<Modules> {
    let config = &configured.config;
    // Once, as the process starts: each names its variable, never its
    // value, which may hold a password.
    for setting in config.sent_in_clear() {
        tracing::warn!(variable = %setting.variable, "{setting}");
    }
    match config.encryption.mode {
        EncryptionMode::On => {}
        EncryptionMode::Both => tracing::warn!(
            "APP_ENCRYPTION is `both`: sensitive values are stored encrypted, and readable as \
             well, and a row counts whatever its signature says, for the time of a change. Once \
             every instance has it, run `keys rotate --all`, then take the setting away"
        ),
        EncryptionMode::Off => tracing::warn!(
            "APP_ENCRYPTION is `off`: sensitive values, such as the links in emails that wait \
             to be sent, are stored readable, and nothing is signed, so whoever can change the \
             database can make themselves an admin. See {}",
            kernel::document!("docs/guides/encrypt-sensitive-data.md")
        ),
    }
    if let Some(admins) = &config.admins {
        tracing::info!(
            admins = admins.len(),
            "ACCESS_ADMINS lists who may be an admin: nobody else gets an admin's power, whatever \
             they were given"
        );
    }
    let left = match &configured.files {
        Some(_) => None,
        None => files_left(&off)?,
    };
    for module in off.that(Off::RanBefore) {
        tracing::info!(
            module,
            storage = (module == FILES).then(|| storage(program, left.as_ref())),
            "this module is off, and ran before: its data stays, its jobs still run, and a \
             deleted user's data is still erased from it"
        );
    }
    for module in off.that(Off::NeverRan) {
        match asked_of(program, config, module) {
            Some(variable) => tracing::info!(
                module,
                variable,
                "this module is off, and has no tables on the database that this variable names: \
                 nothing of it runs"
            ),
            None => tracing::info!(
                module,
                "this module is off, and has no migrations to tell that it ran: nothing of it runs"
            ),
        }
    }
    let blobs = match configured.files.as_ref().or(left.as_ref()) {
        Some(files) => Some(blob_store(program, files).await?),
        None => None,
    };
    let mut settings = Settings {
        off,
        ..Settings::from_config(config)?
    };
    if !command.checks_tokens() {
        settings = settings.checking_no_tokens();
    }
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let uses_queue = command.uses_job_queue();
    let encryption = &settings.encryption;
    let queue = job_queue(
        program,
        config,
        resources,
        clock.clone(),
        uses_queue,
        encryption,
    );
    let modules = program.postgres(
        resources,
        email_sender(program, config, command.sends_email(config)).await?,
        blobs,
        queue.await?,
        &settings,
        clock,
    );
    modules.await
}

/// The variable of the database that was asked whether `module` ever ran,
/// for the log: one whose own database is no longer named looks as if it
/// never did, and nothing then erases a deleted user's data there. `None`
/// for a module without migrations, of which no database can tell.
fn asked_of<'a>(program: &Program, config: &'a Config, module: &str) -> Option<&'a str> {
    let migrations = program.migrations().into_iter();
    let asked = migrations.map(|(name, _)| name).any(|name| name == module);
    let database = &config.modules.get(module)?.database.writer;
    asked.then_some(&database.endpoint.variable)
}

/// The settings of the files module where it is off and ran before: it still
/// erases the files of a user who is deleted, wherever it kept them. They are
/// read only now that its database has said that it ran, since one that never
/// did needs none.
///
/// They may no longer say where the files are: the jobs that remove those
/// [find out](files_application::FilesUseCases::while_off). Nor does `serve`
/// stop where their directory cannot be written: it may never have held a
/// file, and nobody uploads one.
fn files_left(off: &OffModules) -> anyhow::Result<Option<FilesConfig>> {
    if !off.that(Off::RanBefore).any(|module| module == FILES) {
        return Ok(None);
    }
    let files = FilesConfig::from_env().context(
        "the files module is off, but it ran before, and still erases the files of a user who \
         is deleted, so it needs its settings",
    )?;
    Ok(Some(files))
}

/// Where files are kept, for the log.
fn storage(program: &Program, files: Option<&FilesConfig>) -> String {
    if program.hooks.blob_store.is_some() {
        return "the project's own".to_owned();
    }
    match files.map(|files| &files.storage) {
        Some(FileStorage::Local { dir }) => format!("the directory {}", dir.display()),
        Some(FileStorage::S3(s3)) if s3.prefix.is_empty() => format!("the S3 bucket {}", s3.bucket),
        Some(FileStorage::S3(s3)) => format!("the S3 bucket {}, under {}", s3.bucket, s3.prefix),
        None => "none".to_owned(),
    }
}

/// Stops `serve` and `work` before they start when they could not store
/// files, rather than let each upload fail. The one-off commands store no
/// files, and must also run where nothing can be written, such as a
/// read-only container without a volume, so they do not check. Nor does a
/// project's own store need a directory.
fn check_file_storage(program: &Program, files: &FilesConfig) -> anyhow::Result<()> {
    if program.hooks.blob_store.is_some() {
        return Ok(());
    }
    if let FileStorage::Local { dir } = &files.storage {
        LocalBlobStore::new(dir).check_writable().with_context(|| {
            format!(
                "FILES_LOCAL_DIR {} cannot be written. Mount a writable volume there, or \
                     keep files in S3 (FILES_STORAGE=s3)",
                dir.display()
            )
        })?;
    }
    Ok(())
}

/// Where jobs wait for a worker: `JOBS_QUEUE`. Every queue passes the same
/// contract, so choosing another changes nothing else. Dead jobs stay in
/// the jobs module's database whatever the queue, and so does the key of
/// that module, which encrypts what a job carries in each of them. A process
/// that `uses` it reaches RabbitMQ as it starts, and does not start while it
/// cannot; any other reaches it only if it ever queues a job.
async fn job_queue(
    program: &Program,
    config: &Config,
    resources: &Resources,
    clock: Arc<dyn Clock>,
    uses: bool,
    encryption: &Encryption,
) -> anyhow::Result<Arc<dyn JobQueue>> {
    let database = resources.module("jobs")?.database;
    let encrypted = jobs_infrastructure::ENCRYPTED;
    let keys = ModuleKeys::start("jobs", database.clone(), encrypted, encryption)
        .await?
        .with_migrations(&jobs_infrastructure::MIGRATOR);
    let name = program.service().name;
    Ok(match &config.jobs.queue {
        JobQueueConfig::Postgres => Arc::new(PgJobQueue::new(database, keys)),
        JobQueueConfig::Sqs { queue_url } => {
            Arc::new(SqsJobQueue::from_env(queue_url.clone(), clock, keys).await)
        }
        JobQueueConfig::RabbitMq { broker, queue } if !uses => {
            Arc::new(RabbitJobQueue::new(name, &broker.url, queue, clock, keys))
        }
        JobQueueConfig::RabbitMq { broker, queue } => Arc::new(
            RabbitJobQueue::connect(name, &broker.url, queue, clock, keys)
                .await
                .with_context(|| {
                    format!(
                        "opening the job queue {queue} on RabbitMQ ({})",
                        broker.variable
                    )
                })?,
        ),
    })
}

/// How email leaves: through the project's own sender
/// ([`Bento::email_sender`]), or else by `MAIL_TRANSPORT`. The notifications
/// module sees only its `EmailSender` port, so choosing another changes
/// nothing else. A command that `sends` no email gets a sender that refuses
/// each, made from no setting, whatever the transport (ADR 0101): it starts
/// while the configured sender would refuse a mail setting, and warns of
/// none.
///
/// [`Bento::email_sender`]: crate::Bento::email_sender
async fn email_sender(
    program: &Program,
    config: &Config,
    sends: bool,
) -> anyhow::Result<Arc<dyn EmailSender>> {
    if !sends {
        return Ok(Arc::new(RefusingEmailSender));
    }
    if let Some(make) = &program.hooks.email_sender {
        return make(Environment::process())
            .await
            .context("setting up the project's own email sender");
    }
    let from = &config.mail.from;
    Ok(match &config.mail.transport {
        MailTransport::Smtp { url } => Arc::new(
            SmtpEmailSender::new(url, from)
                .context("setting up email (MAIL_SMTP_URL, MAIL_FROM)")?,
        ),
        MailTransport::Ses(ses) => {
            let settings = SesSettings {
                region: ses.region.clone(),
                configuration_set: ses.configuration_set.clone(),
            };
            Arc::new(
                SesEmailSender::from_env(settings, from)
                    .await
                    .context("setting up email through Amazon SES (MAIL_SES_REGION, MAIL_FROM)")?,
            )
        }
        MailTransport::Api(api) => {
            let settings = EmailApiSettings {
                api: match &api.provider {
                    MailProvider::Mailgun { domain } => EmailApi::Mailgun {
                        domain: domain.clone(),
                    },
                    MailProvider::Mailchimp => EmailApi::Mailchimp,
                    MailProvider::SendGrid => EmailApi::SendGrid,
                    MailProvider::Postmark { message_stream } => EmailApi::Postmark {
                        message_stream: message_stream.clone(),
                    },
                    MailProvider::Resend => EmailApi::Resend,
                },
                api_key: api.api_key.clone(),
                url: api.api_url.clone(),
            };
            let provider = settings.api.name();
            Arc::new(ApiEmailSender::new(settings, from).with_context(|| {
                format!(
                    "setting up email through {provider} (MAIL_API_KEY, MAIL_API_URL, MAIL_FROM)"
                )
            })?)
        }
        MailTransport::Log => {
            // Once, as the process starts: a deployment that chose it by
            // mistake would otherwise look healthy while nobody gets email.
            tracing::warn!(
                "no email is sent (MAIL_TRANSPORT=log): each is logged without its body and \
                 counted as sent, so no verification or password-reset link reaches anyone. \
                 This transport is for development; anywhere else, set MAIL_TRANSPORT to smtp \
                 or a provider's API"
            );
            Arc::new(LogEmailSender)
        }
    })
}

/// Where file contents are kept: in the project's own store
/// ([`Bento::blob_store`]), or else by `FILES_STORAGE`. Swapping one for
/// another changes nothing else; every store passes the same contract.
///
/// [`Bento::blob_store`]: crate::Bento::blob_store
async fn blob_store(program: &Program, files: &FilesConfig) -> anyhow::Result<Arc<dyn BlobStore>> {
    if let Some(make) = &program.hooks.blob_store {
        return make(Environment::process())
            .await
            .context("setting up the project's own file storage");
    }
    Ok(match &files.storage {
        FileStorage::Local { dir } => Arc::new(LocalBlobStore::new(dir)),
        FileStorage::S3(s3) => Arc::new(
            S3BlobStore::from_env(&S3Settings {
                bucket: s3.bucket.clone(),
                prefix: s3.prefix.clone(),
                endpoint: s3.endpoint.clone(),
            })
            .context("setting up S3 file storage (FILES_S3_*, AWS_*)")?,
        ),
    })
}

/// The background workers, running until `stopped` turns true: the one
/// that runs the modules' jobs, the one that deletes what is kept past its
/// retention period, and finds the emails that no job sends, and the one that
/// queues the jobs of what runs on a schedule. With them, the heartbeats of
/// the loops that liveness watches. Each instance may run them; leases,
/// claims and skipped locks keep two instances from doing the same work.
fn start_workers(
    modules: &Modules,
    config: &Config,
    stopped: &watch::Receiver<bool>,
) -> (Vec<(&'static str, JoinHandle<()>)>, Vec<Heartbeat>) {
    let jobs = Worker::new(
        &modules.jobs,
        modules.job_handlers.clone(),
        config.workers.job_concurrency,
    );
    let sweeper = Sweeper::new(modules);
    let scheduler = Scheduler::new(modules);
    let mut heartbeats = vec![jobs.heartbeat(), sweeper.heartbeat()];
    heartbeats.extend(scheduler.heartbeats());
    tracing::info!(
        concurrency = config.workers.job_concurrency.get(),
        "running background jobs"
    );
    let workers = vec![
        ("the job worker", tokio::spawn(jobs.run(stopped.clone()))),
        (
            "the retention sweeper",
            tokio::spawn(sweeper.run(stopped.clone())),
        ),
        (
            "the scheduler",
            tokio::spawn(scheduler.run(stopped.clone())),
        ),
    ];
    (workers, heartbeats)
}

/// Waits for each of `workers` to end what it has in hand.
async fn stop_workers(workers: Vec<(&'static str, JoinHandle<()>)>) -> anyhow::Result<()> {
    for (name, worker) in workers {
        worker.await.with_context(|| format!("{name} crashed"))?;
    }
    Ok(())
}

/// Runs the background workers until Ctrl-C or SIGTERM, and with
/// `APP_HEALTH_PORT`, answers the health probes on that port, and nothing
/// else: liveness fails when the job worker, the search for overdue emails
/// or the looks at a schedule are stuck or have ended, readiness when a
/// database does not answer, or the job worker has not reached its queue yet
/// or could not the last time it tried. Readiness answers 503 from the signal
/// on, and the probes are answered until the workers have stopped.
async fn work(modules: &Modules, resources: Arc<Resources>, config: &Config) -> anyhow::Result<()> {
    // Bound before the workers start, so that a port in use stops the
    // command before it claims anything.
    let listener = match config.workers.health_port {
        Some(port) => {
            let addr = SocketAddr::new(config.http.host, port);
            let listener = TcpListener::bind(addr)
                .await
                .with_context(|| format!("binding {addr} for the probes (APP_HEALTH_PORT)"))?;
            Some((addr, listener))
        }
        None => None,
    };
    report_pools(&resources);
    report_backlogs(modules);
    // Before the workers start, so that a signal from then on stops them.
    let shutdown = shutdown_signal();
    let (stop, stopped) = watch::channel(false);
    let (workers, heartbeats) = start_workers(modules, config, &stopped);
    let health = Health::new(Some(resources), heartbeats);
    if let Some((addr, listener)) = listener {
        tracing::info!(%addr, "answering the health probes");
        // Serve the probes through the same `serve` as the API, so the probe
        // listener too has a header-read timeout, an accept-to-first-request
        // deadline and a connection cap, rather than the bare `axum::serve`
        // that left it open to the same slow-connection denial of service
        // ([GHSA-xqv5-5mvh-x7qw], [ADR 0098], [ADR 0123]).
        // They are answered until the process ends, and it waits for none of
        // their clients: once the workers have ended, nobody needs an answer.
        tokio::spawn(crate::serve(
            listener,
            health.router(),
            ConnectionLimits::from(&config.http),
            pending(),
        ));
    }

    shutdown.await;
    health.stop();
    stop.send_replace(true);
    stop_workers(workers).await?;
    modules.queue.settled().await;
    tracing::info!("stopped");
    Ok(())
}

/// The limits on requests that `APP_RATE_LIMIT_*` set for every route,
/// and the routes' own (`Bento::route_limits`), counted on the identity
/// module's cache server beside the attempts, or in memory without one
/// (ADR 0084). Their keys are the attempts': derived from
/// `AUTH_ATTEMPTS_KEY`, or from `AUTH_JWT_SECRET` while it is unset, which
/// every instance shares. Behind an identity provider there is no such
/// secret, so no two instances could share a count: each draws keys of its
/// own and counts in its memory, whatever cache server is set, whose outage
/// would fail every request counted there and which no provider's token
/// needs. With a limit on, the server that keeps the counts runs the script
/// that counts requests once, and one that refuses it is an error: every
/// request counted would fail there.
async fn request_limits(
    program: &Program,
    config: &Config,
    resources: &Resources,
) -> anyhow::Result<RequestLimits> {
    let shared_keys = Settings::from_config(config)?.attempt_keys().cloned();
    let cache_server = || match &shared_keys {
        Some(_) => resources.cache_server_apart("identity"),
        None => Ok(None),
    };
    // One for each kind of caller: see `RequestCounters`.
    let cache_servers = cache_server()?.zip(cache_server()?);
    let counters = match cache_servers.clone() {
        Some((principals, addresses)) => {
            RequestCounters::on_the_cache_server(principals, addresses)
        }
        None => RequestCounters::in_memory(),
    };
    let limits = RequestLimits::new(
        &config.http.request_limits,
        shared_keys.clone().unwrap_or_else(AttemptKeys::random),
        counters,
    )?
    .with_routes(program.route_limits().iter().cloned())?;
    if !limits.is_on() {
        return Ok(limits);
    }

    let either = cache_servers.as_ref().map(|(_, addresses)| addresses);
    check_request_script(either).await.context(concat!(
        "the identity module's cache server must run the script that counts requests: allow \
         EVAL, and GET, INCR, PTTL and PEXPIRE on server:requests:*, to the user that its URL \
         signs in as. What else it needs: ",
        kernel::document!("docs/guides/run-the-image.md#3-run-it-in-kubernetes")
    ))?;
    if shared_keys.is_none() {
        // Whether or not they share a cache server.
        tracing::info!(
            "requests are counted in this process, as an identity provider keeps the accounts, \
             and instances share no secret to count under: with more than one instance, each \
             counts its own"
        );
    } else if cache_servers.is_none() {
        tracing::info!(
            "requests are counted in this process: with more than one instance, each counts its \
             own, so set CACHE_URL or IDENTITY_CACHE_URL"
        );
    }
    tracing::info!(
        per_principal = config.http.request_limits.per_principal,
        per_address = config.http.request_limits.per_address,
        window_secs = config.http.request_limits.window.as_secs(),
        "requests are limited (APP_RATE_LIMIT_*)"
    );
    Ok(limits)
}

/// Serves HTTP, holding callers to `request_limits`, and runs the
/// background workers unless `APP_RUN_WORKERS` is false, until Ctrl-C or
/// SIGTERM.
async fn serve(
    modules: Modules,
    resources: Arc<Resources>,
    configured: &Configured,
    request_limits: RequestLimits,
) -> anyhow::Result<()> {
    let Configured {
        config,
        switches,
        files,
    } = configured;
    // A cache only saves work: without one, the server is slower, not
    // broken, so it serves anyway.
    if let Err(err) = resources.check_caches().await {
        tracing::warn!(
            error = %err,
            "a cache does not answer; the modules that use it go without until it does"
        );
    }

    report_those_without_a_secret(&modules).await;
    report_pools(&resources);
    // Whether or not this process runs jobs: more and more wait just when
    // none does.
    report_backlogs(&modules);
    // Before the workers start, so that a signal from then on stops them.
    let shutdown = shutdown_signal();
    let (stop, stopped) = watch::channel(false);
    // The probes report on the process and its databases, as before:
    // workers that run beside the API do not take it out of service.
    // Run them apart, with `work`, to have them probed.
    let workers = if config.workers.with_server {
        start_workers(&modules, config, &stopped).0
    } else {
        tracing::info!(
            "background workers off (APP_RUN_WORKERS=false): run `{} work`",
            invoked_as()
        );
        Vec::new()
    };
    let read_your_writes = resources.read_your_writes();
    if let Some(windows) = &read_your_writes {
        tracing::info!(
            "a signed-in caller's reads go to the writers for {:?} after they write \
             (DATABASE_READ_YOUR_WRITES_SECS), and other reads to the replicas",
            windows.window()
        );
    }
    let health = Health::new(Some(resources), Vec::new());

    let client_ip = match &config.http.client_ip_header {
        None => ClientIp::Peer,
        Some(name) => ClientIp::Header(
            HeaderName::try_from(name.as_str())
                .with_context(|| format!("APP_CLIENT_IP_HEADER {name:?} is not a header name"))?,
        ),
    };
    let cors_allowed_origins = config
        .http
        .cors_allowed_origins
        .iter()
        .map(|origin| {
            HeaderValue::from_str(origin).with_context(|| {
                format!("APP_CORS_ALLOWED_ORIGINS: {origin:?} is not a header value")
            })
        })
        .collect::<anyhow::Result<_>>()?;
    if !config.http.cors_allowed_origins.is_empty() {
        tracing::info!(
            origins = %config.http.cors_allowed_origins.join(", "),
            "CORS allows web apps on these origins"
        );
    }
    if !config.http.allowed_hosts.is_empty() {
        let hosts = config.http.allowed_hosts.iter().map(ToString::to_string);
        tracing::info!(
            hosts = %hosts.collect::<Vec<_>>().join(", "),
            "requests for other hosts are refused, but for the health probes, and for what the \
             program adds with Bento::router (APP_ALLOWED_HOSTS)"
        );
    }
    if config.http.graphql_introspection {
        tracing::info!("GraphQL answers introspection (APP_GRAPHQL_INTROSPECTION=true)");
    }
    if config.http.graphiql {
        tracing::info!("GET /graphql serves GraphiQL (APP_GRAPHIQL=true)");
    }
    let queue = modules.queue.clone();
    let app = App {
        modules,
        health: health.clone(),
        request_timeout: config.http.request_timeout,
        client_ip,
        files: files.as_ref().map(|files| FileLimits {
            max_bytes: files.max_bytes,
            max_uploads: files.max_uploads,
            max_downloads: files.max_downloads,
        }),
        cors_allowed_origins,
        allowed_hosts: config.http.allowed_hosts.clone(),
        graphql: switches.graphql(),
        graphiql: config.http.graphiql,
        introspection: config.http.graphql_introspection,
        openapi: config.http.openapi,
        request_limits,
        read_your_writes,
    };
    let addr = config.http.addr();
    let limits = ConnectionLimits::from(&config.http);
    // With room for a burst of new connections (ADR 0163).
    let listener =
        crate::listen(addr, limits.max_connections).with_context(|| format!("binding {addr}"))?;
    tracing::info!(%addr, "listening");

    let delay = config.http.shutdown_delay;
    // Unlike `axum::serve`, this gives hyper a timer and a header-read
    // timeout, so a connection that sends its headers slowly or not at all is
    // dropped, and caps how many connections are served at once
    // (GHSA-xqv5-5mvh-x7qw). The shutdown future keeps the same drain.
    crate::serve(listener, app.router(), limits, async move {
        shutdown.await;
        // The workers need no delay: they take no more work from now on,
        // and end what they have in hand while it runs.
        stop.send_replace(true);
        health.drain(delay).await;
    })
    .await
    .context("serving HTTP")?;
    stop_workers(workers).await?;
    queue.settled().await;
    tracing::info!("stopped");
    Ok(())
}

/// Prints each REST route, and each field of GraphQL's `Query` and
/// `Mutation` ([`routes()`]), of what `switches` turn on. The modules it lists
/// them from are in memory, so it reaches nothing, and the only settings it
/// reads are those that the project's modules are built with: one that is
/// missing, or wrong, stops it too. It builds none that is off, since it asks
/// no database whether one ran, and lists nothing of it either way.
fn list_routes(program: &Program, switches: &Switches) -> anyhow::Result<()> {
    let modules = program.runs().into_iter().map(|(module, _)| module);
    let off = modules
        .filter(|module| !switches.module(module))
        .fold(OffModules::default(), |off, module| {
            off.and(module, Off::NeverRan)
        });
    let modules = runtime()?.block_on(program.in_memory(InMemory {
        settings: Settings {
            environment: Environment::process(),
            off,
            ..Settings::for_tests()
        },
        email: Arc::new(RefusingEmailSender),
        ..InMemory::default()
    }))?;
    print!("{}", routes(&modules, switches.graphql()));
    Ok(())
}

/// Prints each module's migrations, oldest first, a line each: the module,
/// the version, where it stands ([`database::MigrationState`]) and what it
/// does, with a tab between them. Those of a module that is `off` and never
/// ran are not among them, as `migrate` would not run them. Then fails if
/// `migrate` would refuse any, so that a deployment can ask before it
/// migrates.
async fn list_migrations(
    program: &Program,
    off: &OffModules,
    resources: &Resources,
) -> anyhow::Result<()> {
    let mut lines = String::new();
    let mut refused = Vec::new();
    for (module, migrator) in program.migrations_without(off) {
        let found = database::migration_status(
            resources.module(module)?.database.writer().pool(),
            migrator,
            &format!("{module}._sqlx_migrations"),
        )
        .await
        .with_context(|| format!("reading which of the {module} module's migrations have run"))?;
        for migration in &found {
            let description = migration.description.as_deref().unwrap_or_default();
            lines.push_str(&format!(
                "{module}\t{}\t{}\t{description}\n",
                migration.version, migration.state
            ));
        }
        if found
            .iter()
            .any(|migration| migration.state.stops_migrate())
        {
            refused.push(module);
        }
    }
    print!("{lines}");
    if !refused.is_empty() {
        bail!(
            "`{} migrate` would refuse the migrations of {}: those listed above as changed, \
             failed or not in this build",
            invoked_as(),
            refused.join(", ")
        );
    }
    Ok(())
}

/// The password of the accounts that `seed` makes. It is a setting, since
/// every user of the machine can list the arguments of a command that runs.
fn seed_password(config: &Config) -> anyhow::Result<&str> {
    config.seed.password.as_deref().with_context(|| {
        format!(
            "`{} seed` needs SEED_PASSWORD, the password of the accounts that it makes",
            invoked_as()
        )
    })
}

/// Gives the user with this id a role, acting as the system. This is how
/// the first admin is made; after that, admins can use the API. It prints
/// the user's address, so that an id that is another user's shows.
async fn grant_role(modules: &Modules, id: Uuid, role: &RoleName) -> anyhow::Result<()> {
    let user = modules
        .user_directory
        .find_user(id)
        .await?
        .with_context(|| {
            format!(
                "no user has the id {id}. The person signs up first, then reads theirs \
                 with their own token, from GET /api/v1/users/me"
            )
        })?;
    // The role goes to the id that somebody typed, never to one that the
    // database answers with (ADR 0182).
    if user.id != id {
        bail!(
            "the user {} came back where {id} was asked for, so nobody got the role: somebody \
             may have changed what the database finds. {} says how to look",
            user.id,
            kernel::document!("docs/product/runbook.md#cybersecurity-procedure-selection")
        );
    }
    let address = spelled_out(&user.email);
    let role = role.as_str();
    let user = Principal::User(id);
    let unlisted = modules.access.check_admin_role.execute(user, role).await;
    let unlisted = unlisted.with_context(|| format!("giving {address} the {role} role"))?;
    if let Some((policy, power)) = unlisted {
        bail!(
            "ACCESS_ADMINS lists who may be an admin, and not {id}. The {role} role has {power}, \
             by the policy {policy}, and would give them nothing of it. Add the id to \
             ACCESS_ADMINS, start every instance again, then give the role. Nothing was changed",
            power = admins::power(&power),
        );
    }
    modules
        .access
        .assign_role
        .execute(&Actor::system(), user, role)
        .await
        .with_context(|| format!("giving {address} the {role} role"))?;
    println!("{address} has the {role} role, from their next request.");
    Ok(())
}

/// `address`, with each character that is not plain ASCII by its number, as
/// `\u{200b}`. Anyone may have signed up with it: a character that is
/// invisible, or looks like another, would make it pass for someone else's.
pub(crate) fn spelled_out(address: &str) -> String {
    address
        .chars()
        .map(|c| {
            if c.is_ascii_graphic() {
                c.to_string()
            } else {
                c.escape_unicode().to_string()
            }
        })
        .collect()
}

/// Prints everyone who has an admin's power, a line each, and through what:
/// what is stored, within `limit`, whether it counts or not. Whom it found
/// before it failed, or before the limit, it prints all the same, and fails.
async fn list_admins(admins_of: &ListAdmins, limit: Duration) -> anyhow::Result<()> {
    let mut found = AdminsView::default();
    let ended = within(limit, admins_of.execute(&mut found)).await;
    let mut lines = admins::lines(&found);
    if lines.is_empty() && ended.is_ok() {
        lines.push("nobody has an admin's power".to_owned());
    }
    if !lines.is_empty() {
        // Whoever reads it may stop, as `head` does.
        let _ = writeln!(io::stdout(), "{}", lines.join("\n"));
    }
    ended.map_err(Failure).with_context(|| {
        format!(
            "these are not all who have an admin's power, but those found until it stopped: {}",
            found.admins.len()
        )
    })?;
    match admins::left_open(&found) {
        None => Ok(()),
        Some(open) => bail!(open),
    }
}

/// Attaches a policy to a role, acting as the system: the way back when
/// `AdministratorAccess` was detached from `admin`, and when a built-in role is
/// gone, which somebody deleted from the database. No start makes that one
/// again; this does, with the policy and no other. A tenant has each by the
/// code, so none is ever gone there.
async fn attach_policy(modules: &Modules, role: &RoleOf, policy: &str) -> anyhow::Result<()> {
    let access = &modules.access;
    let RoleOf { tenant, name: role } = role;
    let what = || format!("attaching {policy:?} to {role:?}");
    if tenant.is_none() {
        let put_back = access.install_built_ins.put_back(role, policy).await;
        if put_back.with_context(what)? {
            println!(
                "{role} was gone, and is back with {policy} alone. Attach what else belongs to \
                 it."
            );
            return Ok(());
        }
    }
    access
        .attach_role_policy
        .execute(&Actor::system(), role, policy)
        .await
        .with_context(what)?;
    println!("{policy} is attached to {role}, from its holders' next request.");
    Ok(())
}

/// Detaches a policy from a role, acting as the system: the way back when
/// a `Deny` attached to `admin` locks admins out.
async fn detach_policy(modules: &Modules, role: &RoleOf, policy: &str) -> anyhow::Result<()> {
    let role = &role.name;
    modules
        .access
        .detach_role_policy
        .execute(&Actor::system(), role, policy)
        .await
        .with_context(|| format!("detaching {policy:?} from {role:?}"))?;
    println!("{policy} is detached from {role}, from its holders' next request.");
    Ok(())
}

/// A use case's error as a command prints it: its code first, which a script
/// can tell it by, then its message, and below them what caused it.
#[derive(Debug)]
struct Failure(AppError);

impl Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.0.code(), self.0)
    }
}

impl std::error::Error for Failure {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.0.source()
    }
}

/// Resolves on Ctrl-C or SIGTERM, so in-flight requests and tries can
/// finish. On Unix, both are listened for from this call on, not from the
/// first wait: `serve` and `work` call it before they start anything,
/// since a signal that nothing listens for ends the process on the spot.
fn shutdown_signal() -> impl Future<Output = ()> {
    #[cfg(unix)]
    let (interrupt, terminate) = {
        use tokio::signal::unix::{SignalKind, signal};
        let listen = |kind, name: &str| {
            signal(kind)
                .inspect_err(|err| {
                    tracing::error!(
                        error = err.source().unwrap_or(err),
                        details = ?err,
                        "cannot listen for {name}"
                    );
                })
                .ok()
        };
        (
            listen(SignalKind::interrupt(), "Ctrl-C"),
            listen(SignalKind::terminate(), "SIGTERM"),
        )
    };
    async move {
        #[cfg(unix)]
        {
            /// Resolves when `signal` comes; never when it is not listened
            /// for.
            async fn received(signal: Option<tokio::signal::unix::Signal>) {
                match signal {
                    Some(mut signal) => {
                        signal.recv().await;
                    }
                    None => std::future::pending().await,
                }
            }
            tokio::select! {
                () = received(interrupt) => {}
                () = received(terminate) => {}
            }
        }
        #[cfg(not(unix))]
        if let Err(err) = tokio::signal::ctrl_c().await {
            tracing::error!(
                error = err.source().unwrap_or(&err),
                details = ?err,
                "cannot listen for Ctrl-C"
            );
            std::future::pending::<()>().await;
        }
        tracing::info!("shutting down");
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::{
        path::PathBuf,
        time::{Duration, Instant},
    };

    use files_domain::BlobKey;
    use files_infrastructure::InMemoryBlobStore;
    use kernel::{AppError, Job, JobHandler, JobKind, Schedule, When};
    use notifications_domain::{Email, EmailAddress, Subject};
    use notifications_infrastructure::InMemoryMailbox;
    use utoipa_axum::router::OpenApiRouter;

    use super::*;
    use crate::{
        Host, Manifest, Module, NoFields, Parts,
        testing::{config, program},
    };

    /// What stops `my-api` where `words` follow its name, if anything does.
    fn refused(words: &[&str]) -> Option<String> {
        let words: Vec<String> = words.iter().map(|word| (*word).to_owned()).collect();
        let read = Command::from_args("my-api", &words);
        read.err().map(|err| format!("{err:#}"))
    }

    #[test]
    fn a_command_refuses_a_word_too_many() {
        let user = "01a23e7c-fcbf-77c7-b536-cd57d9f17e3f";
        for (command, words) in [
            ("grant-role", [user, "admin"]),
            ("attach-policy", ["member", "OrdersSelfService"]),
            ("detach-policy", ["member", "OrdersSelfService"]),
        ] {
            let [first, second] = words;
            assert_eq!(refused(&[command, first, second]), None);

            let said = refused(&[command, first, second, "now"]).expect("it takes two");

            let usage = format!("usage: my-api {command} ");
            assert!(said.starts_with(&usage), "{said}");
        }
    }

    /// Who may do what in a tenant is that tenant's. No other command takes
    /// one: it would look as if it had worked there.
    #[test]
    fn a_command_about_who_may_do_what_takes_a_tenant_first() {
        let id = "01a23e7c-fcbf-77c7-b536-cd57d9f17e3f";
        let named = TenantId::from_uuid(Uuid::parse_str(id).expect("an id"));
        let read = |words: &[&str]| {
            let words: Vec<String> = words.iter().map(|word| (*word).to_owned()).collect();
            match Command::from_args("my-api", &words)? {
                Command::Admins(tenant) => Ok((tenant, None)),
                Command::AttachPolicy(role, policy) | Command::DetachPolicy(role, policy) => {
                    Ok((role.tenant, Some((role.name, policy))))
                }
                _ => bail!("another command"),
            }
        };

        assert_eq!(read(&["admins"]).expect("a call"), (None, None));
        let admins = read(&["admins", "--tenant", id]).expect("a call");
        assert_eq!(admins, (named, None));
        for command in ["attach-policy", "detach-policy"] {
            for rest in [&["admin", "Own"][..], &["admin", "--", "Own"]] {
                let own = Some(("admin".to_owned(), "Own".to_owned()));
                let call = [&[command][..], rest].concat();
                assert_eq!(read(&call).expect("a call"), (None, own.clone()));
                let call = [&[command, "--tenant", id][..], rest].concat();
                assert_eq!(read(&call).expect("a call"), (named, own));
            }
        }
        // All zeros stand for the deployment, which is no tenant.
        let nil = Uuid::nil().to_string();
        for none in ["acme", nil.as_str()] {
            let said = refused(&["admins", "--tenant", none]).expect("no tenant");
            assert!(said.contains("is not the id of a tenant"), "{said}");
        }
        for call in [
            &["admins", "--tenant"][..],
            &["admins", id, "--tenant"],
            &["grant-role", "--tenant", id, id, "admin"],
            &["seed", "--tenant", id],
        ] {
            let said = refused(call).expect("no call that it knows");
            assert!(said.starts_with("usage: my-api "), "{said}");
        }
    }

    /// A program that has no tenants would change a role of the deployment's.
    #[tokio::test]
    async fn a_tenant_is_refused_where_tenants_are_off() {
        let config = config(&[]).expect("a configuration");
        let resources = Resources::new(&config, Opening::OnFirstUse).expect("its pools");
        let tenant = TenantId::generate();

        let work = async || Ok(platform::tenants::works_for());
        let refused = for_whom(&resources, Some(tenant), work()).await;
        let refused = refused.expect_err("there are none").to_string();
        assert!(refused.contains("tenants are off"), "{refused}");
        let done = for_whom(&resources, None, work()).await.expect("it works");
        assert_eq!(done, Some(None.into()), "for the deployment");
    }

    /// Or an admin whom such a policy locks out could not take it off again:
    /// the API refuses them, and the command would only print its help.
    #[test]
    fn a_policy_that_is_called_as_an_option_is_named_after_two_dashes() {
        for policy in ["--help", "-h", "--", "OrdersSelfService"] {
            for command in ["attach-policy", "detach-policy"] {
                let words = [command, "admin", "--", policy].map(str::to_owned);

                assert_eq!(about("my-api", SHOP, &words), None, "{words:?}");
                let named = match Command::from_args("my-api", &words) {
                    Ok(Command::AttachPolicy(role, policy)) => ("attach-policy", role.name, policy),
                    Ok(Command::DetachPolicy(role, policy)) => ("detach-policy", role.name, policy),
                    Ok(_) => panic!("{words:?} is another command"),
                    Err(refused) => panic!("{words:?}: {refused:#}"),
                };
                assert_eq!(named, (command, "admin".to_owned(), policy.to_owned()));
            }
        }
    }

    #[test]
    fn an_unknown_command_is_told_which_there_are_and_where_to_read_of_them() {
        let said = refused(&["migrat", "--help"]).expect("there is none");

        let names = "unknown command \"migrat\"; expected one of serve, work, migrate, ";
        assert!(said.starts_with(names), "{said}");
        assert!(said.ends_with(": `my-api --help`"), "{said}");
    }

    const SHOP: Service = Service {
        name: "shop",
        version: "1.2.3",
        commit: None,
    };

    #[test]
    fn the_version_names_the_commit_where_the_build_did() {
        let version = |service| about("my-api", service, &["--version".to_owned()]);
        let built = Service {
            commit: Some("3043f4e"),
            ..SHOP
        };

        let known = version(built);
        assert_eq!(known.as_deref(), Some("shop 1.2.3 (commit 3043f4e)"));
        let unknown = version(SHOP);
        assert_eq!(unknown.as_deref(), Some("shop 1.2.3 (commit unknown)"));
    }

    #[test]
    fn help_after_a_command_says_what_it_takes() {
        for (command, takes) in [
            ("serve", "environment variables, such as APP_PORT"),
            ("work", "environment variables, such as JOBS_CONCURRENCY"),
            ("migrate", "my-api migrations"),
            ("grant-role", "<user-id> <role>"),
            ("attach-policy", "<role> <policy>, such as"),
            ("attach-policy", "<role> -- <policy> where"),
            (
                "detach-policy",
                "<role> <policy>, or <role> -- <policy> where",
            ),
            ("dead-jobs", "show|retry|delete <id>"),
            ("set-rollout", "<feature> '<rollout>'"),
            ("keys", "my-api keys rotate <module>"),
            ("users", "my-api users correct <id> --email"),
            ("emails", "my-api emails list --failing"),
            ("clear-grants", "<table> <id>"),
            ("seed", "SEED_PASSWORD"),
        ] {
            let asked = [command.to_owned(), "--help".to_owned()];
            let help = about("my-api", SHOP, &asked).expect("it is a command");

            let usage = format!("usage: my-api {command} ");
            assert!(help.starts_with(&usage), "{help}");
            assert!(help.contains(takes), "{help}");
        }
    }

    fn email() -> Email {
        Email::new(
            EmailAddress::parse("ada@example.com").expect("an address"),
            Subject::parse("Hello").expect("a subject"),
            "Hello, Ada.",
        )
    }

    /// A path under a file: nobody can make a directory there, not even
    /// root.
    const NOT_A_DIRECTORY: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml/files");

    /// The files module on, with a directory that cannot be written.
    const UNWRITABLE: [(&str, &str); 3] = [
        ("FILES_ENABLED", "true"),
        ("FILES_STORAGE", "local"),
        ("FILES_LOCAL_DIR", NOT_A_DIRECTORY),
    ];

    /// An environment that holds `variables`, the URL of a database that does
    /// not answer, and a root key.
    fn set(variables: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let root_key = "root".repeat(8);
        move |name| {
            let others = [
                ("DATABASE_URL", "postgres://nobody@127.0.0.1:1/none"),
                ("APP_ENCRYPTION_KEY", root_key.as_str()),
            ];
            let mut all = variables.iter().chain(&others);
            let set = all.find(|(variable, _)| *variable == name);
            set.map(|(_, value)| (*value).to_owned())
        }
    }

    /// What `variables` turn on in `program`, with no file of switches.
    fn switches(program: &Program, variables: &[(&str, &str)]) -> Switches {
        let without_a_file = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src"));
        Switches::from_lookup(program.runs(), set(variables), without_a_file)
            .expect("they are switches")
    }

    /// What `program` goes by where `variables` are set.
    fn configured(program: &Program, variables: &[(&str, &str)]) -> Configured {
        Configured::from_lookup(program, switches(program, variables), set(variables))
            .expect("they are settings")
    }

    /// What stops `work` where `variables` are set, and no database answers.
    async fn work(program: &Program, variables: &[(&str, &str)]) -> String {
        let configured = configured(program, variables);
        let stopped = run_with(program, Command::Work, &configured).await;
        format!("{:#}", stopped.expect_err("nothing answers"))
    }

    /// It is made only for a command that sends email, with the process's
    /// environment to read its settings from.
    #[tokio::test]
    async fn a_projects_own_email_sender_sends_whatever_the_transport() {
        let mailbox = InMemoryMailbox::default();
        let sender = mailbox.clone();
        let program = program()
            .email_sender(move |environment| {
                let sender = sender.clone();
                async move {
                    let settings = environment.settings("CARGO");
                    settings.required::<PathBuf>("MANIFEST_DIR")?;
                    Ok(Arc::new(sender) as Arc<dyn EmailSender>)
                }
            })
            .build();
        let config = config(&[("MAIL_TRANSPORT", "log")]).unwrap();

        let deadline = Instant::now() + Duration::from_secs(10);
        let sends = email_sender(&program, &config, true).await.unwrap();
        let sent = sends.send(&email(), deadline).await;
        let sends_none = email_sender(&program, &config, false).await.unwrap();
        let refused = sends_none.send(&email(), deadline).await;

        assert!(sent.is_ok(), "{sent:?}");
        assert_eq!(mailbox.take().len(), 1);
        assert!(refused.is_err(), "a command that sends no email sent one");
    }

    #[tokio::test]
    async fn a_projects_own_sender_that_cannot_be_made_stops_only_what_sends_email() {
        let program = program()
            .email_sender(|_| async { bail!("no API key") })
            .build();
        let config = config(&[]).unwrap();

        let sends = email_sender(&program, &config, true).await;
        let sends_none = email_sender(&program, &config, false).await;

        let said = format!("{:#}", sends.err().expect("it has no sender"));
        assert_eq!(
            said,
            "setting up the project's own email sender: no API key"
        );
        assert!(sends_none.is_ok());
    }

    #[tokio::test]
    async fn a_projects_own_file_store_keeps_files_whatever_the_storage() {
        let store = InMemoryBlobStore::default();
        let own = store.clone();
        let program = program()
            .blob_store(move |_| {
                let own: Arc<dyn BlobStore> = Arc::new(own.clone());
                async { Ok(own) }
            })
            .build();
        let files = configured(&program, &UNWRITABLE).files.expect("it is on");
        let key = BlobKey::parse("a-file").unwrap();

        let used = blob_store(&program, &files).await.unwrap();
        let content = b"ada".to_vec();
        used.put(&key, content.into()).await.expect("it is kept");

        let kept = store.get(&key).await.expect("the store answers");
        let kept = kept.expect("a content").collect().await.unwrap();
        assert_eq!(kept, b"ada");
    }

    /// The directory that `serve` and `work` check is then never written.
    #[tokio::test]
    async fn a_projects_own_file_store_needs_no_directory() {
        let own = program().blob_store(|_| async { bail!("not asked for yet") });

        let without = work(&program().build(), &UNWRITABLE).await;
        let with = work(&own.build(), &UNWRITABLE).await;

        assert!(without.contains("cannot be written"), "{without}");
        assert!(with.starts_with("connecting to the databases"), "{with}");
    }

    #[test]
    fn a_start_logs_what_is_on_and_what_said_so() {
        let program = program().build();
        let logged = |variables: &[(&str, &str)]| said_on(&switches(&program, variables));

        assert_eq!(logged(&[]), "none");
        let both = [("FILES_ENABLED", "true"), ("APP_GRAPHQL", "true")];
        assert_eq!(
            logged(&both),
            "graphql (APP_GRAPHQL), files (FILES_ENABLED)"
        );
    }

    /// Whether it ran before, and still needs them, is known only once its
    /// database has answered.
    #[tokio::test]
    async fn a_start_asks_for_no_files_settings_while_files_is_off() {
        let program = program().build();
        let wrong = [("FILES_STORAGE", "floppy")];
        let read = |on: &'static str| {
            let variables = [&wrong[..], &[("FILES_ENABLED", on)]].concat();
            Configured::from_lookup(&program, switches(&program, &variables), set(&variables))
        };

        let while_on = read("true").err().expect("there is no such storage");
        let while_off = read("false").expect("nothing asks for it");
        let off = [("FILES_ENABLED", "false"), UNWRITABLE[1], UNWRITABLE[2]];
        let works = work(&program, &off).await;

        assert!(while_on.to_string().contains("FILES_STORAGE"), "{while_on}");
        assert!(while_off.files.is_none());
        assert!(works.starts_with("connecting to the databases"), "{works}");
    }

    /// Whoever reads it can tell that a setting was lost.
    #[test]
    fn a_start_says_where_it_looks_for_the_files_of_deleted_users() {
        let said = |program: &Program, variables: &[(&str, &str)]| {
            let variables = [&[("FILES_ENABLED", "true")], variables].concat();
            storage(program, configured(program, &variables).files.as_ref())
        };
        let plain = program().build();
        let s3 = [("FILES_STORAGE", "s3"), ("FILES_S3_BUCKET", "uploads")];
        let prefix = ("FILES_S3_PREFIX", "shop/");

        assert_eq!(said(&plain, &[]), "the directory data/files");
        assert_eq!(said(&plain, &s3), "the S3 bucket uploads");
        assert_eq!(
            said(&plain, &[s3[0], s3[1], prefix]),
            "the S3 bucket uploads, under shop/"
        );
        let own = program().blob_store(|_| async { bail!("not asked for") });
        assert_eq!(said(&own.build(), &s3), "the project's own");
    }

    /// The module's own, for as long as it is named.
    #[test]
    fn a_start_names_the_database_that_has_no_tables_of_a_module_that_is_off() {
        let program = program().module(Keyed).build();
        let asked = |variables: &[(&str, &str)], module: &str| {
            let variables = [&[("DATABASE_URL", "postgres://db/app")], variables].concat();
            let modules = program.module_names();
            let config = Config::from_lookup("my-api", &modules, set(&variables)).unwrap();
            asked_of(&program, &config, module).map(str::to_owned)
        };
        let own = ("FILES_DATABASE_URL", "postgres://files/app");

        assert_eq!(asked(&[], FILES).as_deref(), Some("DATABASE_URL"));
        assert_eq!(asked(&[own], FILES).as_deref(), Some("FILES_DATABASE_URL"));
        assert_eq!(asked(&[], "keyed"), None, "it has no migrations");
    }

    /// A module that is not built without its key.
    struct Keyed;

    impl Module for Keyed {
        type Query = NoFields;
        type Mutation = NoFields;

        fn manifest(&self) -> Manifest {
            Manifest::new("keyed")
        }

        async fn build(&self, host: Host) -> anyhow::Result<Parts<NoFields, NoFields>> {
            let _key: String = host.settings("KEYED").required("API_KEY")?;
            Ok(Parts::new(OpenApiRouter::new(), NoFields(), NoFields()))
        }
    }

    #[test]
    fn listing_the_routes_builds_the_projects_modules_from_their_settings() {
        let program = program().module(Keyed).build();
        let off = switches(&program, &[("KEYED_ENABLED", "false")]);

        let err = list_routes(&program, &switches(&program, &[])).expect_err("its key is not set");
        let without = list_routes(&program, &off);

        assert_eq!(
            format!("{err:#}"),
            "building the keyed module: missing required environment variable KEYED_API_KEY"
        );
        assert!(without.is_ok(), "one that is off is not built: {without:?}");
    }

    /// A module that blocks its thread while it is built, as a client that
    /// is not async does. Tokio panics at that but on a runtime with threads
    /// to spare.
    struct Blocks;

    impl Module for Blocks {
        type Query = NoFields;
        type Mutation = NoFields;

        fn manifest(&self) -> Manifest {
            Manifest::new("blocks")
        }

        async fn build(&self, _: Host) -> anyhow::Result<Parts<NoFields, NoFields>> {
            tokio::task::block_in_place(|| {});
            Ok(Parts::new(OpenApiRouter::new(), NoFields(), NoFields()))
        }
    }

    #[test]
    fn listing_the_routes_builds_the_modules_on_the_runtime_that_serving_does() {
        let program = program().module(Blocks).build();

        list_routes(&program, &switches(&program, &[])).unwrap();
    }

    /// A module that does something each minute.
    struct Clockwork;

    const TICK: JobKind = JobKind::new("clockwork:Tick");

    impl Module for Clockwork {
        type Query = NoFields;
        type Mutation = NoFields;

        fn manifest(&self) -> Manifest {
            const SCHEDULES: &[Schedule] = &[Schedule::always(TICK, When::every_minutes(1))];
            Manifest::new("clockwork")
                .jobs(&[TICK])
                .schedules(SCHEDULES)
        }

        async fn build(&self, _: Host) -> anyhow::Result<Parts<NoFields, NoFields>> {
            let parts = Parts::new(OpenApiRouter::new(), NoFields(), NoFields());
            Ok(parts.job_handlers([(TICK, Arc::new(Clockwork) as Arc<dyn JobHandler>)]))
        }
    }

    #[async_trait::async_trait]
    impl JobHandler for Clockwork {
        async fn handle(&self, _: &Job) -> Result<(), AppError> {
            Ok(())
        }
    }

    /// Liveness fails when one of them has ended, or is stuck.
    #[tokio::test]
    async fn liveness_watches_a_loop_for_each_schedule_beside_the_other_workers() {
        let others = ["the job worker", "the search for overdue emails"];
        for (program, schedules) in [
            (program().build(), &[][..]),
            (
                program().module(Clockwork).build(),
                &["the schedule of clockwork:Tick"],
            ),
        ] {
            let modules = program.in_memory(InMemory::default()).await.unwrap();
            let (stop, stopped) = watch::channel(false);

            let (workers, heartbeats) = start_workers(&modules, &config(&[]).unwrap(), &stopped);

            assert!(heartbeats.iter().all(|beats| beats.alive().is_ok()));
            stop.send_replace(true);
            stop_workers(workers).await.unwrap();
            let ended: Vec<_> = heartbeats
                .iter()
                .map(|beats| beats.alive().unwrap_err())
                .collect();
            let all = others.iter().chain(schedules);
            let all: Vec<_> = all.map(|name| format!("{name} has ended")).collect();
            assert_eq!(ended, all);
        }
    }

    /// `work`'s jobs are tried again when they fail, and the other commands
    /// do their work once (ADR 0136).
    #[test]
    fn only_serve_keeps_connections_open() {
        let commands = [
            Command::Serve,
            Command::Work,
            Command::Migrate,
            Command::Migrations,
            Command::Routes,
            Command::Seed,
        ];

        let keeping: Vec<bool> = commands
            .iter()
            .map(Command::keeps_connections_open)
            .collect();

        assert_eq!(keeping, [true, false, false, false, false, false]);
    }

    #[test]
    fn an_address_that_only_looks_like_anothers_is_spelled_out() {
        for (address, printed) in [
            ("o'brien+ops@example.com", "o'brien+ops@example.com"),
            // A zero-width space, and a Cyrillic letter that looks like an a.
            ("ada\u{200b}@example.com", r"ada\u{200b}@example.com"),
            ("\u{430}da@example.com", r"\u{430}da@example.com"),
        ] {
            assert_eq!(spelled_out(address), printed);
        }
    }

    #[tokio::test]
    async fn listens_for_sigterm_from_the_call_on() {
        let shutdown = shutdown_signal();
        // Sent before the first wait: were it listened for only from then,
        // it would end this process.
        let sent = std::process::Command::new("kill")
            .args(["-TERM", &std::process::id().to_string()])
            .status()
            .expect("kill runs");
        assert!(sent.success(), "SIGTERM was not sent");

        tokio::time::timeout(Duration::from_secs(10), shutdown)
            .await
            .expect("the signal was heard");
    }
}
