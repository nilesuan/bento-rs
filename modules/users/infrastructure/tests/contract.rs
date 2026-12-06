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
use users_domain::{Email, User, UserError, UserId, UserName, UserRepository};
use users_infrastructure::{InMemoryUserRepository, PgUserRepository};

kernel::contract_tests! {
    checks: [
        stores_and_finds_users,
        reports_a_duplicate_email_as_email_taken,
        refuses_a_second_user_with_the_same_id,
        lists_users_newest_first,
        pages_through_users_both_ways,
        a_new_user_does_not_move_the_next_page,
        users_registered_in_one_microsecond_are_listed_by_id,
        deleting_a_user_forgets_them_and_frees_their_email,
        deletion_waits_for_admitted_writes,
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

async fn deletion_waits_for_admitted_writes(users: &dyn UserRepository) {
    let ada = user("ada@example.com");
    users.insert(&ada).await.expect("register");
    let permit = users.admit(ada.id()).await.expect("admit").expect("live");
    let mut delete = Box::pin(users.delete(ada.id()));
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(50), &mut delete)
            .await
            .is_err()
    );
    drop(permit);
    assert!(delete.await.expect("delete"));
    assert!(users.admit(ada.id()).await.expect("check").is_none());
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

async fn deleting_a_user_forgets_them_and_frees_their_email(users: &dyn UserRepository) {
    let ada = user("ada@example.com");
    let bob = user("bob@example.com");
    users.insert(&ada).await.expect("insert");
    users.insert(&bob).await.expect("insert");

    assert!(
        users.delete(ada.id()).await.expect("delete"),
        "ada was there"
    );
    assert!(
        !users.delete(ada.id()).await.expect("delete again"),
        "deleting twice changes nothing"
    );

    assert_eq!(users.find_by_id(ada.id()).await.expect("by id"), None);
    assert_eq!(
        users.find_by_email(ada.email()).await.expect("by email"),
        None
    );
    assert_eq!(
        users
            .list(PageRequest::default())
            .await
            .expect("list")
            .into_items(),
        vec![bob.clone()],
        "the others stay"
    );
    let again = user("ada@example.com");
    users
        .insert(&again)
        .await
        .expect("the address is free again");
    assert_eq!(
        users.find_by_email(again.email()).await.expect("by email"),
        Some(again)
    );
}

async fn lists_users_newest_first(users: &dyn UserRepository) {
    let now = SystemClock.now();
    let older = user_at("older@example.com", now - TimeDelta::hours(1));
    let newer = user_at("newer@example.com", now);
    users.insert(&older).await.expect("insert older");
    users.insert(&newer).await.expect("insert newer");

    let listed = users.list(PageRequest::default()).await.expect("list");

    assert_eq!(listed.items(), [newer, older]);
    assert!(!listed.has_next() && !listed.has_previous());
}

/// Five users, as the list orders them: newest first, then by id. The
/// second and third registered at the same moment, so that a page of two
/// ends between them, and only a cursor that holds the id finds the third.
async fn five_users(users: &dyn UserRepository) -> Vec<User> {
    let now = SystemClock.now();
    let mut all = Vec::new();
    for (n, minutes_ago) in [3, 2, 1, 1, 0].into_iter().enumerate() {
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

    assert_eq!(all[1].created_at(), all[2].created_at());
    assert_eq!(first.items(), &all[..2]);
    assert_eq!(second.items(), &all[2..4], "past a tie, by id");
    assert_eq!(third.items(), &all[4..]);
    assert_eq!(third.next_cursor(), None, "the last page");

    let back = page(PageRequest::before(
        third.previous_cursor().expect("before").clone(),
        2,
    ))
    .await;
    assert_eq!(back, second, "the same page, cursors included");
    let across = page(PageRequest::after(
        first.next_cursor().expect("more").clone(),
        1,
    ))
    .await;
    assert_eq!(across.items(), &all[2..3], "on past a tie, by id");
    let tie = page(PageRequest::before(
        second.previous_cursor().expect("before").clone(),
        1,
    ))
    .await;
    assert_eq!(tie.items(), &all[1..2], "back before a tie, by id");
    let last = page(PageRequest::last(2)).await;
    assert_eq!(last.items(), &all[3..]);
    assert!(last.has_previous() && !last.has_next());
}

/// Postgres keeps time to the microsecond, so users registered within one
/// are listed by id alone; in memory too, or the adapters would disagree.
async fn users_registered_in_one_microsecond_are_listed_by_id(users: &dyn UserRepository) {
    let at = DateTime::from_timestamp(1_800_000_000, 0).expect("a time");
    let user = |id: u128, nanos: i64| {
        User::restore(
            UserId::from_uuid(uuid::Uuid::from_u128(id)),
            Email::parse(&format!("user{id}@example.com")).expect("valid email"),
            UserName::parse("Ada Lovelace").expect("valid name"),
            at + TimeDelta::nanoseconds(nanos),
        )
    };
    // By their nanoseconds the first is newer; by id, the second is first.
    let (first, second) = (user(1, 200), user(2, 100));
    users.insert(&first).await.expect("insert");
    users.insert(&second).await.expect("insert");

    let listed = users.list(PageRequest::default()).await.expect("list");

    let ids: Vec<_> = listed.items().iter().map(User::id).collect();
    assert_eq!(ids, [second.id(), first.id()]);
}

async fn a_new_user_does_not_move_the_next_page(users: &dyn UserRepository) {
    let all = five_users(users).await;
    let first = users
        .list(PageRequest::first(2).expect("valid"))
        .await
        .expect("list");
    let next = PageRequest::after(first.next_cursor().expect("more").clone(), 2).expect("valid");

    let newest = user_at(
        "newest@example.com",
        all[0].created_at() + TimeDelta::minutes(1),
    );
    users.insert(&newest).await.expect("insert");

    let second = users.list(next).await.expect("list");
    assert_eq!(
        second.items(),
        &all[2..4],
        "an offset would have shown all[1] again"
    );
}

/// The row read past a page only says that more follow: a corrupt one
/// there fails nothing, until a page holds it.
#[sqlx::test(migrator = "users_infrastructure::MIGRATOR")]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn a_corrupt_row_past_the_page_fails_only_the_page_that_holds_it(pool: PgPool) {
    let users = PgUserRepository::new(with_read_only_reader(pool.clone()));
    let all = five_users(&users).await;
    sqlx::query("UPDATE users.users SET email = 'not an email' WHERE id = $1")
        .bind(all[2].id().as_uuid())
        .execute(&pool)
        .await
        .expect("corrupt a row");

    let first = users
        .list(PageRequest::first(2).expect("valid"))
        .await
        .expect("the corrupt row is past the page");
    assert_eq!(first.items(), &all[..2]);
    assert!(first.has_next());

    let err = users
        .list(PageRequest::first(3).expect("valid"))
        .await
        .unwrap_err();
    assert_eq!(err.code(), "internal");
}
