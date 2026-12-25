//! What a stored role or policy records of the built-ins that wrote it.
//!
//! The built-in policies that a module has in one build are one revision of
//! them, a number that the module declares and raises whenever one of them
//! changes ([`ModuleAccess::revision`](kernel::ModuleAccess::revision)); the access
//! module's is that of the built-in roles too. Each built-in records the
//! revision that last wrote it, so that an older build, during a rollout or
//! after a rollback, leaves alone what a newer one wrote (ADR 0040).

/// What bringing a stored role or policy in step with one revision of the
/// built-ins changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Synced {
    /// Nothing: it is as this revision ships it.
    Unchanged,
    /// Only the revision it records: an older one, or a build before
    /// revisions were recorded, wrote what this revision ships too.
    Stamped,
    /// What it says: its description, its document, or whether it is built
    /// in.
    Changed,
    /// Nothing: a later revision wrote it, and an older one leaves it as it
    /// is.
    Newer,
}

impl Synced {
    /// Whether the role or policy must be saved.
    pub fn needs_saving(self) -> bool {
        matches!(self, Self::Stamped | Self::Changed)
    }
}

/// Whether a role or policy that records `stored` was written by a later
/// revision than `revision`. One that records none was written before
/// revisions were recorded, or by an admin.
pub(crate) fn is_newer(stored: Option<u32>, revision: u32) -> bool {
    stored.is_some_and(|stored| stored > revision)
}
