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
            // As people should see it: an earlier release may have stored a
            // character that does not show, which is U+FFFD here (ADR 0127).
            email: user.email.to_string(),
            name: user.name,
            created_at: user.created_at.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use kernel::Timestamp;
    use users_domain::Email;

    use super::*;

    #[test]
    fn a_character_of_an_address_that_does_not_show_is_shown_as_the_replacement_character() {
        // An earlier release took this address, with its zero-width space.
        let user = UserView {
            id: Uuid::nil(),
            email: Email::from_stored("ada\u{200b}@example.com").unwrap(),
            name: "Ada".to_owned(),
            created_at: Timestamp::UNIX_EPOCH,
        };

        assert_eq!(UserDto::from(user).email, "ada\u{fffd}@example.com");
    }
}
