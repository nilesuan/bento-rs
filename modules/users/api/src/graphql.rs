use async_graphql::{Context, Object, Result};
use kernel::{ErrorKind, PageRequest};
use users_application::UsersUseCases;
use uuid::Uuid;
use web::{graphql_actor, graphql_error};

use crate::dto::UserDto;

/// The users fields of the GraphQL `Query` root. `server` merges it with the
/// other modules', so field names must be unique across modules.
pub struct UsersQuery {
    use_cases: UsersUseCases,
}

impl UsersQuery {
    pub fn new(use_cases: UsersUseCases) -> Self {
        Self { use_cases }
    }
}

#[Object]
impl UsersQuery {
    /// The signed-in user, or null when signed out.
    async fn me(&self, ctx: &Context<'_>) -> Result<Option<UserDto>> {
        let actor = graphql_actor(ctx);
        let Some(id) = actor.user_id() else {
            return Ok(None);
        };
        let user = self
            .use_cases
            .get_user
            .execute(actor, id)
            .await
            .map_err(graphql_error)?;
        Ok(Some(user.into()))
    }

    /// One user: yourself, or anyone a policy lets you read
    /// (`users:GetUser`). Null if there is no such user you may read.
    async fn user(&self, ctx: &Context<'_>, id: Uuid) -> Result<Option<UserDto>> {
        match self
            .use_cases
            .get_user
            .execute(graphql_actor(ctx), id)
            .await
        {
            Ok(user) => Ok(Some(user.into())),
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
            Err(err) => Err(graphql_error(err)),
        }
    }

    /// Every user, oldest first. Needs `users:ListUsers`.
    async fn users(
        &self,
        ctx: &Context<'_>,
        limit: Option<u32>,
        offset: Option<u32>,
    ) -> Result<Vec<UserDto>> {
        let page = PageRequest::new(limit, offset).map_err(graphql_error)?;
        let users = self
            .use_cases
            .list_users
            .execute(graphql_actor(ctx), page)
            .await
            .map_err(graphql_error)?;
        Ok(users.into_iter().map(UserDto::from).collect())
    }
}
