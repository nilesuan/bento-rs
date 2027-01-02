use std::sync::Arc;

use kernel::{AccessRequest, Actor, AppError, Authorizer, Page, PageRequest};
use users_domain::{
    UserRepository,
    authorization::{ALL_USERS, GET_USER, LIST_USERS},
};

use crate::UserView;

/// Lists users, a page at a time, newest first. Needs `users:ListUsers` on
/// `urn:bento::users:user/*`. Then, since the page shows what reading each
/// user shows, it asks `users:ListUsers` and `users:GetUser` on the same for
/// each user on the page, and refuses the whole page if one is refused: a
/// caller who may not read users gets no page that holds one (ADR 0071,
/// ADR 0077).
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
        let permissions = self
            .authorizer
            .authorize_first(actor, &LIST_USERS.on(ALL_USERS))
            .await?;
        let users = self.users.list(page).await?;
        // A user has no facts for a policy to test, so the asks about each
        // user are the same, and are made for each user all the same, as a
        // list whose items have facts makes them.
        let each: Vec<AccessRequest> = users
            .items()
            .iter()
            .flat_map(|_user| [LIST_USERS, GET_USER].map(|action| action.on(ALL_USERS)))
            .collect();
        permissions.authorize_each(&each).await?;
        Ok(users.map(|user| UserView::from(&user)))
    }
}

#[cfg(test)]
mod tests {
    use kernel::testing::{FakeAuthorizer, unreadable_page};
    use users_infrastructure::InMemoryUserRepository;
    use uuid::Uuid;

    use super::*;

    /// Registers a user with this email, `minutes_ago`.
    async fn registered(users: &InMemoryUserRepository, email: &str, minutes_ago: i64) {
        let user = users_domain::User::register(
            users_domain::Email::parse(email).unwrap(),
            users_domain::UserName::parse("Ada").unwrap(),
            kernel::Timestamp::now() - kernel::TimeDelta::minutes(minutes_ago),
        );
        users.insert(&user).await.unwrap();
    }

    #[tokio::test]
    async fn asks_about_each_user_on_the_page_for_both_actions() {
        let users = Arc::new(InMemoryUserRepository::default());
        registered(&users, "older@example.com", 1).await;
        registered(&users, "newer@example.com", 0).await;
        let authorizer = Arc::new(FakeAuthorizer::allow_all());

        let listed = ListUsers::new(authorizer.clone(), users)
            .execute(&Actor::user(Uuid::now_v7()), PageRequest::default())
            .await
            .unwrap();

        assert_eq!(listed.items().len(), 2);
        let (list, get) = (LIST_USERS.on(ALL_USERS), GET_USER.on(ALL_USERS));
        assert_eq!(
            authorizer.asked(),
            [list.clone(), list.clone(), get.clone(), list, get],
            "the list, then both actions for each user on the page, on the list's resource"
        );
        assert_eq!(authorizer.reads(), 1, "of the caller's policies");
    }

    #[tokio::test]
    async fn a_caller_who_may_not_read_users_may_not_list_them() {
        let users = Arc::new(InMemoryUserRepository::default());
        let list = ListUsers::new(
            Arc::new(FakeAuthorizer::allowing(|_, request| {
                request.action() == LIST_USERS
            })),
            users.clone(),
        );
        let caller = Actor::user(Uuid::now_v7());

        let empty = list.execute(&caller, PageRequest::default()).await.unwrap();
        registered(&users, "ada@example.com", 0).await;
        let err = list
            .execute(&caller, PageRequest::default())
            .await
            .unwrap_err();

        assert!(
            empty.items().is_empty(),
            "an empty page has no user to read"
        );
        assert_eq!(err.code(), "authorization.denied");
        assert_eq!(
            err.message(),
            "you may not perform users:GetUser on urn:bento::users:user/*: no policy allows it",
            "it names no user"
        );
    }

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
            .execute(&user, unreadable_page())
            .await
            .unwrap_err();
        assert_eq!(err.code(), "authorization.denied", "before it reads a page");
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
            page.items()
                .iter()
                .map(|user| user.email.to_string())
                .collect()
        };
        assert_eq!(emails(&first), ["newer@example.com"]);
        assert_eq!(emails(&second), ["older@example.com"]);
        assert_eq!(second.next_cursor(), None);
    }
}
