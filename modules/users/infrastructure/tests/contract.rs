//! The contract of [`UserRepository`], run against both adapters: the
//! in-memory one, and `PgUserRepository` against a real database. Passing
//! both is what lets one replace the other.
//!
//! The Postgres tests are ignored by default because they need Postgres:
//! `DATABASE_URL` must point at a server where the user may create
//! databases (`docker compose up -d` gives you one). Run them with
//! `cargo test -- --include-ignored`; CI does. `#[sqlx::test]` creates a
//! fresh database for each test and applies this module's migrations.

use chrono::{DateTime, TimeDelta, Utc};
use kernel::{AppError, Clock, PageRequest, SystemClock, TimeAndId};
use platform::testing::with_read_only_reader;
use sqlx::PgPool;
use users_domain::{Email, User, UserError, UserName, UserRepository};
use users_infrastructure::{InMemoryUserRepository, PgUserRepository};

kernel::contract_tests! {
    checks: [
        stores_and_finds_users,
        reports_a_duplicate_email_as_email_taken,
        refuses_a_second_user_with_the_same_id,
        lists_users_oldest_first,
        pages_through_users_both_ways,
        a_new_user_does_not_move_the_next_page,
    ];

    #[tokio::test]
    in_memory() => InMemoryUserRepository::default();

    #[sqlx::test(migrator = "users_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    postgres(pool: PgPool) => PgUserRepository::new(with_read_only_reader(pool));
}

fn user_at(email: &str, at: DateTime<Utc>) -> User {
    User::register(
        Email::parse(email).expect("valid email"),
        UserName::parse("Ada Lovelace").expect("valid name"),
        at,
    )
}

fn user(email: &str) -> User {
    user_at(email, SystemClock.now())
}

async fn stores_and_finds_users(users: &dyn UserRepository) {
    let ada = user("ada@example.com");

    users.insert(&ada).await.expect("insert");

    assert_eq!(
        users.find_by_id(ada.id()).await.expect("by id"),
        Some(ada.clone())
    );
    assert_eq!(
        users.find_by_email(ada.email()).await.expect("by email"),
        Some(ada.clone())
    );
    assert_eq!(
        users
            .find_by_id(user("bob@example.com").id())
            .await
            .expect("by id"),
        None
    );
    assert_eq!(
        users
            .list(PageRequest::default())
            .await
            .expect("list")
            .into_items(),
        vec![ada]
    );
}

async fn reports_a_duplicate_email_as_email_taken(users: &dyn UserRepository) {
    users
        .insert(&user("ada@example.com"))
        .await
        .expect("first insert");

    let err = users
        .insert(&user("ada@example.com"))
        .await
        .expect_err("duplicate");

    assert_eq!(err.code(), AppError::from(UserError::EmailTaken).code());
}

async fn refuses_a_second_user_with_the_same_id(users: &dyn UserRepository) {
    let ada = user("ada@example.com");
    users.insert(&ada).await.expect("first insert");
    let bob = User::register_with_id(
        ada.id(),
        Email::parse("bob@example.com").expect("valid email"),
        UserName::parse("Bob").expect("valid name"),
        SystemClock.now(),
    );

    let err = users.insert(&bob).await.expect_err("duplicate id");

    assert_ne!(
        err.code(),
        AppError::from(UserError::EmailTaken).code(),
        "the email is free; the id is not"
    );
    assert_eq!(users.find_by_id(ada.id()).await.expect("by id"), Some(ada));
    assert_eq!(
        users.find_by_email(bob.email()).await.expect("by email"),
        None
    );
}

async fn lists_users_oldest_first(users: &dyn UserRepository) {
    let now = SystemClock.now();
    let newer = user_at("newer@example.com", now);
    let older = user_at("older@example.com", now - TimeDelta::hours(1));
    users.insert(&newer).await.expect("insert newer");
    users.insert(&older).await.expect("insert older");

    let listed = users.list(PageRequest::default()).await.expect("list");

    assert_eq!(
        listed.items(),
        [older, newer],
        "by creation, not by insertion"
    );
    assert!(!listed.has_next() && !listed.has_previous());
}

/// Five users, the last two registered at the same moment, as the list
/// orders them: by registration, then by id.
async fn five_users(users: &dyn UserRepository) -> Vec<User> {
    let now = SystemClock.now();
    let mut all = Vec::new();
    for (n, minutes_ago) in [4, 3, 2, 0, 0].into_iter().enumerate() {
        let user = user_at(
            &format!("user{n}@example.com"),
            now - TimeDelta::minutes(minutes_ago),
        );
        users.insert(&user).await.expect("insert");
        all.push(user);
    }
    all.sort_by_key(|user| TimeAndId::new(user.created_at(), user.id().as_uuid()));
    all
}

async fn pages_through_users_both_ways(users: &dyn UserRepository) {
    let all = five_users(users).await;
    let page = |request: Result<PageRequest, AppError>| async {
        users
            .list(request.expect("a valid page"))
            .await
            .expect("list")
    };

    let first = page(PageRequest::first(2)).await;
    let second = page(PageRequest::after(
        first.next_cursor().expect("more").clone(),
        2,
    ))
    .await;
    let third = page(PageRequest::after(
        second.next_cursor().expect("more").clone(),
        2,
    ))
    .await;

    assert_eq!(first.items(), &all[..2]);
    assert_eq!(second.items(), &all[2..4], "ties broken by id");
    assert_eq!(third.items(), &all[4..]);
    assert_eq!(third.next_cursor(), None, "the last page");

    let back = page(PageRequest::before(
        third.previous_cursor().expect("before").clone(),
        2,
    ))
    .await;
    assert_eq!(back, second, "the same page, cursors included");
    let last = page(PageRequest::last(2)).await;
    assert_eq!(last.items(), &all[3..]);
    assert!(last.has_previous() && !last.has_next());
}

async fn a_new_user_does_not_move_the_next_page(users: &dyn UserRepository) {
    let all = five_users(users).await;
    let first = users
        .list(PageRequest::first(2).expect("valid"))
        .await
        .expect("list");
    let next = PageRequest::after(first.next_cursor().expect("more").clone(), 2).expect("valid");

    let earlier = user_at(
        "earlier@example.com",
        all[0].created_at() - TimeDelta::days(1),
    );
    users.insert(&earlier).await.expect("insert");

    let second = users.list(next).await.expect("list");
    assert_eq!(
        second.items(),
        &all[2..4],
        "an offset would have shown all[1] again"
    );
}
