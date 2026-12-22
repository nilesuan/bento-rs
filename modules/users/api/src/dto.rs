//! The wire types. Each is shared by REST (serde, camelCase JSON) and
//! GraphQL (async-graphql, camelCase fields) so the two APIs stay identical.

use async_graphql::SimpleObject;
use serde::Serialize;
use users_application::UserView;
use utoipa::ToSchema;
use uuid::Uuid;
use web::DateTime;

/// A registered user.
#[derive(Debug, Clone, Serialize, SimpleObject, ToSchema)]
#[serde(rename_all = "camelCase")]
#[graphql(name = "User")]
pub struct UserDto {
    pub id: Uuid,
    pub email: String,
    pub name: String,
    pub created_at: DateTime,
}

impl From<UserView> for UserDto {
    fn from(user: UserView) -> Self {
        Self {
            id: user.id,
            email: user.email,
            name: user.name,
            created_at: user.created_at.into(),
        }
    }
}
