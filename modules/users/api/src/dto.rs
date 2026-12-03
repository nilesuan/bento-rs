//! The wire types. Each is shared by REST (serde, camelCase JSON) and
//! GraphQL (async-graphql, camelCase fields) so the two APIs stay identical.

use async_graphql::{InputObject, SimpleObject};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use users_application::{RegisterUserInput, UserView};
use uuid::Uuid;

/// A registered user.
#[derive(Debug, Clone, Serialize, SimpleObject)]
#[serde(rename_all = "camelCase")]
#[graphql(name = "User")]
pub struct UserDto {
    pub id: Uuid,
    pub email: String,
    pub name: String,
    pub created_at: DateTime<Utc>,
}

impl From<UserView> for UserDto {
    fn from(user: UserView) -> Self {
        Self {
            id: user.id,
            email: user.email,
            name: user.name,
            created_at: user.created_at,
        }
    }
}

/// Body of `POST /api/v1/users`, input of the `registerUser` mutation.
#[derive(Debug, Clone, Deserialize, InputObject)]
#[serde(rename_all = "camelCase")]
#[graphql(name = "RegisterUserInput")]
pub struct RegisterUserRequest {
    pub email: String,
    pub name: String,
}

impl From<RegisterUserRequest> for RegisterUserInput {
    fn from(request: RegisterUserRequest) -> Self {
        Self {
            email: request.email,
            name: request.name,
        }
    }
}
