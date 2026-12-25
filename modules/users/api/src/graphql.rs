use async_graphql::{Context, Object, Result, connection::Connection};
use kernel::ErrorKind;
use users_application::UsersUseCases;
use uuid::Uuid;
use web::{connection, graphql_actor, graphql_error, graphql_page};

use crate::dto::UserDto;

/// The users fields of the GraphQL `Query` root. `framework` merges it with the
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

    /// Every user, newest first, a page at a time: the `first` users
    /// (20, at most 100), older than the user `after` names, or the `last`
    /// ones, newer than the user `before` names. Needs `users:ListUsers`. A
    /// page also needs `users:ListUsers` and `users:GetUser` for each user
    /// on it, as reading the user does: a caller who may not read users is
    /// refused every page that holds one, with `FORBIDDEN`.
    async fn users(
        &self,
        ctx: &Context<'_>,
        first: Option<i32>,
        after: Option<String>,
        last: Option<i32>,
        before: Option<String>,
    ) -> Result<Connection<String, UserDto>> {
        let page = graphql_page(first, after, last, before)?;
        let users = self
            .use_cases
            .list_users
            .execute(graphql_actor(ctx), page)
            .await
            .map_err(graphql_error)?;
        Ok(connection(users))
    }
}

/// The users fields of the GraphQL `Mutation` root.
pub struct UsersMutation {
    use_cases: UsersUseCases,
}

impl UsersMutation {
    pub fn new(use_cases: UsersUseCases) -> Self {
        Self { use_cases }
    }
}

#[Object]
impl UsersMutation {
    /// Deletes a user, and erases what every module holds about them: their
    /// sessions, roles, orders, files and emails. Their account goes at
    /// once, and the rest in the background. Needs `users:DeleteUser`,
    /// which only admins have by default. Returns true.
    async fn delete_user(&self, ctx: &Context<'_>, id: Uuid) -> Result<bool> {
        self.use_cases
            .delete_user
            .execute(graphql_actor(ctx), id)
            .await
            .map_err(graphql_error)?;
        Ok(true)
    }
}
