use std::time::Duration;

use kernel::JobKind;

/// Every kind of job the modules declare. Only these can be queued, so
/// that a typo fails where the job is queued, not later in the worker.
#[derive(Debug, Clone, Default)]
pub struct JobCatalog {
    /// By name.
    kinds: Vec<JobKind>,
}

impl JobCatalog {
    /// Fails when a name is not `<module>:<Job>`, such as
    /// `files:DeleteContent`, or when two kinds share one.
    pub fn new(kinds: impl IntoIterator<Item = JobKind>) -> Result<Self, String> {
        let mut kinds: Vec<JobKind> = kinds.into_iter().collect();
        kinds.sort_by_key(|kind| kind.name());
        if let Some(kind) = kinds.iter().find(|kind| !is_name(kind.name())) {
            return Err(format!(
                "{:?} is not a job name: <module>:<Job>, such as files:DeleteContent",
                kind.name()
            ));
        }
        if let Some(pair) = kinds
            .windows(2)
            .find(|pair| pair[0].name() == pair[1].name())
        {
            return Err(format!("the job {} is declared twice", pair[0].name()));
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
            .map(|index| self.kinds[index])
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
}
