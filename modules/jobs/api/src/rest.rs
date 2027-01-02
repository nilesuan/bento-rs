use std::time::Duration;

use axum::{extract::State, http::StatusCode};
use jobs_application::{JobsUseCases, ReceiveWebhook};
use kernel::PageRequest;
use serde::Deserialize;
use utoipa::IntoParams;
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;
use web::{ApiResult, CurrentActor, Json, PageDto, Path, Query};

use crate::{dto::DeadJobDto, webhooks};

/// The jobs REST routes, mounted by `framework`. Each needs the action in
/// brackets. Only admins have those for dead jobs by default, through
/// `AdministratorAccess`: payloads can name people. Attach
/// `JobsReadOnlyAccess` or `JobsFullAccess` to a role to share them.
///
/// - `GET    /api/v1/jobs/dead?kind&limit&after&before` a page of dead jobs, newest first: all of them, or those of one kind (`jobs:ListDeadJobs`, then `jobs:ListDeadJobs` and `jobs:GetDeadJob` for each kind on the page: one refused refuses the page)
/// - `GET    /api/v1/jobs/dead/{id}` one dead job (`jobs:GetDeadJob`)
/// - `POST   /api/v1/jobs/dead/{id}/retry` queues it again, with all its tries ahead of it (`jobs:RetryDeadJob`, 202)
/// - `DELETE /api/v1/jobs/dead/{id}` forgets it without running it (`jobs:DeleteDeadJob`, 204)
/// - `POST   /api/v1/incoming-webhooks/{name}` takes what another system sends to a webhook that a module declares, if it is signed as that says (`jobs:ReceiveWebhook`, which everyone has)
///
/// `request_timeout` is how long a request may take: a large one to a webhook
/// waits for half of it at most to be read.
///
/// Each route is registered with its entry in the OpenAPI document
/// (`routes!`), from its `#[utoipa::path]` (ADR 0078).
pub fn router(
    use_cases: JobsUseCases,
    receive_webhook: ReceiveWebhook,
    request_timeout: Duration,
) -> OpenApiRouter {
    OpenApiRouter::default()
        .routes(routes!(list_dead_jobs))
        .routes(routes!(get_dead_job, delete_dead_job))
        .routes(routes!(retry_dead_job))
        .with_state(use_cases)
        .merge(webhooks::router(receive_webhook, request_timeout))
}

#[derive(Debug, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase")]
struct ListDeadJobsParams {
    /// Only the dead jobs of this kind, such as `files:DeleteContent`.
    kind: Option<String>,
    /// How many dead jobs a page holds.
    // As sent, so that any value out of range is `page.invalid_limit`.
    #[param(value_type = u32, required = false, minimum = 1, maximum = 100, default = 20)]
    limit: Option<String>,
    /// The `nextCursor` of the page before the one wanted.
    after: Option<String>,
    /// The `previousCursor` of the page after the one wanted.
    before: Option<String>,
}

/// A page of dead jobs.
///
/// The newest first: all of them, or those of one kind
/// (`jobs:ListDeadJobs`, then `jobs:ListDeadJobs` and `jobs:GetDeadJob`
/// for each kind on the page: one refused refuses the page).
#[utoipa::path(
    get,
    path = "/api/v1/jobs/dead",
    tag = "jobs",
    params(ListDeadJobsParams),
    responses((status = OK, description = "A page of dead jobs.", body = PageDto<DeadJobDto>))
)]
async fn list_dead_jobs(
    State(use_cases): State<JobsUseCases>,
    CurrentActor(actor): CurrentActor,
    Query(params): Query<ListDeadJobsParams>,
) -> ApiResult<Json<PageDto<DeadJobDto>>> {
    let page = PageRequest::new(
        params.limit.as_deref(),
        params.after.as_deref(),
        params.before.as_deref(),
    )?;
    let jobs = use_cases
        .list_dead_jobs
        .execute(&actor, params.kind.as_deref(), page)
        .await?;
    Ok(Json(PageDto::new(jobs)))
}

/// One dead job.
///
/// `jobs:GetDeadJob`.
#[utoipa::path(
    get,
    path = "/api/v1/jobs/dead/{id}",
    tag = "jobs",
    params(("id" = Uuid, Path, description = "The job's id.")),
    responses((status = OK, description = "The dead job.", body = DeadJobDto))
)]
async fn get_dead_job(
    State(use_cases): State<JobsUseCases>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<DeadJobDto>> {
    let job = use_cases.get_dead_job.execute(&actor, id).await?;
    Ok(Json(job.into()))
}

/// Queues a dead job again.
///
/// With all its tries ahead of it (`jobs:RetryDeadJob`).
#[utoipa::path(
    post,
    path = "/api/v1/jobs/dead/{id}/retry",
    tag = "jobs",
    params(("id" = Uuid, Path, description = "The job's id.")),
    responses((status = ACCEPTED, description = "Queued again."))
)]
async fn retry_dead_job(
    State(use_cases): State<JobsUseCases>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    use_cases.retry_dead_job.execute(&actor, id).await?;
    Ok(StatusCode::ACCEPTED)
}

/// Forgets a dead job.
///
/// Without running it (`jobs:DeleteDeadJob`).
#[utoipa::path(
    delete,
    path = "/api/v1/jobs/dead/{id}",
    tag = "jobs",
    params(("id" = Uuid, Path, description = "The job's id.")),
    responses((status = NO_CONTENT, description = "Forgotten."))
)]
async fn delete_dead_job(
    State(use_cases): State<JobsUseCases>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    use_cases.delete_dead_job.execute(&actor, id).await?;
    Ok(StatusCode::NO_CONTENT)
}
