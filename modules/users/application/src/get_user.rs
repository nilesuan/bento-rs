use std::sync::Arc;

use kernel::{Actor, AppError, Authorizer};
use users_domain::{
    UserError, UserId, UserRepository,
    authorization::{self, GET_USER},
};
use uuid::Uuid;

use crate::UserView;

/// Fetches one user. Needs `users:GetUser` on `urn:bento::users:user/<id>`: users
/// read themselves through `UsersSelfService`. A user the caller may not
/// read is `users.not_found`, like one that does not exist.
#[derive(Clone)]
pub struct GetUser {
    authorizer: Arc<dyn Authorizer>,
    users: Arc<dyn UserRepository>,
}

impl GetUser {
    pub fn new(authorizer: Arc<dyn Authorizer>, users: Arc<dyn UserRepository>) -> Self {
        Self { authorizer, users }
    }

    pub async fn execute(&self, actor: &Actor, id: Uuid) -> Result<UserView, AppError> {
        self.authorizer
            .authorize_or_hide(
                actor,
                &GET_USER.on(authorization::user(id)),
                UserError::NotFound.into(),
            )
            .await?;
        self.users
            .find_by_id(UserId::from_uuid(id))
            .await?
            .map(|user| UserView::from(&user))
            .ok_or_else(|| UserError::NotFound.into())
    }
}

#[cfg(test)]
mod tests {
    use kernel::{SystemClock, testing::FakeAuthorizer};
    use users_infrastructure::InMemoryUserRepository;

    use super::*;
    use crate::{RegisterUser, RegisterUserInput};

    async fn setup(authorizer: FakeAuthorizer) -> (GetUser, Arc<FakeAuthorizer>, Uuid) {
        let users = Arc::new(InMemoryUserRepository::default());
        let ada = RegisterUser::new(
            users.clone(),
            users.clone(),
            Arc::new(SystemClock),
            std::time::Duration::from_secs(60),
        )
        .execute(RegisterUserInput {
            id: None,
            email: "ada@example.com".to_owned(),
            name: "Ada".to_owned(),
        })
        .await
        .unwrap();
        let authorizer = Arc::new(authorizer);
        (GetUser::new(authorizer.clone(), users), authorizer, ada.id)
    }

    #[tokio::test]
    async fn asks_about_the_user_and_returns_it() {
        let (get_user, authorizer, ada) = setup(FakeAuthorizer::allow_all()).await;

        let user = get_user.execute(&Actor::user(ada), ada).await.unwrap();

        assert_eq!(user.email.as_str(), "ada@example.com");
        assert_eq!(
            authorizer.asked(),
            [GET_USER.on(format!("urn:bento::users:user/{ada}"))]
        );
    }

    #[tokio::test]
    async fn users_the_caller_may_not_read_do_not_exist() {
        let (get_user, _, ada) = setup(FakeAuthorizer::deny_all()).await;

        let stranger = get_user
            .execute(&Actor::user(Uuid::now_v7()), ada)
            .await
            .unwrap_err();
        let anonymous = get_user
            .execute(&Actor::anonymous(), ada)
            .await
            .unwrap_err();

        assert_eq!(stranger.code(), "users.not_found");
        assert_eq!(anonymous.code(), "authentication.required");
    }

    #[tokio::test]
    async fn a_missing_user_is_not_found() {
        let (get_user, _, _) = setup(FakeAuthorizer::allow_all()).await;

        let err = get_user
            .execute(&Actor::system(), Uuid::now_v7())
            .await
            .unwrap_err();

        assert_eq!(err.code(), "users.not_found");
    }
}
