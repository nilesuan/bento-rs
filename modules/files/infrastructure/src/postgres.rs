use std::error::Error as _;

use async_trait::async_trait;
use files_domain::{
    BlobKey, ChangeLog, ContentType, File, FileError, FileId, FileInsertNotSaved, FileName,
    FileRepository, FileToErase, OwnerId,
};
use kernel::{
    AppError, Change, ChangeFilter, CursorKey as _, Direction, Page, PageRequest, TimeAndId,
    Timestamp,
};
use platform::{
    crypto::{EncryptedColumn, KeysError, ModuleKeys, Opener, Tie},
    database::{Database, PgTimestamp, list_changes, push_page, record_change, waited_for_a_lock},
    tenants::Table,
};
use sqlx::QueryBuilder;
use uuid::Uuid;

/// The module's records of changes (ADR 0054).
const CHANGES: &str = "files.changes";

/// The name that a person gave a file. It counts for the owner and the
/// content that it was given with alone, and in the tenant where it was.
const NAME: EncryptedColumn = EncryptedColumn::new("files.files", "encrypted_name")
    .in_place_of_nullable("name")
    .tied_to(&["owner_id", "blob_key", "tenant_id"]);

/// What the module encrypts (ADR 0184). What is stored under the blob key is
/// not among it: the store encrypts that.
pub const ENCRYPTED: &[EncryptedColumn] = &[NAME];

/// Whose rows the module's tables hold (ADR 0220).
pub const TABLES: &[Table] = &[
    // The sweep of contents asks which of them any file names.
    Table::of_tenants("files.files").looked_up_across(),
    Table::of_tenants("files.changes"),
    Table::of_the_deployment("files.data_keys", "one key encrypts everybody's names"),
];

/// [`FileRepository`] backed by the `files.files` table, and [`ChangeLog`]
/// by `files.changes`.
///
/// A file's name is encrypted for its row, its owner and its blob key, so
/// nobody without the module's key can give somebody else's file to an owner,
/// or another content to a file. A row whose name does not open is broken:
///
/// - [`find_by_id`] fails, so the file is neither served nor deleted;
/// - [`list_by_owner`] leaves it out, and reads others in its place, so that
///   one row takes no page away from its owner. The log names it;
/// - [`some_of_owner`] gives it all the same: it is erased with its owner.
///
/// Whoever can create an operator in the database chooses which row a query
/// finds. So [`find_by_id`] fails too where the row has another id than it
/// asked for (ADR 0182).
///
/// Bento gives no file a time that [`Timestamp`] does not hold, such as
/// `infinity`, and no page could go on after one: the list does not even read
/// such a row.
///
/// [`find_by_id`]: FileRepository::find_by_id
/// [`list_by_owner`]: FileRepository::list_by_owner
/// [`some_of_owner`]: FileRepository::some_of_owner
#[derive(Debug, Clone)]
pub struct PgFileRepository {
    db: Database,
    keys: Option<ModuleKeys>,
}

impl PgFileRepository {
    /// The files in `db`, whose names `keys` encrypt: the module's own, for
    /// the columns of [`ENCRYPTED`]. There are none where the module is off
    /// and never ran, whose database has no table for them, nor for files:
    /// each call then fails.
    pub fn new(db: impl Into<Database>, keys: impl Into<Option<ModuleKeys>>) -> Self {
        Self {
            db: db.into(),
            keys: keys.into(),
        }
    }

    fn keys(&self) -> Result<&ModuleKeys, AppError> {
        self.keys
            .as_ref()
            .ok_or_else(|| AppError::internal("the files module has no key: it never ran"))
    }
}

/// The columns, in the order [`FileRow`] reads them.
macro_rules! columns {
    () => {
        "id, owner_id, name, encrypted_name, key_version, content_type, size_bytes, blob_key, \
         created_at, tenant_id"
    };
}

#[derive(sqlx::FromRow)]
struct FileRow {
    id: Uuid,
    owner_id: Uuid,
    name: Option<String>,
    encrypted_name: Option<Vec<u8>>,
    key_version: Option<i32>,
    content_type: String,
    size_bytes: i64,
    blob_key: String,
    #[sqlx(try_from = "PgTimestamp")]
    created_at: Timestamp,
    tenant_id: Uuid,
}

/// What a file's name is tied to, as [`NAME`] lists it.
fn ties<'v>(owner_id: &'v Uuid, blob_key: &'v str, tenant_id: &'v Uuid) -> [Tie<'v>; 3] {
    [
        ("owner_id", Some(owner_id.as_bytes())),
        ("blob_key", Some(blob_key.as_bytes())),
        ("tenant_id", Some(tenant_id.as_bytes())),
    ]
}

impl FileRow {
    fn into_file(self, keys: &Opener) -> Result<File, AppError> {
        let corrupt = |column: &str| {
            AppError::internal(format!(
                "files.files row {} has an invalid {column}",
                self.id
            ))
        };
        let name = keys
            .row(self.id, self.key_version)
            .tied_to(&ties(&self.owner_id, &self.blob_key, &self.tenant_id))
            .open_in_place(&NAME, self.encrypted_name.as_deref(), self.name.as_deref())?
            .ok_or_else(|| corrupt("name"))?;
        Ok(File::restore(
            FileId::from_uuid(self.id),
            OwnerId::from_uuid(self.owner_id),
            FileName::from_stored(&name).map_err(|_| corrupt("name"))?,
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
        let (id, owner_id) = (file.id().as_uuid(), file.owner_id().as_uuid());
        let blob_key = file.blob_key().as_str();
        let tenant_id = self.db.tenant_id().map_err(FileInsertNotSaved::app_error)?;
        let ties = ties(&owner_id, blob_key, &tenant_id);
        let keys = self.keys().map_err(FileInsertNotSaved::app_error)?;
        let sealer = keys.to_write().await;
        let sealer = sealer.map_err(FileInsertNotSaved::app_error)?;
        let row = sealer.row(id).tied_to(&ties);
        let name = row
            .seal_in_place(&NAME, file.name().as_str())
            .map_err(FileInsertNotSaved::app_error)?;
        let mut connection = self
            .db
            .writer()
            .acquire()
            .await
            .map_err(FileInsertNotSaved::app_error)?;
        sqlx::query(concat!(
            "INSERT INTO files.files (",
            columns!(),
            ") VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)"
        ))
        .bind(id)
        .bind(owner_id)
        .bind(name.readable)
        .bind(name.sealed)
        .bind(row.version())
        .bind(file.content_type().as_str())
        .bind(size)
        .bind(blob_key)
        .bind(PgTimestamp::from(file.created_at()))
        .bind(tenant_id)
        .execute(&mut *connection)
        .await
        .map_err(|error| {
            if waited_for_a_lock(&error) {
                FileInsertNotSaved::app_error(error)
            } else {
                // Once sent, any other can mean that the reply was lost after
                // the insert.
                AppError::internal(error)
            }
        })?;
        connection.done().await.map_err(AppError::internal)?;
        Ok(())
    }

    async fn find_by_id(&self, id: FileId) -> Result<Option<File>, AppError> {
        let row: Option<FileRow> = sqlx::query_as(concat!(
            "SELECT ",
            columns!(),
            " FROM files.files WHERE id = $1"
        ))
        .bind(id.as_uuid())
        .fetch_optional(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        let Some(row) = row else {
            return Ok(None);
        };
        if row.id != id.as_uuid() {
            let table = "files.files";
            return Err(KeysError::AnotherRow { table }.into());
        }
        let keys = self.keys()?.to_read([row.key_version]).await?;
        row.into_file(&keys).map(Some)
    }

    // From the reader: a list may lag a moment behind the writes.
    async fn list_by_owner(
        &self,
        owner_id: OwnerId,
        page: PageRequest,
    ) -> Result<Page<File>, AppError> {
        let wanted = page.fetch() as usize;
        let mut files = Vec::new();
        let mut next = page.clone();
        loop {
            let mut query = QueryBuilder::new(concat!(
                "SELECT ",
                columns!(),
                " FROM files.files WHERE created_at > '-infinity' \
                   AND created_at < '10000-01-01 00:00:00+00' AND owner_id = "
            ));
            query.push_bind(owner_id.as_uuid());
            push_page(&mut query, &next, ("created_at", "id"), true)?;
            let rows: Vec<FileRow> = query
                .build_query_as()
                .fetch_all(self.db.reader())
                .await
                .map_err(AppError::internal)?;
            let last = rows.last().filter(|_| rows.len() == wanted);
            let last = last.map(|row| TimeAndId::new(row.created_at, row.id).to_cursor());
            let versions = rows.iter().map(|row| row.key_version);
            let keys = self.keys()?.to_read(versions).await?;
            for row in rows {
                let id = row.id;
                match row.into_file(&keys) {
                    Ok(file) => files.push(file),
                    Err(broken) => tracing::error!(
                        error = broken.source(),
                        file.id = %id,
                        "a file was left out of its owner's list, since its row is broken"
                    ),
                }
            }
            let Some(last) = last.filter(|_| files.len() < wanted) else {
                files.truncate(wanted);
                return Ok(page.page(files, sort_key));
            };
            next = match page.direction() {
                Direction::Forward => PageRequest::after(last, page.limit())?,
                Direction::Backward => PageRequest::before(last, page.limit())?,
            };
        }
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
    ) -> Result<Vec<FileToErase>, AppError> {
        if !PgTimestamp::holds(until) {
            // Before any time Postgres holds: no file was created then.
            return Ok(Vec::new());
        }
        // `files_owner_idx (owner_id, created_at, id)` finds them.
        let found: Vec<(Uuid, String)> = sqlx::query_as(
            "SELECT id, blob_key FROM files.files \
             WHERE owner_id = $1 AND created_at <= $2 LIMIT $3",
        )
        .bind(owner_id.as_uuid())
        .bind(PgTimestamp::from(until))
        .bind(i64::from(limit))
        .fetch_all(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        found
            .into_iter()
            .map(|(id, key)| {
                Ok(FileToErase {
                    id: FileId::from_uuid(id),
                    blob_key: parse_key(&key)?,
                })
            })
            .collect()
    }

    async fn existing_keys(&self, keys: &[BlobKey]) -> Result<Vec<BlobKey>, AppError> {
        if keys.is_empty() {
            return Ok(Vec::new());
        }
        let keys: Vec<&str> = keys.iter().map(BlobKey::as_str).collect();
        // The unique index of `blob_key` finds each, whosever it is: the
        // contents of everybody are in one store.
        let named: Vec<String> =
            sqlx::query_scalar("SELECT blob_key FROM files.files WHERE blob_key = ANY($1)")
                .bind(&keys)
                .fetch_all(self.db.across_tenants().writer())
                .await
                .map_err(AppError::internal)?;
        parse_keys(&named)
    }

    async fn newest_keys(&self, limit: u32) -> Result<Vec<BlobKey>, AppError> {
        // By the primary key, whose UUIDs are in the order of their time.
        let newest: Vec<String> =
            sqlx::query_scalar("SELECT blob_key FROM files.files ORDER BY id DESC LIMIT $1")
                .bind(i64::from(limit))
                .fetch_all(self.db.across_tenants().writer())
                .await
                .map_err(AppError::internal)?;
        parse_keys(&newest)
    }
}

fn parse_keys(keys: &[String]) -> Result<Vec<BlobKey>, AppError> {
    keys.iter().map(|key| parse_key(key)).collect()
}

fn parse_key(key: &str) -> Result<BlobKey, AppError> {
    BlobKey::parse(key)
        .ok_or_else(|| AppError::internal(format!("files.files has an invalid blob_key {key:?}")))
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
