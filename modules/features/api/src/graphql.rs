use async_graphql::{Context, Object, Result};
use features_application::FeaturesUseCases;
use web::{graphql_actor, graphql_error};

use crate::dto::{FeatureDto, RolloutRequest};

/// The features fields of the GraphQL `Query` root.
pub struct FeaturesQuery {
    use_cases: FeaturesUseCases,
}

impl FeaturesQuery {
    pub fn new(use_cases: FeaturesUseCases) -> Self {
        Self { use_cases }
    }
}

#[Object]
impl FeaturesQuery {
    /// Every feature that is being released, by name, and who it is on
    /// for. Needs `features:ListFeatures`.
    async fn features(&self, ctx: &Context<'_>) -> Result<Vec<FeatureDto>> {
        let features = self
            .use_cases
            .list_features
            .execute(graphql_actor(ctx))
            .await
            .map_err(graphql_error)?;
        Ok(features.into_iter().map(FeatureDto::from).collect())
    }

    /// The names of the features that are on for you, by name. Every caller
    /// may ask, signed in or not.
    async fn enabled_features(&self, ctx: &Context<'_>) -> Result<Vec<String>> {
        self.use_cases
            .list_enabled_features
            .execute(graphql_actor(ctx))
            .await
            .map_err(graphql_error)
    }
}

/// The features fields of the GraphQL `Mutation` root.
pub struct FeaturesMutation {
    use_cases: FeaturesUseCases,
}

impl FeaturesMutation {
    pub fn new(use_cases: FeaturesUseCases) -> Self {
        Self { use_cases }
    }
}

#[Object]
impl FeaturesMutation {
    /// Sets who a feature is on for, replacing what it was: an empty
    /// rollout turns it off. Needs `features:UpdateFeature`. Applies from
    /// the next request. Given the `expectedVersion` that an answer gave,
    /// it sets the rollout only if it is still at that version; otherwise
    /// it fails with `features.changed_concurrently` (`CONFLICT`), and
    /// changes nothing.
    async fn update_feature(
        &self,
        ctx: &Context<'_>,
        name: String,
        rollout: RolloutRequest,
    ) -> Result<FeatureDto> {
        let input = rollout.try_into().map_err(graphql_error)?;
        let feature = self
            .use_cases
            .update_feature
            .execute(graphql_actor(ctx), &name, input)
            .await
            .map_err(graphql_error)?;
        Ok(feature.into())
    }
}
