//! The wire types, shared by REST and GraphQL so the two APIs stay identical.

use async_graphql::{InputObject, SimpleObject};
use features_application::{FeatureView, RolloutVersion, RolloutView, UpdateFeatureInput};
use kernel::AppError;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;
use web::DateTime;

/// A feature that an admin turns on and off, and who it is on for.
#[derive(Debug, Clone, Serialize, SimpleObject, ToSchema)]
#[serde(rename_all = "camelCase")]
#[graphql(name = "Feature")]
pub struct FeatureDto {
    /// `<module>:<Feature>`: `orders:Reorder`.
    pub name: String,
    /// What turning it on changes.
    pub description: String,
    /// Whether it stays: it turns an optional part of the server on and off,
    /// for as long as the server has that part. Any other is being released,
    /// and goes once it is on for everyone.
    pub lasting: bool,
    /// Whether it is on for everyone or for no one, since it turns on what
    /// the server does by itself: `percent` and `users` are refused
    /// (`features.all_or_nothing`, 422).
    pub all_or_nothing: bool,
    pub rollout: RolloutDto,
    /// When its rollout was last set. Null if it never was: it is off.
    pub updated_at: Option<DateTime>,
    /// Who set it: a user's or a service account's id. Null if no one has,
    /// or if the system did.
    pub updated_by: Option<Uuid>,
    /// The version of its rollout. Send it back unchanged, as
    /// `expectedVersion`, with a change decided on this answer, so that the
    /// change is refused if the rollout changed since. Opaque: never read
    /// or build one. Null if its rollout was never set: a change decided on
    /// this answer then has none to send, and replaces whatever is set by
    /// the time it is saved.
    pub version: Option<String>,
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
///
/// With `expectedVersion`, the change is saved only while the rollout is
/// still at that version, so that it undoes no change made since
/// (ADR 0083).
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
    /// The `version` of the feature that this change was decided on, as an
    /// answer gave it. The change is then saved only while the rollout is
    /// still at that version. Once anyone has changed it since, an admin or
    /// the erasure of a deleted user, it is refused with
    /// `features.changed_concurrently` (409; `CONFLICT` over GraphQL), and
    /// nothing changes: read the feature again, and decide again. Left
    /// out or null, the change replaces the rollout, whatever it is now.
    pub expected_version: Option<String>,
}

impl From<FeatureView> for FeatureDto {
    fn from(feature: FeatureView) -> Self {
        Self {
            name: feature.name,
            description: feature.description,
            lasting: feature.lasting,
            all_or_nothing: feature.all_or_nothing,
            rollout: feature.rollout.into(),
            updated_at: feature.updated_at.map(Into::into),
            updated_by: feature.updated_by,
            version: feature
                .updated_at
                .map(|at| RolloutVersion::of(at).to_string()),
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

/// Fails with `features.invalid_version` (422) when `expectedVersion` is
/// not written as an answer writes a version.
impl TryFrom<RolloutRequest> for UpdateFeatureInput {
    type Error = AppError;

    fn try_from(request: RolloutRequest) -> Result<Self, AppError> {
        let expected_updated_at = request
            .expected_version
            .as_deref()
            .map(RolloutVersion::parse)
            .transpose()?
            .map(RolloutVersion::updated_at);
        Ok(Self {
            everyone: request.everyone,
            percent: request.percent,
            users: request.users,
            expected_updated_at,
        })
    }
}
