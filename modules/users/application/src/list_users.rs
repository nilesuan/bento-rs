use std::sync::Arc;

use kernel::{Actor, AppError, Authorizer, Page, PageRequest};
use users_domain::{
    UserRepository,
    authorization::{ALL_USERS, LIST_USERS},
};

use crate::UserView;

/// Lists users, a page at a time, newest first. Needs `users:ListUsers` on
/// `urn:bento::users:user/*`.
#[derive(Clone)]
pub struct ListUsers {
    authorizer: Arc<dyn Authorizer>,
    users: Arc<dyn UserRepository>,
}

impl ListUsers {
    pub fn new(authorizer: Arc<dyn Authorizer>, users: Arc<dyn UserRepository>) -> Self {
        Self { authorizer, users }
    }

    pub async fn execute(
        &self,
        actor: &Actor,
        page: PageRequest,
    ) -> Result<Page<UserView>, AppError> {
        self.authorizer
            .authorize(actor, &LIST_USERS.on(ALL_USERS))
            .await?;
        let users = self.users.list(page).await?;
        Ok(users.map(|user| UserView::from(&user)))
    }
}

#[cfg(test)]
mod tests {
    use kernel::testing::FakeAuthorizer;
    use users_infrastructure::InMemoryUserRepository;
    use uuid::Uuid;

    use super::*;

    #[tokio::test]
    async fn listing_users_needs_a_policy_that_allows_it() {
        let list = |authorizer| {
            ListUsers::new(
                Arc::new(authorizer),
                Arc::new(InMemoryUserRepository::default()),
            )
        };
        let user = Actor::user(Uuid::now_v7());

        let err = list(FakeAuthorizer::deny_all())
            .execute(&user, PageRequest::default())
            .await
            .unwrap_err();
        assert_eq!(err.code(), "authorization.denied");
        assert!(
            list(FakeAuthorizer::allow_all())
                .execute(&user, PageRequest::default())
                .await
                .is_ok()
        );
    }
}
