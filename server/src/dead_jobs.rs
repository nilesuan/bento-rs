//! What `bento dead-jobs` does: the four use cases that the API gives admins
//! for the jobs that died, called as the system, so that an operator or a
//! script needs no token, and no instance that serves.

use std::time::Duration;

use jobs_api::DeadJobDto;
use jobs_application::JobsUseCases;
use kernel::{Actor, AppError, ErrorKind, PageRequest, SecondsFormat};
use uuid::Uuid;

/// What to do with the dead jobs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeadJobs {
    /// A page of them, newest first. Each filter is as `GET
    /// /api/v1/jobs/dead` takes it.
    List {
        kind: Option<String>,
        limit: Option<String>,
        after: Option<String>,
    },
    Show(Uuid),
    Retry(Uuid),
    Delete(Uuid),
}

impl DeadJobs {
    pub const USAGE: &str = "usage: bento dead-jobs list [--kind <kind>] [--limit <n>] \
                             [--after <cursor>], or bento dead-jobs show|retry|delete <id>";

    /// Reads what follows `dead-jobs` on the command line. `None` for
    /// anything but one of [`USAGE`](Self::USAGE)'s calls, whole: an id that
    /// is ignored would look as if it had been acted on.
    pub fn from_args(args: impl IntoIterator<Item = String>) -> Option<Self> {
        let mut args = args.into_iter();
        let call = args.next()?;
        if call == "list" {
            let (mut kind, mut limit, mut after) = (None, None, None);
            while let Some(option) = args.next() {
                let value = match option.as_str() {
                    "--kind" => &mut kind,
                    "--limit" => &mut limit,
                    "--after" => &mut after,
                    _ => return None,
                };
                *value = Some(args.next()?);
            }
            return Some(Self::List { kind, limit, after });
        }
        let act = match call.as_str() {
            "show" => Self::Show,
            "retry" => Self::Retry,
            "delete" => Self::Delete,
            _ => return None,
        };
        let id = Uuid::parse_str(&args.next()?).ok()?;
        args.next().is_none().then(|| act(id))
    }

    /// Does it, as the system, and returns what to print. It takes no longer
    /// than `limit`, as a request takes no longer than
    /// `APP_REQUEST_TIMEOUT_SECS`, and fails with the same code: a RabbitMQ
    /// broker short of memory or disk would hold a retry until it recovers.
    ///
    /// A list has a line for each job, with a tab between its id, its kind,
    /// how many times it was tried, when it died and why: the error up to
    /// its first `: `, which is its code where a use case failed. The rest of
    /// an error can repeat the payload, and a payload can name a person, so
    /// neither is in a list, whose lines a log may keep. Where more follow,
    /// the last line is `next`, a tab, and the cursor of the page after.
    /// One job is shown whole, as `GET /api/v1/jobs/dead/{id}` answers.
    pub async fn run(&self, jobs: &JobsUseCases, limit: Duration) -> Result<String, AppError> {
        tokio::time::timeout(limit, self.answer(jobs))
            .await
            .map_err(|_| {
                AppError::new(
                    ErrorKind::Internal,
                    "request.timeout",
                    format!(
                        "it took longer than {} seconds, and was stopped; what it wrote before \
                         then may have been saved",
                        limit.as_secs_f64()
                    ),
                )
            })?
    }

    async fn answer(&self, jobs: &JobsUseCases) -> Result<String, AppError> {
        let system = Actor::system();
        match self {
            Self::List { kind, limit, after } => {
                let page = PageRequest::new(limit.as_deref(), after.as_deref(), None)?;
                let page = jobs
                    .list_dead_jobs
                    .execute(&system, kind.as_deref(), page)
                    .await?;
                let mut lines = String::new();
                for job in page.items() {
                    let died_at = job.died_at.to_rfc3339_opts(SecondsFormat::AutoSi, true);
                    let why = job.error.split(": ").next().unwrap_or_default();
                    lines.push_str(&format!(
                        "{}\t{}\t{}\t{died_at}\t{why}\n",
                        job.id, job.kind, job.attempts
                    ));
                }
                if let Some(next) = page.next_cursor() {
                    lines.push_str(&format!("next\t{next}\n"));
                }
                Ok(lines)
            }
            Self::Show(id) => {
                let job = DeadJobDto::from(jobs.get_dead_job.execute(&system, *id).await?);
                let job = serde_json::to_string_pretty(&job).map_err(AppError::internal)?;
                Ok(format!("{job}\n"))
            }
            Self::Retry(id) => {
                jobs.retry_dead_job.execute(&system, *id).await?;
                Ok(format!(
                    "{id} is queued again, with all its tries ahead of it.\n"
                ))
            }
            Self::Delete(id) => {
                jobs.delete_dead_job.execute(&system, *id).await?;
                Ok(format!("{id} is deleted.\n"))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "01a23e7c-fcbf-77c7-b536-cd57d9f17e3f";

    fn read(line: &str) -> Option<DeadJobs> {
        DeadJobs::from_args(line.split_whitespace().map(str::to_owned))
    }

    #[test]
    fn each_call_is_read_with_its_options_in_any_order() {
        let list = |kind: Option<&str>, limit: Option<&str>, after: Option<&str>| {
            Some(DeadJobs::List {
                kind: kind.map(str::to_owned),
                limit: limit.map(str::to_owned),
                after: after.map(str::to_owned),
            })
        };
        let id = Uuid::parse_str(ID).unwrap();

        assert_eq!(read("list"), list(None, None, None));
        assert_eq!(
            read("list --after abc --kind files:DeleteContent --limit 5"),
            list(Some("files:DeleteContent"), Some("5"), Some("abc"))
        );
        assert_eq!(read(&format!("show {ID}")), Some(DeadJobs::Show(id)));
        assert_eq!(read(&format!("retry {ID}")), Some(DeadJobs::Retry(id)));
        assert_eq!(read(&format!("delete {ID}")), Some(DeadJobs::Delete(id)));
    }

    #[test]
    fn a_call_that_is_not_whole_or_says_more_is_refused() {
        for line in [
            "",
            "all",
            "list files:DeleteContent",
            "list --kind",
            "list --before abc",
            "show",
            "retry",
            "retry all",
            "delete 7",
            &format!("retry {ID} {ID}"),
            &format!("delete {ID} --kind files:DeleteContent"),
        ] {
            assert_eq!(read(line), None, "{line:?}");
        }
    }
}
