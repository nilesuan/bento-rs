//! What only Postgres can show: its table of changes refuses to have a
//! record edited or removed (ADR 0046), a row that an earlier release
//! wrote still loads, and an internal error made of a constraint that a
//! row broke logs no value of the row. Ignored by default, like the
//! contract's Postgres run.

use kernel::AppError;
use sqlx::PgPool;
use users_domain::{Email, UserId, UserRepository};
use users_infrastructure::PgUserRepository;
use uuid::Uuid;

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
    async fn a_name_that_an_earlier_release_stored_still_loads(pool: PgPool) {
        for (stored, read) in [
            // Earlier releases accepted U+2028 and U+2029 inside a name, and
            // kept the characters that turn the text after them around.
            ("Ada\u{2028}Lovelace", "Ada Lovelace"),
            ("Ada\u{202e}", "Ada"),
            ("\u{202e}", "\u{fffd}"),
        ] {
            let id = Uuid::now_v7();
            sqlx::query(
                "INSERT INTO users.users (id, email, name, created_at) \
                 VALUES ($1, $1 || '@example.com', $2, now())",
            )
            .bind(id)
            .bind(stored)
            .execute(&pool)
            .await
            .expect("insert a row as an earlier release could");

            let user = PgUserRepository::new(pool.clone())
                .find_by_id(UserId::from_uuid(id))
                .await
                .expect("the row loads")
                .expect("the user is found");

            assert_eq!(user.name().as_str(), read);
        }
    }

    #[sqlx::test(migrator = "users_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn an_address_that_an_earlier_release_stored_still_loads(pool: PgPool) {
        // Earlier releases accepted invisible characters inside an address,
        // such as this zero-width space.
        let stored = "ada\u{200b}@example.com";
        let id = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO users.users (id, email, name, created_at) \
             VALUES ($1, $2, 'Ada', now())",
        )
        .bind(id)
        .bind(stored)
        .execute(&pool)
        .await
        .expect("insert a row as an earlier release could");
        let users = PgUserRepository::new(pool);

        let user = users
            .find_by_id(UserId::from_uuid(id))
            .await
            .expect("the row loads")
            .expect("the user is found");
        let found = users
            .find_by_email(&Email::from_stored(stored).expect("an account may have it"))
            .await
            .expect("the row loads by its address too");
        let page = users
            .list(kernel::PageRequest::first(10).expect("a page"))
            .await
            .expect("the page that holds the row loads");

        assert_eq!(user.email().as_str(), stored);
        assert_eq!(found.as_ref(), Some(&user));
        assert_eq!(page.items(), [user]);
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
}
