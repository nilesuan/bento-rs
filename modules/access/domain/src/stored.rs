use async_trait::async_trait;
use kernel::AppError;
use uuid::Uuid;

use crate::PolicyDocument;

/// What is stored about who holds what, whether it counts or not: for an
/// operator who looks at it. Never decide from it: that is
/// [`PolicySource`](crate::PolicySource)'s, which gives what counts alone.
///
/// Implemented in `access-infrastructure` (Postgres and in-memory); every
/// implementation must behave the same. Names are as they are stored, which
/// nobody has checked, so a name may be no valid one.
#[async_trait]
pub trait StoredGrants: Send + Sync {
    /// Every policy, role and group, each kind in the order of its names.
    async fn all(&self) -> Result<Stored, AppError>;

    /// Every principal, in the order of their ids, that was given one of the
    /// roles, groups or policies with these ids itself, with all that it was
    /// given.
    async fn holders(
        &self,
        roles: &[Uuid],
        groups: &[Uuid],
        policies: &[Uuid],
    ) -> Result<Vec<Holds>, AppError>;
}

/// The policies, roles and groups that are stored.
#[derive(Debug, Clone, Default)]
pub struct Stored {
    pub policies: Vec<StoredPolicy>,
    pub roles: Vec<Holds>,
    pub groups: Vec<Holds>,
}

#[derive(Debug, Clone)]
pub struct StoredPolicy {
    pub id: Uuid,
    pub name: String,
    /// None if what is stored is no policy document: whoever has the policy
    /// then gets an error for every request.
    pub document: Option<PolicyDocument>,
    pub standing: Standing,
}

/// A role, a group or a principal, with the ids of what it was given: a role
/// has policies, a group roles and policies, a principal all three.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Holds {
    pub id: Uuid,
    /// Empty for a principal, whose name another module keeps.
    pub name: String,
    pub roles: Vec<Uuid>,
    pub groups: Vec<Uuid>,
    pub policies: Vec<Uuid>,
    pub standing: Standing,
}

/// Whether a stored row counts (ADR 0182).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Standing {
    /// It counts, and as far as the server looks nothing is wrong with it: it
    /// is signed, or nothing needs to be.
    Counts,
    /// It counts, but nothing shows that the module wrote it, and it will not
    /// count once the server asks for signatures. This says why.
    NotSigned(String),
    /// It does not count, for this reason: whoever holds it gets an error for
    /// every request.
    DoesNotCount(String),
}
