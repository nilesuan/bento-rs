//! Test doubles for the kernel's ports. Enabled by the `testing` feature,
//! which crates turn on in their `[dev-dependencies]` only:
//!
//! ```toml
//! [dev-dependencies]
//! kernel = { workspace = true, features = ["testing"] }
//! ```

use std::sync::{Mutex, PoisonError};

use async_trait::async_trait;

use crate::{AccessRequest, Actor, AppError, Authorizer, Decision};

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
