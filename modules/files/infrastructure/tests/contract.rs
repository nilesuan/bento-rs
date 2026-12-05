//! The contracts of the files ports: checks that every adapter must pass,
//! so that any of them can replace another. `kernel::contract_tests!` runs
//! each check against each adapter, as `<adapter>::<check>`.

use chrono::{DateTime, TimeDelta, Utc};
use files_domain::{
    BlobKey, BlobStore, ContentType, File, FileId, FileName, FileRepository, OwnerId,
};
use files_infrastructure::{
    InMemoryBlobStore, InMemoryFileRepository, LocalBlobStore, PgFileRepository, S3BlobStore,
    S3Settings,
};
use kernel::PageRequest;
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
            lists_an_owners_files_oldest_first,
            pages_through_an_owners_files,
            deletes_files,
            deleting_a_missing_file_is_not_found,
        ];

        #[tokio::test]
        in_memory() => InMemoryFileRepository::default();

        #[sqlx::test(migrator = "files_infrastructure::MIGRATOR")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        postgres(pool: PgPool) => PgFileRepository::new(with_read_only_reader(pool));
    }

    fn file_at(owner: OwnerId, name: &str, at: DateTime<Utc>) -> File {
        File::upload(
            owner,
            FileName::parse(name).expect("a valid name"),
            ContentType::parse("text/plain; charset=utf-8").expect("a valid content type"),
            1_234,
            // Postgres keeps microseconds.
            DateTime::from_timestamp_micros(at.timestamp_micros()).expect("a time in range"),
        )
    }

    fn owner() -> OwnerId {
        OwnerId::from_uuid(Uuid::now_v7())
    }

    async fn stores_and_finds_files(files: &dyn FileRepository) {
        let file = file_at(owner(), "Résumé.pdf", Utc::now());

        files.insert(&file).await.expect("insert");

        assert_eq!(files.find_by_id(file.id()).await.expect("find"), Some(file));
        assert_eq!(
            files.find_by_id(FileId::generate()).await.expect("find"),
            None
        );
    }

    async fn lists_an_owners_files_oldest_first(files: &dyn FileRepository) {
        let ada = owner();
        let now = Utc::now();
        let newer = file_at(ada, "b.txt", now);
        let older = file_at(ada, "a.txt", now - TimeDelta::hours(1));
        let someone_elses = file_at(owner(), "c.txt", now);
        for file in [&newer, &older, &someone_elses] {
            files.insert(file).await.expect("insert");
        }

        let listed = files
            .list_by_owner(ada, PageRequest::default())
            .await
            .expect("list");

        assert_eq!(listed, [older, newer]);
    }

    async fn pages_through_an_owners_files(files: &dyn FileRepository) {
        let ada = owner();
        let start = Utc::now();
        let all: Vec<File> = (0..3)
            .map(|i| file_at(ada, &format!("{i}.txt"), start + TimeDelta::seconds(i)))
            .collect();
        for file in &all {
            files.insert(file).await.expect("insert");
        }

        let page = files
            .list_by_owner(
                ada,
                PageRequest::new(Some(2), Some(1)).expect("a valid page"),
            )
            .await
            .expect("list");

        assert_eq!(page, all[1..]);
    }

    async fn deletes_files(files: &dyn FileRepository) {
        let file = file_at(owner(), "a.txt", Utc::now());
        let kept = file_at(file.owner_id(), "b.txt", Utc::now());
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
        local() => LocalBlobStore::new(tempfile::tempdir().expect("a temporary directory").path()).expect("a usable directory");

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
