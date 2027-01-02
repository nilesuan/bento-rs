//! Bento, the framework that a project plugs its modules into.
//!
//! A project names itself and lists its modules with [`Bento`], and gets a
//! [`Program`]: the API, the background workers and the commands. Each
//! [`Module`] says what it declares and how it is built, and this crate
//! treats it as it does its own: it knows all of those, and every adapter
//! of theirs, and decides which implementation answers each port
//! ([`Modules`]). It never depends on a module of the project's, and no
//! module depends on it.
//!
//! It builds the GraphQL schema, the REST API's OpenAPI document
//! ([`openapi()`]) and the HTTP router ([`App`]), resolves the caller of
//! each request (`auth.rs`), holds callers to the limits on requests
//! ([`RequestLimits`]), sends a caller's reads to the writers just after
//! they write (`read_your_writes.rs`), runs background work (the job
//! [`Worker`] and the [`Sweeper`]), and owns process concerns
//! (configuration, startup, shutdown, health, and each request's
//! telemetry).

mod admins;
mod app;
mod attempts;
mod auth;
mod authorizer;
mod backlogs;
mod bridges;
mod busy;
mod clear_grants;
mod closing;
mod commands;
mod dead_jobs;
mod emails_command;
mod env_file;
mod features;
mod graphiql;
mod graphql;
mod graphql_telemetry;
mod health;
mod hosts;
mod invoked_as;
mod jobs;
mod keys;
mod large_answers;
mod module;
mod modules;
mod observability;
mod openapi;
mod pools;
mod program;
mod rate_limits;
mod read_your_writes;
mod retention;
mod routes;
mod schedules;
mod seed;
mod serve;
mod set_rollout;
mod standard_input;
mod switches;
mod tenants;
mod terminal;
#[cfg(test)]
mod testing;
mod time_limit;
mod timed_writes;
mod unread;
mod users_command;
mod webhooks;

pub use app::App;
pub use attempts::{check_attempt_script, check_attempt_table};
pub use auth::ClientIp;
pub use backlogs::report_backlogs;
pub use clear_grants::ClearGrants;
pub use dead_jobs::DeadJobs;
pub use emails_command::EmailsCommand;
pub use features::CountedFlags;
pub use graphql::{AppSchema, build_schema};
pub use health::{Health, Heartbeat, Running};
pub use jobs::{Handlers, JOB_POLL_INTERVAL, JOB_STALL, TracedJobs, Worker};
pub use keys::{Keys, Which};
pub use module::{Host, Manifest, Module, NoFields, Parts, Seed};
pub use modules::{
    Authentication, InMemory, Modules, Settings, check_eviction_policy, check_revocation_reads,
    check_revocation_script, check_revocation_table,
};
pub use openapi::{OPENAPI_PATH, openapi, openapi_json};
pub use platform::{
    environment::{Environment, ProjectSettings},
    telemetry::Service,
};
pub use pools::report_pools;
pub use program::{Bento, MailerHost, Program, commit};
pub use rate_limits::{
    DEFAULT_BUCKET, RequestCounters, RequestLimits, RouteLimit, TOO_MANY_REQUESTS,
    check_request_script,
};
pub use retention::{KEYS_INTERVAL, REQUEUE_INTERVAL, SWEEP_INTERVAL, Sweeper, Swept};
pub use routes::routes;
pub use schedules::{LOOK_INTERVAL, Scheduler};
pub use seed::seed;
pub use serve::{ConnectionLimits, listen, serve};
pub use set_rollout::SetRollout;
pub use switches::{Off, OffModules};
pub use users_command::UsersCommand;

/// What a project may use of the users module: its contract, which
/// [`Host::users`] answers.
pub mod users {
    pub use users_contracts::{UserDirectory, UserSummary};
}

/// What a project may use of the notifications module: its contract, which
/// [`Host::notifier`] answers, and the port that [`Bento::email_sender`]
/// takes.
pub mod notifications {
    pub use notifications_contracts::{EmailMessage, Notifier};
    pub use notifications_domain::{
        DeliveryError, DeliveryErrorKind, Email, EmailAddress, EmailSender, SenderRefusal, Subject,
    };
}

/// What a project may use of the files module: the port that
/// [`Bento::blob_store`] takes, with the contents that it takes and gives,
/// and the limits that an [`App`] takes.
pub mod files {
    pub use files_api::FileLimits;
    pub use files_domain::{BlobKey, BlobStore, Content, Pieces, StoredBlob};
}

/// What a project may use of the identity module: the port that
/// [`Bento::identity_mailer`] takes.
pub mod identity {
    pub use identity_domain::{Account, IdentityMailer, SecretToken};
}
