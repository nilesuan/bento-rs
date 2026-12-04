//! Features transport adapters: REST routes ([`router`]) and the features
//! part of the GraphQL schema ([`FeaturesQuery`], [`FeaturesMutation`]).

mod dto;
mod graphql;
mod rest;

pub use dto::{FeatureDto, RolloutDto, RolloutRequest};
pub use graphql::{FeaturesMutation, FeaturesQuery};
pub use rest::router;
