//! The contracts of the files ports: checks that every adapter must pass,
//! so that any of them can replace another. `kernel::contract_tests!` runs
//! each check against each adapter, as `<adapter>::<check>`. The adapters
//! of [`FileRepository`] keep the records of deletions that its `delete`
//! saves, and read them as a [`ChangeLog`].

// These are tests: a panic in one, or in a helper of one, fails that
// test, as it should (ADR 0063).
#![allow(clippy::indexing_slicing, clippy::panic, clippy::string_slice)]

use files_domain::{
    BlobKey, BlobStore, ChangeLog, ContentType, File, FileId, FileName, FileRepository,
    FileToErase, OwnerId,
    authorization::{self, DELETE_FILE},
};
use files_infrastructure::{
    ENCRYPTED, InMemoryBlobStore, InMemoryFileRepository, LocalBlobStore, PgFileRepository,
    S3BlobStore, S3Settings, TABLES,
};
use kernel::{
    Actor, AppError, Change, ChangeFilter, Clock, CursorKey as _, Page, PageRequest, SystemClock,
    TenantId, TimeAndId, TimeDelta, Timestamp,
};
use object_store::aws::AmazonS3Builder;
use platform::{
    config::EncryptionMode,
    tenants::working_for,
    testing::{module_keys, with_read_only_reader, with_tenants},
};
use sqlx::PgPool;
use uuid::Uuid;

/// Where file records are kept.
mod records {
    use super::*;

    kernel::contract_tests! {
        checks: [
            stores_and_finds_files,
            lists_an_owners_files_newest_first,
            pages_through_an_owners_files_both_ways,
            a_cursor_from_before_4714_bc_is_older_than_every_file,
            a_new_file_does_not_move_the_next_page,
            deletes_files,
            deleting_a_missing_file_is_not_found,
            finds_some_of_an_owners_files_up_to_a_limit,
            finds_only_the_owners_files_created_until_a_time,
            records_who_deleted_each_file,
            a_duplicate_record_leaves_the_file_as_it_was,
            tells_which_keys_a_record_names,
            gives_the_keys_of_the_newest_files,
            the_key_of_a_deleted_file_is_named_no_more,
        ];

        #[tokio::test]
        in_memory() => InMemoryFileRepository::default();

        #[sqlx::test(migrator = "files_infrastructure::MIGRATOR")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        postgres(pool: PgPool) => postgres_files(pool, EncryptionMode::On).await;
    }

    /// The files in `pool`'s database, with `APP_ENCRYPTION` set to `mode`.
    async fn postgres_files(pool: PgPool, mode: EncryptionMode) -> PgFileRepository {
        let keys = module_keys(&pool, "files", ENCRYPTED, mode).await;
        PgFileRepository::new(with_read_only_reader(pool), keys)
    }

    /// The same in a tenant, as a server with tenants has it: Postgres hides
    /// all other rows from its login.
    mod in_a_tenant {
        use super::*;

        kernel::contract_tests! {
            checks: [
                stores_and_finds_files,
                lists_an_owners_files_newest_first,
                pages_through_an_owners_files_both_ways,
                deletes_files,
                deleting_a_missing_file_is_not_found,
                finds_some_of_an_owners_files_up_to_a_limit,
                records_who_deleted_each_file,
                a_duplicate_record_leaves_the_file_as_it_was,
                tells_which_keys_a_record_names,
                gives_the_keys_of_the_newest_files,
                the_key_of_a_deleted_file_is_named_no_more,
            ];

            #[sqlx::test(migrator = "files_infrastructure::MIGRATOR")]
            #[ignore = "needs DATABASE_URL; run with --include-ignored"]
            postgres(pool: PgPool) => {
                let keys = module_keys(&pool, "files", ENCRYPTED, EncryptionMode::On).await;
                let files = with_tenants(&pool, TABLES).await;
                PgFileRepository::new(files.of_tenant(TenantId::generate()), keys)
            };
        }
    }

    /// What two tenants see of each other's files: nothing.
    mod tenants {
        use super::*;

        kernel::contract_tests! {
            checks: [each_tenant_has_its_own_files_and_records];

            #[tokio::test]
            in_memory() => InMemoryFileRepository::default();

            #[sqlx::test(migrator = "files_infrastructure::MIGRATOR")]
            #[ignore = "needs DATABASE_URL; run with --include-ignored"]
            postgres(pool: PgPool) => {
                let keys = module_keys(&pool, "files", ENCRYPTED, EncryptionMode::On).await;
                PgFileRepository::new(with_tenants(&pool, TABLES).await, keys)
            };
        }
    }

    /// What is kept of the files themselves, with `APP_ENCRYPTION` set to
    /// `both`: their names are stored encrypted and readable.
    mod both {
        use super::*;

        kernel::contract_tests! {
            checks: [
                stores_and_finds_files,
                lists_an_owners_files_newest_first,
                pages_through_an_owners_files_both_ways,
                deletes_files,
                finds_some_of_an_owners_files_up_to_a_limit,
                a_duplicate_record_leaves_the_file_as_it_was,
                gives_the_keys_of_the_newest_files,
            ];

            #[sqlx::test(migrator = "files_infrastructure::MIGRATOR")]
            #[ignore = "needs DATABASE_URL; run with --include-ignored"]
            postgres(pool: PgPool) => postgres_files(pool, EncryptionMode::Both).await;
        }
    }

    /// As [`both`], with `APP_ENCRYPTION` set to `off`: they are stored
    /// readable.
    mod off {
        use super::*;

        kernel::contract_tests! {
            checks: [
                stores_and_finds_files,
                lists_an_owners_files_newest_first,
                pages_through_an_owners_files_both_ways,
                deletes_files,
                finds_some_of_an_owners_files_up_to_a_limit,
                a_duplicate_record_leaves_the_file_as_it_was,
                gives_the_keys_of_the_newest_files,
            ];

            #[sqlx::test(migrator = "files_infrastructure::MIGRATOR")]
            #[ignore = "needs DATABASE_URL; run with --include-ignored"]
            postgres(pool: PgPool) => postgres_files(pool, EncryptionMode::Off).await;
        }
    }

    fn file_at(owner: OwnerId, name: &str, at: Timestamp) -> File {
        File::upload(
            owner,
            FileName::parse(name).expect("a valid name"),
            ContentType::parse("text/plain; charset=utf-8").expect("a valid content type"),
            1_234,
            // Postgres keeps microseconds.
            Timestamp::from_timestamp_micros(at.timestamp_micros()).expect("a time in range"),
        )
    }

    fn owner() -> OwnerId {
        OwnerId::from_uuid(Uuid::now_v7())
    }

    /// An adapter of both ports, as each of ours is: the records are read
    /// from the store that saves them.
    trait Store: FileRepository + ChangeLog {}
    impl<T: FileRepository + ChangeLog> Store for T {}

    /// The record of `by` deleting `file`, `at`.
    fn deleted_by(by: &Actor, file: &File, at: Timestamp) -> Change {
        Change::new(by, DELETE_FILE, authorization::file(file.id()), at)
            .principal(file.owner_id().as_uuid())
    }

    async fn recorded(files: &dyn Store, filter: &ChangeFilter) -> Vec<Change> {
        let changes = ChangeLog::list(files, filter, PageRequest::first(100).expect("a page"));
        without_the_key(changes.await.expect("the changes"))
    }

    /// The records in `page`, but for the one that the module got its key,
    /// which is recorded there too in Postgres.
    fn without_the_key(page: Page<Change>) -> Vec<Change> {
        let mut changes = page.into_items();
        changes.retain(|change| change.action != "files:MakeKey");
        changes
    }

    /// Of one owner who is in two tenants, and an admin in each: what is done
    /// in one shows in no other, nor outside of them, and changes nothing
    /// there. Only the sweep of contents knows of everybody's: it would delete
    /// those that it does not.
    async fn each_tenant_has_its_own_files_and_records(files: &dyn Store) {
        let (acme, globex) = (TenantId::generate(), TenantId::generate());
        let ada = owner();
        let now = SystemClock.now();
        let hers = file_at(ada, "acme.pdf", now);
        let key = hers.blob_key().clone();
        let deletion = deleted_by(&Actor::user(Uuid::now_v7()), &hers, now);
        working_for(acme, files.insert(&hers))
            .await
            .expect("insert");

        for whom in [Some(globex), None] {
            working_for(whom, async {
                assert_eq!(files.find_by_id(hers.id()).await.expect("find"), None);
                let listed = files.list_by_owner(ada, PageRequest::default()).await;
                assert!(listed.expect("list").items().is_empty());
                let some = files.some_of_owner(ada, now, 10).await;
                assert_eq!(some.expect("some_of_owner"), []);
                let deleted = files.delete(hers.id(), Some(&deletion)).await;
                let code = deleted.expect_err("it is not there").code();
                assert_eq!(code, "files.not_found");
                let all = std::slice::from_ref(&key);
                let named = files.existing_keys(all).await;
                assert_eq!(named.expect("existing_keys"), all);
                let newest = files.newest_keys(10).await;
                assert_eq!(newest.expect("newest_keys"), all);
            })
            .await;
        }
        working_for(acme, async {
            let found = files.find_by_id(hers.id()).await.expect("find");
            assert_eq!(found, Some(hers.clone()), "as it was");
            let deleted = files.delete(hers.id(), Some(&deletion)).await;
            deleted.expect("delete");
            let records = recorded(files, &ChangeFilter::default()).await;
            assert_eq!(records, [deletion]);
        })
        .await;
        for whom in [Some(globex), None] {
            let theirs = working_for(whom, recorded(files, &ChangeFilter::default())).await;
            assert!(theirs.is_empty(), "{theirs:?}");
        }
    }

    async fn stores_and_finds_files(files: &dyn FileRepository) {
        let file = file_at(owner(), "Résumé.pdf", Timestamp::now());

        files.insert(&file).await.expect("insert");

        assert_eq!(files.find_by_id(file.id()).await.expect("find"), Some(file));
        assert_eq!(
            files.find_by_id(FileId::generate()).await.expect("find"),
            None
        );
    }

    async fn lists_an_owners_files_newest_first(files: &dyn FileRepository) {
        let ada = owner();
        let now = Timestamp::now();
        let newer = file_at(ada, "b.txt", now);
        let older = file_at(ada, "a.txt", now - TimeDelta::hours(1));
        let someone_elses = file_at(owner(), "c.txt", now);
        for file in [&older, &newer, &someone_elses] {
            files.insert(file).await.expect("insert");
        }

        let listed = files
            .list_by_owner(ada, PageRequest::default())
            .await
            .expect("list");

        assert_eq!(listed.items(), [newer, older]);
    }

    /// Five files of one owner, as the list orders them, the second and
    /// third uploaded at the same moment, so that a page of two ends
    /// between them; and someone else's file at that moment too.
    async fn five_files(files: &dyn FileRepository, ada: OwnerId) -> Vec<File> {
        let now = Timestamp::now();
        let mut all = Vec::new();
        for (n, minutes_ago) in [3, 2, 1, 1, 0].into_iter().enumerate() {
            let file = file_at(
                ada,
                &format!("{n}.txt"),
                now - TimeDelta::minutes(minutes_ago),
            );
            files.insert(&file).await.expect("insert");
            all.push(file);
        }
        let other = file_at(owner(), "other.txt", now - TimeDelta::minutes(1));
        files.insert(&other).await.expect("insert other");
        all.sort_by_key(|file| TimeAndId::new(file.created_at(), file.id().as_uuid()));
        all
    }

    async fn pages_through_an_owners_files_both_ways(files: &dyn FileRepository) {
        let ada = owner();
        let all = five_files(files, ada).await;
        let page = |request: Result<PageRequest, AppError>| async move {
            files
                .list_by_owner(ada, request.expect("a valid page"))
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

        assert_eq!(
            all[1].created_at(),
            all[2].created_at(),
            "a tie between pages"
        );
        assert_eq!(first.items(), &all[..2]);
        assert_eq!(second.items(), &all[2..4], "past a tie, by id");
        assert_eq!(third.items(), &all[4..], "only this owner's");
        assert_eq!(third.next_cursor(), None);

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
    }

    /// A client can make up a cursor, with a time that Postgres refuses:
    /// one from before 4714 BC. No file is older than it.
    async fn a_cursor_from_before_4714_bc_is_older_than_every_file(files: &dyn FileRepository) {
        let ada = owner();
        let all = five_files(files, ada).await;
        let cursor = TimeAndId::new(Timestamp::MIN, Uuid::nil()).to_cursor();
        let page = |request: Result<PageRequest, AppError>| async move {
            files
                .list_by_owner(ada, request.expect("a valid page"))
                .await
                .expect("list")
        };

        let after = page(PageRequest::after(cursor.clone(), 2)).await;
        assert!(after.items().is_empty() && !after.has_next());

        let before = page(PageRequest::before(cursor, 2)).await;
        assert_eq!(before.items(), &all[3..], "the oldest");
        assert!(before.has_previous(), "newer ones come before them");
    }

    async fn a_new_file_does_not_move_the_next_page(files: &dyn FileRepository) {
        let ada = owner();
        let all = five_files(files, ada).await;
        let first = files
            .list_by_owner(ada, PageRequest::first(2).expect("valid"))
            .await
            .expect("list");
        let next =
            PageRequest::after(first.next_cursor().expect("more").clone(), 2).expect("valid");

        let newest = file_at(
            ada,
            "newest.txt",
            all[0].created_at() + TimeDelta::minutes(1),
        );
        files.insert(&newest).await.expect("insert");

        let second = files.list_by_owner(ada, next).await.expect("list");
        assert_eq!(second.items(), &all[2..4]);
    }

    async fn deletes_files(files: &dyn Store) {
        let file = file_at(owner(), "a.txt", Timestamp::now());
        let kept = file_at(file.owner_id(), "b.txt", Timestamp::now());
        files.insert(&file).await.expect("insert");
        files.insert(&kept).await.expect("insert");

        files.delete(file.id(), None).await.expect("delete");

        assert_eq!(files.find_by_id(file.id()).await.expect("find"), None);
        assert_eq!(files.find_by_id(kept.id()).await.expect("find"), Some(kept));
        assert!(
            recorded(files, &ChangeFilter::default()).await.is_empty(),
            "no record given, none saved"
        );
    }

    async fn deleting_a_missing_file_is_not_found(files: &dyn Store) {
        let missing = file_at(owner(), "a.txt", Timestamp::now());
        let deletion = deleted_by(&Actor::user(Uuid::now_v7()), &missing, SystemClock.now());

        let err = files
            .delete(missing.id(), Some(&deletion))
            .await
            .expect_err("no such file");

        assert_eq!(err.code(), "files.not_found");
        assert!(
            recorded(files, &ChangeFilter::default()).await.is_empty(),
            "nothing deleted, nothing recorded"
        );
    }

    async fn finds_some_of_an_owners_files_up_to_a_limit(files: &dyn FileRepository) {
        let ada = owner();
        let now = Timestamp::now();
        let mut adas: Vec<File> = (0..3)
            .map(|minutes| file_at(ada, "a.txt", now - TimeDelta::minutes(minutes)))
            .collect();
        for file in &adas {
            files.insert(file).await.expect("insert");
        }
        files
            .insert(&file_at(owner(), "b.txt", now))
            .await
            .expect("insert another owner's");
        let by_id = |mut found: Vec<FileToErase>| {
            found.sort_by_key(|file| file.id);
            found
        };
        adas.sort_by_key(File::id);
        let adas: Vec<FileToErase> = adas.iter().map(FileToErase::from).collect();

        let two = files.some_of_owner(ada, now, 2).await.expect("some");
        let all = files.some_of_owner(ada, now, 10).await.expect("all");
        let none = files
            .some_of_owner(owner(), Timestamp::MAX, 10)
            .await
            .expect("none");

        assert_eq!(two.len(), 2);
        assert!(two.iter().all(|file| adas.contains(file)), "only hers");
        assert_eq!(by_id(all), adas);
        assert!(none.is_empty());
    }

    /// The erasure of a deleted owner's files deletes those created until
    /// the pass that erases them, and none that an account made again
    /// under the same id created since (ADR 0094).
    async fn finds_only_the_owners_files_created_until_a_time(files: &dyn FileRepository) {
        let ada = owner();
        let until = Timestamp::from_timestamp_micros(Timestamp::now().timestamp_micros())
            .expect("a time in range");
        let earlier = file_at(ada, "earlier.txt", until - TimeDelta::minutes(1));
        let then = file_at(ada, "then.txt", until);
        let later = file_at(ada, "later.txt", until + TimeDelta::microseconds(1));
        for file in [&earlier, &then, &later] {
            files.insert(file).await.expect("insert");
        }
        // As they were made: their ids are in the order of their time.
        let ids = |found: Vec<FileToErase>| {
            let mut ids: Vec<FileId> = found.iter().map(|file| file.id).collect();
            ids.sort();
            ids
        };

        let until_then = files.some_of_owner(ada, until, 10).await.expect("some");
        let any = files
            .some_of_owner(ada, Timestamp::MAX, 10)
            .await
            .expect("all");
        let before = files
            .some_of_owner(ada, until - TimeDelta::minutes(2), 10)
            .await
            .expect("none");
        let earliest = files
            .some_of_owner(ada, Timestamp::MIN, 10)
            .await
            .expect("none, of a time Postgres does not hold");

        assert_eq!(ids(until_then), [earlier.id(), then.id()]);
        assert_eq!(ids(any), [earlier.id(), then.id(), later.id()]);
        assert!(before.is_empty());
        assert!(earliest.is_empty());
    }

    async fn records_who_deleted_each_file(files: &dyn Store) {
        let (admin, robot) = (Uuid::now_v7(), Uuid::now_v7());
        let (ada, bob) = (owner(), owner());
        let now = SystemClock.now();
        let mut records = Vec::new();
        let mut deleted = Vec::new();
        for (minutes, whose, by) in [
            (0, ada, Some(Actor::user(admin))),
            (1, bob, Some(Actor::service_account(robot))),
            // Her own: no record.
            (2, ada, None),
            (3, ada, Some(Actor::user(admin))),
        ] {
            let file = file_at(whose, "a.txt", now);
            files.insert(&file).await.expect("insert");
            let change = by.map(|by| deleted_by(&by, &file, now + TimeDelta::minutes(minutes)));
            files
                .delete(file.id(), change.as_ref())
                .await
                .expect("delete");
            assert_eq!(files.find_by_id(file.id()).await.expect("find"), None);
            records.extend(change);
            deleted.push(file.id());
        }
        records.reverse();

        assert_eq!(
            recorded(files, &ChangeFilter::default()).await,
            records,
            "each record as given, the newest first, and nothing else"
        );
        let by_the_admin = ChangeFilter {
            actor: Some(admin),
            ..ChangeFilter::default()
        };
        assert_eq!(
            recorded(files, &by_the_admin).await,
            [records[0].clone(), records[2].clone()]
        );
        let about_bob = ChangeFilter {
            principal: Some(bob.as_uuid()),
            ..ChangeFilter::default()
        };
        assert_eq!(recorded(files, &about_bob).await, &records[1..2]);
        let on_bobs_file = ChangeFilter {
            resource: Some(authorization::file(deleted[1])),
            ..ChangeFilter::default()
        };
        assert_eq!(recorded(files, &on_bobs_file).await, &records[1..2]);
        let first = ChangeLog::list(
            files,
            &ChangeFilter::default(),
            PageRequest::first(2).expect("a page"),
        )
        .await
        .expect("a page");
        let rest = ChangeLog::list(
            files,
            &ChangeFilter::default(),
            PageRequest::after(first.next_cursor().expect("more").clone(), 2).expect("a page"),
        )
        .await
        .expect("a page");
        assert_eq!(first.items(), &records[..2]);
        assert_eq!(without_the_key(rest), &records[2..]);
    }

    async fn a_duplicate_record_leaves_the_file_as_it_was(files: &dyn Store) {
        let (ada, bob) = (owner(), owner());
        let hers = file_at(ada, "a.txt", Timestamp::now());
        let his = file_at(bob, "b.txt", Timestamp::now());
        files.insert(&hers).await.expect("insert hers");
        files.insert(&his).await.expect("insert his");
        let admin = Actor::user(Uuid::now_v7());
        let now = SystemClock.now();
        let first = deleted_by(&admin, &hers, now);
        files
            .delete(hers.id(), Some(&first))
            .await
            .expect("delete hers");

        let mut duplicate = deleted_by(&admin, &his, now);
        duplicate.id = first.id;
        let err = files
            .delete(his.id(), Some(&duplicate))
            .await
            .expect_err("duplicate change id");

        assert_eq!(err.code(), "internal");
        assert_eq!(
            files.find_by_id(his.id()).await.expect("find"),
            Some(his),
            "saved together or not at all"
        );
        assert_eq!(recorded(files, &ChangeFilter::default()).await, [first]);
    }

    async fn tells_which_keys_a_record_names(files: &dyn FileRepository) {
        let ada = owner();
        let (a, b) = (
            file_at(ada, "a.txt", SystemClock.now()),
            file_at(ada, "b.txt", SystemClock.now()),
        );
        files.insert(&a).await.expect("insert");
        files.insert(&b).await.expect("insert");
        let none = BlobKey::for_file(FileId::generate());

        let mut named = files
            .existing_keys(&[a.blob_key().clone(), none, b.blob_key().clone()])
            .await
            .expect("existing_keys");
        named.sort();

        let mut expected = vec![a.blob_key().clone(), b.blob_key().clone()];
        expected.sort();
        assert_eq!(named, expected);
        assert_eq!(files.existing_keys(&[]).await.expect("existing_keys"), []);
    }

    async fn gives_the_keys_of_the_newest_files(files: &dyn FileRepository) {
        let newest = async |limit| files.newest_keys(limit).await.expect("newest_keys");
        assert_eq!(newest(10).await, [], "there is none yet");

        // Their ids are made in this order, but they are saved in another.
        let [a, b, c] =
            ["a.txt", "b.txt", "c.txt"].map(|name| file_at(owner(), name, SystemClock.now()));
        for file in [&b, &c, &a] {
            files.insert(file).await.expect("insert");
        }
        let [a_key, b_key, c_key] = [&a, &b, &c].map(|file| file.blob_key().clone());

        assert_eq!(
            newest(10).await,
            [c_key.clone(), b_key.clone(), a_key.clone()]
        );
        assert_eq!(newest(2).await, [c_key, b_key.clone()]);

        files.delete(c.id(), None).await.expect("delete");
        assert_eq!(newest(10).await, [b_key, a_key]);
    }

    async fn the_key_of_a_deleted_file_is_named_no_more(files: &dyn Store) {
        let file = file_at(owner(), "a.txt", SystemClock.now());
        files.insert(&file).await.expect("insert");

        files.delete(file.id(), None).await.expect("delete");

        let key = file.blob_key().clone();
        assert_eq!(
            files.existing_keys(&[key]).await.expect("existing_keys"),
            []
        );
    }
}

/// Where file contents are kept.
mod contents {
    use std::time::Duration;

    use async_trait::async_trait;
    use bytes::Bytes;
    use files_domain::{Content, Pieces};

    use super::*;

    kernel::contract_tests! {
        checks: [
            stores_and_returns_content,
            a_missing_key_has_no_content,
            putting_again_replaces_the_content,
            deleting_removes_the_content_and_a_missing_key_is_fine,
            keeps_any_bytes,
            keeps_a_content_of_many_pieces,
            keeps_a_content_whose_first_bytes_were_read,
            a_content_that_breaks_off_is_not_stored,
            a_content_of_another_size_than_it_said_is_not_stored,
            a_put_that_is_given_up_on_stores_nothing,
            a_small_put_that_fails_leaves_what_was_there,
            a_content_that_is_being_read_is_never_mixed_with_the_next,
            keys_are_kept_apart,
            lists_its_keys_in_order_a_page_at_a_time,
            lists_keys_in_the_order_of_their_bytes,
            lists_each_key_once_however_many_pages_it_takes,
            lists_when_each_content_was_stored,
            a_removed_content_is_not_listed,
        ];

        #[tokio::test]
        in_memory() => InMemoryBlobStore::default();

        // The directory is a temporary of the constructor, so it lives
        // until the check returns and is then removed.
        #[tokio::test]
        local() => LocalBlobStore::new(tempfile::tempdir().expect("a temporary directory").path());

        #[tokio::test]
        #[ignore = "needs S3Mock on localhost:9090 (docker compose up -d); run with --include-ignored"]
        s3() => s3();
    }

    /// The `testing` bucket of the S3Mock in `docker-compose.yml`, under a
    /// prefix of its own.
    fn s3() -> S3BlobStore {
        S3BlobStore::with_builder(
            AmazonS3Builder::new()
                .with_access_key_id("test")
                .with_secret_access_key("test")
                .with_region("us-east-1"),
            &S3Settings {
                bucket: "testing".to_owned(),
                prefix: format!("contract/~{}", Uuid::now_v7()),
                endpoint: Some("http://localhost:9090".to_owned()),
            },
        )
        .expect("S3 settings")
    }

    fn key() -> BlobKey {
        BlobKey::for_file(FileId::generate())
    }

    async fn put(blobs: &dyn BlobStore, key: &BlobKey, content: &[u8]) {
        let content = Bytes::copy_from_slice(content);
        blobs.put(key, content.into()).await.expect("put");
    }

    /// All that is stored under `key`.
    async fn stored(blobs: &dyn BlobStore, key: &BlobKey) -> Option<Vec<u8>> {
        let content = blobs.get(key).await.expect("get")?;
        let size = content.size();
        let content = content.collect().await.expect("read");
        assert_eq!(content.len() as u64, size, "the size it said");
        Some(content)
    }

    const PIECE: usize = 64 * 1024;
    /// How many pieces make a content that a store may keep in memory whole,
    /// and one that none may, which S3 takes in parts.
    const FEW: usize = 3;
    const MANY: usize = 1_000;

    /// What `n` pieces hold: bytes that repeat after a prime number of them,
    /// so that no two pieces are the same, nor two parts of an upload.
    struct Pattern {
        bytes: Bytes,
    }

    impl Pattern {
        const PERIOD: usize = 65_521;

        fn new() -> Self {
            let bytes = (0..Self::PERIOD + PIECE).map(|n| {
                let n = n % Self::PERIOD;
                (n ^ (n >> 8)) as u8
            });
            Self {
                bytes: bytes.collect(),
            }
        }

        /// The bytes from `at` on: at least [`PIECE`] of them.
        fn from(&self, at: usize) -> Bytes {
            self.bytes.slice(at % Self::PERIOD..)
        }

        /// Reads `content`, and says how many bytes of it follow the pattern
        /// from its start. Panics at one that does not.
        async fn count(&self, content: &mut Content) -> Result<usize, AppError> {
            let mut read = 0;
            while let Some(mut piece) = content.next().await? {
                while !piece.is_empty() {
                    let expected = self.from(read);
                    let some = piece.split_to(piece.len().min(expected.len()));
                    assert!(expected.starts_with(&some), "another byte after {read}");
                    read += some.len();
                }
            }
            Ok(read)
        }
    }

    /// Pieces of the [`Pattern`], and then what `end` says.
    struct Patterned {
        pattern: Pattern,
        given: usize,
        pieces: usize,
        end: End,
    }

    #[derive(Debug, Clone, Copy)]
    enum End {
        Whole,
        Broken,
        Never,
    }

    #[async_trait]
    impl Pieces for Patterned {
        async fn next(&mut self) -> Result<Option<Bytes>, AppError> {
            if self.given == self.pieces {
                return match self.end {
                    End::Whole => Ok(None),
                    End::Broken => Err(AppError::validation("test.broken", "it broke off")),
                    End::Never => std::future::pending().await,
                };
            }
            let piece = self.pattern.from(self.given * PIECE).slice(..PIECE);
            self.given += 1;
            Ok(Some(piece))
        }
    }

    /// `pieces` pieces of the pattern, said to hold `size` bytes.
    fn patterned(pieces: usize, size: usize, end: End) -> Content {
        let pieces = Patterned {
            pattern: Pattern::new(),
            given: 0,
            pieces,
            end,
        };
        Content::new(size as u64, pieces)
    }

    async fn stores_and_returns_content(blobs: &dyn BlobStore) {
        let key = key();

        put(blobs, &key, b"hello").await;

        assert_eq!(stored(blobs, &key).await, Some(b"hello".to_vec()));
    }

    async fn a_missing_key_has_no_content(blobs: &dyn BlobStore) {
        assert_eq!(stored(blobs, &key()).await, None);
    }

    async fn putting_again_replaces_the_content(blobs: &dyn BlobStore) {
        let key = key();
        put(blobs, &key, b"first, and longer").await;

        put(blobs, &key, b"second").await;

        assert_eq!(stored(blobs, &key).await, Some(b"second".to_vec()));
    }

    async fn deleting_removes_the_content_and_a_missing_key_is_fine(blobs: &dyn BlobStore) {
        let key = key();
        put(blobs, &key, b"hello").await;

        blobs.delete(&key).await.expect("delete");
        blobs.delete(&key).await.expect("delete");

        assert_eq!(stored(blobs, &key).await, None);
    }

    async fn keeps_any_bytes(blobs: &dyn BlobStore) {
        let (empty, binary, large) = (key(), key(), key());
        let every_byte: Vec<u8> = (0..=255).collect();
        let five_mib = vec![0xa5; 5 * 1024 * 1024];

        put(blobs, &empty, &[]).await;
        put(blobs, &binary, &every_byte).await;
        put(blobs, &large, &five_mib).await;

        assert_eq!(stored(blobs, &empty).await, Some(Vec::new()));
        assert_eq!(stored(blobs, &binary).await, Some(every_byte));
        assert_eq!(stored(blobs, &large).await, Some(five_mib));
    }

    async fn keeps_a_content_of_many_pieces(blobs: &dyn BlobStore) {
        let key = key();

        let content = patterned(MANY, MANY * PIECE, End::Whole);
        blobs.put(&key, content).await.expect("put");

        let mut content = blobs.get(&key).await.expect("get").expect("a content");
        assert_eq!(content.size(), (MANY * PIECE) as u64);
        let read = Pattern::new().count(&mut content).await.expect("read");
        assert_eq!(read, MANY * PIECE);
    }

    /// As an upload of a type that is checked comes (ADR 0162): in memory,
    /// held whole, and in parts.
    async fn keeps_a_content_whose_first_bytes_were_read(blobs: &dyn BlobStore) {
        for pieces in [FEW, MANY] {
            let key = key();
            let mut content = patterned(pieces, pieces * PIECE, End::Whole);
            let first = content.first_bytes(14).await.expect("its first bytes");
            assert_eq!(first, Pattern::new().from(0).slice(..14));

            blobs.put(&key, content).await.expect("put");

            let mut content = blobs.get(&key).await.expect("get").expect("a content");
            let read = Pattern::new().count(&mut content).await.expect("read");
            assert_eq!(read, pieces * PIECE);
        }

        let key = key();
        let every_byte: Vec<u8> = (0..=255).collect();
        let mut content = Content::from(every_byte.clone());
        let first = content.first_bytes(14).await.expect("its first bytes");
        assert_eq!(first, (0..14).collect::<Vec<u8>>());

        blobs.put(&key, content).await.expect("put");

        assert_eq!(stored(blobs, &key).await, Some(every_byte));
    }

    /// Why `content` could not be put, once nothing is stored of it.
    async fn refused(blobs: &dyn BlobStore, content: Content) -> AppError {
        let key = key();
        let err = blobs.put(&key, content).await.expect_err("it fails");
        assert_eq!(stored(blobs, &key).await, None);
        err
    }

    /// Puts `content`, which never ends, for long enough to store the rest.
    async fn give_up_on(blobs: &dyn BlobStore, key: &BlobKey, content: Content) {
        tokio::time::timeout(Duration::from_millis(500), blobs.put(key, content))
            .await
            .expect_err("it waits for the last piece");
    }

    async fn a_content_that_breaks_off_is_not_stored(blobs: &dyn BlobStore) {
        for (given, said) in [(0, FEW), (1, FEW), (0, MANY), (MANY - 1, MANY)] {
            let err = refused(blobs, patterned(given, said * PIECE, End::Broken)).await;

            assert_eq!(err.code(), "test.broken", "{given} of {said} pieces");
        }
    }

    async fn a_content_of_another_size_than_it_said_is_not_stored(blobs: &dyn BlobStore) {
        for pieces in [FEW, MANY] {
            for said in [pieces * PIECE - 1, pieces * PIECE + 1] {
                let err = refused(blobs, patterned(pieces, said, End::Whole)).await;

                assert_eq!(err.code(), "internal", "{pieces} pieces, said {said}");
            }
        }
    }

    async fn a_put_that_is_given_up_on_stores_nothing(blobs: &dyn BlobStore) {
        for pieces in [FEW, MANY] {
            let key = key();

            give_up_on(
                blobs,
                &key,
                patterned(pieces - 1, pieces * PIECE, End::Never),
            )
            .await;

            assert_eq!(stored(blobs, &key).await, None, "{pieces} pieces");
        }
    }

    async fn a_small_put_that_fails_leaves_what_was_there(blobs: &dyn BlobStore) {
        leaves_what_was_there(blobs, FEW).await;
    }

    async fn leaves_what_was_there(blobs: &dyn BlobStore, pieces: usize) {
        let key = key();
        put(blobs, &key, b"what was there").await;

        let content = |said, end| patterned(pieces - 1, said * PIECE, end);
        for failing in [
            content(pieces, End::Broken),
            content(pieces, End::Whole),
            content(pieces - 2, End::Whole),
        ] {
            blobs.put(&key, failing).await.expect_err("it fails");
        }
        give_up_on(blobs, &key, content(pieces, End::Never)).await;

        let kept = stored(blobs, &key).await;
        assert_eq!(kept, Some(b"what was there".to_vec()));
    }

    /// Without S3, whose stand-in, S3Mock, forgets what is under a key once an
    /// upload in parts to it is given up on. S3 does not.
    mod large {
        use super::*;

        kernel::contract_tests! {
            checks: [a_large_put_that_fails_leaves_what_was_there];

            #[tokio::test]
            in_memory() => InMemoryBlobStore::default();

            #[tokio::test]
            local() => LocalBlobStore::new(tempfile::tempdir().expect("a temporary directory").path());
        }

        async fn a_large_put_that_fails_leaves_what_was_there(blobs: &dyn BlobStore) {
            leaves_what_was_there(blobs, MANY).await;
        }
    }

    async fn a_content_that_is_being_read_is_never_mixed_with_the_next(blobs: &dyn BlobStore) {
        let (replaced, deleted) = (key(), key());
        let mut contents = Vec::new();
        for key in [&replaced, &deleted] {
            let content = patterned(MANY, MANY * PIECE, End::Whole);
            blobs.put(key, content).await.expect("put");
            contents.push(blobs.get(key).await.expect("get").expect("a content"));
        }

        let next = vec![0; MANY * PIECE];
        blobs.put(&replaced, next.into()).await.expect("put");
        blobs.delete(&deleted).await.expect("delete");

        for mut content in contents {
            // All of what it was, or an error.
            if let Ok(read) = Pattern::new().count(&mut content).await {
                assert_eq!(read, MANY * PIECE);
            }
        }
    }

    fn keys(names: &[&str]) -> Vec<BlobKey> {
        names
            .iter()
            .map(|name| BlobKey::parse(name).expect("a valid key"))
            .collect()
    }

    /// The keys of a page of `blobs`.
    async fn listed(blobs: &dyn BlobStore, after: Option<&str>, limit: u32) -> Vec<String> {
        let after = after.map(|after| BlobKey::parse(after).expect("a valid key"));
        let page = blobs.list(after.as_ref(), limit).await.expect("list");
        page.into_iter()
            .map(|stored| stored.key.as_str().to_owned())
            .collect()
    }

    async fn lists_its_keys_in_order_a_page_at_a_time(blobs: &dyn BlobStore) {
        assert_eq!(listed(blobs, None, 2).await, Vec::<String>::new());
        for key in keys(&["c", "a", "b"]) {
            put(blobs, &key, key.as_str().as_bytes()).await;
        }

        assert_eq!(listed(blobs, None, 2).await, ["a", "b"]);
        assert_eq!(listed(blobs, Some("b"), 2).await, ["c"]);
        assert_eq!(listed(blobs, Some("c"), 2).await, Vec::<String>::new());
        // A key that holds nothing starts a page too.
        assert_eq!(listed(blobs, Some("a0"), 2).await, ["b", "c"]);
        assert_eq!(listed(blobs, None, 3).await, ["a", "b", "c"]);
    }

    /// As S3 lists them, byte by byte: `-` comes before `.`, digits before
    /// `_`, and `_` before letters.
    async fn lists_keys_in_the_order_of_their_bytes(blobs: &dyn BlobStore) {
        let names = ["ab", "a_b", "a0", "a.b", "a-b", "a"];
        for key in keys(&names) {
            put(blobs, &key, b"x").await;
        }

        assert_eq!(
            listed(blobs, None, 10).await,
            ["a", "a-b", "a.b", "a0", "a_b", "ab"]
        );
        assert_eq!(listed(blobs, Some("a.b"), 10).await, ["a0", "a_b", "ab"]);
    }

    async fn lists_each_key_once_however_many_pages_it_takes(blobs: &dyn BlobStore) {
        let mut stored: Vec<_> = (0..25).map(|_| key()).collect();
        for key in &stored {
            put(blobs, key, b"x").await;
        }
        stored.sort();

        let mut listed = Vec::new();
        let mut after: Option<BlobKey> = None;
        // A page that went back, or held none of the keys after its cursor,
        // would go round for good.
        for _ in 0..=stored.len() {
            let page = blobs.list(after.as_ref(), 4).await.expect("list");
            assert!(
                page.len() <= 4,
                "a page of {} where 4 were asked for",
                page.len()
            );
            let Some(last) = page.last() else {
                assert_eq!(listed, stored);
                return;
            };
            assert!(
                after.is_none_or(|after| page[0].key > after),
                "a page that starts at or before its cursor"
            );
            after = Some(last.key.clone());
            listed.extend(page.into_iter().map(|stored| stored.key));
        }
        panic!("25 keys took more than 25 pages: {listed:?}");
    }

    async fn lists_when_each_content_was_stored(blobs: &dyn BlobStore) {
        // S3 says it to the millisecond, or to the second: a second either
        // way, and as much again for its clock.
        let before = SystemClock.now() - TimeDelta::seconds(2);
        let key = key();
        put(blobs, &key, b"a").await;
        let after = SystemClock.now() + TimeDelta::seconds(2);

        let page = blobs.list(None, 10).await.expect("list");

        assert_eq!(page.len(), 1);
        assert_eq!(page[0].key, key);
        let stored_at = page[0].stored_at;
        assert!(
            before <= stored_at && stored_at <= after,
            "stored at {stored_at}, between {before} and {after}"
        );
    }

    async fn a_removed_content_is_not_listed(blobs: &dyn BlobStore) {
        for key in keys(&["a", "b", "c"]) {
            put(blobs, &key, b"x").await;
        }

        blobs
            .delete(&BlobKey::parse("b").expect("a valid key"))
            .await
            .expect("delete");

        assert_eq!(listed(blobs, None, 10).await, ["a", "c"]);
    }

    async fn keys_are_kept_apart(blobs: &dyn BlobStore) {
        let (a, b) = (
            BlobKey::parse("a.txt").expect("a valid key"),
            BlobKey::parse("a").expect("a valid key"),
        );
        put(blobs, &a, b"a.txt").await;
        put(blobs, &b, b"a").await;

        blobs.delete(&b).await.expect("delete");

        assert_eq!(stored(blobs, &a).await, Some(b"a.txt".to_vec()));
        assert_eq!(stored(blobs, &b).await, None);
    }
}
