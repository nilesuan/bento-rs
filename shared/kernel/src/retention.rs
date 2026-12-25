//! The port through which the server deletes what a module keeps for a
//! while only.
//!
//! A module that keeps rows past their use, such as links that expire,
//! implements [`Sweep`] in its application layer, and its wiring lists it.
//! The server's sweeper runs each on a timer (ADR 0039).

use async_trait::async_trait;

use crate::AppError;

/// Deletes the rows of one kind that a module has kept for as long as it
/// should.
///
/// Each instance of the server runs it, once an hour and as it starts, so
/// several may run it at once: it takes rows that no other holds, as
/// `FOR UPDATE SKIP LOCKED` does. One call deletes one batch of a bounded
/// size, so that no statement holds its locks for long. Only the system
/// runs it, so it takes no actor (ADR 0033). A call that fails is logged,
/// and the next hour's tries again. So is one that takes longer than a
/// minute, which is stopped at the `.await` that it has reached.
#[async_trait]
pub trait Sweep: Send + Sync {
    /// Deletes a batch, and tells whether there may be more to delete.
    async fn sweep(&self) -> Result<SweptBatch, AppError>;
}

/// What one call of [`Sweep::sweep`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SweptBatch {
    /// How many rows it deleted.
    pub deleted: u64,
    /// Whether it deleted as many as a batch may hold: the sweeper then
    /// asks for another at once.
    pub full: bool,
}

impl SweptBatch {
    /// The batch that deleted `deleted` rows, of `limit` at most.
    pub fn new(deleted: u64, limit: u32) -> Self {
        Self {
            deleted,
            full: deleted >= u64::from(limit),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_batch_is_full_once_it_deleted_as_many_rows_as_it_may() {
        assert!(!SweptBatch::new(0, 100).full);
        assert!(!SweptBatch::new(99, 100).full);
        assert!(SweptBatch::new(100, 100).full);
    }
}
