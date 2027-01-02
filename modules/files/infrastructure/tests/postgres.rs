//! What only Postgres can show: its table of changes refuses to have a
//! record edited or removed (ADR 0046), a row that an earlier release wrote
//! still loads, and what becomes of a file's name that is encrypted
//! (ADR 0184): it is not readable in the table, it counts for its owner and
//! its content alone, and a row that is broken, or has a time that Bento does
//! not hold, takes no other with it. Ignored by default, like the contract's
//! Postgres run.

// These are tests: a panic in one, or in a helper of one, fails that
// test, as it should (ADR 0063).
#![allow(clippy::indexing_slicing, clippy::panic)]

use files_domain::{
    BlobKey, ContentType, File, FileId, FileInsertNotSaved, FileName, FileRepository, OwnerId,
};
use files_infrastructure::{ENCRYPTED, PgFileRepository};
use kernel::{AppError, ErrorKind, Page, PageRequest, TimeDelta, Timestamp};
use platform::{
    config::EncryptionMode,
    crypto::{ModuleKeys, Renewed},
    testing::{
        encrypted_columns_are_there, is_readable_in, module_keys, tables_are_listed,
        that_finds_by_any_id, that_hardly_waits_for_locks, unread_module_keys,
    },
};
use sqlx::PgPool;
use uuid::Uuid;

const ON: EncryptionMode = EncryptionMode::On;
const BOTH: EncryptionMode = EncryptionMode::Both;
const OFF: EncryptionMode = EncryptionMode::Off;

/// The files in `pool`'s database, with `APP_ENCRYPTION` set to `mode`, and
/// what encrypts their names.
async fn instance(pool: &PgPool, mode: EncryptionMode) -> (PgFileRepository, ModuleKeys) {
    let keys = module_keys(pool, "files", ENCRYPTED, mode).await;
    (PgFileRepository::new(pool.clone(), keys.clone()), keys)
}

async fn files(pool: &PgPool, mode: EncryptionMode) -> PgFileRepository {
    instance(pool, mode).await.0
}

fn owner() -> OwnerId {
    OwnerId::from_uuid(Uuid::now_v7())
}

/// A file of `owner`'s, uploaded `minutes` ago.
fn file(owner: OwnerId, name: &str, minutes: i64) -> File {
    File::upload(
        owner,
        FileName::parse(name).expect("a valid name"),
        ContentType::parse("application/pdf").expect("a valid content type"),
        3,
        (Timestamp::now() - TimeDelta::minutes(minutes)).trunc_subsecs(6),
    )
}

/// A new version of the key, and every row anew with it, as `bento keys
/// rotate files` does.
async fn rotate(keys: &ModuleKeys) -> Renewed {
    keys.new_version().await.expect("a new version");
    let mut renewed = Renewed::default();
    keys.renew(&mut renewed).await.expect("over every row");
    renewed
}

async fn page(
    files: &PgFileRepository,
    owner: OwnerId,
    page: Result<PageRequest, AppError>,
) -> Page<File> {
    let page = files.list_by_owner(owner, page.expect("a page")).await;
    page.expect("the owner's list")
}

/// Runs a statement of somebody who can write to the table, on two files.
async fn write(pool: &PgPool, statement: &'static str, one: &File, other: &File) {
    let written = sqlx::query(statement)
        .bind(one.id().as_uuid())
        .bind(other.id().as_uuid())
        .execute(pool)
        .await
        .expect("a statement that the table takes");
    assert_ne!(written.rows_affected(), 0, "it changes something");
}

/// As an instance of the release before writes one, which an instance of
/// this one reads while `APP_ENCRYPTION` is `both`.
async fn insert_as_before(pool: &PgPool, id: FileId, owner: OwnerId, name: &str) {
    sqlx::query(
        "INSERT INTO files.files \
         (id, owner_id, name, content_type, size_bytes, blob_key, created_at) \
         VALUES ($1, $2, $3, 'application/pdf', 3, $4, now())",
    )
    .bind(id.as_uuid())
    .bind(owner.as_uuid())
    .bind(name)
    .bind(BlobKey::for_file(id).as_str())
    .execute(pool)
    .await
    .expect("insert a row as an earlier release could");
}

// The tests are in a module named after the integration whose service
// they need, which CI selects them by (xtask/src/integrations.rs).
mod postgres {
    use super::*;

    #[sqlx::test(migrator = "files_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn records_of_changes_are_never_edited_or_removed(pool: PgPool) {
        platform::testing::changes_refuse_edits(&pool, "files.changes").await;
    }

    #[sqlx::test(migrator = "files_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn the_migrations_make_what_encryption_needs(pool: PgPool) {
        encrypted_columns_are_there(&pool, "files", ENCRYPTED).await;
    }

    #[sqlx::test(migrator = "files_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn each_table_says_whose_rows_it_holds(pool: PgPool) {
        tables_are_listed(&pool, "files", files_infrastructure::TABLES).await;
    }

    #[sqlx::test(migrator = "files_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_name_that_an_earlier_release_stored_still_loads(pool: PgPool) {
        // Earlier releases accepted U+061C ARABIC LETTER MARK in a name.
        let (id, ada) = (FileId::generate(), owner());
        insert_as_before(&pool, id, ada, "invoice\u{61c}.pdf").await;

        for mode in [OFF, BOTH, ON] {
            if mode == ON {
                // Encrypted before a start with `on`.
                let renewed = rotate(&instance(&pool, BOTH).await.1).await;
                assert_eq!(renewed.left_out(), 0);
            }
            let files = files(&pool, mode).await;
            let file = files.find_by_id(id).await.expect("the row loads");
            let file = file.expect("the file is found");
            let owned = files.some_of_owner(ada, Timestamp::MAX, 10).await;

            assert_eq!(file.name().as_str(), "invoice\u{fffd}.pdf", "{mode:?}");
            assert_eq!(owned.expect("to erase").len(), 1, "{mode:?}");
        }
    }

    /// Else the name before would count again, once only encrypted ones do.
    #[sqlx::test(migrator = "files_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_name_given_with_sql_takes_the_place_of_the_encrypted_one(pool: PgPool) {
        let ada = owner();
        let row = async |file: &File| -> (Option<String>, Option<Vec<u8>>, Option<i32>) {
            sqlx::query_as(
                "SELECT name, encrypted_name, key_version FROM files.files WHERE id = $1",
            )
            .bind(file.id().as_uuid())
            .fetch_one(&pool)
            .await
            .expect("the row")
        };
        for (mode, version) in [(BOTH, None), (OFF, Some(0)), (ON, None)] {
            let (files, keys) = instance(&pool, mode).await;
            let file = file(ada, "before.pdf", 1);
            files.insert(&file).await.expect("insert");
            let before = row(&file).await;
            // What changes no name leaves the encrypted one alone.
            for statement in [
                "UPDATE files.files SET name = name, size_bytes = 4 WHERE id = $1 OR id = $2",
                "UPDATE files.files SET size_bytes = 3 WHERE id = $1 OR id = $2",
            ] {
                write(&pool, statement, &file, &file).await;
                assert_eq!(row(&file).await, before, "{mode:?}");
            }

            let renamed = "UPDATE files.files SET name = 'after.pdf' WHERE id = $1 OR id = $2";
            write(&pool, renamed, &file, &file).await;

            let after = (Some("after.pdf".to_owned()), None, version);
            assert_eq!(row(&file).await, after, "{mode:?}");
            if mode != ON {
                let found = files.find_by_id(file.id()).await.expect("it loads");
                assert_eq!(found.expect("found").name().as_str(), "after.pdf");
            }
            let gone = sqlx::query("DELETE FROM files.files").execute(&pool).await;
            gone.expect("delete");
            assert_eq!(rotate(&keys).await.left_out(), 0);
        }
    }

    /// What the release before reads: with `both` everything, and with `on`
    /// a null, which it fails on.
    #[sqlx::test(migrator = "files_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_name_is_readable_in_the_table_only_where_the_setting_says_so(pool: PgPool) {
        let name = "Ada Lovelace's payslip.pdf";
        for (mode, readable, encrypted) in [
            (ON, None, true),
            (BOTH, Some(name), true),
            (OFF, Some(name), false),
        ] {
            sqlx::query("DELETE FROM files.files")
                .execute(&pool)
                .await
                .expect("a table without files");
            let files = files(&pool, mode).await;
            let hers = file(owner(), name, 0);
            files.insert(&hers).await.expect("insert");

            let stored: (Option<String>, bool, i32) = sqlx::query_as(
                "SELECT name, encrypted_name IS NOT NULL, key_version FROM files.files",
            )
            .fetch_one(&pool)
            .await
            .expect("the row");
            assert_eq!(stored.0.as_deref(), readable, "{mode:?}");
            assert_eq!(stored.1, encrypted, "{mode:?}");
            assert_eq!(stored.2, i32::from(encrypted), "{mode:?}");
            assert_eq!(
                is_readable_in(&pool, "files.files", name).await,
                readable.is_some(),
                "{mode:?}"
            );
            let found = files.find_by_id(hers.id()).await.expect("found");
            assert_eq!(found, Some(hers), "{mode:?}");
        }
    }

    /// Whoever can write to the table, without the module's key, gives nobody
    /// somebody else's file, nor a file another name or content.
    #[sqlx::test(migrator = "files_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_name_counts_in_its_own_row_for_its_owner_content_and_tenant_alone(pool: PgPool) {
        for statement in [
            // Somebody else's file.
            "UPDATE files.files AS mine SET owner_id = theirs.owner_id \
             FROM files.files AS theirs WHERE mine.id = $1 AND theirs.id = $2",
            // Another content.
            "UPDATE files.files SET blob_key = $2::text || '-other' WHERE id = $1",
            // Another tenant.
            "UPDATE files.files SET tenant_id = $2 WHERE id = $1",
            // The name of another file.
            "UPDATE files.files AS mine \
             SET encrypted_name = theirs.encrypted_name, key_version = theirs.key_version \
             FROM files.files AS theirs WHERE mine.id = $1 AND theirs.id = $2",
            // A name that is not encrypted.
            "UPDATE files.files SET name = 'mine.pdf', encrypted_name = NULL \
             WHERE id = $1 AND id <> $2",
        ] {
            sqlx::query("DELETE FROM files.files")
                .execute(&pool)
                .await
                .expect("a table without files");
            let files = files(&pool, ON).await;
            let (ada, bob) = (owner(), owner());
            let changed = file(ada, "hers.pdf", 1);
            let other = file(bob, "his.pdf", 0);
            for file in [&changed, &other] {
                files.insert(file).await.expect("insert");
            }

            write(&pool, statement, &changed, &other).await;

            let err = files.find_by_id(changed.id()).await.expect_err(statement);
            assert_eq!(err.kind(), ErrorKind::Internal, "{statement}");
            for owner in [ada, bob] {
                let listed = page(&files, owner, PageRequest::first(10)).await;
                assert!(!listed.items().contains(&changed), "{statement}");
                assert!(
                    listed.items().iter().all(|file| *file == other),
                    "{statement}"
                );
            }
            let found = files.find_by_id(other.id()).await.expect("found");
            assert_eq!(found, Some(other), "{statement}");
        }
    }

    /// Whoever can create an operator in the database chooses which row a
    /// query finds. A file in the place of another is not served as it.
    #[sqlx::test(migrator = "files_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_file_that_was_not_asked_for_is_not_given(pool: PgPool) {
        let ada = owner();
        let (asked, other) = (file(ada, "asked.pdf", 1), file(ada, "other.pdf", 1));
        let honest = files(&pool, ON).await;
        for file in [&asked, &other] {
            honest.insert(file).await.expect("insert");
        }
        let lied_to = that_finds_by_any_id(&pool, other.id().as_uuid()).await;
        let lied_to = files(&lied_to, ON).await;

        let given = lied_to.find_by_id(asked.id()).await;

        let refused = given.expect_err("a file that nobody asked for");
        let why = std::error::Error::source(&refused).expect("why");
        let asked = "a query for rows of files.files by their ids gave one that it did not ask for";
        assert!(why.to_string().starts_with(asked), "{why}");
        let given = lied_to.find_by_id(other.id()).await;
        assert_eq!(given.expect("the one that was asked for"), Some(other));
    }

    /// One row that is broken takes no page away from its owner, in either
    /// direction, and keeps no file from being erased with its owner.
    #[sqlx::test(migrator = "files_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_broken_row_is_left_out_of_a_list_with_others_in_its_place(pool: PgPool) {
        let files = files(&pool, ON).await;
        let ada = owner();
        let mut hers: Vec<File> = (0..7).map(|n| file(ada, &format!("{n}.pdf"), n)).collect();
        for file in &hers {
            files.insert(file).await.expect("insert");
        }
        // The newest, and two that a page of two begins and ends with.
        for broken in [0, 3, 4] {
            write(
                &pool,
                "UPDATE files.files SET encrypted_name = '\\x00' WHERE id = $1 OR id = $2",
                &hers[broken],
                &hers[broken],
            )
            .await;
        }
        let whole = [1, 2, 5, 6].map(|n| hers[n].clone());

        let first = page(&files, ada, PageRequest::first(2)).await;
        assert_eq!(first.items(), &whole[..2]);
        let next = first.next_cursor().expect("there are more");
        let second = page(&files, ada, PageRequest::after(next.clone(), 2)).await;
        assert_eq!(second.items(), &whole[2..]);
        assert!(!second.has_next());
        let previous = second.previous_cursor().expect("there are some before");
        let back = page(&files, ada, PageRequest::before(previous.clone(), 2)).await;
        assert_eq!(back.items(), &whole[..2]);
        let all = page(&files, ada, PageRequest::first(100)).await;
        assert_eq!(all.items(), &whole);

        let mut erased: Vec<FileId> = files
            .some_of_owner(ada, Timestamp::MAX, 100)
            .await
            .expect("each of hers")
            .into_iter()
            .map(|file| file.id)
            .collect();
        erased.sort();
        hers.sort_by_key(File::id);
        assert_eq!(erased, hers.iter().map(File::id).collect::<Vec<_>>());
    }

    /// Whoever can write to the table can give a file a time that no page of a
    /// list goes on after. It takes none of the owner's others from the list,
    /// on whatever page.
    #[sqlx::test(migrator = "files_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_time_out_of_range_takes_no_list_away(pool: PgPool) {
        let files = files(&pool, ON).await;
        let ada = owner();
        // The latest and the earliest that both hold, and some between.
        let held = [
            "9999-12-31 23:59:59.999999+00",
            "2026-12-29 10:00:00+00",
            "2026-12-28 10:00:00+00",
            "2026-12-27 10:00:00+00",
            "4714-11-24 00:00:00+00 BC",
        ];
        let others = ["infinity", "294276-12-31", "20000-01-01", "-infinity"];
        let mut listed = Vec::new();
        for time in others.iter().chain(&held).chain(&others) {
            let file = file(ada, "a.pdf", 0);
            files.insert(&file).await.expect("insert");
            sqlx::query("UPDATE files.files SET created_at = $2::text::timestamptz WHERE id = $1")
                .bind(file.id().as_uuid())
                .bind(time)
                .execute(&pool)
                .await
                .expect("the table takes any time");
            if held.contains(time) {
                listed.push(file.id());
            }
        }

        for forward in [true, false] {
            assert_eq!(walk(&files, ada, forward).await, listed, "{forward}");
        }
    }

    /// Each of `owner`'s files, two on a page, from the list's start or, not
    /// `forward`, from its end.
    async fn walk(files: &PgFileRepository, owner: OwnerId, forward: bool) -> Vec<FileId> {
        let mut found = Vec::new();
        let mut request = if forward {
            PageRequest::first(2)
        } else {
            PageRequest::last(2)
        };
        loop {
            let page = page(files, owner, request).await.map(|file| file.id());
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

    /// The names are encrypted anew with each new version of the key, while
    /// files are uploaded, and those of a retired one count no more.
    #[sqlx::test(migrator = "files_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_new_version_of_the_key_encrypts_every_name_anew(pool: PgPool) {
        let (files, keys) = instance(&pool, ON).await;
        let ada = owner();
        let mut hers = Vec::new();
        for n in 0..5 {
            let earlier = file(ada, &format!("{n}.pdf"), n);
            files.insert(&earlier).await.expect("insert");
            hers.push(earlier);
        }

        let renewed = rotate(&keys).await;
        assert_eq!(renewed.left_out(), 0);
        let late = file(ada, "late.pdf", 10);
        files.insert(&late).await.expect("insert");
        hers.push(late);

        let versions: Vec<i32> = sqlx::query_scalar("SELECT DISTINCT key_version FROM files.files")
            .fetch_all(&pool)
            .await
            .expect("the versions");
        assert_eq!(versions, [2]);
        let listed = page(&files, ada, PageRequest::first(100)).await;
        assert_eq!(listed.items(), hers);
    }

    /// While `APP_ENCRYPTION` is `both`, on a rollout and on the way back,
    /// each release reads what the other wrote.
    #[sqlx::test(migrator = "files_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn the_release_before_runs_beside_this_one_with_both(pool: PgPool) {
        let (now, keys) = instance(&pool, BOTH).await;
        let ada = owner();
        let before = FileId::generate();
        insert_as_before(&pool, before, ada, "before.pdf").await;
        let hers = file(ada, "after.pdf", 0);
        now.insert(&hers).await.expect("insert");

        let read_by_it: Vec<String> =
            sqlx::query_scalar("SELECT name FROM files.files ORDER BY name")
                .fetch_all(&pool)
                .await
                .expect("names that are not null");
        assert_eq!(read_by_it, ["after.pdf", "before.pdf"]);
        let its = now.find_by_id(before).await.expect("read").expect("found");
        assert_eq!(its.name().as_str(), "before.pdf");

        // Once its name is encrypted, an instance with `on` reads each too.
        rotate(&keys).await;
        let (on, keys) = instance(&pool, ON).await;
        for (id, name) in [(before, "before.pdf"), (hers.id(), "after.pdf")] {
            let file = on.find_by_id(id).await.expect("read").expect("found");
            assert_eq!(file.name().as_str(), name);
        }
        rotate(&keys).await;
        assert!(!is_readable_in(&pool, "files.files", "before.pdf").await);
        // And back: `both` writes the readable ones again.
        let (_, keys) = instance(&pool, BOTH).await;
        rotate(&keys).await;
        assert!(is_readable_in(&pool, "files.files", "before.pdf").await);
    }

    /// Whoever uploads a file may remove its content where nothing of its
    /// record was saved: each failure before the row is sent says so.
    #[sqlx::test(migrator = "files_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn an_insert_that_gets_no_key_says_that_nothing_was_saved(pool: PgPool) {
        let without = PgFileRepository::new(pool.clone(), None);
        let unread = unread_module_keys(&pool, "files", ENCRYPTED);
        pool.close().await;
        let unread = PgFileRepository::new(pool, unread);
        for files in [without, unread] {
            let err = files.insert(&file(owner(), "a.pdf", 0)).await;
            let err = err.expect_err("there is no key");
            assert!(FileInsertNotSaved::is_reported_by(&err), "{err:?}");
        }
    }

    /// So does one that waited for a lock in vain, as Postgres ends it then.
    #[sqlx::test(migrator = "files_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn an_insert_that_gives_up_on_a_lock_says_that_nothing_was_saved(pool: PgPool) {
        let (files, _) = instance(&that_hardly_waits_for_locks(&pool), ON).await;
        let mut holder = pool.begin().await.expect("begin");
        let lock = sqlx::query("LOCK TABLE files.files").execute(&mut *holder);
        lock.await.expect("the lock");

        let err = files.insert(&file(owner(), "a.pdf", 0)).await;

        let err = err.expect_err("the table is locked");
        assert!(FileInsertNotSaved::is_reported_by(&err), "{err:?}");
    }
}
