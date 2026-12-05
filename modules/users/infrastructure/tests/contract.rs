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
use kernel::{AppError, Clock, PageRequest, SystemClock};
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
        pages_through_users,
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
        users.list(PageRequest::default()).await.expect("list"),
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

    assert_eq!(listed, vec![older, newer], "by creation, not by insertion");
}

async fn pages_through_users(users: &dyn UserRepository) {
    let now = SystemClock.now();
    let first = user_at("first@example.com", now - TimeDelta::hours(1));
    let second = user_at("second@example.com", now);
    users.insert(&first).await.expect("insert first");
    users.insert(&second).await.expect("insert second");

    let page = PageRequest::new(Some(1), Some(1)).expect("valid page");

    assert_eq!(users.list(page).await.expect("list"), vec![second]);
}
