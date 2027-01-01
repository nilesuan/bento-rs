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
//!
//! Most features go once they are on for everyone. One that is an optional
//! part of its module, such as sending messages to another service, stays: it
//! is [`lasting`](Feature::lasting) (ADR 0171).

use std::fmt;

use async_trait::async_trait;

use crate::{Actor, AppError};

/// A feature that can be turned on and off while the server runs, named
/// `<module>:<Feature>` like an action: `orders:Reorder`. Its module
/// declares it in `domain/src/features.rs` and lists it in `FEATURES`.
///
/// Its declaration may say two more things, which the list of features shows:
///
/// ```
/// use kernel::Feature;
///
/// pub const SLACK: Feature = Feature::new("notifications:Slack", "Send alerts to Slack.")
///     .lasting()
///     .all_or_nothing();
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Feature {
    name: &'static str,
    description: &'static str,
    lasting: bool,
    all_or_nothing: bool,
    unlisted: bool,
}

impl Feature {
    /// A feature that is being released: to some users, a share of them, then
    /// everyone. Its flag and its checks are then deleted.
    pub const fn new(name: &'static str, description: &'static str) -> Self {
        Self {
            name,
            description,
            lasting: false,
            all_or_nothing: false,
            unlisted: false,
        }
    }

    /// The same, whose flag stays for as long as the part of the module that
    /// it turns on: some never want that part, or an admin has to be able to
    /// stop it at once.
    #[must_use]
    pub const fn lasting(self) -> Self {
        Self {
            lasting: true,
            ..self
        }
    }

    /// The same, on for everyone or for no one. For what the system does, as
    /// in a job: a rollout to some users never includes the system, so the
    /// feature would look on and do nothing. Such a rollout is refused.
    #[must_use]
    pub const fn all_or_nothing(self) -> Self {
        Self {
            all_or_nothing: true,
            ..self
        }
    }

    /// The same, which no caller is told is on for them: the list of those,
    /// `GET /api/v1/features/enabled`, leaves it out. Who may list every
    /// feature still sees it. For what no client shows or hides, and no
    /// stranger needs to know, such as which webhooks there are (ADR 0227).
    #[must_use]
    pub const fn unlisted(self) -> Self {
        Self {
            unlisted: true,
            ..self
        }
    }

    pub const fn name(self) -> &'static str {
        self.name
    }

    /// What turning it on changes, for whoever decides to.
    pub const fn description(self) -> &'static str {
        self.description
    }

    /// Whether its flag stays: see [`lasting`](Self::lasting).
    pub const fn is_lasting(self) -> bool {
        self.lasting
    }

    /// Whether it is on for everyone or for no one: see
    /// [`all_or_nothing`](Self::all_or_nothing).
    pub const fn is_all_or_nothing(self) -> bool {
        self.all_or_nothing
    }

    /// Whether callers are not told that it is on for them: see
    /// [`unlisted`](Self::unlisted).
    pub const fn is_unlisted(self) -> bool {
        self.unlisted
    }

    /// What a caller is told of any feature that is off for them, as of one
    /// that no module declares: `feature.unavailable` (404). Use
    /// [`FeatureFlags::require`], unless a name that a caller sent has to be
    /// a feature's first, or the feature needs more than its flag.
    pub fn unavailable() -> AppError {
        AppError::not_found("feature.unavailable", "this feature is not available")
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
///
/// Work that waits in a queue asks twice: [`may_be_on`](Self::may_be_on) says
/// whether to queue it, and [`still_on`](Self::still_on), at its turn,
/// whether to do it. Both tell off from a rollout that cannot be read, since
/// a job can be tried again. So does [`check`](Self::check), for a request
/// whose sender tries again when it gets an error.
#[async_trait]
pub trait FeatureFlags: Send + Sync {
    /// Whether `feature` is on for `actor`.
    async fn is_on(&self, actor: &Actor, feature: Feature) -> bool;

    /// Whether `feature` is on for anyone at all, for a step that comes
    /// before its caller has signed in, such as a page that asks them to: a
    /// rollout may include them, and nobody knows yet. The step that learns
    /// who they are then asks for them, with [`require`](Self::require).
    async fn is_on_for_anyone(&self, feature: Feature) -> bool;

    /// Whether `feature` is on for `actor`, as [`is_on`](Self::is_on) says
    /// it, but failing when it cannot tell.
    async fn check(&self, actor: &Actor, feature: Feature) -> Result<bool, AppError>;

    /// Whether to queue work for `feature`: unless it is off for `actor`.
    /// Where nothing can tell, the work is queued, since its job asks again.
    /// The rest of the request goes on either way.
    async fn may_be_on(&self, actor: &Actor, feature: Feature) -> bool {
        match self.check(actor, feature).await {
            Ok(on) => on,
            Err(err) => {
                tracing::warn!(
                    feature = feature.name(),
                    error = ?err,
                    "nothing can tell whether the feature is on, so work for it is queued, and \
                     asks again at its turn"
                );
                true
            }
        }
    }

    /// Whether the job of such work is to do it. If the feature was turned
    /// off since, the work is dropped, which this logs: the job ends, and
    /// does nothing. Turned on again, the feature does not bring it back.
    ///
    /// ```
    /// # use kernel::{Actor, AppError, Feature, FeatureFlags};
    /// # const SLACK: Feature = Feature::new("notifications:Slack", "Send alerts to Slack.");
    /// # async fn handle(features: &dyn FeatureFlags) -> Result<(), AppError> {
    /// if !features.still_on(&Actor::system(), SLACK).await? {
    ///     return Ok(());
    /// }
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// When it cannot tell, the job fails, as for any other fault, and is
    /// tried again. Where the feature's whole module is off in this process,
    /// another may have it on: this fails, and the job is left to that one.
    /// So a handler returns the error as it is.
    async fn still_on(&self, actor: &Actor, feature: Feature) -> Result<bool, AppError> {
        let on = self.check(actor, feature).await?;
        if !on {
            tracing::info!(
                feature = feature.name(),
                "the feature is off by the turn of this work, which is dropped"
            );
        }
        Ok(on)
    }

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
        Err(Feature::unavailable())
    }
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::*;
    use crate::ErrorKind;

    const REORDER: Feature = Feature::new("orders:Reorder", "Place an order again.");

    /// On for one user, if any. Nobody can tell for a service account.
    struct OnFor(Option<Uuid>);

    #[async_trait]
    impl FeatureFlags for OnFor {
        async fn is_on(&self, actor: &Actor, _: Feature) -> bool {
            self.0.is_some_and(|user| actor.is(user))
        }

        async fn is_on_for_anyone(&self, _: Feature) -> bool {
            self.0.is_some()
        }

        async fn check(&self, actor: &Actor, feature: Feature) -> Result<bool, AppError> {
            if actor.service_account_id().is_some() {
                return Err(AppError::internal("the database does not answer"));
            }
            Ok(self.is_on(actor, feature).await)
        }
    }

    #[test]
    fn a_feature_goes_may_be_on_for_some_and_is_listed_unless_its_declaration_says_otherwise() {
        const LASTING: Feature = REORDER.lasting();
        const ALL: Feature = REORDER.all_or_nothing().unlisted().lasting();

        let says = |feature: Feature| {
            (
                feature.is_lasting(),
                feature.is_all_or_nothing(),
                feature.is_unlisted(),
            )
        };

        assert_eq!(says(REORDER), (false, false, false));
        assert_eq!(says(LASTING), (true, false, false));
        assert_eq!(says(REORDER.all_or_nothing()), (false, true, false));
        assert_eq!(says(REORDER.unlisted()), (false, false, true));
        assert_eq!(says(ALL), (true, true, true));
        assert_eq!(ALL.name(), REORDER.name());
        assert_eq!(ALL.description(), REORDER.description());
    }

    #[tokio::test]
    async fn work_is_queued_unless_its_feature_is_off_and_done_only_if_it_is_still_on() {
        let ada = Uuid::now_v7();
        let flags = OnFor(Some(ada));
        let nobody_can_tell = Actor::service_account(Uuid::now_v7());

        assert!(flags.may_be_on(&Actor::user(ada), REORDER).await);
        assert!(!flags.may_be_on(&Actor::system(), REORDER).await);
        assert!(flags.may_be_on(&nobody_can_tell, REORDER).await);

        let still_on = async |actor| flags.still_on(&actor, REORDER).await;
        assert!(still_on(Actor::user(ada)).await.unwrap());
        assert!(!still_on(Actor::system()).await.unwrap(), "dropped");
        let err = still_on(nobody_can_tell).await.unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Internal, "so it is tried again");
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
