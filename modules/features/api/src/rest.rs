use axum::extract::State;
use features_application::FeaturesUseCases;
use utoipa_axum::{router::OpenApiRouter, routes};
use web::{ApiResult, CurrentActor, Json, Path};

use crate::dto::{FeatureDto, RolloutRequest};

/// The features REST routes, mounted by `framework`. Each needs the action in
/// brackets.
///
/// - `GET /api/v1/features` lists every feature and who it is on for
///   (`features:ListFeatures`)
/// - `PUT /api/v1/features/{name}` sets who a feature is on for, replacing
///   what it was; `{}` turns it off (`features:UpdateFeature`). Given the
///   `expectedVersion` that an answer gave, it sets the rollout only if it
///   is still at that version; otherwise it answers 409
///   `features.changed_concurrently`, and changes nothing
/// - `GET /api/v1/features/enabled` lists the names of the features that
///   are on for the caller (`features:ListEnabledFeatures`, which every
///   caller has through `FeaturesSelfService`)
///
/// Each route is registered with its entry in the OpenAPI document
/// (`routes!`), from its `#[utoipa::path]` (ADR 0078).
pub fn router(use_cases: FeaturesUseCases) -> OpenApiRouter {
    OpenApiRouter::default()
        .routes(routes!(list_features))
        .routes(routes!(list_enabled_features))
        .routes(routes!(update_feature))
        .with_state(use_cases)
}

/// Every feature, and who it is on for.
///
/// `features:ListFeatures`.
#[utoipa::path(
    get,
    path = "/api/v1/features",
    tag = "features",
    responses((status = OK, description = "Every feature.", body = Vec<FeatureDto>))
)]
async fn list_features(
    State(use_cases): State<FeaturesUseCases>,
    CurrentActor(actor): CurrentActor,
) -> ApiResult<Json<Vec<FeatureDto>>> {
    let features = use_cases.list_features.execute(&actor).await?;
    Ok(Json(features.into_iter().map(FeatureDto::from).collect()))
}

/// Sets who a feature is on for.
///
/// Replaces what it was; `{}` turns it off (`features:UpdateFeature`).
#[utoipa::path(
    put,
    path = "/api/v1/features/{name}",
    tag = "features",
    params(("name" = String, Path, description = "The feature: `<module>:<Feature>`, such as `orders:Reorder`.")),
    responses((status = OK, description = "The feature, with its new rollout.", body = FeatureDto))
)]
async fn update_feature(
    State(use_cases): State<FeaturesUseCases>,
    CurrentActor(actor): CurrentActor,
    Path(name): Path<String>,
    Json(request): Json<RolloutRequest>,
) -> ApiResult<Json<FeatureDto>> {
    let feature = use_cases
        .update_feature
        .execute(&actor, &name, request.try_into()?)
        .await?;
    Ok(Json(feature.into()))
}

/// The features that are on for the caller.
///
/// Their names (`features:ListEnabledFeatures`, which every caller has
/// through `FeaturesSelfService`).
#[utoipa::path(
    get,
    path = "/api/v1/features/enabled",
    tag = "features",
    responses((status = OK, description = "The names of the features on for the caller.", body = Vec<String>))
)]
async fn list_enabled_features(
    State(use_cases): State<FeaturesUseCases>,
    CurrentActor(actor): CurrentActor,
) -> ApiResult<Json<Vec<String>>> {
    Ok(Json(use_cases.list_enabled_features.execute(&actor).await?))
}
