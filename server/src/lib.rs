//! The composition root.
//!
//! This is the only crate that knows every module and every adapter. It
//! decides which implementation answers each port ([`Modules`]), builds the
//! GraphQL schema, the REST API's OpenAPI document ([`openapi()`]) and the
//! HTTP router ([`App`]), resolves the caller of
//! each request (`auth.rs`), holds callers to the limits on requests
//! ([`RequestLimits`]), sends a caller's reads to the writers just after
//! they write (`read_your_writes.rs`), runs background work (the job
//! [`Worker`] and the [`Sweeper`]), and owns process concerns
//! (configuration, startup, shutdown, health, and each request's
//! telemetry). Modules never depend on it.

mod app;
mod attempts;
mod auth;
mod authorizer;
mod backlogs;
mod bridges;
mod dead_jobs;
mod features;
mod graphiql;
mod graphql;
mod graphql_telemetry;
mod health;
mod jobs;
mod modules;
mod observability;
mod openapi;
mod pools;
mod rate_limits;
mod read_your_writes;
mod retention;
mod routes;
mod seed;
mod serve;
mod set_rollout;
#[cfg(test)]
mod testing;
mod time_limit;

pub use app::{App, route_limits};
pub use attempts::check_attempt_script;
pub use auth::ClientIp;
pub use backlogs::report_backlogs;
pub use dead_jobs::DeadJobs;
pub use features::CountedFlags;
pub use graphql::{AppSchema, Mutation, Query, build_schema};
pub use health::{Health, Heartbeat, Running};
pub use jobs::{Handlers, JOB_POLL_INTERVAL, JOB_STALL, TracedJobs, Worker};
pub use modules::{
    Authentication, BUILT_INS_REVISION, Modules, Settings, catalog, check_eviction_policy,
    check_revocation_reads, check_revocation_script, job_catalog, migrations, module_names,
};
pub use openapi::{OPENAPI_PATH, openapi, openapi_json};
pub use pools::report_pools;
pub use rate_limits::{
    DEFAULT_BUCKET, RequestCounters, RequestLimits, RouteLimit, TOO_MANY_REQUESTS,
    check_request_script,
};
pub use retention::{REQUEUE_INTERVAL, SWEEP_INTERVAL, Sweeper, Swept};
pub use routes::routes;
pub use seed::seed;
pub use serve::{ConnectionLimits, serve};
pub use set_rollout::SetRollout;
