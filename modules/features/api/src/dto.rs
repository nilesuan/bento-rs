//! The wire types, shared by REST and GraphQL so the two APIs stay identical.

use async_graphql::{InputObject, SimpleObject};
use features_application::{FeatureView, RolloutView, UpdateFeatureInput};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;
use web::DateTime;

/// A feature that is being released, and who it is on for.
#[derive(Debug, Clone, Serialize, SimpleObject, ToSchema)]
#[serde(rename_all = "camelCase")]
#[graphql(name = "Feature")]
pub struct FeatureDto {
    /// `<module>:<Feature>`: `orders:Reorder`.
    pub name: String,
    /// What turning it on changes.
    pub description: String,
    pub rollout: RolloutDto,
    /// When its rollout was last set. Null if it never was: it is off.
    pub updated_at: Option<DateTime>,
    /// Who set it: a user's or a service account's id. Null if no one has,
    /// or if the system did.
    pub updated_by: Option<Uuid>,
}

/// Who a feature is on for: anyone that one of these includes. All empty
/// means no one, which is where every feature starts.
#[derive(Debug, Clone, Serialize, SimpleObject, ToSchema)]
#[serde(rename_all = "camelCase")]
#[graphql(name = "Rollout")]
pub struct RolloutDto {
    /// Every caller, signed in or not.
    pub everyone: bool,
    /// This share of signed-in users, from 0 to 100. Each user's place is
    /// fixed, so raising it only adds users.
    pub percent: u8,
    /// These signed-in users.
    pub users: Vec<Uuid>,
}

/// Body of `PUT /api/v1/features/{name}`, input of the `updateFeature`
/// mutation: who the feature is on for, replacing what it was. Fields left
/// out are empty, so `{}` turns the feature off.
///
/// Unknown fields are refused: since this replaces the whole rollout, a
/// misspelt `everyone` would otherwise turn the feature off.
#[derive(Debug, Clone, Default, Deserialize, InputObject, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[graphql(name = "RolloutInput")]
pub struct RolloutRequest {
    /// Every caller, signed in or not.
    #[serde(default)]
    #[graphql(default)]
    pub everyone: bool,
    /// This share of signed-in users, from 0 to 100.
    #[serde(default)]
    #[graphql(default)]
    pub percent: u8,
    /// These signed-in users, at most 1000.
    #[serde(default)]
    #[graphql(default)]
    pub users: Vec<Uuid>,
}

impl From<FeatureView> for FeatureDto {
    fn from(feature: FeatureView) -> Self {
        Self {
            name: feature.name,
            description: feature.description,
            rollout: feature.rollout.into(),
            updated_at: feature.updated_at.map(Into::into),
            updated_by: feature.updated_by,
        }
    }
}

impl From<RolloutView> for RolloutDto {
    fn from(rollout: RolloutView) -> Self {
        Self {
            everyone: rollout.everyone,
            percent: rollout.percent,
            users: rollout.users,
        }
    }
}

impl From<RolloutRequest> for UpdateFeatureInput {
    fn from(request: RolloutRequest) -> Self {
        Self {
            everyone: request.everyone,
            percent: request.percent,
            users: request.users,
        }
    }
}
