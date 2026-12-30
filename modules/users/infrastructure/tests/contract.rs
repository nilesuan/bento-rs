//! The contract of [`UserRepository`], of [`ChangeLog`], the records it
//! saves, and of [`Erasures`], run against both adapters: the in-memory one, and
//! `PgUserRepository` against a real database, with each value of
//! `APP_ENCRYPTION`. Passing all is what lets one replace the other.
//!
//! The Postgres tests are ignored by default because they need Postgres:
//! `DATABASE_URL` must point at a server where the user may create
//! databases (`docker compose up -d` gives you one). Run them with
//! `cargo test -- --include-ignored`; CI does. `#[sqlx::test]` creates a
//! fresh database for each test and applies this module's migrations.

// These are tests: a panic in one, or in a helper of one, fails that
// test, as it should (ADR 0063).
#![allow(clippy::indexing_slicing, clippy::panic, clippy::string_slice)]

use kernel::{
    Actor, AppError, Change, ChangeFilter, Clock, CursorKey as _, Page, PageRequest, SystemClock,
    TimeAndId, TimeDelta, Timestamp,
};
use platform::{
    config::EncryptionMode,
    testing::{module_keys, with_read_only_reader},
};
use sqlx::PgPool;
use users_domain::{
    ChangeLog, Corrected, Correction, Email, Erasure, Erasures, LastPass, StoredAddress, User,
    UserError, UserId, UserName, UserRepository,
    authorization::{self, CORRECT_USER, DELETE_USER},
};
use users_infrastructure::{ENCRYPTED, InMemoryUserRepository, PgUserRepository};
use uuid::Uuid;

kernel::contract_tests! {
    checks: [
        stores_and_finds_users,
        tells_the_address_of_whoever_is_there,
        tells_which_of_many_ids_users_have,
        reports_a_duplicate_email_as_email_taken,
        refuses_a_second_user_with_the_same_id,
        lists_users_newest_first,
        pages_through_users_both_ways,
        a_cursor_from_before_4714_bc_is_older_than_every_user,
        a_new_user_does_not_move_the_next_page,
        users_registered_in_one_microsecond_are_listed_by_id,
        deleting_a_user_forgets_them_and_frees_their_email,
        duplicate_change_leaves_the_user_and_log_intact,
        records_who_deleted_each_user,
        a_correction_changes_one_of_the_two_and_is_recorded,
        an_address_is_free_once_its_user_has_another,
        a_correction_that_fails_changes_and_records_nothing,
        an_erasure_lasts_until_its_latest_last_pass_ends_it,
        deletions_at_once_share_one_erasure,
        no_pass_makes_an_erasure_that_has_ended_or_another_go_on,
        an_earlier_releases_last_pass_ends_only_an_erasure_without_a_latest_pass,
        an_earlier_releases_last_pass_ends_only_an_erasure_that_began_before_it_was_due,
        a_pass_given_as_an_erasure_begins_holds_it_against_a_last_pass_that_names_none,
        an_ended_erasure_holds_its_id_for_the_window_after_it_ended,
        only_erasures_that_ended_the_window_ago_are_forgotten,
    ];

    #[tokio::test]
    in_memory() => InMemoryUserRepository::default();

    #[sqlx::test(migrator = "users_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    postgres(pool: PgPool) => postgres_users(pool, EncryptionMode::On).await;
}

/// The users in `pool`'s database, with `APP_ENCRYPTION` set to `mode`.
async fn postgres_users(pool: PgPool, mode: EncryptionMode) -> PgUserRepository {
    let keys = module_keys(&pool, "users", ENCRYPTED, mode).await;
    PgUserRepository::new(with_read_only_reader(pool), keys)
}

/// What is kept of the users themselves, with `APP_ENCRYPTION` set to `both`:
/// it is stored encrypted and readable.
mod both {
    use super::*;

    kernel::contract_tests! {
        checks: [
            stores_and_finds_users,
            tells_the_address_of_whoever_is_there,
            reports_a_duplicate_email_as_email_taken,
            refuses_a_second_user_with_the_same_id,
            pages_through_users_both_ways,
            deleting_a_user_forgets_them_and_frees_their_email,
            a_correction_changes_one_of_the_two_and_is_recorded,
            an_address_is_free_once_its_user_has_another,
            a_correction_that_fails_changes_and_records_nothing,
        ];

        #[sqlx::test(migrator = "users_infrastructure::MIGRATOR")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        postgres(pool: PgPool) => postgres_users(pool, EncryptionMode::Both).await;
    }
}

/// As [`both`], with `APP_ENCRYPTION` set to `off`: it is stored readable.
mod off {
    use super::*;

    kernel::contract_tests! {
        checks: [
            stores_and_finds_users,
            tells_the_address_of_whoever_is_there,
            reports_a_duplicate_email_as_email_taken,
            refuses_a_second_user_with_the_same_id,
            pages_through_users_both_ways,
            deleting_a_user_forgets_them_and_frees_their_email,
            a_correction_changes_one_of_the_two_and_is_recorded,
            an_address_is_free_once_its_user_has_another,
            a_correction_that_fails_changes_and_records_nothing,
        ];

        #[sqlx::test(migrator = "users_infrastructure::MIGRATOR")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        postgres(pool: PgPool) => postgres_users(pool, EncryptionMode::Off).await;
    }
}

/// An adapter of the three ports, as each of ours is: the records are read
/// from the store that saves them.
trait Store: UserRepository + ChangeLog + Erasures {}
impl<T: UserRepository + ChangeLog + Erasures> Store for T {}

/// The record of `by` deleting `user`, `at`.
fn deleted_by(by: &Actor, user: &User, at: Timestamp) -> Change {
    let id = user.id().as_uuid();
    Change::new(by, DELETE_USER, authorization::user(id), at).principal(id)
}

async fn recorded(users: &dyn Store, filter: &ChangeFilter) -> Vec<Change> {
    let changes = ChangeLog::list(users, filter, PageRequest::first(100).expect("a page"));
    without_the_key(changes.await.expect("the changes"))
}

/// The records in `page`, but for the one that the module got its key, which
/// is recorded there too in Postgres.
fn without_the_key(page: Page<Change>) -> Vec<Change> {
    let mut changes = page.into_items();
    changes.retain(|change| change.action != "users:MakeKey");
    changes
}

fn user_at(email: &str, at: Timestamp) -> User {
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

async fn tells_the_address_of_whoever_is_there(users: &dyn Store) {
    let ada = user("ada@example.com");
    users.insert(&ada).await.expect("insert");
    let address = users.address_of(ada.id()).await.expect("an answer");
    assert_eq!(address, Some(StoredAddress::Known(ada.email().clone())));

    let done = correct(users, ada.id(), email("king@example.com")).await;
    assert_eq!(done.expect("another address"), WHOLE);
    let king = Email::parse("king@example.com").expect("valid email");
    let address = users.address_of(ada.id()).await.expect("an answer");
    assert_eq!(address, Some(StoredAddress::Known(king)));

    let gone = deleted_by(&Actor::system(), &ada, SystemClock.now());
    assert!(users.delete(ada.id(), &gone).await.expect("delete"));
    let address = users.address_of(ada.id()).await.expect("an answer");
    assert_eq!(address, None);
}

async fn tells_which_of_many_ids_users_have(users: &dyn UserRepository) {
    let (ada, bob) = (user("ada@example.com"), user("bob@example.com"));
    for user in [&ada, &bob] {
        users.insert(user).await.expect("insert");
    }
    let unknown = user("eve@example.com").id();

    let asked = [bob.id(), unknown, ada.id(), bob.id()];
    let mut known = users.among(&asked).await.expect("among");
    known.sort_by_key(|id| id.as_uuid());

    let mut both = [ada.id(), bob.id()];
    both.sort_by_key(|id| id.as_uuid());
    assert_eq!(known, both, "each once");
    assert_eq!(users.among(&[unknown]).await.expect("among"), []);
    assert_eq!(users.among(&[]).await.expect("among"), []);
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

async fn deleting_a_user_forgets_them_and_frees_their_email(users: &dyn Store) {
    let ada = user("ada@example.com");
    let bob = user("bob@example.com");
    users.insert(&ada).await.expect("insert");
    users.insert(&bob).await.expect("insert");
    let admin = Actor::user(Uuid::now_v7());
    let deletion = deleted_by(&admin, &ada, SystemClock.now());

    assert!(
        users.delete(ada.id(), &deletion).await.expect("delete"),
        "ada was there"
    );
    let again = deleted_by(&admin, &ada, SystemClock.now());
    assert!(
        !users.delete(ada.id(), &again).await.expect("delete again"),
        "deleting twice changes nothing"
    );
    assert_eq!(
        recorded(users, &ChangeFilter::default()).await,
        [deletion],
        "only the deletion that deleted her is recorded"
    );

    assert_eq!(users.find_by_id(ada.id()).await.expect("by id"), None);
    assert_eq!(
        users.find_by_email(ada.email()).await.expect("by email"),
        None
    );
    assert_eq!(
        UserRepository::list(users, PageRequest::default())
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

/// A client can make up a cursor, with a time that Postgres refuses: one
/// from before 4714 BC. No user is older than it.
async fn a_cursor_from_before_4714_bc_is_older_than_every_user(users: &dyn UserRepository) {
    let all = five_users(users).await;
    let cursor = TimeAndId::new(Timestamp::MIN, Uuid::nil()).to_cursor();
    let page = |request: Result<PageRequest, AppError>| async {
        users
            .list(request.expect("a valid page"))
            .await
            .expect("list")
    };

    let after = page(PageRequest::after(cursor.clone(), 2)).await;
    assert!(after.items().is_empty() && !after.has_next());

    let before = page(PageRequest::before(cursor, 2)).await;
    assert_eq!(before.items(), &all[3..], "the oldest");
    assert!(before.has_previous(), "newer ones come before them");
}

/// Postgres keeps time to the microsecond, so users registered within one
/// are listed by id alone; in memory too, or the adapters would disagree.
async fn users_registered_in_one_microsecond_are_listed_by_id(users: &dyn UserRepository) {
    let at = Timestamp::from_timestamp(1_800_000_000, 0).expect("a time");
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

async fn duplicate_change_leaves_the_user_and_log_intact(users: &dyn Store) {
    let ada = user("ada@example.com");
    let bob = user("bob@example.com");
    users.insert(&ada).await.expect("insert Ada");
    users.insert(&bob).await.expect("insert Bob");
    let admin = Actor::user(Uuid::now_v7());
    let now = SystemClock.now();
    let first = deleted_by(&admin, &ada, now);
    assert!(users.delete(ada.id(), &first).await.expect("delete Ada"));
    assert!(!users.delete(ada.id(), &first).await.expect("Ada is gone"));

    let mut duplicate = deleted_by(&admin, &bob, now);
    duplicate.id = first.id;
    let err = users
        .delete(bob.id(), &duplicate)
        .await
        .expect_err("duplicate change id");
    assert_eq!(err.code(), "internal");
    assert_eq!(users.find_by_id(bob.id()).await.expect("by id"), Some(bob));
    assert_eq!(recorded(users, &ChangeFilter::default()).await, [first]);
}

fn email(email: &str) -> Correction {
    Correction::Email(Email::parse(email).expect("valid email"))
}

fn name(name: &str) -> Correction {
    Correction::Name(UserName::parse(name).expect("valid name"))
}

/// The record of the system correcting the user `id`.
fn corrected(id: UserId) -> Change {
    let id = id.as_uuid();
    let at = SystemClock.now().trunc_subsecs(6);
    Change::new(&Actor::system(), CORRECT_USER, authorization::user(id), at).principal(id)
}

/// What a correction leaves of a user whose address and name can be read.
const WHOLE: Option<Corrected> = Some(Corrected::Whole);

/// What `users` answer to `correction` of the user `id`, by the system.
async fn correct(
    users: &dyn UserRepository,
    id: UserId,
    correction: Correction,
) -> Result<Option<Corrected>, AppError> {
    users.correct(id, &correction, &corrected(id)).await
}

async fn a_correction_changes_one_of_the_two_and_is_recorded(users: &dyn Store) {
    let (ada, bob) = (user("ada@exmaple.com"), user("bob@example.com"));
    users.insert(&ada).await.expect("insert Ada");
    users.insert(&bob).await.expect("insert Bob");
    let changes = [corrected(ada.id()), corrected(ada.id())];

    let address = Email::parse("ada@example.com").expect("valid email");
    let done = users
        .correct(ada.id(), &email("ada@example.com"), &changes[0])
        .await;
    assert_eq!(done.expect("another address"), WHOLE);
    let with_address = User::restore(
        ada.id(),
        address.clone(),
        ada.name().clone(),
        ada.created_at(),
    );
    let found = users.find_by_id(ada.id()).await.expect("by id");
    assert_eq!(found, Some(with_address));

    let done = users
        .correct(ada.id(), &name("Ada King"), &changes[1])
        .await;
    assert_eq!(done.expect("another name"), WHOLE);
    let with_both = User::restore(
        ada.id(),
        address,
        UserName::parse("Ada King").expect("valid name"),
        ada.created_at(),
    );
    assert_eq!(
        users
            .find_by_email(with_both.email())
            .await
            .expect("by email"),
        Some(with_both)
    );

    let found = users.find_by_id(bob.id()).await.expect("by id");
    assert_eq!(found, Some(bob), "nobody else's");
    let mut recorded = recorded(users, &ChangeFilter::default()).await;
    recorded.sort_by_key(|change| change.id);
    assert_eq!(recorded, changes);
}

async fn an_address_is_free_once_its_user_has_another(users: &dyn UserRepository) {
    let ada = user("ada@example.com");
    users.insert(&ada).await.expect("insert");
    let done = correct(users, ada.id(), email("king@example.com")).await;
    assert_eq!(done.expect("another address"), WHOLE);

    let old = users.find_by_email(ada.email()).await;
    assert_eq!(old.expect("by the old address"), None);
    let next = user("ada@example.com");
    users.insert(&next).await.expect("the old address is free");
    let taken = users.insert(&user("king@example.com")).await;
    let taken = taken.expect_err("the new one is not");
    assert_eq!(taken.code(), AppError::from(UserError::EmailTaken).code());
    // Nor may the next one take it, but have again what she has.
    let taken = correct(users, next.id(), email("king@example.com")).await;
    let taken = taken.expect_err("another user's address");
    assert_eq!(taken.code(), AppError::from(UserError::EmailTaken).code());
    let done = correct(users, next.id(), email("ada@example.com")).await;
    assert_eq!(done.expect("her own address"), WHOLE);
    let found = users.find_by_email(next.email()).await.expect("by email");
    assert_eq!(found, Some(next));
}

async fn a_correction_that_fails_changes_and_records_nothing(users: &dyn Store) {
    let (ada, bob) = (user("ada@example.com"), user("bob@example.com"));
    users.insert(&ada).await.expect("insert Ada");
    users.insert(&bob).await.expect("insert Bob");

    let taken = correct(users, ada.id(), email("bob@example.com")).await;
    assert_eq!(
        taken.expect_err("Bob's").code(),
        AppError::from(UserError::EmailTaken).code()
    );
    for correction in [email("cyd@example.com"), name("Cyd")] {
        let done = correct(users, UserId::generate(), correction).await;
        assert_eq!(done.expect("an answer"), None, "nobody is there");
    }
    assert_eq!(recorded(users, &ChangeFilter::default()).await, []);

    // Nor does one that is not recorded.
    let change = corrected(ada.id());
    let done = users.correct(ada.id(), &name("Ada King"), &change).await;
    assert_eq!(done.expect("another name"), WHOLE);
    for correction in [email("king@example.com"), name("Ada")] {
        let failed = users.correct(ada.id(), &correction, &change).await;
        assert_eq!(failed.expect_err("recorded once").code(), "internal");
    }
    let found = users.find_by_id(ada.id()).await.expect("by id");
    let found = found.expect("Ada");
    assert_eq!(found.email(), ada.email());
    assert_eq!(found.name().as_str(), "Ada King");
    assert_eq!(recorded(users, &ChangeFilter::default()).await, [change]);
    let bobs = users.find_by_email(bob.email()).await.expect("by email");
    assert_eq!(bobs, Some(bob));
}

async fn records_who_deleted_each_user(users: &dyn Store) {
    let (admin, robot) = (Uuid::now_v7(), Uuid::now_v7());
    let now = SystemClock.now();
    let mut records = Vec::new();
    let mut deleted = Vec::new();
    for (minutes, email, by) in [
        (0, "ada@example.com", Actor::user(admin)),
        (1, "bob@example.com", Actor::service_account(robot)),
        (2, "cyd@example.com", Actor::user(admin)),
        // The erasure's own deletion, when the request that queued it
        // could not delete the account.
        (3, "dee@example.com", Actor::system()),
    ] {
        let gone = user(email);
        users.insert(&gone).await.expect("insert");
        let change = deleted_by(&by, &gone, now + TimeDelta::minutes(minutes));
        assert!(users.delete(gone.id(), &change).await.expect("delete"));
        records.push(change);
        deleted.push(gone.id().as_uuid());
    }
    records.reverse();

    assert_eq!(
        recorded(users, &ChangeFilter::default()).await,
        records,
        "each record as given, the newest first, and nothing else"
    );
    let by_the_admin = ChangeFilter {
        actor: Some(admin),
        ..ChangeFilter::default()
    };
    assert_eq!(
        recorded(users, &by_the_admin).await,
        [records[1].clone(), records[3].clone()]
    );
    let about_bob = ChangeFilter {
        principal: Some(deleted[1]),
        ..ChangeFilter::default()
    };
    assert_eq!(recorded(users, &about_bob).await, &records[2..3]);
    let on_bob = ChangeFilter {
        resource: Some(authorization::user(deleted[1])),
        ..ChangeFilter::default()
    };
    assert_eq!(recorded(users, &on_bob).await, &records[2..3]);
    let first = ChangeLog::list(
        users,
        &ChangeFilter::default(),
        PageRequest::first(3).expect("a page"),
    )
    .await
    .expect("a page");
    let rest = ChangeLog::list(
        users,
        &ChangeFilter::default(),
        PageRequest::after(first.next_cursor().expect("more").clone(), 3).expect("a page"),
    )
    .await
    .expect("a page");
    assert_eq!(first.items(), &records[..3]);
    assert_eq!(without_the_key(rest), &records[3..]);
}

async fn erasure_of(erasures: &dyn Erasures, id: UserId) -> Option<Erasure> {
    erasures.erasure(id).await.expect("the erasure")
}

/// When the erasures in these checks begin, unless they say.
const BEGUN: &str = "2026-01-01T00:00:00Z";

fn at(time: &str) -> Timestamp {
    time.parse().expect("a time")
}

/// Begins the erasure of `id`, as `erasure` unless one has begun, and
/// returns the id of the one that has.
async fn begin(erasures: &dyn Erasures, id: UserId, erasure: Uuid) -> Uuid {
    begin_at(erasures, id, erasure, at(BEGUN)).await
}

/// Begins the erasure of `id` `when`, as [`begin`] does.
async fn begin_at(erasures: &dyn Erasures, id: UserId, erasure: Uuid, when: Timestamp) -> Uuid {
    erasures
        .begin_erasure(id, erasure, when, None)
        .await
        .expect("begin the erasure")
}

/// A last pass that an earlier release queued, due `due`.
fn unnamed(due: &str) -> LastPass {
    LastPass::Unnamed(at(due))
}

async fn an_erasure_lasts_until_its_latest_last_pass_ends_it(erasures: &dyn Store) {
    let (ada, bob) = (
        UserId::from_uuid(Uuid::now_v7()),
        UserId::from_uuid(Uuid::now_v7()),
    );
    let (hers, his) = (Uuid::now_v7(), Uuid::now_v7());
    let (first, second, third) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
    assert_eq!(erasure_of(erasures, ada).await, None, "none has begun");

    assert_eq!(begin(erasures, ada, hers).await, hers);
    assert_eq!(begin(erasures, bob, his).await, his, "another's");
    let begun = Erasure {
        id: hers,
        first_pass_done: false,
        latest_pass: None,
        ended: false,
    };
    assert_eq!(erasure_of(erasures, ada).await, Some(begun));
    assert_eq!(
        begin(erasures, ada, Uuid::now_v7()).await,
        hers,
        "a deletion tried again shares the erasure that has begun"
    );
    assert_eq!(erasure_of(erasures, ada).await, Some(begun), "unchanged");

    // The first try of the first pass fails once the account is gone.
    assert!(
        erasures
            .set_latest_pass(ada, hers, first, false)
            .await
            .expect("a last pass")
    );
    assert!(
        !erasures
            .end_erasure(ada, LastPass::Named(first))
            .await
            .expect("end"),
        "not while the first pass has not succeeded"
    );
    // A later try succeeds.
    assert!(
        erasures
            .set_latest_pass(ada, hers, second, true)
            .await
            .expect("a later last pass")
    );
    assert_eq!(
        erasure_of(erasures, ada).await,
        Some(Erasure {
            id: hers,
            first_pass_done: true,
            latest_pass: Some(second),
            ended: false,
        })
    );
    assert_eq!(
        begin(erasures, ada, Uuid::now_v7()).await,
        hers,
        "a first pass of the earlier release joins it"
    );
    assert_eq!(
        erasure_of(erasures, ada)
            .await
            .map(|erasure| erasure.latest_pass),
        Some(Some(second)),
        "beginning again changes nothing"
    );
    assert!(
        erasures
            .set_latest_pass(ada, hers, third, false)
            .await
            .expect("a last pass queued after the first pass has succeeded")
    );
    assert_eq!(
        erasure_of(erasures, ada).await,
        Some(Erasure {
            id: hers,
            first_pass_done: true,
            latest_pass: Some(third),
            ended: false,
        }),
        "a first pass that has succeeded stays so"
    );
    for (superseded, name) in [(first, "first"), (second, "second")] {
        assert!(
            !erasures
                .end_erasure(ada, LastPass::Named(superseded))
                .await
                .expect("end"),
            "the {name} pass is not the latest"
        );
        assert!(
            !erasures
                .end_erasure(ada, unnamed("2026-01-01T00:02:00Z"))
                .await
                .expect("end"),
            "nor is an earlier release's"
        );
    }

    assert!(
        erasures
            .end_erasure(ada, LastPass::Named(third))
            .await
            .expect("end")
    );
    let ended = Erasure {
        id: hers,
        first_pass_done: true,
        latest_pass: Some(third),
        ended: true,
    };
    assert_eq!(
        erasure_of(erasures, ada).await,
        Some(ended),
        "it has ended, and its record is kept"
    );
    assert!(
        !erasures
            .end_erasure(ada, LastPass::Named(third))
            .await
            .expect("end"),
        "once"
    );
    assert!(
        !erasures
            .set_latest_pass(ada, hers, Uuid::now_v7(), true)
            .await
            .expect("a last pass of an erasure that has ended"),
        "no pass makes it go on"
    );
    assert_eq!(erasure_of(erasures, ada).await, Some(ended), "unchanged");
    assert_eq!(
        erasure_of(erasures, bob).await,
        Some(Erasure {
            id: his,
            first_pass_done: false,
            latest_pass: None,
            ended: false,
        }),
        "another user's erasure goes on"
    );
    let next = Uuid::now_v7();
    assert_eq!(
        begin(erasures, ada, next).await,
        next,
        "a later deletion of an account made since under the id begins another"
    );
    assert_eq!(
        erasure_of(erasures, ada).await,
        Some(Erasure {
            id: next,
            first_pass_done: false,
            latest_pass: None,
            ended: false,
        }),
        "in the place of the one that has ended"
    );
}

async fn deletions_at_once_share_one_erasure(erasures: &dyn Store) {
    let ada = UserId::from_uuid(Uuid::now_v7());
    let (one, other) = (Uuid::now_v7(), Uuid::now_v7());

    let (first, second) = tokio::join!(
        erasures.begin_erasure(ada, one, at(BEGUN), None),
        erasures.begin_erasure(ada, other, at(BEGUN), None)
    );

    let (first, second) = (first.expect("begin"), second.expect("begin"));
    assert_eq!(first, second, "one erasure");
    assert!(first == one || first == other, "{first}");
    assert_eq!(
        erasure_of(erasures, ada).await.map(|erasure| erasure.id),
        Some(first)
    );
}

async fn no_pass_makes_an_erasure_that_has_ended_or_another_go_on(erasures: &dyn Store) {
    let ada = UserId::from_uuid(Uuid::now_v7());
    let (ended, later) = (Uuid::now_v7(), Uuid::now_v7());

    assert!(
        !erasures
            .set_latest_pass(ada, ended, Uuid::now_v7(), true)
            .await
            .expect("a last pass of an erasure that has ended"),
        "no erasure has begun"
    );
    assert_eq!(erasure_of(erasures, ada).await, None, "none begins");

    begin(erasures, ada, later).await;
    assert!(
        !erasures
            .set_latest_pass(ada, ended, Uuid::now_v7(), true)
            .await
            .expect("a last pass of another erasure"),
        "not of the one that has begun"
    );
    assert_eq!(
        erasure_of(erasures, ada).await,
        Some(Erasure {
            id: later,
            first_pass_done: false,
            latest_pass: None,
            ended: false,
        }),
        "which it leaves as it is"
    );
}

async fn an_earlier_releases_last_pass_ends_only_an_erasure_without_a_latest_pass(
    erasures: &dyn Store,
) {
    let (ada, bob) = (
        UserId::from_uuid(Uuid::now_v7()),
        UserId::from_uuid(Uuid::now_v7()),
    );
    begin(erasures, ada, Uuid::now_v7()).await;
    let his = begin(erasures, bob, Uuid::now_v7()).await;
    let pass = Uuid::now_v7();
    assert!(
        erasures
            .set_latest_pass(bob, his, pass, true)
            .await
            .expect("a last pass of this release")
    );

    let due = unnamed("2026-01-01T00:02:00Z");
    assert!(erasures.end_erasure(ada, due).await.expect("end"));
    assert!(
        !erasures.end_erasure(bob, due).await.expect("end"),
        "a last pass of this release is its latest"
    );

    assert_eq!(
        erasure_of(erasures, ada).await.map(|erasure| erasure.ended),
        Some(true)
    );
    assert_eq!(
        erasure_of(erasures, bob)
            .await
            .map(|erasure| erasure.latest_pass),
        Some(Some(pass))
    );
    assert!(
        !erasures.end_erasure(ada, due).await.expect("end"),
        "none to end"
    );
}

/// A first pass that an earlier release queued begins its erasure, or
/// takes up the one that has begun, with a latest last pass that no job
/// carries, in the same write: a last pass that names none ends neither
/// until a last pass of this release, which a run of that first pass
/// queues as it succeeds, takes over, and ends it. The pass given takes the
/// place of a latest last pass only once a first pass has succeeded:
/// before, the one that a failed first try queued stays the latest, and
/// ends nothing either. Without one, begin leaves the latest last pass as
/// it is.
async fn a_pass_given_as_an_erasure_begins_holds_it_against_a_last_pass_that_names_none(
    erasures: &dyn Store,
) {
    let (ada, bob, cy) = (
        UserId::from_uuid(Uuid::now_v7()),
        UserId::from_uuid(Uuid::now_v7()),
        UserId::from_uuid(Uuid::now_v7()),
    );
    let (held, again) = (Uuid::now_v7(), Uuid::now_v7());
    let hers = erasures
        .begin_erasure(ada, Uuid::now_v7(), at(BEGUN), Some(held))
        .await
        .expect("begin");
    // Bob's: a first try that failed queued a last pass.
    let his = begin(erasures, bob, Uuid::now_v7()).await;
    let named = Uuid::now_v7();
    assert!(
        erasures
            .set_latest_pass(bob, his, named, false)
            .await
            .expect("a last pass of this release")
    );
    // Cy's: the first pass succeeded, and queued its last pass.
    let theirs = begin(erasures, cy, Uuid::now_v7()).await;
    let done = Uuid::now_v7();
    assert!(
        erasures
            .set_latest_pass(cy, theirs, done, true)
            .await
            .expect("the last pass that the first queues as it succeeds")
    );
    for (id, erasure) in [(bob, his), (cy, theirs)] {
        let taken_up = erasures
            .begin_erasure(id, Uuid::now_v7(), at(BEGUN), Some(again))
            .await
            .expect("take it up");
        assert_eq!(taken_up, erasure, "the erasure that has begun");
    }

    for (id, erasure, first_pass_done, pass) in [
        (ada, hers, false, held),
        (bob, his, false, named),
        (cy, theirs, true, again),
    ] {
        assert_eq!(
            erasure_of(erasures, id).await,
            Some(Erasure {
                id: erasure,
                first_pass_done,
                latest_pass: Some(pass),
                ended: false,
            }),
            "the pass given, unless a first try that failed queued the latest"
        );
        assert!(
            !erasures
                .end_erasure(id, unnamed("2026-01-01T00:02:00Z"))
                .await
                .expect("end"),
            "a last pass that names none does not end it"
        );
    }
    assert!(
        !erasures
            .end_erasure(cy, LastPass::Named(done))
            .await
            .expect("end"),
        "nor does the one that the pass given took the place of"
    );
    begin(erasures, ada, Uuid::now_v7()).await;
    assert_eq!(
        erasure_of(erasures, ada)
            .await
            .and_then(|erasure| erasure.latest_pass),
        Some(held),
        "begun again without one, it keeps the latest last pass"
    );

    let last = Uuid::now_v7();
    assert!(
        erasures
            .set_latest_pass(ada, hers, last, true)
            .await
            .expect("the last pass that the first queues as it succeeds")
    );
    assert!(
        erasures
            .end_erasure(ada, LastPass::Named(last))
            .await
            .expect("end"),
        "it ends the erasure"
    );
    let next = erasures
        .begin_erasure(ada, Uuid::now_v7(), at(BEGUN), Some(held))
        .await
        .expect("begin again");
    assert_ne!(
        next, hers,
        "a new erasure in the place of the one that ended"
    );
    assert_eq!(
        erasure_of(erasures, ada).await,
        Some(Erasure {
            id: next,
            first_pass_done: false,
            latest_pass: Some(held),
            ended: false,
        }),
        "with the pass given"
    );
}

/// A last pass that an earlier release queued stands for an erasure that
/// began before it was due, to the microsecond, as the deletion that the
/// earlier release served does, or one that this release's request noted
/// and that release's worker took on: not for a later erasure of the id,
/// which a deletion of an account made since under it began, and whose own
/// passes end it.
async fn an_earlier_releases_last_pass_ends_only_an_erasure_that_began_before_it_was_due(
    erasures: &dyn Store,
) {
    let ada = UserId::from_uuid(Uuid::now_v7());
    let hers = begin_at(
        erasures,
        ada,
        Uuid::now_v7(),
        at("2026-01-01T00:00:00.000001500Z"),
    )
    .await;
    assert_eq!(
        begin_at(erasures, ada, Uuid::now_v7(), at("2026-01-02T00:00:00Z")).await,
        hers,
        "a deletion tried again a day later shares it, as it began"
    );

    for due in [
        "2025-12-01T00:02:05Z",
        "2026-01-01T00:00:00.000001Z",
        "2026-01-01T00:00:00.000001999Z",
    ] {
        assert!(
            !erasures.end_erasure(ada, unnamed(due)).await.expect("end"),
            "a pass due {due} stands for an erasure that began before then"
        );
    }
    assert!(
        !erasures
            .end_erasure(ada, LastPass::Unnamed(Timestamp::MIN))
            .await
            .expect("a time that Postgres does not hold"),
        "nor before any time that Postgres holds"
    );
    assert_eq!(
        erasure_of(erasures, ada).await.map(|erasure| erasure.ended),
        Some(false),
        "so it goes on"
    );
    assert!(
        erasures
            .end_erasure(ada, unnamed("2026-01-01T00:00:00.000002Z"))
            .await
            .expect("end"),
        "a pass due a microsecond after it began ends it"
    );

    // An account made since under the id is deleted in turn.
    let later = begin_at(erasures, ada, Uuid::now_v7(), at("2026-01-03T00:00:00Z")).await;
    assert_ne!(later, hers);
    assert!(
        !erasures
            .end_erasure(ada, unnamed("2026-01-02T00:00:00Z"))
            .await
            .expect("end"),
        "a pass due before the later erasure began, though after the earlier did"
    );
    assert_eq!(
        erasure_of(erasures, ada).await,
        Some(Erasure {
            id: later,
            first_pass_done: false,
            latest_pass: None,
            ended: false,
        }),
        "the later erasure goes on"
    );
    assert!(
        erasures
            .end_erasure(ada, LastPass::Unnamed(Timestamp::MAX))
            .await
            .expect("end"),
        "but for a pass due after it began"
    );
}

/// Ends the erasure of `id`, as its latest last pass does, and returns its
/// id.
async fn ended(erasures: &dyn Erasures, id: UserId) -> Uuid {
    let (erasure, pass) = (begin(erasures, id, Uuid::now_v7()).await, Uuid::now_v7());
    assert!(
        erasures
            .set_latest_pass(id, erasure, pass, true)
            .await
            .expect("a last pass")
    );
    assert!(
        erasures
            .end_erasure(id, LastPass::Named(pass))
            .await
            .expect("end")
    );
    erasure
}

/// The window is measured by the store's own clock: here, from the moment
/// the erasure ended, which is earlier than now, so a window of nothing
/// has passed, and one of an hour has not.
async fn an_ended_erasure_holds_its_id_for_the_window_after_it_ended(erasures: &dyn Store) {
    let (ada, bob, cyd) = (
        UserId::from_uuid(Uuid::now_v7()),
        UserId::from_uuid(Uuid::now_v7()),
        UserId::from_uuid(Uuid::now_v7()),
    );
    let holds = |id, window| async move { erasures.holds(id, window).await.expect("holds") };
    assert!(!holds(ada, TimeDelta::hours(1)).await, "none has begun");

    begin(erasures, bob, Uuid::now_v7()).await;
    assert!(
        holds(bob, TimeDelta::zero()).await,
        "one that has not ended holds it, whatever the window"
    );

    ended(erasures, ada).await;
    assert!(
        holds(ada, TimeDelta::hours(1)).await,
        "within the window after it ended"
    );
    assert!(
        holds(ada, TimeDelta::MAX).await,
        "and within one longer than any time"
    );
    assert!(
        !holds(ada, TimeDelta::zero()).await,
        "not once the window has passed"
    );
    assert!(!holds(cyd, TimeDelta::zero()).await, "nor another's id");

    begin(erasures, ada, Uuid::now_v7()).await;
    assert!(
        holds(ada, TimeDelta::zero()).await,
        "a later erasure of the id holds it again"
    );
}

async fn only_erasures_that_ended_the_window_ago_are_forgotten(erasures: &dyn Store) {
    let (ada, bob, cyd) = (
        UserId::from_uuid(Uuid::now_v7()),
        UserId::from_uuid(Uuid::now_v7()),
        UserId::from_uuid(Uuid::now_v7()),
    );
    ended(erasures, ada).await;
    ended(erasures, bob).await;
    let going_on = begin(erasures, cyd, Uuid::now_v7()).await;

    assert_eq!(
        erasures
            .forget_ended(TimeDelta::hours(1), 10)
            .await
            .expect("forget"),
        0,
        "not within the window"
    );
    assert_eq!(
        erasures
            .forget_ended(TimeDelta::zero(), 1)
            .await
            .expect("forget"),
        1,
        "up to the limit"
    );
    assert_eq!(
        erasures
            .forget_ended(TimeDelta::zero(), 10)
            .await
            .expect("forget"),
        1,
        "then the rest"
    );

    assert_eq!(erasure_of(erasures, ada).await, None);
    assert_eq!(erasure_of(erasures, bob).await, None);
    assert_eq!(
        erasure_of(erasures, cyd).await.map(|erasure| erasure.id),
        Some(going_on),
        "one that has not ended stays"
    );
    assert!(
        !erasures
            .holds(ada, TimeDelta::hours(1))
            .await
            .expect("holds"),
        "a forgotten one holds nothing"
    );
}
