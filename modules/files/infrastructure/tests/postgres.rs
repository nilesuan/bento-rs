//! What only Postgres can show: its table of changes refuses to have a
//! record edited or removed (ADR 0046), and a row that an earlier release
//! wrote still loads. Ignored by default, like the contract's Postgres run.

use files_domain::{BlobKey, FileId, FileRepository, OwnerId};
use files_infrastructure::PgFileRepository;
use sqlx::PgPool;
use uuid::Uuid;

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
    async fn a_name_that_an_earlier_release_stored_still_loads(pool: PgPool) {
        // Earlier releases accepted U+061C ARABIC LETTER MARK in a name.
        let id = FileId::generate();
        let owner = OwnerId::from_uuid(Uuid::now_v7());
        sqlx::query(
            "INSERT INTO files.files \
             (id, owner_id, name, content_type, size_bytes, blob_key, created_at) \
             VALUES ($1, $2, $3, 'application/pdf', 3, $4, now())",
        )
        .bind(id.as_uuid())
        .bind(owner.as_uuid())
        .bind("invoice\u{61c}.pdf")
        .bind(BlobKey::for_file(id).as_str())
        .execute(&pool)
        .await
        .expect("insert a row as an earlier release could");
        let files = PgFileRepository::new(pool);

        let file = files
            .find_by_id(id)
            .await
            .expect("the row loads")
            .expect("the file is found");
        let owned = files
            .some_of_owner(owner, kernel::Timestamp::MAX, 10)
            .await
            .expect("so does erasing its owner's files");

        assert_eq!(file.name().as_str(), "invoice\u{fffd}.pdf");
        assert_eq!(owned.len(), 1);
    }
}
