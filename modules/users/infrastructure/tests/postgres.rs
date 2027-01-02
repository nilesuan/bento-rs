//! What only Postgres can show: its table of changes refuses to have a
//! record edited or removed (ADR 0046), a row that an earlier release wrote
//! still loads, an internal error made of a constraint that a row broke logs
//! no value of the row, and what becomes of an address and a name that are
//! encrypted (ADR 0184): neither is readable in the table, nobody gets the
//! address of another without the key, nor a row that was not asked for, a
//! row that is broken, or has a time that Bento does not hold, takes no other
//! with it, what an earlier release changes is what counts, a look for an
//! address tells nobody whether it has an account, and each address has one
//! account while the key changes. Ignored by default, like the contract's
//! Postgres run.

// These are tests: a panic in one, or in a helper of one, fails that
// test, as it should (ADR 0063).
#![allow(clippy::indexing_slicing, clippy::panic)]

use std::{
    slice,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use kernel::{Actor, AppError, Change, Clock, PageRequest, SystemClock, TimeDelta, Timestamp};
use platform::{
    config::{EncryptionConfig, EncryptionMode},
    crypto::{Encryption, ModuleKeys, Renewed},
    testing::{encrypted_columns_are_there, is_readable_in, module_keys, statements_of},
};
use sqlx::{AssertSqlSafe, PgPool, postgres::PgPoolOptions};
use users_domain::{
    Corrected, Correction, Email, StoredAddress, User, UserId, UserName, UserRepository,
    authorization::{self, CORRECT_USER, DELETE_USER},
};
use users_infrastructure::{ENCRYPTED, PgUserRepository};
use uuid::Uuid;

const ON: EncryptionMode = EncryptionMode::On;
const BOTH: EncryptionMode = EncryptionMode::Both;
const OFF: EncryptionMode = EncryptionMode::Off;

/// The users in `pool`'s database, with `APP_ENCRYPTION` set to `mode`, and
/// what encrypts them.
async fn instance(pool: &PgPool, mode: EncryptionMode) -> (PgUserRepository, ModuleKeys) {
    let keys = module_keys(pool, "users", ENCRYPTED, mode).await;
    (PgUserRepository::new(pool.clone(), keys.clone()), keys)
}

async fn users(pool: &PgPool, mode: EncryptionMode) -> PgUserRepository {
    instance(pool, mode).await.0
}

fn user_at(email: &str, at: Timestamp) -> User {
    User::register(address(email), name("Ada Lovelace"), at)
}

fn user(email: &str) -> User {
    user_at(email, SystemClock.now().trunc_subsecs(6))
}

fn address(email: &str) -> Email {
    Email::parse(email).expect("valid email")
}

fn name(name: &str) -> UserName {
    UserName::parse(name).expect("valid name")
}

/// What a correction leaves of a user: everything can be read, or all but
/// their name.
const WHOLE: Option<Corrected> = Some(Corrected::Whole);
const NAMELESS: Option<Corrected> = Some(Corrected::NameUnreadable);

/// What `users` answer to `correction` of the user `id`, by the system.
async fn correct(
    users: &PgUserRepository,
    id: UserId,
    correction: Correction,
) -> Result<Option<Corrected>, AppError> {
    let resource = authorization::user(id.as_uuid());
    let change = Change::new(&Actor::system(), CORRECT_USER, resource, SystemClock.now());
    users.correct(id, &correction, &change).await
}

/// Whether there was a user `id`, whom the system deletes.
async fn delete(users: &PgUserRepository, id: UserId) -> Result<bool, AppError> {
    let resource = authorization::user(id.as_uuid());
    let change = Change::new(&Actor::system(), DELETE_USER, resource, SystemClock.now());
    users.delete(id, &change).await
}

async fn all(users: &PgUserRepository) -> Vec<User> {
    UserRepository::list(users, PageRequest::first(100).expect("a page"))
        .await
        .expect("the list")
        .into_items()
}

async fn by_email(users: &PgUserRepository, email: &str) -> Option<User> {
    users.find_by_email(&address(email)).await.expect("a look")
}

/// A new version of the key, and every row anew with it, as `bento keys
/// rotate users` does.
async fn rotate(keys: &ModuleKeys) -> Renewed {
    keys.new_version().await.expect("a new version");
    let mut renewed = Renewed::default();
    keys.renew(&mut renewed).await.expect("over every row");
    renewed
}

/// Runs a statement of somebody who can write to the table, on two users.
async fn write(pool: &PgPool, statement: &'static str, one: UserId, other: UserId) {
    let written = sqlx::query(statement)
        .bind(one.as_uuid())
        .bind(other.as_uuid())
        .execute(pool)
        .await
        .expect("a statement that the table takes");
    assert_ne!(written.rows_affected(), 0, "it changes something");
}

// The tests are in a module named after the integration whose service
// they need, which CI selects them by (xtask/src/integrations.rs).
mod postgres {
    use super::*;

    #[sqlx::test(migrator = "users_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn records_of_changes_are_never_edited_or_removed(pool: PgPool) {
        platform::testing::changes_refuse_edits(&pool, "users.changes").await;
    }

    #[sqlx::test(migrator = "users_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn each_table_says_whose_rows_it_holds(pool: PgPool) {
        let tables = users_infrastructure::TABLES;
        platform::testing::tables_are_listed(&pool, "users", tables).await;
    }

    #[sqlx::test(migrator = "users_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn the_migrations_make_what_encryption_needs(pool: PgPool) {
        encrypted_columns_are_there(&pool, "users", ENCRYPTED).await;
    }

    /// As an instance of the release before writes one, which an instance of
    /// this one reads while `APP_ENCRYPTION` is `both`.
    async fn insert_as_before(pool: &PgPool, id: Uuid, email: &str, name: &str) {
        sqlx::query(
            "INSERT INTO users.users (id, email, name, created_at) VALUES ($1, $2, $3, now())",
        )
        .bind(id)
        .bind(email)
        .bind(name)
        .execute(pool)
        .await
        .expect("insert a row as an earlier release could");
    }

    #[sqlx::test(migrator = "users_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_name_that_an_earlier_release_stored_still_loads(pool: PgPool) {
        let (before, keys) = instance(&pool, BOTH).await;
        let mut stored_ones = Vec::new();
        for (stored, read) in [
            // Earlier releases accepted U+2028 and U+2029 inside a name, and
            // kept the characters that control the direction of text.
            ("Ada\u{2028}Lovelace", "Ada Lovelace"),
            ("Ada\u{202e}", "Ada"),
            ("\u{202e}", "\u{fffd}"),
        ] {
            let id = Uuid::now_v7();
            insert_as_before(&pool, id, &format!("{id}@example.com"), stored).await;

            let user = before.find_by_id(UserId::from_uuid(id)).await;
            let user = user.expect("the row loads").expect("the user is found");
            assert_eq!(user.name().as_str(), read);
            stored_ones.push(user);
        }

        // And once it is encrypted, for a start with `on`.
        assert_eq!(rotate(&keys).await.left_out(), 0);
        let users = users(&pool, ON).await;
        for user in stored_ones {
            let found = users.find_by_id(user.id()).await.expect("the row loads");
            assert_eq!(found, Some(user));
        }
    }

    #[sqlx::test(migrator = "users_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn an_address_that_an_earlier_release_stored_still_loads(pool: PgPool) {
        // Earlier releases accepted invisible characters inside an address,
        // such as this zero-width space.
        let stored = "ada\u{200b}@example.com";
        let id = Uuid::now_v7();
        insert_as_before(&pool, id, stored, "Ada").await;

        for mode in [OFF, BOTH, ON] {
            if mode == ON {
                rotate(&instance(&pool, BOTH).await.1).await;
            }
            let users = users(&pool, mode).await;
            let user = users
                .find_by_id(UserId::from_uuid(id))
                .await
                .expect("the row loads")
                .expect("the user is found");
            let found = users
                .find_by_email(&Email::from_stored(stored).expect("an account may have it"))
                .await
                .expect("the row loads by its address too");

            assert_eq!(user.email().as_str(), stored, "{mode:?}");
            assert_eq!(found.as_ref(), Some(&user), "{mode:?}");
            assert_eq!(all(&users).await, [user], "{mode:?}");
        }
    }

    /// Postgres's detail quotes the row that broke a unique constraint, and
    /// sqlx's `Debug` prints it: an internal error made of it, as an adapter
    /// makes of what it does not expect, logs the constraint's name, never
    /// the row's values (KI-18).
    #[sqlx::test(migrator = "users_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn an_internal_error_names_the_constraint_a_row_broke_and_none_of_its_values(
        pool: PgPool,
    ) {
        let insert = || {
            sqlx::query(
                "INSERT INTO users.users (id, email, name, created_at) \
                 VALUES ($1, 'ada@example.com', 'Ada', now())",
            )
            .bind(Uuid::now_v7())
            .execute(&pool)
        };
        insert().await.expect("the first row is stored");
        let taken = insert().await.expect_err("the address is taken");
        let source = format!("{taken:?}");
        assert!(
            source.contains("ada@example.com"),
            "Postgres's detail quotes the row: {source}"
        );

        let details = format!("{:?}", AppError::internal(taken));

        assert!(!details.contains("ada@example.com"), "{details}");
        assert!(details.contains("users_email_key"), "{details}");
    }

    #[sqlx::test(migrator = "users_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn whoever_reads_the_table_learns_no_address_and_no_name(pool: PgPool) {
        for (mode, is_readable) in [(ON, false), (BOTH, true), (OFF, true)] {
            let users = users(&pool, mode).await;
            let ada = user("ada@example.com");
            users.insert(&ada).await.expect("insert");
            for value in ["ada@example.com", "ADA@", "Ada Lovelace", "Lovelace"] {
                let found = is_readable_in(&pool, "users.users", value).await;
                let expected = is_readable && value != "ADA@";
                assert_eq!(found, expected, "{value} with {mode:?}");
            }

            let king = Correction::Email(address("king@example.com"));
            let corrected = correct(&users, ada.id(), king).await;
            assert_eq!(corrected.expect("corrected"), WHOLE);
            for value in ["ada@example.com", "king@example.com"] {
                let found = is_readable_in(&pool, "users.users", value).await;
                let expected = is_readable && value == "king@example.com";
                assert_eq!(found, expected, "{value} with {mode:?}, corrected");
                let recorded = is_readable_in(&pool, "users.changes", value).await;
                assert!(!recorded, "{value} in the record");
            }
            assert!(delete(&users, ada.id()).await.expect("deleted"));
        }
    }

    /// Way 11 of #462. Eve has an account, and can write to the table. She
    /// wants to be the admin Ada, by her own address on Ada's row, which she
    /// would then ask a new password for.
    #[sqlx::test(migrator = "users_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn an_address_that_somebody_put_on_another_row_is_nobodys(pool: PgPool) {
        const PUT: [(&str, &str); 4] = [
            (
                "readable",
                "UPDATE users.users SET email = 'eve@example.com', name = 'Eve' \
                 WHERE id = $1 AND id <> $2",
            ),
            (
                "readable, and said to be stored so",
                "UPDATE users.users SET email = 'eve@example.com', name = 'Eve', \
                     encrypted_email = NULL, encrypted_name = NULL, key_version = 0, \
                     email_fingerprint = NULL \
                 WHERE id = $1 AND id <> $2",
            ),
            (
                "as it is encrypted in her own",
                "WITH eve AS (DELETE FROM users.users WHERE id = $2 RETURNING *) \
                 UPDATE users.users AS ada SET encrypted_email = eve.encrypted_email, \
                     email_fingerprint = eve.email_fingerprint, key_version = eve.key_version \
                 FROM eve WHERE ada.id = $1",
            ),
            (
                "with her whole row, under Ada's id",
                "WITH ada AS (DELETE FROM users.users WHERE id = $1 RETURNING id) \
                 UPDATE users.users AS eve SET id = ada.id FROM ada WHERE eve.id = $2",
            ),
        ];
        let users = users(&pool, ON).await;
        for (how, statement) in PUT {
            let (ada, eve) = (user("ada@example.com"), user("eve@example.com"));
            users.insert(&ada).await.expect("insert Ada");
            users.insert(&eve).await.expect("insert Eve");

            // In one statement, a row that goes still has its address, so
            // the index refuses what two would do.
            let mut tx = pool.begin().await.expect("begin");
            sqlx::raw_sql(
                "DROP INDEX users.users_email_fingerprint_key; \
                 ALTER TABLE users.users DROP CONSTRAINT users_pkey",
            )
            .execute(&mut *tx)
            .await
            .expect("no index is in her way");
            let written = sqlx::query(statement)
                .bind(ada.id().as_uuid())
                .bind(eve.id().as_uuid())
                .execute(&mut *tx)
                .await
                .expect(how);
            assert_eq!(written.rows_affected(), 1, "{how}");
            sqlx::raw_sql(
                "ALTER TABLE users.users ADD PRIMARY KEY (id); \
                 CREATE UNIQUE INDEX users_email_fingerprint_key \
                     ON users.users (email_fingerprint)",
            )
            .execute(&mut *tx)
            .await
            .expect("each is unique all the same");
            tx.commit().await.expect("commit");

            let found = by_email(&users, "eve@example.com").await;
            let found = found.map(|user| user.id());
            assert_ne!(found, Some(ada.id()), "{how}");
            let is_ada = users.find_by_id(ada.id()).await;
            if let Ok(Some(user)) = &is_ada {
                assert_eq!(user.email(), ada.email(), "{how}");
            }
            sqlx::raw_sql("DELETE FROM users.users")
                .execute(&pool)
                .await
                .expect("for the next");
        }
    }

    #[sqlx::test(migrator = "users_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_broken_row_takes_no_other_from_a_page_and_is_not_taken_for_deleted(pool: PgPool) {
        let users = users(&pool, ON).await;
        let now = SystemClock.now().trunc_subsecs(6);
        let mut people = Vec::new();
        for minutes in 0..5 {
            let person = user_at(
                &format!("user{minutes}@example.com"),
                now - TimeDelta::minutes(minutes),
            );
            users.insert(&person).await.expect("insert");
            people.push(person);
        }
        // The second gets the third's name, and the fourth an unknown key.
        let (second, third) = (people[1].id(), people[2].id());
        let copied = "UPDATE users.users AS one SET encrypted_name = other.encrypted_name \
                      FROM users.users AS other WHERE one.id = $1 AND other.id = $2";
        write(&pool, copied, second, third).await;
        let renumbered = "UPDATE users.users SET key_version = 7 WHERE id = $1 AND id <> $2";
        write(&pool, renumbered, people[3].id(), third).await;
        let whole = [people[0].clone(), people[2].clone(), people[4].clone()];

        assert_eq!(all(&users).await, whole);
        let page = |request: Result<PageRequest, AppError>| {
            let request = request.expect("a page");
            async { UserRepository::list(&users, request).await.expect("a page") }
        };
        let first = page(PageRequest::first(2)).await;
        assert_eq!(first.items(), &whole[..2], "the page is full");
        let next = first.next_cursor().expect("more").clone();
        let second_page = page(PageRequest::after(next, 2)).await;
        assert_eq!(second_page.items(), &whole[2..]);
        assert!(!second_page.has_next());
        let before = second_page.previous_cursor().expect("before").clone();
        assert_eq!(page(PageRequest::before(before, 2)).await, first);

        for broken in [&people[1], &people[3]] {
            let by_id = users.find_by_id(broken.id()).await;
            assert_eq!(by_id.expect_err("it is there").code(), "internal");
            // Nobody signs in by it, and its address is still taken.
            let address = broken.email().as_str();
            assert_eq!(by_email(&users, address).await, None);
            let again = users.insert(&user(address)).await;
            assert_eq!(again.expect_err("taken").code(), "users.email_taken");
        }
    }

    /// Else whoever asks for a new password for an address could tell from
    /// how long it takes, or from an error, whether somebody has it (ADR
    /// 0146).
    #[sqlx::test(migrator = "users_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_look_for_an_address_is_the_same_whether_somebody_has_it_or_not(pool: PgPool) {
        const NOBODY: &str = "nobody@example.com";
        for mode in [ON, BOTH, OFF] {
            let users = users(&pool, mode).await;
            for (email, breaks) in [
                ("ada@example.com", None),
                (
                    "nameless@example.com",
                    Some("name = '', encrypted_name = NULL"),
                ),
                ("timeless@example.com", Some("created_at = 'infinity'")),
            ] {
                let user = user(email);
                users.insert(&user).await.expect("insert");
                if let Some(breaks) = breaks {
                    let broken = format!("UPDATE users.users SET {breaks} WHERE id = $1");
                    let broken = sqlx::query(AssertSqlSafe(broken)).bind(user.id().as_uuid());
                    broken.execute(&pool).await.expect("a broken row");
                }
            }

            let (nobody, for_nobody) = statements_of(by_email(&users, NOBODY)).await;
            assert_eq!(nobody, None);
            assert_eq!(for_nobody.len(), 2, "{mode:?}: {for_nobody:#?}");
            for (email, is_found) in [
                ("ada@example.com", true),
                ("nameless@example.com", false),
                ("timeless@example.com", false),
            ] {
                let (found, ran) = statements_of(by_email(&users, email)).await;
                assert_eq!(found.is_some(), is_found, "{email} with {mode:?}");
                assert_eq!(ran, for_nobody, "{email} with {mode:?}");
            }
            sqlx::raw_sql("DELETE FROM users.users")
                .execute(&pool)
                .await
                .expect("for the next");
        }
    }

    /// Whoever can create an operator in the database chooses which row a
    /// query finds. Eve would be the admin Ada by it, for each module that
    /// asks whose account an id or an address is, and could have her address
    /// put in Ada's place.
    #[sqlx::test(migrator = "users_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_row_that_was_not_asked_for_is_nobodys(pool: PgPool) {
        let (ada, eve) = (user("ada@example.com"), user("eve@example.com"));
        let honest = users(&pool, ON).await;
        for user in [&ada, &eve] {
            honest.insert(user).await.expect("insert");
        }
        let lie = format!(
            "CREATE SCHEMA mine; \
             CREATE FUNCTION mine.finds(uuid, uuid) RETURNS boolean LANGUAGE sql IMMUTABLE \
                 AS $$ SELECT $1 OPERATOR(pg_catalog.=) '{}' $$; \
             CREATE OPERATOR mine.= (LEFTARG = uuid, RIGHTARG = uuid, FUNCTION = mine.finds)",
            ada.id().as_uuid()
        );
        let made = sqlx::raw_sql(AssertSqlSafe(lie)).execute(&pool).await;
        made.expect("an operator that finds Ada for whatever id is asked for");
        let options = (*pool.connect_options()).clone();
        let options = options.options([("search_path", "mine,pg_catalog,public")]);
        let lied_to = PgPoolOptions::new().connect_with(options).await;
        let lied_to = lied_to.expect("connections");
        let found: Uuid = sqlx::query_scalar("SELECT id FROM users.users WHERE id = $1")
            .bind(eve.id().as_uuid())
            .fetch_one(&lied_to)
            .await
            .expect("somebody");
        assert_eq!(found, ada.id().as_uuid(), "the operator is in use");
        let lied_to = users(&lied_to, ON).await;

        let as_eve = [
            lied_to.find_by_id(eve.id()).await.map(|_| ()),
            lied_to.find_by_email(eve.email()).await.map(|_| ()),
            lied_to.among(&[eve.id()]).await.map(|_| ()),
            lied_to.address_of(eve.id()).await.map(|_| ()),
            correct(&lied_to, eve.id(), Correction::Name(name("Ada")))
                .await
                .map(|_| ()),
            correct(
                &lied_to,
                eve.id(),
                Correction::Email(address("eve2@example.com")),
            )
            .await
            .map(|_| ()),
        ];
        for (number, answer) in as_eve.into_iter().enumerate() {
            let refused = answer.expect_err("a row that nobody asked for");
            let why = std::error::Error::source(&refused)
                .expect("why")
                .to_string();
            let asked = "a query for rows of users.users by their ids gave one that it did not \
                         ask for";
            assert!(why.starts_with(asked), "{number}: {why}");
        }
        for user in [ada, eve] {
            let as_before = honest.find_by_id(user.id()).await.expect("their row");
            assert_eq!(as_before, Some(user));
        }
    }

    /// Whoever can write to the table can give an account a time that no page
    /// of a list goes on after. It takes nobody else from the list, on
    /// whatever page.
    #[sqlx::test(migrator = "users_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_time_out_of_range_takes_no_list_away(pool: PgPool) {
        let users = users(&pool, ON).await;
        // The latest and the earliest that both hold, and some between.
        let held = [
            "9999-12-31 23:59:59.999999+00",
            "2026-12-29 10:00:00+00",
            "2026-12-29 10:00:00+00",
            "2026-12-28 10:00:00+00",
            "4714-11-24 00:00:00+00 BC",
        ];
        let others = ["infinity", "294276-12-31", "20000-01-01", "-infinity"];
        let mut listed = Vec::new();
        for (number, time) in others.iter().chain(&held).chain(&others).enumerate() {
            let person = user(&format!("user{number}@example.com"));
            users.insert(&person).await.expect("insert");
            sqlx::query("UPDATE users.users SET created_at = $2::text::timestamptz WHERE id = $1")
                .bind(person.id().as_uuid())
                .bind(time)
                .execute(&pool)
                .await
                .expect("the table takes any time");
            if held.contains(time) {
                listed.push(person.id());
            }
        }
        // Of two at one time, the one with the later id comes first.
        listed.swap(1, 2);

        for forward in [true, false] {
            assert_eq!(walk(&users, forward).await, listed, "forward: {forward}");
        }
    }

    /// Everyone on the list, two on a page, from its start or from its end.
    async fn walk(users: &PgUserRepository, forward: bool) -> Vec<UserId> {
        let mut found = Vec::new();
        let mut request = if forward {
            PageRequest::first(2)
        } else {
            PageRequest::last(2)
        };
        loop {
            let page = UserRepository::list(users, request.expect("a page")).await;
            let page = page.expect("the list").map(|user| user.id());
            let (next, at) = if forward {
                (page.next_cursor().cloned(), found.len())
            } else {
                (page.previous_cursor().cloned(), 0)
            };
            found.splice(at..at, page.into_items());
            let Some(next) = next else { return found };
            request = if forward {
                PageRequest::after(next, 2)
            } else {
                PageRequest::before(next, 2)
            };
        }
    }

    #[sqlx::test(migrator = "users_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_correction_puts_a_broken_row_right(pool: PgPool) {
        let users = users(&pool, ON).await;
        let (ada, bob) = (user("ada@example.com"), user("bob@example.com"));
        users.insert(&ada).await.expect("insert Ada");
        users.insert(&bob).await.expect("insert Bob");
        let swapped = "UPDATE users.users AS one SET encrypted_email = other.encrypted_email, \
                           encrypted_name = other.encrypted_name \
                       FROM users.users AS other \
                       WHERE one.id IN ($1, $2) AND other.id IN ($1, $2) AND one.id <> other.id";
        write(&pool, swapped, ada.id(), bob.id()).await;
        assert_eq!(all(&users).await, []);

        // Not by the name first: what the row is found by would be lost.
        let early = correct(&users, ada.id(), Correction::Name(name("Ada"))).await;
        assert_eq!(early.expect_err("no address").code(), "internal");
        let email = Correction::Email(ada.email().clone());
        let corrected = correct(&users, ada.id(), email).await;
        assert_eq!(corrected.expect("corrected"), NAMELESS);
        assert!(users.find_by_id(ada.id()).await.is_err(), "it has no name");
        let named = Correction::Name(ada.name().clone());
        let corrected = correct(&users, ada.id(), named).await;
        assert_eq!(corrected.expect("corrected"), WHOLE);

        assert_eq!(all(&users).await, slice::from_ref(&ada));
        assert_eq!(by_email(&users, "ada@example.com").await, Some(ada));
        let is_bob = by_email(&users, "bob@example.com").await;
        assert_eq!(is_bob, None, "his is broken yet");
    }

    /// A fingerprint is there once. So whoever breaks Ada's row can keep her
    /// address from her for good, by a row that has the fingerprint of it, and
    /// that nobody finds by it. An operator who gives her the address has made
    /// sure that it is hers. Somebody who signs up with it has not.
    #[sqlx::test(migrator = "users_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_correction_takes_an_address_from_a_row_that_does_not_hold_it(pool: PgPool) {
        const MOVED: [(&str, &str); 3] = [
            (
                "the two rows, each under the id of the other",
                "UPDATE users.users SET id = CASE id WHEN $1 THEN $2 ELSE $1 END \
                 WHERE id IN ($1, $2)",
            ),
            (
                "their fingerprints alone",
                "UPDATE users.users AS one SET email_fingerprint = other.email_fingerprint \
                 FROM users.users AS other \
                 WHERE one.id IN ($1, $2) AND other.id IN ($1, $2) AND one.id <> other.id",
            ),
            (
                "a copy of hers under his id, and hers broken",
                "WITH ada AS (UPDATE users.users SET encrypted_email = '\\x01', \
                         email_fingerprint = '\\x01' \
                     WHERE id = $1 RETURNING id) \
                 UPDATE users.users AS bob SET encrypted_email = hers.encrypted_email, \
                     email_fingerprint = hers.email_fingerprint \
                 FROM users.users AS hers WHERE bob.id = $2 AND hers.id = $1",
            ),
        ];
        let users = users(&pool, ON).await;
        for (how, statement) in MOVED {
            let (ada, bob) = (user("ada@example.com"), user("bob@example.com"));
            users.insert(&ada).await.expect("insert Ada");
            users.insert(&bob).await.expect("insert Bob");
            let mut tx = pool.begin().await.expect("begin");
            // Each of these takes several statements while the indexes are
            // there, and leaves both unique.
            const INDEXES: [&str; 2] = [
                "DROP INDEX users.users_email_fingerprint_key; \
                 ALTER TABLE users.users DROP CONSTRAINT users_pkey",
                "ALTER TABLE users.users ADD PRIMARY KEY (id); \
                 CREATE UNIQUE INDEX users_email_fingerprint_key \
                     ON users.users (email_fingerprint)",
            ];
            let dropped = sqlx::raw_sql(INDEXES[0]).execute(&mut *tx).await;
            dropped.expect("no index is in the way");
            let moved = sqlx::query(statement)
                .bind(ada.id().as_uuid())
                .bind(bob.id().as_uuid());
            moved.execute(&mut *tx).await.expect(how);
            let made = sqlx::raw_sql(INDEXES[1]).execute(&mut *tx).await;
            made.expect("each is unique all the same");
            tx.commit().await.expect("commit");

            let eve = users.insert(&user("ada@example.com")).await;
            assert_eq!(eve.expect_err(how).code(), "users.email_taken", "{how}");

            for (person, other) in [(&ada, &bob), (&bob, &ada)] {
                let email = Correction::Email(person.email().clone());
                let corrected = correct(&users, person.id(), email).await;
                corrected.expect(how);
                let named = Correction::Name(person.name().clone());
                let corrected = correct(&users, person.id(), named).await;
                assert_eq!(corrected.expect(how), WHOLE, "{how}");
                let found = by_email(&users, person.email().as_str()).await;
                let found = found.map(|user| user.id());
                assert_eq!(found, Some(person.id()), "{how}");
                let has_one = "SELECT email_fingerprint IS NOT NULL FROM users.users WHERE id = $1";
                let has_one = sqlx::query_scalar(has_one).bind(other.id().as_uuid());
                let has_one: bool = has_one.fetch_one(&pool).await.expect(how);
                assert!(has_one, "{how}: a start goes on beside the other row");
            }
            let gone = sqlx::raw_sql("DELETE FROM users.users")
                .execute(&pool)
                .await;
            gone.expect("for the next");
        }
    }

    /// A row without one is nobody's, and nothing would name it. Whoever takes
    /// a readable address out with SQL leaves none beside an encrypted one,
    /// which the trigger takes away as well.
    #[sqlx::test(migrator = "users_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_row_has_an_address_and_a_name(pool: PgPool) {
        let users = users(&pool, BOTH).await;
        let ada = user("ada@example.com");
        users.insert(&ada).await.expect("insert");
        for (emptied, check) in [
            ("email = NULL", "users_has_an_address"),
            ("name = NULL", "users_has_a_name"),
            (
                "email = NULL, name = NULL, encrypted_email = NULL, encrypted_name = NULL, \
                 email_fingerprint = NULL, key_version = NULL",
                "users_has_a",
            ),
        ] {
            let emptied = format!("UPDATE users.users SET {emptied} WHERE id = $1");
            let emptied = sqlx::query(AssertSqlSafe(emptied)).bind(ada.id().as_uuid());
            let refused = emptied.execute(&pool).await.expect_err(check);
            let refused = refused.as_database_error().expect("the table's answer");
            assert!(refused.is_check_violation(), "{check}");
            let broken = refused.constraint().unwrap_or_default();
            assert!(broken.starts_with(check), "{broken}");
        }
        assert_eq!(by_email(&users, "ada@example.com").await, Some(ada));
    }

    /// Else a row that somebody wrote, and that was never an account, would
    /// stay for good. To delete one, only its address is asked for, and that
    /// nobody can read it is an answer.
    #[sqlx::test(migrator = "users_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_broken_row_can_be_deleted(pool: PgPool) {
        let users = users(&pool, ON).await;
        for (breaks, is_address_known) in [
            ("encrypted_email = '\\x01'", false),
            ("email = 'eve@example.com'", false),
            ("key_version = NULL", false),
            ("key_version = 7", false),
            ("encrypted_name = '\\x01'", true),
            ("created_at = 'infinity'", true),
        ] {
            let ada = user("ada@example.com");
            users.insert(&ada).await.expect("insert");
            let broken = format!("UPDATE users.users SET {breaks} WHERE id = $1");
            let broken = sqlx::query(AssertSqlSafe(broken)).bind(ada.id().as_uuid());
            broken.execute(&pool).await.expect("the table takes it");
            assert!(users.find_by_id(ada.id()).await.is_err(), "{breaks}");

            let stored = if is_address_known {
                StoredAddress::Known(ada.email().clone())
            } else {
                StoredAddress::Unreadable
            };
            let address = users.address_of(ada.id()).await.expect(breaks);
            assert_eq!(address, Some(stored), "{breaks}");
            assert!(delete(&users, ada.id()).await.expect(breaks), "{breaks}");
            assert_eq!(users.address_of(ada.id()).await.expect(breaks), None);
        }
    }

    /// The row is right, and an instance with the right settings reads it.
    #[sqlx::test(migrator = "users_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn an_address_that_takes_another_root_key_is_not_called_unreadable(pool: PgPool) {
        let start = async |mode, key: &str, previous: Option<&str>| {
            let encryption = Encryption::new(&EncryptionConfig {
                mode,
                key: Some(key.repeat(Encryption::MIN_KEY_BYTES)),
                previous_keys: Vec::from_iter(
                    previous.map(|key| key.repeat(Encryption::MIN_KEY_BYTES)),
                ),
            });
            let encryption = encryption.expect("root keys");
            let keys = ModuleKeys::start("users", pool.clone().into(), ENCRYPTED, &encryption);
            keys.await.expect("the module's key")
        };
        let old = [start(ON, "a", None).await, start(BOTH, "a", None).await];
        let new = start(ON, "b", Some("a")).await;
        new.new_version()
            .await
            .expect("a version that `a` does not open");
        let ada = user("ada@example.com");
        let users = PgUserRepository::new(pool.clone(), new);
        users.insert(&ada).await.expect("insert");

        for keys in old {
            let users = PgUserRepository::new(pool.clone(), keys);
            let refused = users.address_of(ada.id()).await;
            assert_eq!(refused.expect_err("an answer").code(), "internal");
        }
    }

    /// The runbook has an operator say of a version that nothing opens any
    /// more that it is retired, such as one that somebody put back after the
    /// root key had changed. What needs it is lost then, and is replaced.
    #[sqlx::test(migrator = "users_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_row_on_a_version_that_was_given_up_is_put_right(pool: PgPool) {
        let start = async |key: &str| {
            let encryption = Encryption::new(&EncryptionConfig {
                mode: ON,
                key: Some(key.repeat(Encryption::MIN_KEY_BYTES)),
                previous_keys: Vec::new(),
            });
            let encryption = encryption.expect("a root key");
            ModuleKeys::start("users", pool.clone().into(), ENCRYPTED, &encryption).await
        };
        let ada = user("ada@example.com");
        let keys = start("a").await.expect("the module's key");
        let users = PgUserRepository::new(pool.clone(), keys);
        users.insert(&ada).await.expect("insert");
        assert!(start("b").await.is_err(), "nothing opens its version");
        let retired = "UPDATE users.data_keys SET retired_at = now()";
        sqlx::raw_sql(retired)
            .execute(&pool)
            .await
            .expect("retired");
        let keys = start("b").await.expect("a version of its own");
        let users = PgUserRepository::new(pool.clone(), keys);

        assert!(users.find_by_id(ada.id()).await.is_err());
        assert_eq!(by_email(&users, "ada@example.com").await, None);
        let address = users.address_of(ada.id()).await.expect("an answer");
        assert_eq!(address, Some(StoredAddress::Unreadable));
        let email = Correction::Email(ada.email().clone());
        let corrected = correct(&users, ada.id(), email).await;
        assert_eq!(corrected.expect("corrected"), NAMELESS);
        let name = Correction::Name(ada.name().clone());
        let corrected = correct(&users, ada.id(), name).await;
        assert_eq!(corrected.expect("corrected"), WHOLE);
        assert_eq!(all(&users).await, [ada]);
    }

    /// Whoever can write to the table can have a row name a version of the
    /// key that did not encrypt it, or none, such as an admin's. The name is
    /// lost then where the key has changed since, and no reason to leave the
    /// address as it is.
    #[sqlx::test(migrator = "users_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_row_that_names_another_version_of_the_key_is_put_right(pool: PgPool) {
        for (mode, has_changed) in [(ON, false), (ON, true), (BOTH, false), (BOTH, true)] {
            // The key does not change while a row names one that there is not.
            let another = (!has_changed).then_some("7");
            for version in ["0", "NULL", "-1"].into_iter().chain(another) {
                let how = format!("{version} with {mode:?}, another key: {has_changed}");
                let (users, keys) = instance(&pool, mode).await;
                let ada = user("ada@example.com");
                users.insert(&ada).await.expect("insert");
                let named = format!("UPDATE users.users SET key_version = {version} WHERE id = $1");
                let named = sqlx::query(AssertSqlSafe(named)).bind(ada.id().as_uuid());
                named.execute(&pool).await.expect("the table takes it");
                if has_changed {
                    assert_eq!(rotate(&keys).await.left_out(), 1, "{how}");
                }
                assert!(users.find_by_id(ada.id()).await.is_err(), "{how}");
                assert_eq!(by_email(&users, "ada@example.com").await, None, "{how}");

                let email = Correction::Email(ada.email().clone());
                let corrected = correct(&users, ada.id(), email).await;
                // It opens again with the version that the row names now, or
                // is lost.
                let left = if has_changed { NAMELESS } else { WHOLE };
                assert_eq!(corrected.expect(&how), left, "{how}");
                let is_whole = users.find_by_id(ada.id()).await.is_ok();
                assert_eq!(is_whole, !has_changed, "{how}");
                let named = Correction::Name(ada.name().clone());
                let corrected = correct(&users, ada.id(), named).await;
                assert_eq!(corrected.expect(&how), WHOLE, "{how}");

                assert_eq!(all(&users).await, slice::from_ref(&ada), "{how}");
                assert_eq!(by_email(&users, "ada@example.com").await, Some(ada));
                sqlx::raw_sql("DELETE FROM users.users")
                    .execute(&pool)
                    .await
                    .expect("for the next");
            }
        }
    }

    /// While `APP_ENCRYPTION` is `both`, an instance of the release before
    /// writes the readable columns alone. What was encrypted there is then of
    /// the address before, by which its owner would be back once only
    /// encrypted ones count.
    #[sqlx::test(migrator = "users_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn what_an_earlier_release_changed_is_what_counts(pool: PgPool) {
        let (both, keys) = instance(&pool, BOTH).await;
        let (ada, bob) = (user("ada@example.com"), user("bob@example.com"));
        for user in [&ada, &bob] {
            both.insert(user).await.expect("insert");
        }

        // An address, and a name.
        let moved = "UPDATE users.users SET email = 'king@example.com' WHERE id = $1 AND id <> $2";
        write(&pool, moved, ada.id(), bob.id()).await;
        let named = "UPDATE users.users SET name = 'Robert' WHERE id = $1 AND id <> $2";
        write(&pool, named, bob.id(), ada.id()).await;

        assert_eq!(by_email(&both, "ada@example.com").await, None);
        let king = by_email(&both, "king@example.com").await.expect("found");
        assert_eq!((king.id(), king.name()), (ada.id(), ada.name()));
        let robert = by_email(&both, "bob@example.com").await.expect("found");
        assert_eq!((robert.id(), robert.name().as_str()), (bob.id(), "Robert"));
        // Somebody else may have the address that she had.
        let new = user("ada@example.com");
        both.insert(&new).await.expect("it is free");

        assert_eq!(rotate(&keys).await.left_out(), 0);
        let on = users(&pool, ON).await;
        for user in [&king, &robert, &new] {
            let found = by_email(&on, user.email().as_str()).await;
            assert_eq!(found.as_ref(), Some(user));
        }
        assert_eq!(all(&on).await.len(), 3);
    }

    /// Eve can write to the table, while readable values count too. She puts
    /// her address on the admin Ada's row, and has the database keep what is
    /// encrypted there.
    #[sqlx::test(migrator = "users_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_readable_address_beside_an_encrypted_one_is_nobodys_unless_it_is_the_same(
        pool: PgPool,
    ) {
        let users = users(&pool, BOTH).await;
        let ada = user("ada@example.com");
        users.insert(&ada).await.expect("insert");
        sqlx::raw_sql(
            "ALTER TABLE users.users DISABLE TRIGGER users_drop_the_value_before; \
             UPDATE users.users SET email = 'eve@example.com'",
        )
        .execute(&pool)
        .await
        .expect("her address");

        assert_eq!(by_email(&users, "eve@example.com").await, None);
        let by_id = users.find_by_id(ada.id()).await.expect_err("whose is it?");
        let why = std::error::Error::source(&by_id).expect("why").to_string();
        assert!(
            why.contains("is not the text that the readable column holds"),
            "{why}"
        );
        assert_eq!(all(&users).await, []);
        let email = Correction::Email(ada.email().clone());
        let corrected = correct(&users, ada.id(), email).await;
        assert_eq!(corrected.expect("corrected"), WHOLE);
        assert_eq!(by_email(&users, "ada@example.com").await, Some(ada));
    }

    /// While a deployment replaces the release before, and on the way back
    /// to it.
    #[sqlx::test(migrator = "users_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn two_releases_know_the_same_people_and_give_no_address_twice(pool: PgPool) {
        let users = users(&pool, BOTH).await;
        let (ada, bob) = (Uuid::now_v7(), user("bob@example.com"));
        insert_as_before(&pool, ada, "ada@example.com", "Ada").await;
        users.insert(&bob).await.expect("insert");

        let found = by_email(&users, "ada@example.com").await.expect("found");
        assert_eq!(found.id().as_uuid(), ada);
        let taken = users.insert(&user("ada@example.com")).await;
        assert_eq!(taken.expect_err("taken").code(), "users.email_taken");
        let before: (Uuid, String) =
            sqlx::query_as("SELECT id, name FROM users.users WHERE email = 'bob@example.com'")
                .fetch_one(&pool)
                .await
                .expect("the release before finds him");
        assert_eq!(before, (bob.id().as_uuid(), "Ada Lovelace".to_owned()));
        let twice = sqlx::query(
            "INSERT INTO users.users (id, email, name, created_at) \
             VALUES (gen_random_uuid(), 'bob@example.com', 'Bob', now())",
        )
        .execute(&pool)
        .await
        .expect_err("the release before may not have him twice");
        let twice = twice.as_database_error().expect("an answer");
        assert_eq!(twice.constraint(), Some("users_email_key"));

        // Hers gets the form of the others as it is corrected.
        let king = Correction::Email(address("king@example.com"));
        let ada = UserId::from_uuid(ada);
        let corrected = correct(&users, ada, king).await;
        assert_eq!(corrected.expect("corrected"), WHOLE);
        let version: Option<i32> =
            sqlx::query_scalar("SELECT key_version FROM users.users WHERE id = $1")
                .bind(ada.as_uuid())
                .fetch_one(&pool)
                .await
                .expect("her row");
        assert_eq!(version, Some(1));
    }

    /// The trial of #461. Three instances sign the same address up at the
    /// same moment, one of them again later, while an operator changes the
    /// key without a pause, corrects names, and two instances look for those
    /// who are there.
    #[sqlx::test(migrator = "users_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn an_address_has_one_account_and_is_found_while_the_key_changes(pool: PgPool) {
        const ADDRESSES: usize = 200;
        // The database takes a while over each account, so that a new key
        // comes between a look for its address and its row now and then.
        sqlx::raw_sql(
            "CREATE FUNCTION users.dawdle() RETURNS trigger LANGUAGE plpgsql AS \
             $$ BEGIN PERFORM pg_sleep(0.006); RETURN NEW; END; $$; \
             CREATE TRIGGER dawdle BEFORE INSERT ON users.users \
             FOR EACH ROW EXECUTE FUNCTION users.dawdle()",
        )
        .execute(&pool)
        .await
        .expect("a slow database");
        let known: Arc<Mutex<Vec<User>>> = Arc::default();
        let is_done = Arc::new(AtomicBool::new(false));

        let (_, operator) = instance(&pool, ON).await;
        let changed = tokio::spawn({
            let is_done = is_done.clone();
            async move {
                let (mut changes, mut left) = (0, 0);
                while !is_done.load(Ordering::SeqCst) {
                    left += rotate(&operator).await.left_out();
                    changes += 1;
                }
                (changes, left)
            }
        });
        let looks = Arc::new(AtomicUsize::new(0));
        let mut looked = Vec::new();
        for _ in 0..2 {
            let users = users(&pool, ON).await;
            let (known, is_done, looks) = (known.clone(), is_done.clone(), looks.clone());
            looked.push(tokio::spawn(async move {
                let mut missed = Vec::new();
                while !is_done.load(Ordering::SeqCst) {
                    let look = looks.fetch_add(1, Ordering::SeqCst);
                    let one = {
                        let known = known.lock().expect("the known ones");
                        known.get(look % known.len().max(1)).cloned()
                    };
                    if let Some(user) = one {
                        let found = users.find_by_email(user.email()).await;
                        let found = found.expect("a look").map(|user| user.id());
                        if found != Some(user.id()) {
                            missed.push((user, found));
                        }
                    }
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
                missed
            }));
        }

        let mut sign_up = Vec::new();
        for _ in 0..3 {
            sign_up.push(users(&pool, ON).await);
        }
        let (mut made, mut refused) = (0, 0);
        for number in 0..ADDRESSES {
            let email = format!("{number}@example.com");
            let again = format!("{}@example.com", number / 2);
            let mut signed_up = Vec::new();
            for (users, start) in sign_up.iter().zip([0, 2, 4]) {
                let (users, user) = (users.clone(), user(&email));
                signed_up.push(tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(start)).await;
                    let done = users.insert(&user).await;
                    (user, done)
                }));
            }
            let mut answers = Vec::new();
            for one in signed_up {
                answers.push(one.await.expect("an answer"));
            }
            let late = user(&again);
            let done = sign_up[number % 3].insert(&late).await;
            answers.push((late, done));
            for (user, done) in answers {
                match done {
                    Ok(()) => {
                        made += 1;
                        known.lock().expect("the known ones").push(user);
                    }
                    Err(taken) => {
                        assert_eq!(taken.code(), "users.email_taken");
                        refused += 1;
                    }
                }
            }
            if number % 5 == 0 {
                let id = known.lock().expect("the known ones")[number / 2].id();
                let named = Correction::Name(name(&format!("Number {number}")));
                let done = correct(&sign_up[number % 3], id, named).await;
                assert_eq!(done.expect("another name"), WHOLE);
            }
        }
        is_done.store(true, Ordering::SeqCst);
        let (changes, left) = changed.await.expect("each change of the key");
        let mut missed = Vec::new();
        for looked in looked {
            missed.extend(looked.await.expect("the looks"));
        }

        let looks = looks.load(Ordering::SeqCst);
        println!(
            "{changes} changes of the key, {looks} looks of which {} missed, {made} accounts \
             for {ADDRESSES} addresses, {refused} refused",
            missed.len()
        );
        assert!(changes > 10, "the key has changed {changes} times");
        assert!(looks > ADDRESSES, "{looks} looks");
        assert_eq!(made, ADDRESSES, "somebody has two accounts");
        assert_eq!(missed, [], "known addresses that were not found");
        assert_eq!(left, 0, "rows that could not get the new key");
        let users = users(&pool, ON).await;
        let mut listed = all(&users).await.len();
        let mut page = UserRepository::list(&users, PageRequest::first(100).expect("a page"))
            .await
            .expect("the list");
        while let Some(next) = page.next_cursor().cloned() {
            let next = PageRequest::after(next, 100).expect("a page");
            page = UserRepository::list(&users, next).await.expect("the list");
            listed += page.items().len();
        }
        assert_eq!(listed, ADDRESSES, "each is in the list");
    }
}
