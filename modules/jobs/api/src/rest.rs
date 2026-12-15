use axum::{
    Router,
    extract::State,
    http::StatusCode,
    routing::{get, post},
};
use jobs_application::JobsUseCases;
use kernel::PageRequest;
use serde::Deserialize;
use uuid::Uuid;
use web::{ApiResult, CurrentActor, Json, PageDto, Path, Query};

use crate::dto::DeadJobDto;

/// The jobs REST routes, mounted by `server`. Each needs the action in
/// brackets. Only admins have them by default, through
/// `AdministratorAccess`: payloads can name people. Attach
/// `JobsReadOnlyAccess` or `JobsFullAccess` to a role to share them.
///
/// - `GET    /api/v1/jobs/dead?kind&limit&after&before` a page of dead jobs, newest first: all of them, or those of one kind (`jobs:ListDeadJobs`, then `jobs:ListDeadJobs` and `jobs:GetDeadJob` for each kind on the page: one refused refuses the page)
/// - `GET    /api/v1/jobs/dead/{id}` one dead job (`jobs:GetDeadJob`)
/// - `POST   /api/v1/jobs/dead/{id}/retry` queues it again, with all its tries ahead of it (`jobs:RetryDeadJob`, 202)
/// - `DELETE /api/v1/jobs/dead/{id}` forgets it without running it (`jobs:DeleteDeadJob`, 204)
pub fn router(use_cases: JobsUseCases) -> Router {
    Router::new()
        .route("/api/v1/jobs/dead", get(list_dead_jobs))
        .route(
            "/api/v1/jobs/dead/{id}",
            get(get_dead_job).delete(delete_dead_job),
        )
        .route("/api/v1/jobs/dead/{id}/retry", post(retry_dead_job))
        .with_state(use_cases)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListDeadJobsParams {
    kind: Option<String>,
    /// As sent, so that any value out of range is `page.invalid_limit`.
    limit: Option<String>,
    after: Option<String>,
    before: Option<String>,
}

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

async fn get_dead_job(
    State(use_cases): State<JobsUseCases>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<DeadJobDto>> {
    let job = use_cases.get_dead_job.execute(&actor, id).await?;
    Ok(Json(job.into()))
}

async fn retry_dead_job(
    State(use_cases): State<JobsUseCases>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    use_cases.retry_dead_job.execute(&actor, id).await?;
    Ok(StatusCode::ACCEPTED)
}

async fn delete_dead_job(
    State(use_cases): State<JobsUseCases>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    use_cases.delete_dead_job.execute(&actor, id).await?;
    Ok(StatusCode::NO_CONTENT)
}
