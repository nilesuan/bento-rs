use async_graphql::{Context, Object, Result, connection::Connection};
use audit_application::AuditUseCases;
use kernel::ChangeFilter;
use uuid::Uuid;
use web::{ChangeDto, connection, graphql_actor, graphql_error, graphql_page};

/// The audit fields of the GraphQL `Query` root.
pub struct AuditQuery {
    use_cases: AuditUseCases,
}

impl AuditQuery {
    pub fn new(use_cases: AuditUseCases) -> Self {
        Self { use_cases }
    }
}

#[Object]
impl AuditQuery {
    /// Who changed what in every module that records changes, and when:
    /// one list, the newest first, a page at a time, made by `actor`, given
    /// to or taken from `principal`, or on or linking `resource`, when
    /// given. Needs `audit:ListChanges`.
    #[allow(clippy::too_many_arguments)] // A filter of three, and a page of four, as GraphQL takes them.
    async fn audit_changes(
        &self,
        ctx: &Context<'_>,
        actor: Option<Uuid>,
        principal: Option<Uuid>,
        resource: Option<String>,
        first: Option<i32>,
        after: Option<String>,
        last: Option<i32>,
        before: Option<String>,
    ) -> Result<Connection<String, ChangeDto>> {
        let page = graphql_page(first, after, last, before)?;
        let filter = ChangeFilter {
            actor,
            principal,
            resource,
        };
        let changes = self
            .use_cases
            .list_changes
            .execute(graphql_actor(ctx), &filter, page)
            .await
            .map_err(graphql_error)?;
        Ok(connection(changes))
    }
}
