use std::fmt;

use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::{Email, UserName};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct UserId(Uuid);

impl UserId {
    /// A new, time-ordered (UUIDv7) id.
    pub fn generate() -> Self {
        Self(Uuid::now_v7())
    }

    pub fn from_uuid(id: Uuid) -> Self {
        Self(id)
    }

    pub fn as_uuid(self) -> Uuid {
        self.0
    }
}

impl fmt::Display for UserId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// A registered user.
///
/// The fields are private so that every `User` is valid. Create one with
/// [`User::register`]; repository adapters rebuild stored ones with
/// [`User::restore`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct User {
    id: UserId,
    email: Email,
    name: UserName,
    created_at: DateTime<Utc>,
}

impl User {
    pub fn register(email: Email, name: UserName, now: DateTime<Utc>) -> Self {
        Self::register_with_id(UserId::generate(), email, name, now)
    }

    /// Registers a user under an id the caller chose, such as one derived
    /// from an identity provider's user, instead of a new one.
    pub fn register_with_id(id: UserId, email: Email, name: UserName, now: DateTime<Utc>) -> Self {
        Self {
            id,
            email,
            name,
            created_at: now,
        }
    }

    /// Rebuilds a user from storage. For repository adapters only.
    pub fn restore(id: UserId, email: Email, name: UserName, created_at: DateTime<Utc>) -> Self {
        Self {
            id,
            email,
            name,
            created_at,
        }
    }

    pub fn id(&self) -> UserId {
        self.id
    }

    pub fn email(&self) -> &Email {
        &self.email
    }

    pub fn name(&self) -> &UserName {
        &self.name
    }

    pub fn created_at(&self) -> DateTime<Utc> {
        self.created_at
    }
}
