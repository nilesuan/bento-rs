use async_graphql::{Context, Object, Result, connection::Connection};
use jobs_application::JobsUseCases;
use kernel::ErrorKind;
use uuid::Uuid;
use web::{connection, graphql_actor, graphql_error, graphql_page};

use crate::dto::DeadJobDto;

/// The jobs fields of the GraphQL `Query` root.
pub struct JobsQuery {
    use_cases: JobsUseCases,
}

impl JobsQuery {
    pub fn new(use_cases: JobsUseCases) -> Self {
        Self { use_cases }
    }
}

#[Object]
impl JobsQuery {
    /// Jobs that died, newest first, a page at a time: all of them, or those
    /// of one `kind`, such as `files:DeleteContent` (`jobs:ListDeadJobs`).
    /// A page also needs `jobs:ListDeadJobs` and `jobs:GetDeadJob` for each
    /// kind on it, since it shows each job's payload and error: a page that
    /// holds a kind the caller may not read is refused whole, with
    /// `FORBIDDEN`, and the kinds it may read are listed one at a time.
    /// Pages hold the `first` dead jobs (20, at most 100), older than the
    /// one `after` names, or the `last` ones, newer than the one `before`
    /// names.
    async fn dead_jobs(
        &self,
        ctx: &Context<'_>,
        kind: Option<String>,
        first: Option<i32>,
        after: Option<String>,
        last: Option<i32>,
        before: Option<String>,
    ) -> Result<Connection<String, DeadJobDto>> {
        let page = graphql_page(first, after, last, before)?;
        let jobs = self
            .use_cases
            .list_dead_jobs
            .execute(graphql_actor(ctx), kind.as_deref(), page)
            .await
            .map_err(graphql_error)?;
        Ok(connection(jobs))
    }

    /// One dead job (`jobs:GetDeadJob`). Null if there is no such dead job
    /// you may read.
    async fn dead_job(&self, ctx: &Context<'_>, id: Uuid) -> Result<Option<DeadJobDto>> {
        match self
            .use_cases
            .get_dead_job
            .execute(graphql_actor(ctx), id)
            .await
        {
            Ok(job) => Ok(Some(job.into())),
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
            Err(err) => Err(graphql_error(err)),
        }
    }
}

/// The jobs fields of the GraphQL `Mutation` root.
pub struct JobsMutation {
    use_cases: JobsUseCases,
}

impl JobsMutation {
    pub fn new(use_cases: JobsUseCases) -> Self {
        Self { use_cases }
    }
}

#[Object]
impl JobsMutation {
    /// Queues a dead job again, to run as soon as a worker is free, with all
    /// its tries ahead of it (`jobs:RetryDeadJob`). Always true.
    async fn retry_dead_job(&self, ctx: &Context<'_>, id: Uuid) -> Result<bool> {
        self.use_cases
            .retry_dead_job
            .execute(graphql_actor(ctx), id)
            .await
            .map_err(graphql_error)?;
        Ok(true)
    }

    /// Forgets a dead job without running it (`jobs:DeleteDeadJob`). Always
    /// true.
    async fn delete_dead_job(&self, ctx: &Context<'_>, id: Uuid) -> Result<bool> {
        self.use_cases
            .delete_dead_job
            .execute(graphql_actor(ctx), id)
            .await
            .map_err(graphql_error)?;
        Ok(true)
    }
}
