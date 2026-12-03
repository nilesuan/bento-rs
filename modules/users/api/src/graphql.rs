use async_graphql::{Object, Result};
use kernel::{ErrorKind, PageRequest};
use users_application::UsersUseCases;
use uuid::Uuid;
use web::graphql_error;

use crate::dto::{RegisterUserRequest, UserDto};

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
    /// The user with this id, or null if there is none.
    async fn user(&self, id: Uuid) -> Result<Option<UserDto>> {
        match self.use_cases.get_user.execute(id).await {
            Ok(user) => Ok(Some(user.into())),
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
            Err(err) => Err(graphql_error(err)),
        }
    }

    /// Users, oldest first.
    async fn users(&self, limit: Option<u32>, offset: Option<u32>) -> Result<Vec<UserDto>> {
        let page = PageRequest::new(limit, offset).map_err(graphql_error)?;
        let users = self
            .use_cases
            .list_users
            .execute(page)
            .await
            .map_err(graphql_error)?;
        Ok(users.into_iter().map(UserDto::from).collect())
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
    /// Registers a user. Fails with `CONFLICT` if the email is taken.
    async fn register_user(&self, input: RegisterUserRequest) -> Result<UserDto> {
        let user = self
            .use_cases
            .register_user
            .execute(input.into())
            .await
            .map_err(graphql_error)?;
        Ok(user.into())
    }
}
