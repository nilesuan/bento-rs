use async_trait::async_trait;
use files_domain::{
    BlobKey, ChangeLog, ContentType, File, FileError, FileId, FileInsertNotSaved, FileName,
    FileRepository, OwnerId,
};
use kernel::{AppError, Change, ChangeFilter, Page, PageRequest, TimeAndId, Timestamp};
use platform::database::{Database, PgTimestamp, list_changes, push_page, record_change};
use sqlx::QueryBuilder;
use uuid::Uuid;

/// The module's records of changes (ADR 0054).
const CHANGES: &str = "files.changes";

/// [`FileRepository`] backed by the `files.files` table, and [`ChangeLog`]
/// by `files.changes`.
#[derive(Debug, Clone)]
pub struct PgFileRepository {
    db: Database,
}

impl PgFileRepository {
    pub fn new(db: impl Into<Database>) -> Self {
        Self { db: db.into() }
    }
}

/// The columns, in the order [`FileRow`] reads them.
macro_rules! columns {
    () => {
        "id, owner_id, name, content_type, size_bytes, blob_key, created_at"
    };
}

#[derive(sqlx::FromRow)]
struct FileRow {
    id: Uuid,
    owner_id: Uuid,
    name: String,
    content_type: String,
    size_bytes: i64,
    blob_key: String,
    #[sqlx(try_from = "PgTimestamp")]
    created_at: Timestamp,
}

impl FileRow {
    fn into_file(self) -> Result<File, AppError> {
        let corrupt = |column: &str| {
            AppError::internal(format!(
                "files.files row {} has an invalid {column}",
                self.id
            ))
        };
        Ok(File::restore(
            FileId::from_uuid(self.id),
            OwnerId::from_uuid(self.owner_id),
            FileName::from_stored(&self.name).map_err(|_| corrupt("name"))?,
            ContentType::parse(&self.content_type).map_err(|_| corrupt("content_type"))?,
            u64::try_from(self.size_bytes).map_err(|_| corrupt("size_bytes"))?,
            BlobKey::parse(&self.blob_key).ok_or_else(|| corrupt("blob_key"))?,
            self.created_at,
        ))
    }
}

#[async_trait]
impl FileRepository for PgFileRepository {
    async fn insert(&self, file: &File) -> Result<(), AppError> {
        let size = i64::try_from(file.size_bytes()).map_err(FileInsertNotSaved::app_error)?;
        let mut connection = self
            .db
            .writer()
            .acquire()
            .await
            .map_err(FileInsertNotSaved::app_error)?;
        sqlx::query(concat!(
            "INSERT INTO files.files (",
            columns!(),
            ") VALUES ($1, $2, $3, $4, $5, $6, $7)"
        ))
        .bind(file.id().as_uuid())
        .bind(file.owner_id().as_uuid())
        .bind(file.name().as_str())
        .bind(file.content_type().as_str())
        .bind(size)
        .bind(file.blob_key().as_str())
        .bind(PgTimestamp::from(file.created_at()))
        .execute(&mut *connection)
        .await
        // Once sent, an error can mean the reply was lost after the insert.
        .map_err(AppError::internal)?;
        Ok(())
    }

    async fn find_by_id(&self, id: FileId) -> Result<Option<File>, AppError> {
        sqlx::query_as::<_, FileRow>(concat!(
            "SELECT ",
            columns!(),
            " FROM files.files WHERE id = $1"
        ))
        .bind(id.as_uuid())
        .fetch_optional(self.db.writer())
        .await
        .map_err(AppError::internal)?
        .map(FileRow::into_file)
        .transpose()
    }

    // From the reader: a list may lag a moment behind the writes.
    async fn list_by_owner(
        &self,
        owner_id: OwnerId,
        page: PageRequest,
    ) -> Result<Page<File>, AppError> {
        let mut query = QueryBuilder::new(concat!(
            "SELECT ",
            columns!(),
            " FROM files.files WHERE owner_id = "
        ));
        query.push_bind(owner_id.as_uuid());
        push_page(&mut query, &page, ("created_at", "id"), true)?;
        let files = query
            .build_query_as::<FileRow>()
            .fetch_all(self.db.reader())
            .await
            .map_err(AppError::internal)?;
        page.try_page(files, FileRow::into_file, sort_key)
    }

    async fn delete(&self, id: FileId, change: Option<&Change>) -> Result<(), AppError> {
        let mut tx = self.db.writer().begin().await.map_err(AppError::internal)?;
        let result = sqlx::query("DELETE FROM files.files WHERE id = $1")
            .bind(id.as_uuid())
            .execute(&mut *tx)
            .await
            .map_err(AppError::internal)?;
        if result.rows_affected() == 0 {
            return Err(FileError::NotFound.into());
        }
        if let Some(change) = change {
            record_change(&mut tx, CHANGES, change).await?;
        }
        tx.commit().await.map_err(AppError::internal)?;
        Ok(())
    }

    async fn some_of_owner(
        &self,
        owner_id: OwnerId,
        until: Timestamp,
        limit: u32,
    ) -> Result<Vec<File>, AppError> {
        if !PgTimestamp::holds(until) {
            // Before any time Postgres holds: no file was created then.
            return Ok(Vec::new());
        }
        // `files_owner_idx (owner_id, created_at, id)` finds them.
        sqlx::query_as::<_, FileRow>(concat!(
            "SELECT ",
            columns!(),
            " FROM files.files WHERE owner_id = $1 AND created_at <= $2 LIMIT $3"
        ))
        .bind(owner_id.as_uuid())
        .bind(PgTimestamp::from(until))
        .bind(i64::from(limit))
        .fetch_all(self.db.writer())
        .await
        .map_err(AppError::internal)?
        .into_iter()
        .map(FileRow::into_file)
        .collect()
    }

    async fn existing_keys(&self, keys: &[BlobKey]) -> Result<Vec<BlobKey>, AppError> {
        if keys.is_empty() {
            return Ok(Vec::new());
        }
        let keys: Vec<&str> = keys.iter().map(BlobKey::as_str).collect();
        // The unique index of `blob_key` finds each.
        let named: Vec<String> =
            sqlx::query_scalar("SELECT blob_key FROM files.files WHERE blob_key = ANY($1)")
                .bind(&keys)
                .fetch_all(self.db.writer())
                .await
                .map_err(AppError::internal)?;
        parse_keys(&named)
    }

    async fn newest_besides(
        &self,
        owner: Option<OwnerId>,
        limit: u32,
    ) -> Result<Vec<BlobKey>, AppError> {
        // By the primary key, whose UUIDs are in the order of their time.
        let newest: Vec<String> = sqlx::query_scalar(
            "SELECT blob_key FROM files.files WHERE owner_id IS DISTINCT FROM $1 \
             ORDER BY id DESC LIMIT $2",
        )
        .bind(owner.map(|owner| owner.as_uuid()))
        .bind(i64::from(limit))
        .fetch_all(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        parse_keys(&newest)
    }
}

fn parse_keys(keys: &[String]) -> Result<Vec<BlobKey>, AppError> {
    keys.iter()
        .map(|key| {
            BlobKey::parse(key).ok_or_else(|| {
                AppError::internal(format!("files.files has an invalid blob_key {key:?}"))
            })
        })
        .collect()
}

#[async_trait]
impl ChangeLog for PgFileRepository {
    async fn list(
        &self,
        filter: &ChangeFilter,
        page: PageRequest,
    ) -> Result<Page<Change>, AppError> {
        list_changes(self.db.reader(), CHANGES, filter, &page).await
    }
}

/// A file's place in its owner's list: when it was uploaded, then its id.
pub(crate) fn sort_key(file: &File) -> TimeAndId {
    // To the microsecond, as Postgres keeps it, so that in memory the list
    // is in the same order, with the same cursors.
    TimeAndId::new(file.created_at().trunc_subsecs(6), file.id().as_uuid())
}
