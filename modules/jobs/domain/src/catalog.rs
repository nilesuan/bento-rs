use std::time::Duration;

use kernel::{JobKind, Schedule};

/// The longest a try of any kind may take, the same whatever the queue:
/// SQS hides a message it hands out for 12 hours at most, and a claim
/// leases its jobs for the longest timeout and a little more. Work that
/// takes longer is split into jobs that each take less.
pub const LONGEST_TIMEOUT: Duration = Duration::from_secs(11 * 60 * 60);

/// Every kind of job the modules declare. Only these can be queued, so
/// that a typo fails where the job is queued, not later in the worker.
#[derive(Debug, Clone, Default)]
pub struct JobCatalog {
    /// By name.
    kinds: Vec<JobKind>,
    /// Those that this process neither queues nor runs
    /// ([`without`](Self::without)).
    elsewhere: Vec<JobKind>,
    /// The names of those that run on a schedule.
    scheduled: Vec<&'static str>,
}

impl JobCatalog {
    /// Fails when a name is not `<module>:<Job>`, such as
    /// `files:DeleteContent`, when two kinds share one, or when a kind's
    /// timeout is longer than [`LONGEST_TIMEOUT`].
    pub fn new(kinds: impl IntoIterator<Item = JobKind>) -> Result<Self, String> {
        let mut kinds: Vec<JobKind> = kinds.into_iter().collect();
        kinds.sort_by_key(|kind| kind.name());
        if let Some(kind) = kinds.iter().find(|kind| !is_name(kind.name())) {
            return Err(format!(
                "{:?} is not a job name: <module>:<Job>, such as files:DeleteContent",
                kind.name()
            ));
        }
        if let Some([kind, _]) = kinds
            .windows(2)
            .find(|pair| matches!(pair, [a, b] if a.name() == b.name()))
        {
            return Err(format!("the job {} is declared twice", kind.name()));
        }
        if let Some(kind) = kinds.iter().find(|kind| kind.timeout() > LONGEST_TIMEOUT) {
            return Err(format!(
                "a try of the job {} may take {:?}, more than the {:?} any queue leases a job for: \
                 split the work into shorter jobs",
                kind.name(),
                kind.timeout(),
                LONGEST_TIMEOUT
            ));
        }
        Ok(Self {
            kinds,
            elsewhere: Vec::new(),
            scheduled: Vec::new(),
        })
    }

    /// The same catalog, of whose kinds those of `schedules` run on one, in
    /// this process or another.
    pub fn with_schedules(mut self, schedules: impl IntoIterator<Item = Schedule>) -> Self {
        let names = schedules.into_iter().map(|schedule| schedule.kind().name());
        self.scheduled = names.collect();
        self
    }

    /// The same catalog, for a process that runs without the modules of
    /// `kinds`: another process may run them, so what this one does to
    /// everyone's dead jobs still goes by them
    /// ([`declares`](Self::declares), [`never_swept`](Self::never_swept)).
    pub fn without(mut self, kinds: impl IntoIterator<Item = JobKind>) -> Self {
        let elsewhere: Vec<JobKind> = kinds.into_iter().collect();
        self.kinds.retain(|kind| !elsewhere.contains(kind));
        self.elsewhere = elsewhere;
        self
    }

    /// Whether a module declares the kind named exactly `name`, whether or
    /// not this process runs it.
    pub fn declares(&self, name: &str) -> bool {
        self.every_kind().any(|kind| kind.name() == name)
    }

    /// The names of the kinds whose dead jobs wait for an admin however long
    /// that takes, whether or not this process runs them.
    pub fn never_swept(&self) -> impl Iterator<Item = &'static str> {
        self.every_kind()
            .filter(|kind| kind.is_never_swept())
            .map(|kind| kind.name())
    }

    /// Whether, of the dead jobs that the schedule of the kind named exactly
    /// `name` queued itself, only the newest is kept: one that fails each time
    /// would otherwise leave one after another. Those of a kind that is never
    /// swept are all kept, and so are those that somebody else queued.
    pub fn keeps_newest_dead(&self, name: &str) -> bool {
        self.runs_on_a_schedule(name) && !self.never_swept().any(|kept| kept == name)
    }

    /// Whether the kind named exactly `name` runs on a schedule.
    pub fn runs_on_a_schedule(&self, name: &str) -> bool {
        self.scheduled.contains(&name)
    }

    fn every_kind(&self) -> impl Iterator<Item = &JobKind> {
        self.kinds.iter().chain(&self.elsewhere)
    }

    /// Every kind that this process runs, by name.
    pub fn kinds(&self) -> &[JobKind] {
        &self.kinds
    }

    /// The kind named exactly `name`, if this process runs it.
    pub fn find(&self, name: &str) -> Option<JobKind> {
        self.kinds
            .binary_search_by(|kind| kind.name().cmp(name))
            .ok()
            .and_then(|index| self.kinds.get(index).copied())
    }

    /// The longest that a try of any kind that this process runs may take.
    pub fn longest_timeout(&self) -> Duration {
        self.kinds
            .iter()
            .map(|kind| kind.timeout())
            .max()
            .unwrap_or(JobKind::DEFAULT_TIMEOUT)
    }
}

/// `<module>:<Job>`: a module name in lowercase, a colon, and a name in
/// PascalCase, in letters and digits, 128 characters at most.
fn is_name(name: &str) -> bool {
    let Some((module, job)) = name.split_once(':') else {
        return false;
    };
    let module_ok = module.starts_with(|c: char| c.is_ascii_lowercase())
        && module
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    let job_ok = job.starts_with(|c: char| c.is_ascii_uppercase())
        && job.chars().all(|c| c.is_ascii_alphanumeric());
    module_ok && job_ok && name.len() <= 128
}

#[cfg(test)]
mod tests {
    use kernel::When;

    use super::*;

    const DELETE_CONTENT: JobKind = JobKind::new("files:DeleteContent");
    const SEND_RECEIPT: JobKind =
        JobKind::new("orders:SendReceipt").with_timeout(Duration::from_secs(300));

    #[test]
    fn finds_kinds_by_their_exact_name() {
        let catalog = JobCatalog::new([SEND_RECEIPT, DELETE_CONTENT]).unwrap();

        assert_eq!(catalog.kinds(), [DELETE_CONTENT, SEND_RECEIPT]);
        assert_eq!(catalog.find("files:DeleteContent"), Some(DELETE_CONTENT));
        assert_eq!(catalog.find("files:deletecontent"), None);
        assert_eq!(catalog.longest_timeout(), Duration::from_secs(300));
        assert_eq!(
            JobCatalog::default().longest_timeout(),
            JobKind::DEFAULT_TIMEOUT
        );
    }

    /// Another process may run them, and their dead jobs are everyone's to
    /// sweep.
    #[test]
    fn a_process_that_runs_without_some_kinds_still_knows_those_that_are_never_swept() {
        const ERASE_FILES: JobKind = JobKind::new("files:EraseOwnerFiles")
            .with_timeout(Duration::from_secs(600))
            .never_swept();
        const ERASE_USER: JobKind = JobKind::new("users:EraseUserData").never_swept();
        let every_kind = [DELETE_CONTENT, ERASE_FILES, SEND_RECEIPT, ERASE_USER];
        let catalog = JobCatalog::new(every_kind).unwrap();
        let never_swept = |catalog: &JobCatalog| {
            let mut names: Vec<&str> = catalog.never_swept().collect();
            names.sort_unstable();
            names
        };

        let without = catalog.clone().without([DELETE_CONTENT, ERASE_FILES]);

        assert_eq!(without.kinds(), [SEND_RECEIPT, ERASE_USER]);
        assert_eq!(without.find("files:EraseOwnerFiles"), None);
        assert_eq!(without.longest_timeout(), SEND_RECEIPT.timeout());
        let kept = ["files:EraseOwnerFiles", "users:EraseUserData"];
        assert_eq!(never_swept(&without), kept);
        assert_eq!(never_swept(&catalog), kept);
    }

    #[test]
    fn of_the_dead_jobs_of_a_schedule_only_the_newest_is_kept_unless_none_is_swept() {
        const ERASE_FILES: JobKind = JobKind::new("files:EraseOwnerFiles").never_swept();
        const HOURLY: When = When::every_minutes(60);
        let catalog = JobCatalog::new([DELETE_CONTENT, ERASE_FILES, SEND_RECEIPT])
            .unwrap()
            .with_schedules([
                Schedule::always(DELETE_CONTENT, HOURLY),
                Schedule::always(ERASE_FILES, HOURLY),
            ]);
        let elsewhere = catalog.clone().without([DELETE_CONTENT, ERASE_FILES]);

        for catalog in [catalog, elsewhere] {
            assert!(catalog.keeps_newest_dead("files:DeleteContent"));
            assert!(!catalog.keeps_newest_dead("files:EraseOwnerFiles"));
            assert!(!catalog.keeps_newest_dead("orders:SendReceipt"));
        }
    }

    #[test]
    fn refuses_names_that_are_not_module_and_job_and_names_used_twice() {
        for bad in [
            "DeleteContent",
            "Files:DeleteContent",
            "files:deleteContent",
            "files:Delete-Content",
        ] {
            assert!(JobCatalog::new([JobKind::new(bad)]).is_err(), "{bad}");
        }
        let twice = JobCatalog::new([DELETE_CONTENT, DELETE_CONTENT.with_max_attempts(3)]);
        assert_eq!(
            twice.unwrap_err(),
            "the job files:DeleteContent is declared twice"
        );
    }

    #[test]
    fn refuses_a_timeout_longer_than_any_queue_leases_a_job_for() {
        let longest = DELETE_CONTENT.with_timeout(LONGEST_TIMEOUT);
        let longer = DELETE_CONTENT.with_timeout(LONGEST_TIMEOUT + Duration::from_secs(1));

        assert_eq!(
            JobCatalog::new([longest]).unwrap().longest_timeout(),
            LONGEST_TIMEOUT
        );
        assert_eq!(
            JobCatalog::new([longer]).unwrap_err(),
            "a try of the job files:DeleteContent may take 39601s, more than the 39600s any \
             queue leases a job for: split the work into shorter jobs"
        );
    }
}
