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

    #[tokio::test]
    async fn pages_keep_their_cursors() {
        let users = Arc::new(InMemoryUserRepository::default());
        let now = kernel::Timestamp::now();
        for (email, minutes_ago) in [("older@example.com", 1), ("newer@example.com", 0)] {
            let user = users_domain::User::register(
                users_domain::Email::parse(email).unwrap(),
                users_domain::UserName::parse("Ada").unwrap(),
                now - kernel::TimeDelta::minutes(minutes_ago),
            );
            users.insert(&user).await.unwrap();
        }
        let list = ListUsers::new(Arc::new(FakeAuthorizer::allow_all()), users);
        let actor = Actor::user(Uuid::now_v7());

        let first = list
            .execute(&actor, PageRequest::first(1).unwrap())
            .await
            .unwrap();
        let next = PageRequest::after(first.next_cursor().expect("a next page").clone(), 1);
        let second = list.execute(&actor, next.unwrap()).await.unwrap();

        let emails = |page: &Page<UserView>| -> Vec<String> {
            page.items().iter().map(|user| user.email.clone()).collect()
        };
        assert_eq!(emails(&first), ["newer@example.com"]);
        assert_eq!(emails(&second), ["older@example.com"]);
        assert_eq!(second.next_cursor(), None);
    }
}
