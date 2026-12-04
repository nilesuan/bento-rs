use std::sync::Arc;

use kernel::{Actor, AppError};
use users_domain::{UserError, UserId, UserRepository, permissions};
use uuid::Uuid;

use crate::UserView;

/// Fetches one user. Users may read themselves; anyone else needs
/// [`permissions::READ_ANY_USER`]. Users the actor may not read are
/// `users.not_found`, like users that do not exist.
#[derive(Clone)]
pub struct GetUser {
    users: Arc<dyn UserRepository>,
}

impl GetUser {
    pub fn new(users: Arc<dyn UserRepository>) -> Self {
        Self { users }
    }

    pub async fn execute(&self, actor: &Actor, id: Uuid) -> Result<UserView, AppError> {
        actor.require_owner_or(id, permissions::READ_ANY_USER, UserError::NotFound)?;
        self.users
            .find_by_id(UserId::from_uuid(id))
            .await?
            .map(|user| UserView::from(&user))
            .ok_or_else(|| UserError::NotFound.into())
    }
}

#[cfg(test)]
mod tests {
    use kernel::{ErrorKind, SystemClock};
    use users_infrastructure::InMemoryUserRepository;

    use super::*;
    use crate::{RegisterUser, RegisterUserInput};

    async fn setup() -> (GetUser, Uuid) {
        let users = Arc::new(InMemoryUserRepository::default());
        let ada = RegisterUser::new(users.clone(), Arc::new(SystemClock))
            .execute(RegisterUserInput {
                email: "ada@example.com".to_owned(),
                name: "Ada".to_owned(),
            })
            .await
            .unwrap();
        (GetUser::new(users), ada.id)
    }

    #[tokio::test]
    async fn users_can_read_themselves() {
        let (get_user, ada) = setup().await;

        let user = get_user
            .execute(&Actor::user(ada, Vec::<String>::new()), ada)
            .await
            .unwrap();

        assert_eq!(user.email, "ada@example.com");
    }

    #[tokio::test]
    async fn other_users_need_the_permission() {
        let (get_user, ada) = setup().await;
        let stranger = Uuid::now_v7();

        let hidden = get_user
            .execute(&Actor::user(stranger, Vec::<String>::new()), ada)
            .await
            .unwrap_err();
        assert_eq!(hidden.code(), "users.not_found");

        let support = Actor::user(stranger, ["users.read_any"]);
        assert!(get_user.execute(&support, ada).await.is_ok());
    }

    #[tokio::test]
    async fn anonymous_callers_must_sign_in() {
        let (get_user, ada) = setup().await;

        let err = get_user.execute(&Actor::Anonymous, ada).await.unwrap_err();

        assert_eq!(err.kind(), ErrorKind::Unauthorized);
    }
}
