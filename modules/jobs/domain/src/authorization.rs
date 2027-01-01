//! What the jobs module asks the authorizer (`kernel::Authorizer`), and
//! the policies it ships, in `policies/`.
//!
//! Only dead jobs are exposed: what failed, why, and what it carried.
//! Payloads can name people, so no role sees them by default. Admins have
//! every action through `AdministratorAccess`, and a project can attach
//! `JobsReadOnlyAccess` to its support staff. The access module checks
//! every policy against [`MODULE_ACCESS`].

use kernel::{AccessRequest, Action, BuiltInPolicy, ConditionKey, ModuleAccess, ResourceType};

use crate::{DeadJob, JobId};

/// Listing dead jobs.
pub const LIST_DEAD_JOBS: Action = Action::new("jobs:ListDeadJobs");
/// Reading one dead job: its payload and why it died.
pub const GET_DEAD_JOB: Action = Action::new("jobs:GetDeadJob");
/// Queuing a dead job again, with all its tries ahead of it.
pub const RETRY_DEAD_JOB: Action = Action::new("jobs:RetryDeadJob");
/// Forgetting a dead job without running it.
pub const DELETE_DEAD_JOB: Action = Action::new("jobs:DeleteDeadJob");

/// The kind of the job, such as `files:DeleteContent`, so that a policy
/// can cover one module's jobs.
pub const KIND: ConditionKey = ConditionKey::new("jobs:Kind");

/// Every dead job: what listing acts on.
pub const ALL_DEAD_JOBS: &str = kernel::urn!("jobs", "dead-job", "*");

/// `urn:bento::jobs:dead-job/<id>`.
pub fn dead_job(id: JobId) -> String {
    kernel::urn("jobs", "dead-job", id)
}

/// `action` on `job`, with its facts.
pub fn on_dead_job(action: Action, job: &DeadJob) -> AccessRequest {
    action.on(dead_job(job.id())).with(KIND, job.kind())
}

pub const MODULE_ACCESS: ModuleAccess = ModuleAccess {
    module: "jobs",
    actions: &[
        LIST_DEAD_JOBS,
        GET_DEAD_JOB,
        RETRY_DEAD_JOB,
        DELETE_DEAD_JOB,
    ],
    resource_types: &[ResourceType::new("dead-job").of_the_deployment()],
    condition_keys: &[KIND],
    policies: &[
        BuiltInPolicy {
            name: "JobsReadOnlyAccess",
            description: "See every dead job: what it carried and why it died. Not attached to \
                          any role by default.",
            document: include_str!("../policies/JobsReadOnlyAccess.json"),
            attach_to: &[],
        },
        BuiltInPolicy {
            name: "JobsFullAccess",
            description: "See, retry and delete every dead job. Not attached to any role by \
                          default.",
            document: include_str!("../policies/JobsFullAccess.json"),
            attach_to: &[],
        },
    ],
    revision: 1,
    retired_policies: &[],
};

#[cfg(test)]
mod tests {
    use kernel::Timestamp;

    use super::*;
    use crate::QueuedJob;

    #[test]
    fn requests_about_a_dead_job_carry_its_kind() {
        let at = Timestamp::from_timestamp(0, 0).unwrap();
        let job = QueuedJob::new(JobId::generate(), "files:DeleteContent", "{}", at, at, None);
        let dead = DeadJob::new(&job, 1, "gone", at);

        let request = on_dead_job(RETRY_DEAD_JOB, &dead);

        assert_eq!(
            request.resource(),
            format!("urn:bento::jobs:dead-job/{}", job.id())
        );
        assert_eq!(
            request.values(KIND),
            Some(&["files:DeleteContent".to_owned()][..])
        );
    }
}
