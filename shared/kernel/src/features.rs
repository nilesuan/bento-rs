//! The feature-flag port every module uses.
//!
//! A feature that is being released is declared by its module as a
//! [`Feature`] (`orders:Reorder`), and the module's use cases ask
//! [`FeatureFlags`] whether it is on for the caller. The features module
//! implements the port: admins turn a feature on for some users, a share of
//! them or everyone, while the server runs.
//!
//! Every feature is off until someone turns it on. It is off for anyone its
//! rollout does not include, off when its rollout cannot be read, and off
//! in tests that do not turn it on.

use std::fmt;

use async_trait::async_trait;

use crate::{Actor, AppError};

/// A feature that can be turned on and off while the server runs, named
/// `<module>:<Feature>` like an action: `orders:Reorder`. Its module
/// declares it in `domain/src/features.rs` and lists it in `FEATURES`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Feature {
    name: &'static str,
    description: &'static str,
}

impl Feature {
    pub const fn new(name: &'static str, description: &'static str) -> Self {
        Self { name, description }
    }

    pub const fn name(self) -> &'static str {
        self.name
    }

    /// What turning it on changes, for whoever decides to.
    pub const fn description(self) -> &'static str {
        self.description
    }
}

impl fmt::Display for Feature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name)
    }
}

/// Says whether a feature is on for a caller. The features module
/// implements it; `framework` gives the implementation to every module.
///
/// Implementations must answer off unless the feature was turned on for the
/// caller: off for a feature they do not know, and off when they cannot
/// tell, such as when the database does not answer. A failure never turns
/// a feature on, and never fails the request.
#[async_trait]
pub trait FeatureFlags: Send + Sync {
    /// Whether `feature` is on for `actor`.
    async fn is_on(&self, actor: &Actor, feature: Feature) -> bool;

    /// Whether `feature` is on for anyone at all, for a step that comes
    /// before its caller has signed in, such as a page that asks them to: a
    /// rollout may include them, and nobody knows yet. The step that learns
    /// who they are then asks for them, with [`require`](Self::require).
    async fn is_on_for_anyone(&self, feature: Feature) -> bool;

    /// Succeeds if `feature` is on for `actor`. Otherwise fails with
    /// `feature.unavailable` (404): to callers it is off for, the feature
    /// does not exist. A use case that exists only behind a feature calls
    /// this before anything else.
    async fn require(&self, actor: &Actor, feature: Feature) -> Result<(), AppError> {
        available(self.is_on(actor, feature).await)
    }

    /// As [`require`](Self::require), if `feature` is on [for anyone at
    /// all](Self::is_on_for_anyone).
    async fn require_for_anyone(&self, feature: Feature) -> Result<(), AppError> {
        available(self.is_on_for_anyone(feature).await)
    }
}

fn available(on: bool) -> Result<(), AppError> {
    if on {
        Ok(())
    } else {
        Err(AppError::not_found(
            "feature.unavailable",
            "this feature is not available",
        ))
    }
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::*;
    use crate::ErrorKind;

    const REORDER: Feature = Feature::new("orders:Reorder", "Place an order again.");

    /// On for one user, if any.
    struct OnFor(Option<Uuid>);

    #[async_trait]
    impl FeatureFlags for OnFor {
        async fn is_on(&self, actor: &Actor, _: Feature) -> bool {
            self.0.is_some_and(|user| actor.is(user))
        }

        async fn is_on_for_anyone(&self, _: Feature) -> bool {
            self.0.is_some()
        }
    }

    #[tokio::test]
    async fn a_feature_that_is_off_does_not_exist_for_the_caller() {
        let ada = Uuid::now_v7();
        let flags = OnFor(Some(ada));

        assert!(flags.require(&Actor::user(ada), REORDER).await.is_ok());
        for caller in [
            Actor::user(Uuid::now_v7()),
            Actor::anonymous(),
            Actor::system(),
        ] {
            let err = flags.require(&caller, REORDER).await.unwrap_err();
            assert_eq!(err.kind(), ErrorKind::NotFound);
            assert_eq!(err.code(), "feature.unavailable");
        }
    }

    #[tokio::test]
    async fn before_anyone_has_signed_in_a_feature_exists_if_it_is_on_for_someone() {
        let for_ada = OnFor(Some(Uuid::now_v7()));
        assert!(for_ada.require_for_anyone(REORDER).await.is_ok());

        let err = OnFor(None).require_for_anyone(REORDER).await.unwrap_err();

        assert_eq!(err.kind(), ErrorKind::NotFound);
        assert_eq!(err.code(), "feature.unavailable");
    }

    #[test]
    fn a_feature_shows_as_its_name() {
        assert_eq!(REORDER.to_string(), "orders:Reorder");
        assert_eq!(REORDER.name(), "orders:Reorder");
        assert_eq!(REORDER.description(), "Place an order again.");
    }
}
