use audit_application::AuditUseCases;
use axum::extract::State;
use utoipa_axum::{router::OpenApiRouter, routes};
use web::{ApiResult, ChangeDto, ChangeQuery, CurrentActor, Json, PageDto, Query};

/// The audit REST route, mounted by `framework`:
///
/// - `GET /api/v1/audit/changes?actor&principal&resource&limit&after&before`
///   who changed what in every module that records changes, and when: one
///   list, the newest first, a page at a time (`audit:ListChanges`, which
///   the built-in `AdministratorAccess` policy allows admins)
///
/// Each route is registered with its entry in the OpenAPI document
/// (`routes!`), from its `#[utoipa::path]` (ADR 0078).
pub fn router(use_cases: AuditUseCases) -> OpenApiRouter {
    OpenApiRouter::default()
        .routes(routes!(list_changes))
        .with_state(use_cases)
}

/// A page of the changes that every module records.
///
/// Who changed what, and when: one list, the newest first
/// (`audit:ListChanges`, which the built-in `AdministratorAccess` policy
/// allows admins).
#[utoipa::path(
    get,
    path = "/api/v1/audit/changes",
    tag = "audit",
    params(ChangeQuery),
    responses((status = OK, description = "A page of changes.", body = PageDto<ChangeDto>))
)]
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
