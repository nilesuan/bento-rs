//! The jobs the files module queues (`kernel::Jobs`), and runs with its
//! handlers in `files-application`. See `kernel::JobKind`.

use kernel::JobKind;

/// Removes the content of a deleted file. The record is gone already, so
/// the content is only space that no file uses: the job is tried again,
/// waiting longer each time, until the store takes it away.
pub const DELETE_CONTENT: JobKind = JobKind::new("files:DeleteContent");

/// Every kind of job the module runs, for `server` to collect.
pub const JOBS: &[JobKind] = &[DELETE_CONTENT];
