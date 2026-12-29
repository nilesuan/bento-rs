//! The jobs the files module queues (`kernel::Jobs`), and runs with its
//! handlers in `files-application`. See `kernel::JobKind`.

use kernel::JobKind;

/// Removes the content of a deleted file. The record is gone already, so
/// the content is only space that no file uses: the job is tried again,
/// waiting longer each time, until the store takes it away.
pub const DELETE_CONTENT: JobKind = JobKind::new("files:DeleteContent");

/// Deletes the next files of an owner who was deleted, 100 at a time, once
/// the erasure of their data has deleted the first ones (ADR 0042), and
/// queues itself again while any are left: those created at or before the
/// time its payload carries, `{"ownerId": …, "until": …}`, the time until
/// which the pass of the erasure that queued it erases. While the module is
/// off, it deletes the first ones too, and its payload also holds
/// `"storeFound": true` (ADR 0170). A copy of it that
/// runs late, once the same identity has made its account again under the
/// same id, deletes none of the new account's files (ADR 0094), but where
/// it is the rest of an [`ERASE_OWNER_FILES`] job that was itself queued
/// after that (ADR 0142). It is all that is left to delete those files, so
/// if it dies, it waits for an admin however long that takes, never swept
/// with old dead jobs.
pub const ERASE_OWNER_FILES_UNTIL: JobKind =
    JobKind::new("files:EraseOwnerFilesUntil").never_swept();

/// What [`ERASE_OWNER_FILES_UNTIL`] does, as the releases before 0.3.0
/// queued it, and 0.3.0 the next of one that it ran: its payload is the
/// owner's id alone. Nothing queues it any more, and one that waits still
/// runs, since it is all that is left to delete those files: it deletes the
/// ones created until it was queued (ADR 0142). Its payload could not take
/// the time instead: a worker of a release before 0.3.0 passes a job of a
/// kind it does not know over (ADR 0040), but would kill one whose payload
/// it could not read. Never swept either.
pub const ERASE_OWNER_FILES: JobKind = JobKind::new("files:EraseOwnerFiles").never_swept();

/// A page of the daily sweep of the contents that no file record names
/// (ADR 0164, ADR 0190): it lists the next 1,000 contents in the store and
/// counts them. On the pass that follows a count, while
/// [`SWEEP_UNUSED_CONTENT`] is on, it also removes the unused ones, 100 at
/// most. It then queues itself again for the rest. Its payload carries the
/// day of its pass, how many the count found on the pass that removes, the
/// last key that the pass looked at, and what the pass has counted so far.
/// The sweeper queues the first page of each day's count, for 00:00 UTC.
/// One that dies ends that day's pass: the next day's starts over.
///
/// [`SWEEP_UNUSED_CONTENT`]: crate::features::SWEEP_UNUSED_CONTENT
pub const SWEEP_UNUSED_CONTENT: JobKind = JobKind::new("files:SweepUnusedContent");

/// Every kind of job the module runs, for `framework` to collect.
pub const JOBS: &[JobKind] = &[
    DELETE_CONTENT,
    ERASE_OWNER_FILES_UNTIL,
    ERASE_OWNER_FILES,
    SWEEP_UNUSED_CONTENT,
];
