//! Test doubles for the kernel's ports. Enabled by the `testing` feature,
//! which crates turn on in their `[dev-dependencies]` only:
//!
//! ```toml
//! [dev-dependencies]
//! kernel = { workspace = true, features = ["testing"] }
//! ```

use std::sync::{Mutex, PoisonError};

use async_trait::async_trait;

use uuid::Uuid;

use crate::{
    AccessRequest, Actor, AppError, Authorizer, Decision, ErasedUser, Feature, FeatureFlags, Jobs,
    NewJob, UserEraser,
};

type Rule = Box<dyn Fn(&Actor, &AccessRequest) -> bool + Send + Sync>;

/// An [`Authorizer`] for use-case tests: it allows what its rule allows (and
/// the system everything), and records every request it is asked about.
///
/// Use-case tests check that the use case asks the right question and acts
/// on each answer. What the real policies allow is tested in the access
/// module and end to end.
pub struct FakeAuthorizer {
    rule: Rule,
    asked: Mutex<Vec<AccessRequest>>,
}

impl FakeAuthorizer {
    /// Allows whatever `rule` returns true for.
    pub fn allowing(rule: impl Fn(&Actor, &AccessRequest) -> bool + Send + Sync + 'static) -> Self {
        Self {
            rule: Box::new(rule),
            asked: Mutex::default(),
        }
    }

    pub fn allow_all() -> Self {
        Self::allowing(|_, _| true)
    }

    pub fn deny_all() -> Self {
        Self::allowing(|_, _| false)
    }

    /// Every request asked about so far, oldest first.
    pub fn asked(&self) -> Vec<AccessRequest> {
        self.asked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

#[async_trait]
impl Authorizer for FakeAuthorizer {
    async fn decide(&self, actor: &Actor, request: &AccessRequest) -> Result<Decision, AppError> {
        self.asked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(request.clone());
        Ok(if actor.is_system() || (self.rule)(actor, request) {
            Decision::Allow
        } else {
            Decision::ImplicitDeny
        })
    }
}

/// [`FeatureFlags`] for use-case tests: every feature is off, as it is until
/// someone turns it on, except those given to [`FakeFeatures::on`], which
/// are on for everyone.
///
/// Test a use case behind a feature both ways: what callers get while it is
/// off, and what it does when it is on. Who a rollout includes is tested in
/// the features module.
#[derive(Debug, Default)]
pub struct FakeFeatures {
    on: Vec<Feature>,
}

impl FakeFeatures {
    /// Every feature off.
    pub fn off() -> Self {
        Self::default()
    }

    /// `features` on for everyone; every other one off.
    pub fn on(features: &[Feature]) -> Self {
        Self {
            on: features.to_vec(),
        }
    }
}

#[async_trait]
impl FeatureFlags for FakeFeatures {
    async fn is_on(&self, _: &Actor, feature: Feature) -> bool {
        self.on.contains(&feature)
    }
}

/// A [`Jobs`] for use-case tests: it keeps the jobs it is given, and runs
/// none. Check what a use case queues with [`enqueued`](Self::enqueued),
/// and test each job's handler on its own. What the worker does with a job
/// is tested in the jobs module and end to end.
#[derive(Debug, Default)]
pub struct FakeJobs {
    enqueued: Mutex<Vec<NewJob>>,
    down: bool,
}

impl FakeJobs {
    /// Takes every job.
    pub fn new() -> Self {
        Self::default()
    }

    /// Fails to queue anything, as a queue that does not answer would.
    pub fn down() -> Self {
        Self {
            down: true,
            ..Self::default()
        }
    }

    /// Every job queued so far, oldest first.
    pub fn enqueued(&self) -> Vec<NewJob> {
        self.enqueued
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

#[async_trait]
impl Jobs for FakeJobs {
    async fn enqueue(&self, job: NewJob) -> Result<Uuid, AppError> {
        if self.down {
            return Err(AppError::internal("the queue does not answer"));
        }
        self.enqueued
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(job);
        Ok(Uuid::now_v7())
    }
}

/// A [`UserEraser`] for use-case tests: it records each user it is asked
/// to erase, and erases nothing. What each module's eraser erases is tested
/// in that module.
#[derive(Debug, Default)]
pub struct FakeUserEraser {
    erased: Mutex<Vec<ErasedUser>>,
    down: bool,
}

impl FakeUserEraser {
    /// Succeeds every time.
    pub fn new() -> Self {
        Self::default()
    }

    /// Fails every time, as a module whose store does not answer would. It
    /// still records each user it was asked to erase.
    pub fn down() -> Self {
        Self {
            down: true,
            ..Self::default()
        }
    }

    /// Every user it was asked to erase so far, oldest first, repeats
    /// included.
    pub fn erased(&self) -> Vec<ErasedUser> {
        self.erased
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

#[async_trait]
impl UserEraser for FakeUserEraser {
    async fn erase_user(&self, user: &ErasedUser) -> Result<(), AppError> {
        self.erased
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(user.clone());
        if self.down {
            return Err(AppError::internal("the store does not answer"));
        }
        Ok(())
    }
}

/// Runs a port's contract against each of its adapters, so that one can
/// replace another. Each check is an `async fn` that takes the port
/// (`users: &dyn UserRepository`) and panics when the adapter breaks the
/// contract. Each adapter becomes a module with one test per check, built
/// with the attributes and the constructor given:
///
/// ```ignore
/// kernel::contract_tests! {
///     checks: [stores_and_finds_users, lists_users_newest_first];
///
///     #[tokio::test]
///     in_memory() => InMemoryUserRepository::default();
///
///     #[sqlx::test(migrator = "users_infrastructure::MIGRATOR")]
///     #[ignore = "needs DATABASE_URL; run with --include-ignored"]
///     postgres(pool: PgPool) => PgUserRepository::new(pool);
/// }
/// ```
///
/// That makes four tests: `in_memory::stores_and_finds_users`,
/// `postgres::stores_and_finds_users`, and so on. A check added to the
/// list runs against every adapter. A constructor may `.await`, and the
/// temporaries it makes live until the check returns, so a guard such as
/// `tempfile::tempdir()` can be created inline.
#[macro_export]
macro_rules! contract_tests {
    (
        checks: $checks:tt;
        $(
            $(#[$attr:meta])+
            $adapter:ident($($arg:ident: $ty:ty),* $(,)?) => $make:expr;
        )+
    ) => {
        $(
            mod $adapter {
                // The checks and what the constructors name live in the
                // module that uses the macro; a constructor may use none of it.
                #[allow(unused_imports)]
                use super::*;

                $crate::contract_tests!(@checks $checks [$(#[$attr])+] [$($arg: $ty),*] [$make]);
            }
        )+
    };
    (@checks [$($check:ident),+ $(,)?] $attrs:tt $args:tt $make:tt) => {
        $( $crate::contract_tests!(@check $check $attrs $args $make); )+
    };
    (@check $check:ident [$(#[$attr:meta])+] [$($arg:ident: $ty:ty),*] [$make:expr]) => {
        $(#[$attr])+
        async fn $check($($arg: $ty),*) {
            // One statement, so the temporaries of `$make` outlive the check.
            super::$check(&$make).await;
        }
    };
}
