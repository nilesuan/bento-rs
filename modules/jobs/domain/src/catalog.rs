use std::time::Duration;

use kernel::JobKind;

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
        Ok(Self { kinds })
    }

    /// Every kind, by name.
    pub fn kinds(&self) -> &[JobKind] {
        &self.kinds
    }

    /// The kind named exactly `name`.
    pub fn find(&self, name: &str) -> Option<JobKind> {
        self.kinds
            .binary_search_by(|kind| kind.name().cmp(name))
            .ok()
            .and_then(|index| self.kinds.get(index).copied())
    }

    /// The longest that a try of any kind may take.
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
