//! `PgUserRepository` against a real database.
//!
//! Ignored by default because they need Postgres: `DATABASE_URL` must point
//! at a server where the user may create databases (`docker compose up -d`
//! gives you one). Run them with `cargo test -- --include-ignored`; CI does.
//! `#[sqlx::test]` creates a fresh database for each test and applies this
//! module's migrations.

use kernel::{AppError, Clock, PageRequest, SystemClock};
use sqlx::PgPool;
use users_domain::{Email, User, UserError, UserName, UserRepository};
use users_infrastructure::PgUserRepository;

fn user(email: &str) -> User {
    User::register(
        Email::parse(email).expect("valid email"),
        UserName::parse("Ada Lovelace").expect("valid name"),
        SystemClock.now(),
    )
}

#[sqlx::test(migrator = "users_infrastructure::MIGRATOR")]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn stores_and_finds_users(pool: PgPool) {
    let users = PgUserRepository::new(pool);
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
        users.list(PageRequest::default()).await.expect("list"),
        vec![ada]
    );
}

#[sqlx::test(migrator = "users_infrastructure::MIGRATOR")]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn reports_a_duplicate_email_as_email_taken(pool: PgPool) {
    let users = PgUserRepository::new(pool);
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

#[sqlx::test(migrator = "users_infrastructure::MIGRATOR")]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn pages_through_users_oldest_first(pool: PgPool) {
    let users = PgUserRepository::new(pool);
    let first = user("first@example.com");
    let second = user("second@example.com");
    users.insert(&first).await.expect("insert first");
    users.insert(&second).await.expect("insert second");

    let page = PageRequest::new(Some(1), Some(1)).expect("valid page");

    assert_eq!(users.list(page).await.expect("list"), vec![second]);
}
