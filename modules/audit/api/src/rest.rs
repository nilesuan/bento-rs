use audit_application::AuditUseCases;
use axum::{Router, extract::State, routing::get};
use web::{ApiResult, ChangeDto, ChangeQuery, CurrentActor, Json, PageDto, Query};

/// The audit REST route, mounted by `server`:
///
/// - `GET /api/v1/audit/changes?actor&principal&resource&limit&after&before`
///   who changed what in every module that records changes, and when: one
///   list, the newest first, a page at a time (`audit:ListChanges`, which
///   the built-in `AdministratorAccess` policy allows admins)
pub fn router(use_cases: AuditUseCases) -> Router {
    Router::new()
        .route("/api/v1/audit/changes", get(list_changes))
        .with_state(use_cases)
}

async fn list_changes(
    State(use_cases): State<AuditUseCases>,
    CurrentActor(actor): CurrentActor,
    Query(query): Query<ChangeQuery>,
) -> ApiResult<Json<PageDto<ChangeDto>>> {
    let changes = use_cases
        .list_changes
        .execute(&actor, &query.filter(), query.page()?)
        .await?;
    Ok(Json(PageDto::new(changes)))
}
