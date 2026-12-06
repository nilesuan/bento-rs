//! The jobs the files module queues (`kernel::Jobs`), and runs with its
//! handlers in `files-application`. See `kernel::JobKind`.

use kernel::JobKind;

/// Removes the content of a deleted file. The record is gone already, so
/// the content is only space that no file uses: the job is tried again,
/// waiting longer each time, until the store takes it away.
pub const DELETE_CONTENT: JobKind = JobKind::new("files:DeleteContent");

/// Deletes the next files of an owner who was deleted, 100 at a time, once
/// the erasure of their data has deleted the first ones (ADR 0042), and
/// queues itself again while any are left. Its payload is the owner's id.
/// It is all that is left to delete those files, so if it dies, it waits
/// for an admin however long that takes, never swept with old dead jobs.
pub const ERASE_OWNER_FILES: JobKind = JobKind::new("files:EraseOwnerFiles").never_swept();

/// Every kind of job the module runs, for `server` to collect.
pub const JOBS: &[JobKind] = &[DELETE_CONTENT, ERASE_OWNER_FILES];
