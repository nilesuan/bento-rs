//! The contracts of the files ports: checks that every adapter must pass,
//! so that any of them can replace another. `kernel::contract_tests!` runs
//! each check against each adapter, as `<adapter>::<check>`.

// These are tests: a panic in one, or in a helper of one, fails that
// test, as it should (ADR 0063).
#![allow(clippy::indexing_slicing, clippy::panic, clippy::string_slice)]

use files_domain::{
    BlobKey, BlobStore, ContentType, File, FileId, FileName, FileRepository, OwnerId,
};
use files_infrastructure::{
    InMemoryBlobStore, InMemoryFileRepository, LocalBlobStore, PgFileRepository, S3BlobStore,
    S3Settings,
};
use kernel::{AppError, PageRequest, TimeAndId, TimeDelta, Timestamp};
use object_store::aws::AmazonS3Builder;
use platform::testing::with_read_only_reader;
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
            a_new_file_does_not_move_the_next_page,
            deletes_files,
            deleting_a_missing_file_is_not_found,
            finds_some_of_an_owners_files_up_to_a_limit,
        ];

        #[tokio::test]
        in_memory() => InMemoryFileRepository::default();

        #[sqlx::test(migrator = "files_infrastructure::MIGRATOR")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        postgres(pool: PgPool) => PgFileRepository::new(with_read_only_reader(pool));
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

    async fn deletes_files(files: &dyn FileRepository) {
        let file = file_at(owner(), "a.txt", Timestamp::now());
        let kept = file_at(file.owner_id(), "b.txt", Timestamp::now());
        files.insert(&file).await.expect("insert");
        files.insert(&kept).await.expect("insert");

        files.delete(file.id()).await.expect("delete");

        assert_eq!(files.find_by_id(file.id()).await.expect("find"), None);
        assert_eq!(files.find_by_id(kept.id()).await.expect("find"), Some(kept));
    }

    async fn deleting_a_missing_file_is_not_found(files: &dyn FileRepository) {
        let err = files
            .delete(FileId::generate())
            .await
            .expect_err("no such file");

        assert_eq!(err.code(), "files.not_found");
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
        let by_id = |mut found: Vec<File>| {
            found.sort_by_key(|file| file.id().as_uuid());
            found
        };
        adas.sort_by_key(|file| file.id().as_uuid());

        let two = files.some_of_owner(ada, 2).await.expect("some");
        let all = files.some_of_owner(ada, 10).await.expect("all");
        let none = files.some_of_owner(owner(), 10).await.expect("none");

        assert_eq!(two.len(), 2);
        assert!(two.iter().all(|file| adas.contains(file)), "only hers");
        assert_eq!(by_id(all), adas);
        assert!(none.is_empty());
    }
}

/// Where file contents are kept.
mod contents {
    use super::*;

    kernel::contract_tests! {
        checks: [
            stores_and_returns_content,
            a_missing_key_has_no_content,
            putting_again_replaces_the_content,
            deleting_removes_the_content_and_a_missing_key_is_fine,
            keeps_any_bytes,
            keys_are_kept_apart,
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

    /// The `bento-test` bucket of the S3Mock in `docker-compose.yml`, under
    /// a prefix of its own.
    fn s3() -> S3BlobStore {
        S3BlobStore::with_builder(
            AmazonS3Builder::new()
                .with_access_key_id("test")
                .with_secret_access_key("test")
                .with_region("us-east-1"),
            &S3Settings {
                bucket: "bento-test".to_owned(),
                prefix: format!("contract/~{}", Uuid::now_v7()),
                endpoint: Some("http://localhost:9090".to_owned()),
            },
        )
        .expect("S3 settings")
    }

    fn key() -> BlobKey {
        BlobKey::for_file(FileId::generate())
    }

    async fn stores_and_returns_content(blobs: &dyn BlobStore) {
        let key = key();

        blobs.put(&key, b"hello".to_vec()).await.expect("put");

        assert_eq!(blobs.get(&key).await.expect("get"), Some(b"hello".to_vec()));
    }

    async fn a_missing_key_has_no_content(blobs: &dyn BlobStore) {
        assert_eq!(blobs.get(&key()).await.expect("get"), None);
    }

    async fn putting_again_replaces_the_content(blobs: &dyn BlobStore) {
        let key = key();
        blobs
            .put(&key, b"first, and longer".to_vec())
            .await
            .expect("put");

        blobs.put(&key, b"second".to_vec()).await.expect("put");

        assert_eq!(
            blobs.get(&key).await.expect("get"),
            Some(b"second".to_vec())
        );
    }

    async fn deleting_removes_the_content_and_a_missing_key_is_fine(blobs: &dyn BlobStore) {
        let key = key();
        blobs.put(&key, b"hello".to_vec()).await.expect("put");

        blobs.delete(&key).await.expect("delete");
        blobs.delete(&key).await.expect("delete");

        assert_eq!(blobs.get(&key).await.expect("get"), None);
    }

    async fn keeps_any_bytes(blobs: &dyn BlobStore) {
        let (empty, binary, large) = (key(), key(), key());
        let every_byte: Vec<u8> = (0..=255).collect();
        let five_mib = vec![0xa5; 5 * 1024 * 1024];

        blobs.put(&empty, Vec::new()).await.expect("put");
        blobs.put(&binary, every_byte.clone()).await.expect("put");
        blobs.put(&large, five_mib.clone()).await.expect("put");

        assert_eq!(blobs.get(&empty).await.expect("get"), Some(Vec::new()));
        assert_eq!(blobs.get(&binary).await.expect("get"), Some(every_byte));
        assert_eq!(blobs.get(&large).await.expect("get"), Some(five_mib));
    }

    async fn keys_are_kept_apart(blobs: &dyn BlobStore) {
        let (a, b) = (
            BlobKey::parse("a.txt").expect("a valid key"),
            BlobKey::parse("a").expect("a valid key"),
        );
        blobs.put(&a, b"a.txt".to_vec()).await.expect("put");
        blobs.put(&b, b"a".to_vec()).await.expect("put");

        blobs.delete(&b).await.expect("delete");

        assert_eq!(blobs.get(&a).await.expect("get"), Some(b"a.txt".to_vec()));
        assert_eq!(blobs.get(&b).await.expect("get"), None);
    }
}
