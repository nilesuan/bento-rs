//! The jobs the users module queues (`kernel::Jobs`), and runs with its
//! handlers in `users-application`. See `kernel::JobKind`.

use kernel::JobKind;

/// Erases what every module holds about a user who was deleted, through
/// each module's `kernel::UserEraser`: a first pass at once, which queues
/// the last, to run once what was running when the account went has
/// ended (ADR 0042). The account is gone already, so the job is all that
/// is left to finish the erasure: each pass is tried 20 times rather than
/// 10, waiting longer each time, which outlasts an outage of six to twelve
/// hours rather than one or two, and if it dies all the same, it waits for
/// an admin however long that takes, never swept with old dead jobs.
pub const ERASE_USER_DATA: JobKind = JobKind::new("users:EraseUserData")
    .with_max_attempts(20)
    .never_swept();

/// Every kind of job the module runs, for `framework` to collect.
pub const JOBS: &[JobKind] = &[ERASE_USER_DATA];
