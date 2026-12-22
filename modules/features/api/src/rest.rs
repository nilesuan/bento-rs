use axum::{
    Router,
    extract::State,
    routing::{get, put},
};
use features_application::FeaturesUseCases;
use web::{ApiResult, CurrentActor, Json, Path};

use crate::dto::{FeatureDto, RolloutRequest};

/// The features REST routes, mounted by `server`. Each needs the action in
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
pub fn router(use_cases: FeaturesUseCases) -> Router {
    Router::new()
        .route("/api/v1/features", get(list_features))
        .route("/api/v1/features/enabled", get(list_enabled_features))
        .route("/api/v1/features/{name}", put(update_feature))
        .with_state(use_cases)
}

async fn list_features(
    State(use_cases): State<FeaturesUseCases>,
    CurrentActor(actor): CurrentActor,
) -> ApiResult<Json<Vec<FeatureDto>>> {
    let features = use_cases.list_features.execute(&actor).await?;
    Ok(Json(features.into_iter().map(FeatureDto::from).collect()))
}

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

async fn list_enabled_features(
    State(use_cases): State<FeaturesUseCases>,
    CurrentActor(actor): CurrentActor,
) -> ApiResult<Json<Vec<String>>> {
    Ok(Json(use_cases.list_enabled_features.execute(&actor).await?))
}
