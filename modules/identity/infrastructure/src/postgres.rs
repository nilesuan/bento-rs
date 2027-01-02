//! Postgres stores, over the tables in the `identity` schema. Each behaves
//! like its in-memory twin in `memory.rs`.
//!
//! What says who someone is counts only as this module wrote it (ADR 0182):
//! rows are signed, and the hash of a password is encrypted, tied to its
//! account. What somebody else put there counts as missing, and so does a row
//! that is not the one that was asked for ([`asked_for`]).

use std::{collections::BTreeSet, time::Duration};

use async_trait::async_trait;
use identity_domain::{
    Credential, CredentialRepository, ExternalIdentity, ExternalIdentityRepository, IdentityError,
    OneTimeToken, OneTimeTokenRepository, OtherSessions, PasswordChange, PasswordHash,
    RefreshToken, RefreshTokenRepository, SessionId, TokenHash, TokenPurpose,
};
use kernel::{AppError, CursorKey, Direction, PageRequest, TimeAndId, Timestamp};
use platform::{
    crypto::{
        EncryptedColumn, ModuleKeys, OfSignedTable, Opener, Sealer, Signature, Signed, SignedRow,
        SignedTable,
    },
    database::{CommonRead, Database, PgTimestamp, push_page},
};
use sqlx::{
    FromRow, PgConnection, Postgres, QueryBuilder, Row,
    postgres::{PgQueryResult, PgRow},
};
use uuid::Uuid;

use crate::{
    connected_apps::CONNECTED_APPS,
    service_accounts::{CLIENT_SECRETS, SERVICE_ACCOUNTS},
};

/// The columns that the module encrypts.
pub const ENCRYPTED: &[EncryptedColumn] = &[PASSWORD_HASH];

/// Tied to its account: copied to another one, it does not open.
const PASSWORD_HASH: EncryptedColumn =
    EncryptedColumn::new("identity.credentials", "encrypted_password_hash")
        .with_id("user_id")
        .in_place_of("password_hash");

/// The tables whose rows count only as the module signed them. A time at
/// which something was used up or revoked is signed as well: without it, it
/// would work again for whoever kept it.
pub const SIGNED: &[SignedTable] = &[
    REFRESH_TOKENS,
    ONE_TIME_TOKENS,
    EXTERNAL_IDENTITIES,
    SERVICE_ACCOUNTS,
    CLIENT_SECRETS,
    CONNECTED_APPS,
];

pub(crate) const REFRESH_TOKENS: SignedTable = SignedTable::new(
    "identity.refresh_tokens",
    &[
        "token_hash",
        "session_id",
        "user_id",
        "issued_at",
        "expires_at",
        "used_at",
        "revoked_at",
    ],
);

const ONE_TIME_TOKENS: SignedTable = SignedTable::new(
    "identity.one_time_tokens",
    &[
        "token_hash",
        "user_id",
        "purpose",
        "issued_at",
        "expires_at",
        "used_at",
    ],
);

const EXTERNAL_IDENTITIES: SignedTable = SignedTable::new(
    "identity.external_identities",
    &["issuer", "subject", "user_id", "linked_at"],
);

/// How long replacing a password hash may take, the wait for a connection
/// included: a sign-in that has its session already waits for it.
const REPLACE_HASH_WITHIN: Duration = Duration::from_secs(1);

/// Begins replacing a password hash. Postgres ends it by itself once its
/// statement has taken half a second, as when it waits for an index to be
/// built on the table, or once nothing has followed for 2, as when its
/// instance is gone. Given up on from here alone, a statement would keep its
/// connection for as long as the lock lasts, as would that of each later
/// sign-in, until the pool had none left for any module.
const BEGIN_REPLACE_HASH: &str = "BEGIN; \
     SET LOCAL statement_timeout = '500ms'; \
     SET LOCAL idle_in_transaction_session_timeout = '2s'";

/// How often a token is read to be marked as used, where its row was signed
/// anew each time before it was changed: `bento keys rotate` does so once.
const MARK_USED_TRIES: u32 = 5;

/// Of `rows`, which count, those that the query was for, as `asked` says.
///
/// A signature shows that this module wrote a row, and not that the query
/// found the right one. What `=` finds is up to whoever can create an
/// operator in the database and set its `search_path`: a token that they made
/// up would find the session of an admin. So each row is compared here with
/// what was asked for, before it is used or signed anew (ADR 0182).
///
/// Hashes are compared as they come: they are of random tokens, so how long
/// it takes gives nothing away, and the database's own lookup tells as much.
pub(crate) fn asked_for<T: OfSignedTable>(
    mut rows: Vec<(T, SignedRow)>,
    asked: impl Fn(&T) -> bool,
) -> Vec<(T, SignedRow)> {
    rows.retain(|(row, signed)| {
        let asked = asked(row);
        if !asked {
            tracing::error!(
                table = T::TABLE.name(),
                row = %signed.id(),
                "a row was left out: the database gave it where another one was asked for"
            );
        }
        asked
    });
    rows
}

/// Fails unless as many rows of `table` were changed as were to be: nobody
/// is told that a password or a session is gone while it is not.
pub(crate) fn all_changed(
    done: &PgQueryResult,
    rows: usize,
    table: &'static str,
) -> Result<(), AppError> {
    if u64::try_from(rows) == Ok(done.rows_affected()) {
        return Ok(());
    }
    Err(AppError::internal(format!(
        "{} rows of {table} were changed, where {rows} were to be",
        done.rows_affected()
    )))
}

/// A stored hash that is not 32 bytes long: the table's check constraint
/// forbids it, so this means corruption.
fn token_hash(bytes: &[u8], table: &str) -> Result<TokenHash, AppError> {
    TokenHash::from_slice(bytes)
        .ok_or_else(|| AppError::internal(format!("identity.{table} has a malformed token hash")))
}

// Serialize changes to the same user's token family, including inserts that
// would be invisible to an UPDATE already in flight. Hash collisions only serialize extra users.
pub(crate) async fn lock_user(
    tx: &mut sqlx::PgTransaction<'_>,
    user_id: Uuid,
) -> Result<(), AppError> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1::uuid::text, 0))")
        .bind(user_id)
        .execute(&mut **tx)
        .await
        .map_err(AppError::internal)?;
    Ok(())
}

/// Sets `column` of `rows`, all of `table`, to `at`, and signs them so. The
/// transaction of `conn` holds them.
pub(crate) async fn set_time(
    conn: &mut PgConnection,
    key: &Sealer,
    table: &SignedTable,
    column: &'static str,
    rows: impl IntoIterator<Item = SignedRow>,
    at: Timestamp,
) -> Result<(), AppError> {
    let at = PgTimestamp::from(at);
    let (mut ids, mut versions, mut codes) = (Vec::new(), Vec::new(), Vec::new());
    for mut row in rows {
        row.set(column, &at)?;
        let Signature { version, code } = key.sign(&row)?;
        ids.push(row.id());
        versions.push(version);
        codes.push(code);
    }
    let count = ids.len();
    if count == 0 {
        return Ok(());
    }
    // ast-grep-ignore: no-formatted-sql (the names are from code)
    QueryBuilder::<Postgres>::new(format!(
        "UPDATE {} AS signed SET {column} = $1, key_version = made.key_version, \
             signature = made.signature \
         FROM UNNEST($2::uuid[], $3::integer[], $4::bytea[]) \
             AS made (id, key_version, signature) \
         WHERE signed.id = made.id",
        table.name()
    ))
    .build()
    .bind(at)
    .bind(ids)
    .bind(versions)
    .bind(codes)
    .execute(conn)
    .await
    .map_err(AppError::internal)
    .and_then(|done| all_changed(&done, count, table.name()))
}

/// Sets `used_at` of `row` to `at`, and signs it so, if it is still `unused`,
/// a condition, and as it was read. Returns whether it was.
///
/// Nothing holds the row meanwhile, and `bento keys rotate` signs rows anew.
/// The signature made here goes by what was read, so it must not take the
/// place of a later one: a row that was read without a signature stays
/// without one, and a start with `APP_ENCRYPTION=on` would stop at it.
async fn mark_used(
    db: &Database,
    key: &Sealer,
    table: &SignedTable,
    unused: &'static str,
    mut row: SignedRow,
    at: Timestamp,
) -> Result<bool, AppError> {
    let read = row.signature().clone();
    let at = PgTimestamp::from(at);
    row.set("used_at", &at)?;
    let made = key.sign(&row)?;
    // ast-grep-ignore: no-formatted-sql (the names are from code)
    let done = QueryBuilder::<Postgres>::new(format!(
        "UPDATE {} SET used_at = $2, key_version = $3, signature = $4 \
         WHERE id = $1 AND {unused} \
             AND key_version IS NOT DISTINCT FROM $5 AND signature IS NOT DISTINCT FROM $6",
        table.name()
    ))
    .build()
    .bind(row.id())
    .bind(at)
    .bind(made.version)
    .bind(made.code)
    .bind(read.version)
    .bind(read.code)
    .execute(db.writer())
    .await
    .map_err(AppError::internal)?;
    Ok(done.rows_affected() == 1)
}

/// A token was read [`MARK_USED_TRIES`] times, and each time something had
/// changed it before it could be marked as used.
fn never_the_same(table: &SignedTable) -> AppError {
    AppError::internal(format!(
        "a row of {} was signed anew each time that it was to be marked as used",
        table.name()
    ))
}

/// The rows of `page`, for [`PageRequest::page`], of the list that `select`
/// reads, newest first by the column `time` and the id. It is `filtered` if
/// it has a `WHERE`, and `asked` says of a row whether it belongs on the list.
/// A row that does not count is left out, and others are read in its place, so
/// that nobody hides them behind rows of their own. One whose time no
/// [`Timestamp`] holds, such as `infinity`, is not even read: Bento never
/// signed it, and no page could go on after it.
pub(crate) async fn page_of_signed<T>(
    db: &Database,
    keys: &ModuleKeys,
    page: &PageRequest,
    time: &'static str,
    filtered: bool,
    select: impl Fn() -> QueryBuilder<Postgres>,
    asked: impl Fn(&T) -> bool,
) -> Result<Vec<T>, AppError>
where
    T: OfSignedTable + for<'r> FromRow<'r, PgRow>,
{
    let wanted = page.fetch() as usize;
    let mut found = Vec::new();
    let mut next = page.clone();
    loop {
        let mut query = select();
        query
            .push(if filtered { " AND " } else { " WHERE " })
            .push(format_args!(
                "{time} > '-infinity' AND {time} < '10000-01-01 00:00:00+00'"
            ));
        push_page(&mut query, &next, (time, "id"), true)?;
        // From the reader: a list may lag a moment behind the writes.
        let rows = query.build().fetch_all(db.reader()).await;
        let rows = rows.map_err(AppError::internal)?;
        let read: Result<Vec<_>, _> = rows.iter().map(Signed::<T>::from_row).collect();
        let read = keys.signed_rows(read.map_err(AppError::internal)?).await?;
        found.extend(asked_for(read, &asked).into_iter().map(|(row, _)| row));
        let last = rows.last().filter(|_| rows.len() == wanted);
        let Some(last) = last.filter(|_| found.len() < wanted) else {
            found.truncate(wanted);
            return Ok(found);
        };
        let at: PgTimestamp = last.try_get(time).map_err(AppError::internal)?;
        let id: Uuid = last.try_get("id").map_err(AppError::internal)?;
        let last = TimeAndId::new(at.into(), id).to_cursor();
        next = match page.direction() {
            Direction::Forward => PageRequest::after(last, page.limit())?,
            Direction::Backward => PageRequest::before(last, page.limit())?,
        };
    }
}

/// Revokes `tokens`, which `tx` has read and locked, and returns their
/// sessions. A token that does not count is left as it is, and so is one that
/// was not `asked` for.
async fn revoke(
    tx: &mut sqlx::PgTransaction<'_>,
    keys: &ModuleKeys,
    key: &Sealer,
    tokens: Vec<Signed<RefreshTokenRow>>,
    asked: impl Fn(&RefreshTokenRow) -> bool,
    at: Timestamp,
) -> Result<BTreeSet<Uuid>, AppError> {
    let tokens = keys.signed_rows_on(&mut *tx, tokens).await?;
    let tokens = asked_for(tokens, |token| asked(token) && token.revoked_at.is_none());
    let sessions = tokens.iter().map(|(token, _)| token.session_id).collect();
    let rows = tokens.into_iter().map(|(_, row)| row);
    set_time(&mut *tx, key, &REFRESH_TOKENS, "revoked_at", rows, at).await?;
    Ok(sessions)
}

/// Revokes every token of the session, in `tx`, which holds its user's
/// lock. Returns whether that ended it: whether it had a token to revoke.
pub(crate) async fn end_session_in(
    tx: &mut sqlx::PgTransaction<'_>,
    keys: &ModuleKeys,
    key: &Sealer,
    session_id: SessionId,
    at: Timestamp,
) -> Result<bool, AppError> {
    let tokens = QueryBuilder::new(REFRESH_TOKEN)
        .push(" WHERE session_id = $1 AND revoked_at IS NULL ORDER BY id FOR NO KEY UPDATE")
        .build_query_as()
        .bind(session_id.as_uuid())
        .fetch_all(&mut **tx)
        .await
        .map_err(AppError::internal)?;
    let of_it = |token: &RefreshTokenRow| token.session_id == session_id.as_uuid();
    Ok(!revoke(tx, keys, key, tokens, of_it, at).await?.is_empty())
}

/// Revokes every token of every session of the user, in `tx`, which holds
/// their lock. Returns the sessions that it ended: those that went on.
async fn end_every_session(
    tx: &mut sqlx::PgTransaction<'_>,
    keys: &ModuleKeys,
    key: &Sealer,
    user_id: Uuid,
    at: Timestamp,
) -> Result<BTreeSet<Uuid>, AppError> {
    let tokens = QueryBuilder::new(REFRESH_TOKEN)
        .push(" WHERE user_id = $1 AND revoked_at IS NULL ORDER BY id FOR NO KEY UPDATE")
        .build_query_as()
        .bind(user_id)
        .fetch_all(&mut **tx)
        .await
        .map_err(AppError::internal)?;
    let theirs = |token: &RefreshTokenRow| token.user_id == user_id;
    revoke(tx, keys, key, tokens, theirs, at).await
}

/// The user's sessions that issued a token at or after `issued_since`,
/// revoked before or not: what [`OneTimeTokenRepository::complete_reset`],
/// [`OneTimeTokenRepository::change_password`] and
/// [`OneTimeTokenRepository::delete_all_and_end_sessions`] return, once they
/// have ended every one. issued_at does not change.
///
/// Whether their rows count does not matter. The access tokens of each
/// session that is named here stop, and those of one that is left out go on
/// until they expire.
async fn sessions_since(
    tx: &mut sqlx::PgTransaction<'_>,
    user_id: Uuid,
    issued_since: Timestamp,
) -> Result<Vec<SessionId>, AppError> {
    let sessions: Vec<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT DISTINCT session_id, user_id FROM identity.refresh_tokens \
         WHERE user_id = $1 AND issued_at >= $2",
    )
    .bind(user_id)
    .bind(PgTimestamp::from(issued_since))
    .fetch_all(&mut **tx)
    .await
    .map_err(AppError::internal)?;
    let theirs = sessions.into_iter().filter(|(_, of)| *of == user_id);
    Ok(theirs
        .map(|(session, _)| SessionId::from_uuid(session))
        .collect())
}

/// Stores a refresh token, in `tx`, which holds its user's lock. Refuses the
/// token of a session that has ended.
pub(crate) async fn insert_refresh_token(
    tx: &mut sqlx::PgTransaction<'_>,
    key: &Sealer,
    token: &RefreshToken,
) -> Result<(), AppError> {
    let revoked: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM identity.refresh_tokens WHERE session_id=$1 AND revoked_at IS \
         NOT NULL)",
    )
    .bind(token.session_id().as_uuid()).fetch_one(&mut **tx).await.map_err(AppError::internal)?;
    if revoked {
        return Err(IdentityError::InvalidRefreshToken.into());
    }
    // The row's key; the token is found by its hash (ADR 0028).
    let id = Uuid::now_v7();
    let hash = token.hash().as_bytes().as_slice();
    let session_id = token.session_id().as_uuid();
    let issued_at = PgTimestamp::from(token.issued_at());
    let expires_at = PgTimestamp::from(token.expires_at());
    let used_at = token.used_at().map(PgTimestamp::from);
    let revoked_at = token.revoked_at().map(PgTimestamp::from);
    let row = REFRESH_TOKENS.new_row(
        id,
        &[
            ("token_hash", &hash),
            ("session_id", &session_id),
            ("user_id", &token.user_id()),
            ("issued_at", &issued_at),
            ("expires_at", &expires_at),
            ("used_at", &used_at),
            ("revoked_at", &revoked_at),
        ],
    )?;
    let signature = key.sign(&row)?;
    sqlx::query(
        "INSERT INTO identity.refresh_tokens \
             (id, token_hash, session_id, user_id, issued_at, expires_at, used_at, revoked_at, \
              key_version, signature) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
    )
    .bind(id)
    .bind(hash)
    .bind(session_id)
    .bind(token.user_id())
    .bind(issued_at)
    .bind(expires_at)
    .bind(used_at)
    .bind(revoked_at)
    .bind(signature.version)
    .bind(signature.code)
    .execute(&mut **tx)
    .await
    .map_err(AppError::internal)?;
    Ok(())
}

/// [`CredentialRepository`] over `identity.credentials`.
#[derive(Debug, Clone)]
pub struct PgCredentialRepository {
    db: Database,
    keys: ModuleKeys,
}

impl PgCredentialRepository {
    pub fn new(db: impl Into<Database>, keys: ModuleKeys) -> Self {
        let db = db.into();
        Self { db, keys }
    }
}

#[derive(sqlx::FromRow)]
struct CredentialRow {
    #[sqlx(flatten)]
    hash: HashRow,
    email_verified_at: Option<PgTimestamp>,
    #[sqlx(try_from = "PgTimestamp")]
    created_at: Timestamp,
    #[sqlx(try_from = "PgTimestamp")]
    updated_at: Timestamp,
}

/// Where the hash of an account's password is.
#[derive(sqlx::FromRow)]
struct HashRow {
    user_id: Uuid,
    /// Empty where only the encrypted one counts.
    password_hash: String,
    encrypted_password_hash: Option<Vec<u8>>,
    key_version: Option<i32>,
}

impl HashRow {
    /// The hash of the password of `user_id`, whom the query was for. `None`
    /// if nothing shows that this module wrote it for that account, as if it
    /// had no password. An error in the log says so.
    fn open(&self, keys: &Opener, user_id: Uuid) -> Option<PasswordHash> {
        // Tied to who was asked for, and not to whose row came: else
        // somebody's own password would open the account of an admin.
        if self.user_id != user_id {
            tracing::error!(
                %user_id,
                "a password was left out: the database gave the one of another account"
            );
            return None;
        }
        let row = keys.row(user_id, self.key_version);
        let sealed = self.encrypted_password_hash.as_deref();
        match row.open_in_place(&PASSWORD_HASH, sealed, Some(&self.password_hash)) {
            Ok(hash) => hash
                .filter(|hash| !hash.is_empty())
                .map(PasswordHash::from_phc),
            Err(unopened) => {
                tracing::error!(
                    error = &unopened as &dyn std::error::Error,
                    "a password was left out: nothing shows that Bento wrote its hash there"
                );
                None
            }
        }
    }
}

/// Sets the hash of the user's password, in the transaction of `conn`, which
/// holds the row.
async fn set_hash(
    conn: &mut PgConnection,
    key: &Sealer,
    user_id: Uuid,
    hash: &PasswordHash,
    at: Timestamp,
) -> Result<(), AppError> {
    let row = key.row(user_id);
    let hash = row.seal_in_place(&PASSWORD_HASH, hash.as_str())?;
    sqlx::query(
        "UPDATE identity.credentials \
         SET password_hash = $2, encrypted_password_hash = $3, key_version = $4, updated_at = $5 \
         WHERE user_id = $1",
    )
    .bind(user_id)
    .bind(hash.readable)
    .bind(hash.sealed)
    .bind(row.version())
    .bind(PgTimestamp::from(at))
    .execute(conn)
    .await
    .map_err(AppError::internal)
    .and_then(|done| all_changed(&done, 1, "identity.credentials"))
}

#[async_trait]
impl CredentialRepository for PgCredentialRepository {
    async fn find(&self, user_id: Uuid) -> Result<Option<Credential>, AppError> {
        // Once a minute, this takes a statement of its own, and where the
        // settings lack the newest root key, it fails. So it comes first, for
        // every hash and for an account that nobody has: else the time of a
        // sign-in, or what it says, would tell now and then that an address
        // has an account (ADR 0146). Without that key nobody could sign in
        // anyway, since their session has to be signed with it.
        self.keys.up_to_date().await?;
        let row = sqlx::query_as::<_, CredentialRow>(
            "SELECT user_id, password_hash, encrypted_password_hash, key_version, \
                 email_verified_at, created_at, updated_at \
             FROM identity.credentials WHERE user_id = $1",
        )
        .bind(user_id)
        .fetch_optional(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        let Some(row) = row else {
            return Ok(None);
        };
        let keys = self.keys.to_read([row.hash.key_version]).await?;
        Ok(row.hash.open(&keys, user_id).map(|hash| {
            Credential::restore(
                user_id,
                hash,
                row.email_verified_at.map(Timestamp::from),
                row.created_at,
                row.updated_at,
            )
        }))
    }

    async fn verify_email(&self, user_id: Uuid, at: Timestamp) -> Result<(), AppError> {
        let result = sqlx::query(
            "UPDATE identity.credentials SET updated_at = CASE WHEN email_verified_at IS NULL THEN $2 \
             ELSE updated_at END, email_verified_at = COALESCE(email_verified_at, $2) WHERE user_id=$1",
        )
            .bind(user_id).bind(PgTimestamp::from(at)).execute(self.db.writer()).await.map_err(AppError::internal)?;
        if result.rows_affected() == 0 {
            return Err(IdentityError::InvalidLink.into());
        }
        Ok(())
    }

    async fn insert(&self, credential: &Credential) -> Result<bool, AppError> {
        let key = self.keys.to_write().await?;
        let row = key.row(credential.user_id());
        let hash = row.seal_in_place(&PASSWORD_HASH, credential.password_hash().as_str())?;
        let result = sqlx::query(
            "INSERT INTO identity.credentials \
                 (user_id, password_hash, encrypted_password_hash, key_version, \
                  email_verified_at, created_at, updated_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7) \
             ON CONFLICT (user_id) DO NOTHING",
        )
        .bind(credential.user_id())
        .bind(hash.readable)
        .bind(hash.sealed)
        .bind(row.version())
        .bind(credential.email_verified_at().map(PgTimestamp::from))
        .bind(PgTimestamp::from(credential.created_at()))
        .bind(PgTimestamp::from(credential.updated_at()))
        .execute(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        Ok(result.rows_affected() == 1)
    }

    async fn replace_password_hash(
        &self,
        user_id: Uuid,
        current: &PasswordHash,
        new: PasswordHash,
        at: Timestamp,
    ) -> Result<bool, AppError> {
        let replace = async {
            let key = self.keys.to_write().await?;
            let writer = self.db.writer();
            let tx = writer.begin_with(BEGIN_REPLACE_HASH).await;
            let mut tx = tx.map_err(AppError::internal)?;
            // Compared in the row that is locked, so a password that a reset
            // or a change has set meanwhile stays; and an UPDATE brings back
            // no row that an erasure has deleted. SKIP LOCKED: it leaves a
            // row that another transaction holds, however long that one
            // takes, since a sign-in waits for the answer.
            let row = sqlx::query_as::<_, HashRow>(
                "SELECT user_id, password_hash, encrypted_password_hash, key_version \
                 FROM identity.credentials WHERE user_id = $1 \
                 FOR UPDATE SKIP LOCKED",
            )
            .bind(user_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(AppError::internal)?;
            let Some(row) = row else { return Ok(false) };
            let keys = self.keys.to_read_on(&mut tx, [row.key_version]).await?;
            if row.open(&keys, user_id).as_ref() != Some(current) {
                return Ok(false);
            }
            set_hash(&mut tx, &key, user_id, &new, at).await?;
            tx.commit().await.map_err(AppError::internal)?;
            Ok(true)
        };
        tokio::time::timeout(REPLACE_HASH_WITHIN, replace)
            .await
            .map_err(|_| {
                AppError::internal(format!(
                    "the identity database did not answer within {}s",
                    REPLACE_HASH_WITHIN.as_secs()
                ))
            })?
    }

    async fn delete(&self, user_id: Uuid) -> Result<(), AppError> {
        // Under the user's lock, as a reset or a change of the password sets
        // the credential, so that one set just before is deleted too.
        let mut tx = self.db.writer().begin().await.map_err(AppError::internal)?;
        lock_user(&mut tx, user_id).await?;
        sqlx::query("DELETE FROM identity.credentials WHERE user_id = $1")
            .bind(user_id)
            .execute(&mut *tx)
            .await
            .map_err(AppError::internal)?;
        tx.commit().await.map_err(AppError::internal)
    }
}

/// [`RefreshTokenRepository`] over `identity.refresh_tokens`.
#[derive(Debug, Clone)]
pub struct PgRefreshTokenRepository {
    db: Database,
    keys: ModuleKeys,
}

impl PgRefreshTokenRepository {
    pub fn new(db: impl Into<Database>, keys: ModuleKeys) -> Self {
        let db = db.into();
        Self { db, keys }
    }

    /// The token with this hash, and its row, which nothing locks.
    async fn read(&self, hash: &TokenHash) -> Result<Option<(RefreshToken, SignedRow)>, AppError> {
        let row = QueryBuilder::new(REFRESH_TOKEN)
            .push(" WHERE token_hash = $1")
            .build_query_as::<Signed<RefreshTokenRow>>()
            .bind(hash.as_bytes().as_slice())
            .fetch_optional(self.db.writer())
            .await
            .map_err(AppError::internal)?;
        let row = self.keys.signed_rows(row).await?;
        let row = asked_for(row, |token| token.token_hash == hash.as_bytes()).pop();
        row.map(|(token, row)| Ok((token.try_into()?, row)))
            .transpose()
    }
}

/// What a refresh token is read from.
pub(crate) const REFRESH_TOKEN: &str = "SELECT id, token_hash, session_id, user_id, issued_at, \
     expires_at, used_at, revoked_at, key_version, signature FROM identity.refresh_tokens";

#[derive(sqlx::FromRow)]
pub(crate) struct RefreshTokenRow {
    pub(crate) token_hash: Vec<u8>,
    pub(crate) session_id: Uuid,
    pub(crate) user_id: Uuid,
    #[sqlx(try_from = "PgTimestamp")]
    issued_at: Timestamp,
    #[sqlx(try_from = "PgTimestamp")]
    expires_at: Timestamp,
    pub(crate) used_at: Option<PgTimestamp>,
    pub(crate) revoked_at: Option<PgTimestamp>,
}

impl OfSignedTable for RefreshTokenRow {
    const TABLE: SignedTable = REFRESH_TOKENS;
}

impl TryFrom<RefreshTokenRow> for RefreshToken {
    type Error = AppError;

    fn try_from(row: RefreshTokenRow) -> Result<Self, AppError> {
        Ok(RefreshToken::restore(
            token_hash(&row.token_hash, "refresh_tokens")?,
            SessionId::from_uuid(row.session_id),
            row.user_id,
            row.issued_at,
            row.expires_at,
            row.used_at.map(Timestamp::from),
            row.revoked_at.map(Timestamp::from),
        ))
    }
}

#[async_trait]
impl RefreshTokenRepository for PgRefreshTokenRepository {
    async fn insert(&self, token: &RefreshToken) -> Result<(), AppError> {
        let key = self.keys.to_write().await?;
        let mut tx = self.db.writer().begin().await.map_err(AppError::internal)?;
        lock_user(&mut tx, token.user_id()).await?;
        insert_refresh_token(&mut tx, &key, token).await?;
        tx.commit().await.map_err(AppError::internal)
    }

    async fn find(&self, hash: &TokenHash) -> Result<Option<RefreshToken>, AppError> {
        Ok(self.read(hash).await?.map(|(token, _)| token))
    }

    async fn mark_used(&self, hash: &TokenHash, at: Timestamp) -> Result<bool, AppError> {
        for _ in 0..MARK_USED_TRIES {
            let read = self.read(hash).await?;
            let unused =
                read.filter(|(token, _)| token.used_at().is_none() && token.revoked_at().is_none());
            let Some((_, row)) = unused else {
                return Ok(false);
            };
            let key = self.keys.to_write().await?;
            let unused = "used_at IS NULL AND revoked_at IS NULL";
            if mark_used(&self.db, &key, &REFRESH_TOKENS, unused, row, at).await? {
                return Ok(true);
            }
            // The next read finds what changed it: a new signature, or
            // another request that used it or ended its session.
        }
        Err(never_the_same(&REFRESH_TOKENS))
    }

    async fn revoke_session(&self, session_id: SessionId, at: Timestamp) -> Result<bool, AppError> {
        let key = self.keys.to_write().await?;
        let mut tx = self.db.writer().begin().await.map_err(AppError::internal)?;
        // Its user's lock. A row that somebody made up may name another user:
        // then theirs too, and not theirs instead.
        sqlx::query(
            "SELECT pg_advisory_xact_lock(hashtextextended(user_id::text, 0)) \
             FROM (SELECT DISTINCT user_id FROM identity.refresh_tokens WHERE session_id = $1) \
                 AS owners",
        )
        .bind(session_id.as_uuid())
        .execute(&mut *tx)
        .await
        .map_err(AppError::internal)?;
        let ended = end_session_in(&mut tx, &self.keys, &key, session_id, at).await?;
        tx.commit().await.map_err(AppError::internal)?;
        Ok(ended)
    }

    async fn revoke_others(
        &self,
        user_id: Uuid,
        keep: SessionId,
        at: Timestamp,
        issued_since: Timestamp,
    ) -> Result<Option<OtherSessions>, AppError> {
        let key = self.keys.to_write().await?;
        let mut tx = self.db.writer().begin().await.map_err(AppError::internal)?;
        // Whatever ends a session of the user, or stores a token of one,
        // takes this lock, so what is read below holds until the commit.
        lock_user(&mut tx, user_id).await?;
        let goes_on: bool = sqlx::query_scalar(
            "SELECT COALESCE(bool_and(revoked_at IS NULL), false) \
             FROM identity.refresh_tokens WHERE session_id = $1 AND user_id = $2",
        )
        .bind(keep.as_uuid())
        .bind(user_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(AppError::internal)?;
        if !goes_on {
            return Ok(None);
        }
        let tokens = QueryBuilder::new(REFRESH_TOKEN)
            .push(
                " WHERE user_id = $1 AND session_id <> $2 AND revoked_at IS NULL \
                 ORDER BY id FOR NO KEY UPDATE",
            )
            .build_query_as()
            .bind(user_id)
            .bind(keep.as_uuid())
            .fetch_all(&mut *tx)
            .await
            .map_err(AppError::internal)?;
        let others = |token: &RefreshTokenRow| {
            token.user_id == user_id && token.session_id != keep.as_uuid()
        };
        let ended = revoke(&mut tx, &self.keys, &key, tokens, others, at).await?;
        // Each that issued a token lately, whatever ended it.
        let lately = sessions_since(&mut tx, user_id, issued_since).await?;
        tx.commit().await.map_err(AppError::internal)?;
        let mut sessions = OtherSessions::default();
        for session in lately.into_iter().filter(|session| *session != keep) {
            if ended.contains(&session.as_uuid()) {
                sessions.ended.push(session);
            } else {
                sessions.ended_before.push(session);
            }
        }
        Ok(Some(sessions))
    }

    async fn delete_all(&self, user_id: Uuid) -> Result<(), AppError> {
        let mut tx = self.db.writer().begin().await.map_err(AppError::internal)?;
        lock_user(&mut tx, user_id).await?;
        sqlx::query("DELETE FROM identity.refresh_tokens WHERE user_id = $1")
            .bind(user_id)
            .execute(&mut *tx)
            .await
            .map_err(AppError::internal)?;
        tx.commit().await.map_err(AppError::internal)
    }

    async fn delete_expired(&self, before: Timestamp, limit: u32) -> Result<u64, AppError> {
        // SKIP LOCKED: a revocation that holds a row keeps it until the
        // next sweep, and sweeps that run at once take different rows.
        let deleted = sqlx::query(
            "WITH expired AS ( \
                 SELECT id FROM identity.refresh_tokens \
                 WHERE expires_at < $1 \
                 ORDER BY expires_at \
                 LIMIT $2 \
                 FOR UPDATE SKIP LOCKED \
             ) \
             DELETE FROM identity.refresh_tokens USING expired \
             WHERE identity.refresh_tokens.id = expired.id",
        )
        .bind(PgTimestamp::from(before))
        .bind(i64::from(limit))
        .execute(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        Ok(deleted.rows_affected())
    }
}

/// [`OneTimeTokenRepository`] over `identity.one_time_tokens`.
#[derive(Debug, Clone)]
pub struct PgOneTimeTokenRepository {
    db: Database,
    keys: ModuleKeys,
}

impl PgOneTimeTokenRepository {
    pub fn new(db: impl Into<Database>, keys: ModuleKeys) -> Self {
        let db = db.into();
        Self { db, keys }
    }

    /// The link's token with this hash, and its row, which nothing locks.
    async fn read(&self, hash: &TokenHash) -> Result<Option<(OneTimeToken, SignedRow)>, AppError> {
        let row = QueryBuilder::new(ONE_TIME_TOKEN)
            .push(" WHERE token_hash = $1")
            .build_query_as::<Signed<OneTimeTokenRow>>()
            .bind(hash.as_bytes().as_slice())
            .fetch_optional(self.db.writer())
            .await
            .map_err(AppError::internal)?;
        let row = self.keys.signed_rows(row).await?;
        let row = asked_for(row, |token| token.token_hash == hash.as_bytes()).pop();
        row.map(|(token, row)| Ok((token.try_into()?, row)))
            .transpose()
    }

    /// Uses up the token with this hash, once, if it is `usable`, and
    /// returns its user.
    async fn use_up(
        &self,
        hash: &TokenHash,
        usable: impl Fn(&OneTimeToken) -> bool,
        at: Timestamp,
    ) -> Result<Option<Uuid>, AppError> {
        for _ in 0..MARK_USED_TRIES {
            let read = self.read(hash).await?;
            let Some((token, row)) = read.filter(|(token, _)| usable(token)) else {
                return Ok(None);
            };
            let (key, unused) = (self.keys.to_write().await?, "used_at IS NULL");
            if mark_used(&self.db, &key, &ONE_TIME_TOKENS, unused, row, at).await? {
                return Ok(Some(token.user_id()));
            }
            // The next read finds what changed it: a new signature, or
            // another request that used it.
        }
        Err(never_the_same(&ONE_TIME_TOKENS))
    }
}

/// What a link's token is read from.
const ONE_TIME_TOKEN: &str = "SELECT id, token_hash, user_id, purpose, issued_at, expires_at, \
     used_at, key_version, signature FROM identity.one_time_tokens";

#[derive(sqlx::FromRow)]
struct OneTimeTokenRow {
    token_hash: Vec<u8>,
    user_id: Uuid,
    purpose: String,
    #[sqlx(try_from = "PgTimestamp")]
    issued_at: Timestamp,
    #[sqlx(try_from = "PgTimestamp")]
    expires_at: Timestamp,
    used_at: Option<PgTimestamp>,
}

impl OfSignedTable for OneTimeTokenRow {
    const TABLE: SignedTable = ONE_TIME_TOKENS;
}

impl TryFrom<OneTimeTokenRow> for OneTimeToken {
    type Error = AppError;

    fn try_from(row: OneTimeTokenRow) -> Result<Self, AppError> {
        Ok(OneTimeToken::restore(
            token_hash(&row.token_hash, "one_time_tokens")?,
            row.user_id,
            purpose_from(&row.purpose)?,
            row.issued_at,
            row.expires_at,
            row.used_at.map(Timestamp::from),
        ))
    }
}

impl OneTimeTokenRow {
    fn is_for(&self, user_id: Uuid, purpose: TokenPurpose) -> bool {
        self.user_id == user_id && self.purpose == purpose_name(purpose)
    }
}

fn purpose_name(purpose: TokenPurpose) -> &'static str {
    match purpose {
        TokenPurpose::VerifyEmail => "verify_email",
        TokenPurpose::ResetPassword => "reset_password",
    }
}

fn purpose_from(name: &str) -> Result<TokenPurpose, AppError> {
    match name {
        "verify_email" => Ok(TokenPurpose::VerifyEmail),
        "reset_password" => Ok(TokenPurpose::ResetPassword),
        _ => Err(AppError::internal(format!(
            "identity.one_time_tokens has an unknown purpose {name:?}"
        ))),
    }
}

#[async_trait]
impl OneTimeTokenRepository for PgOneTimeTokenRepository {
    async fn insert(&self, token: &OneTimeToken) -> Result<(), AppError> {
        // The row's key; the token is found by its hash (ADR 0028).
        let id = Uuid::now_v7();
        let hash = token.hash().as_bytes().as_slice();
        let purpose = purpose_name(token.purpose());
        let issued_at = PgTimestamp::from(token.issued_at());
        let expires_at = PgTimestamp::from(token.expires_at());
        let used_at = token.used_at().map(PgTimestamp::from);
        let row = ONE_TIME_TOKENS.new_row(
            id,
            &[
                ("token_hash", &hash),
                ("user_id", &token.user_id()),
                ("purpose", &purpose),
                ("issued_at", &issued_at),
                ("expires_at", &expires_at),
                ("used_at", &used_at),
            ],
        )?;
        let signature = self.keys.to_write().await?.sign(&row)?;
        sqlx::query(
            "INSERT INTO identity.one_time_tokens \
                 (id, token_hash, user_id, purpose, issued_at, expires_at, used_at, key_version, \
                  signature) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
        )
        .bind(id)
        .bind(hash)
        .bind(token.user_id())
        .bind(purpose)
        .bind(issued_at)
        .bind(expires_at)
        .bind(used_at)
        .bind(signature.version)
        .bind(signature.code)
        .execute(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        Ok(())
    }

    async fn find(&self, hash: &TokenHash) -> Result<Option<OneTimeToken>, AppError> {
        Ok(self.read(hash).await?.map(|(token, _)| token))
    }

    async fn mark_used(&self, hash: &TokenHash, at: Timestamp) -> Result<bool, AppError> {
        let unused = |token: &OneTimeToken| token.used_at().is_none();
        Ok(self.use_up(hash, unused, at).await?.is_some())
    }

    async fn claim_for_reset(
        &self,
        hash: &TokenHash,
        at: Timestamp,
    ) -> Result<Option<Uuid>, AppError> {
        // The link is used in the database before any password is hashed,
        // whenever the request stops: the fix for the slot-exhaustion
        // advisory.
        let usable = |token: &OneTimeToken| token.is_usable_for(TokenPurpose::ResetPassword, at);
        self.use_up(hash, usable, at).await
    }

    async fn complete_reset(
        &self,
        hash: &TokenHash,
        user_id: Uuid,
        password: PasswordHash,
        at: Timestamp,
        issued_since: Timestamp,
    ) -> Result<Option<Vec<SessionId>>, AppError> {
        let key = self.keys.to_write().await?;
        let mut tx = self.db.writer().begin().await.map_err(AppError::internal)?;
        lock_user(&mut tx, user_id).await?;
        // The link, read under the user's lock, which an erasure takes to
        // delete the password once it has deleted the links: a link that is
        // gone means nothing to write; one that goes after this read means a
        // password that the erasure deletes once this commits.
        let link = QueryBuilder::new(ONE_TIME_TOKEN)
            .push(" WHERE token_hash = $1 AND user_id = $2 AND purpose = 'reset_password'")
            .build_query_as::<Signed<OneTimeTokenRow>>()
            .bind(hash.as_bytes().as_slice())
            .bind(user_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(AppError::internal)?;
        let link = self.keys.signed_rows_on(&mut tx, link).await?;
        let link = asked_for(link, |link| {
            link.token_hash == hash.as_bytes() && link.is_for(user_id, TokenPurpose::ResetPassword)
        });
        if link.is_empty() {
            return Ok(None);
        }
        let row = key.row(user_id);
        let password = row.seal_in_place(&PASSWORD_HASH, password.as_str())?;
        sqlx::query(
            "INSERT INTO identity.credentials \
                 (user_id, password_hash, encrypted_password_hash, key_version, \
                  email_verified_at, created_at, updated_at) \
             VALUES ($1, $2, $3, $4, $5, $5, $5) \
             ON CONFLICT (user_id) DO UPDATE SET \
                 password_hash = EXCLUDED.password_hash, \
                 encrypted_password_hash = EXCLUDED.encrypted_password_hash, \
                 key_version = EXCLUDED.key_version, \
                 updated_at = EXCLUDED.updated_at, \
                 email_verified_at = COALESCE(identity.credentials.email_verified_at, \
                     EXCLUDED.email_verified_at)",
        )
        .bind(user_id)
        .bind(password.readable)
        .bind(password.sealed)
        .bind(row.version())
        .bind(PgTimestamp::from(at))
        .execute(&mut *tx)
        .await
        .map_err(AppError::internal)
        .and_then(|done| all_changed(&done, 1, "identity.credentials"))?;
        // The user's other reset links go, claimed by a reset still in
        // flight or not: that reset then finds no link and writes nothing,
        // so the first reset to complete is the one that sets the password.
        sqlx::query(
            "DELETE FROM identity.one_time_tokens \
             WHERE user_id = $1 AND purpose = 'reset_password' AND token_hash <> $2",
        )
        .bind(user_id)
        .bind(hash.as_bytes().as_slice())
        .execute(&mut *tx)
        .await
        .map_err(AppError::internal)?;
        end_every_session(&mut tx, &self.keys, &key, user_id, at).await?;
        let sessions = sessions_since(&mut tx, user_id, issued_since).await?;
        tx.commit().await.map_err(AppError::internal)?;
        Ok(Some(sessions))
    }

    async fn change_password(
        &self,
        asking: SessionId,
        current: &PasswordHash,
        new: PasswordHash,
        first: &RefreshToken,
        issued_since: Timestamp,
    ) -> Result<PasswordChange, AppError> {
        let (user_id, at) = (first.user_id(), first.issued_at());
        let key = self.keys.to_write().await?;
        let mut tx = self.db.writer().begin().await.map_err(AppError::internal)?;
        // A reset, another change and an erasure of the user take this lock
        // too, so each of them finds all of this, or none.
        lock_user(&mut tx, user_id).await?;
        // A sign-in that hashes the password again does not take it: this
        // waits for the row, then compares the hash that it finds.
        let row = sqlx::query_as::<_, HashRow>(
            "SELECT user_id, password_hash, encrypted_password_hash, key_version \
             FROM identity.credentials WHERE user_id = $1 \
             FOR NO KEY UPDATE",
        )
        .bind(user_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(AppError::internal)?;
        let Some(row) = row else {
            return Ok(PasswordChange::OtherHash);
        };
        let keys = self.keys.to_read_on(&mut tx, [row.key_version]).await?;
        if row.open(&keys, user_id).as_ref() != Some(current) {
            return Ok(PasswordChange::OtherHash);
        }
        let went_on = end_every_session(&mut tx, &self.keys, &key, user_id, at).await?;
        if !went_on.contains(&asking.as_uuid()) {
            return Ok(PasswordChange::SignedOut);
        }
        let ended = sessions_since(&mut tx, user_id, issued_since).await?;
        set_hash(&mut tx, &key, user_id, &new, at).await?;
        // Claimed by a reset still in flight or not: that reset then finds
        // no link, and writes nothing.
        sqlx::query(
            "DELETE FROM identity.one_time_tokens \
             WHERE user_id = $1 AND purpose = 'reset_password'",
        )
        .bind(user_id)
        .execute(&mut *tx)
        .await
        .map_err(AppError::internal)?;
        // After the others end, so that it is neither revoked nor returned.
        insert_refresh_token(&mut tx, &key, first).await?;
        tx.commit().await.map_err(AppError::internal)?;
        Ok(PasswordChange::Done { ended })
    }

    async fn delete_all_and_end_sessions(
        &self,
        user_id: Uuid,
        at: Timestamp,
        issued_since: Timestamp,
    ) -> Result<Vec<SessionId>, AppError> {
        let key = self.keys.to_write().await?;
        let mut tx = self.db.writer().begin().await.map_err(AppError::internal)?;
        // A reset, a change of the password and a sign-in of the user take
        // this lock too: what one of them has stored by then goes, and a
        // reset that has yet to complete finds its link gone.
        lock_user(&mut tx, user_id).await?;
        sqlx::query("DELETE FROM identity.one_time_tokens WHERE user_id = $1")
            .bind(user_id)
            .execute(&mut *tx)
            .await
            .map_err(AppError::internal)?;
        end_every_session(&mut tx, &self.keys, &key, user_id, at).await?;
        let sessions = sessions_since(&mut tx, user_id, issued_since).await?;
        tx.commit().await.map_err(AppError::internal)?;
        Ok(sessions)
    }

    async fn invalidate_all(
        &self,
        user_id: Uuid,
        purpose: TokenPurpose,
        at: Timestamp,
    ) -> Result<(), AppError> {
        let key = self.keys.to_write().await?;
        let mut tx = self.db.writer().begin().await.map_err(AppError::internal)?;
        let tokens = QueryBuilder::new(ONE_TIME_TOKEN)
            .push(
                " WHERE user_id = $1 AND purpose = $2 AND used_at IS NULL \
                 ORDER BY id FOR NO KEY UPDATE",
            )
            .build_query_as::<Signed<OneTimeTokenRow>>()
            .bind(user_id)
            .bind(purpose_name(purpose))
            .fetch_all(&mut *tx)
            .await
            .map_err(AppError::internal)?;
        let tokens = self.keys.signed_rows_on(&mut tx, tokens).await?;
        let tokens = asked_for(tokens, |token| {
            token.is_for(user_id, purpose) && token.used_at.is_none()
        });
        let rows = tokens.into_iter().map(|(_, row)| row);
        set_time(&mut tx, &key, &ONE_TIME_TOKENS, "used_at", rows, at).await?;
        tx.commit().await.map_err(AppError::internal)
    }

    async fn delete_all(&self, user_id: Uuid) -> Result<(), AppError> {
        sqlx::query("DELETE FROM identity.one_time_tokens WHERE user_id = $1")
            .bind(user_id)
            .execute(self.db.writer())
            .await
            .map_err(AppError::internal)?;
        Ok(())
    }

    async fn delete_expired(&self, before: Timestamp, limit: u32) -> Result<u64, AppError> {
        let deleted = sqlx::query(
            "WITH expired AS ( \
                 SELECT id FROM identity.one_time_tokens \
                 WHERE expires_at < $1 \
                 ORDER BY expires_at \
                 LIMIT $2 \
                 FOR UPDATE SKIP LOCKED \
             ) \
             DELETE FROM identity.one_time_tokens USING expired \
             WHERE identity.one_time_tokens.id = expired.id",
        )
        .bind(PgTimestamp::from(before))
        .bind(i64::from(limit))
        .execute(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        Ok(deleted.rows_affected())
    }
}

/// [`ExternalIdentityRepository`] over `identity.external_identities`.
#[derive(Debug, Clone)]
pub struct PgExternalIdentityRepository {
    db: Database,
    keys: ModuleKeys,
    /// Behind an identity provider, each signed-in request finds its user.
    links: CommonRead,
}

impl PgExternalIdentityRepository {
    pub fn new(db: impl Into<Database>, keys: ModuleKeys) -> Self {
        Self {
            db: db.into(),
            keys,
            links: CommonRead::new("which users an identity provider's users are"),
        }
    }
}

/// An identity's link to its user.
#[derive(sqlx::FromRow)]
struct LinkRow {
    issuer: String,
    subject: String,
    user_id: Uuid,
}

impl OfSignedTable for LinkRow {
    const TABLE: SignedTable = EXTERNAL_IDENTITIES;
}

impl LinkRow {
    fn is_of(&self, identity: &ExternalIdentity) -> bool {
        self.issuer == identity.issuer && self.subject == identity.subject
    }
}

/// A link that nobody has checked yet, with its row's key, and whose it says
/// it is.
#[derive(sqlx::FromRow)]
struct StoredLink {
    id: Uuid,
    #[sqlx(flatten)]
    read: LinkRow,
    #[sqlx(flatten)]
    link: Signed<LinkRow>,
}

#[async_trait]
impl ExternalIdentityRepository for PgExternalIdentityRepository {
    // From the writer: a link made a moment ago must be found, or the
    // account would be made again.
    async fn find(&self, identity: &ExternalIdentity) -> Result<Option<Uuid>, AppError> {
        let query = sqlx::query_as::<_, Signed<LinkRow>>(
            "SELECT id, issuer, subject, user_id, linked_at, key_version, signature \
             FROM identity.external_identities WHERE issuer = $1 AND subject = $2",
        )
        .bind(&identity.issuer)
        .bind(&identity.subject);
        let links = self.links.fetch_all(self.db.writer(), query).await?;
        let links = self.keys.signed_rows(links).await?;
        let link = asked_for(links, |link| link.is_of(identity)).pop();
        Ok(link.map(|(link, _)| link.user_id))
    }

    async fn link(
        &self,
        identity: &ExternalIdentity,
        user_id: Uuid,
        at: Timestamp,
    ) -> Result<Uuid, AppError> {
        let key = self.keys.to_write().await?;
        let linked_at = PgTimestamp::from(at);
        let sign = |id: Uuid| {
            let row = EXTERNAL_IDENTITIES.new_row(
                id,
                &[
                    ("issuer", &identity.issuer),
                    ("subject", &identity.subject),
                    ("user_id", &user_id),
                    ("linked_at", &linked_at),
                ],
            )?;
            key.sign(&row)
        };
        // The row's key, kept by a link that exists (ADR 0028).
        let id = Uuid::now_v7();
        let signature = sign(id)?;
        let mut tx = self.db.writer().begin().await.map_err(AppError::internal)?;
        // A link that exists stays as it is. The no-op update locks it, and
        // makes RETURNING give it too.
        let StoredLink { id, read, link } = sqlx::query_as(
            "INSERT INTO identity.external_identities \
                 (id, issuer, subject, user_id, linked_at, key_version, signature) \
             VALUES ($1, $2, $3, $4, $5, $6, $7) \
             ON CONFLICT (issuer, subject) DO UPDATE SET issuer = EXCLUDED.issuer \
             RETURNING id, issuer, subject, user_id, linked_at, key_version, signature",
        )
        .bind(id)
        .bind(&identity.issuer)
        .bind(&identity.subject)
        .bind(user_id)
        .bind(linked_at)
        .bind(signature.version)
        .bind(signature.code)
        .fetch_one(&mut *tx)
        .await
        .map_err(AppError::internal)?;
        // It would be the link of somebody else that changes here, or theirs
        // that this one gets.
        if !read.is_of(identity) {
            return Err(AppError::internal(
                "the database gave the link of another identity than the one that was stored",
            ));
        }
        let linked = match self.keys.only_signed_on(&mut tx, [link]).await?.pop() {
            Some(link) => link.user_id,
            // Somebody else put it there: the identity has no user yet.
            None => {
                let signature = sign(id)?;
                sqlx::query(
                    "UPDATE identity.external_identities \
                     SET user_id = $2, linked_at = $3, key_version = $4, signature = $5 \
                     WHERE id = $1",
                )
                .bind(id)
                .bind(user_id)
                .bind(linked_at)
                .bind(signature.version)
                .bind(signature.code)
                .execute(&mut *tx)
                .await
                .map_err(AppError::internal)
                .and_then(|done| all_changed(&done, 1, EXTERNAL_IDENTITIES.name()))?;
                user_id
            }
        };
        tx.commit().await.map_err(AppError::internal)?;
        Ok(linked)
    }

    async fn unlink_all(&self, user_id: Uuid) -> Result<(), AppError> {
        sqlx::query("DELETE FROM identity.external_identities WHERE user_id = $1")
            .bind(user_id)
            .execute(self.db.writer())
            .await
            .map_err(AppError::internal)?;
        Ok(())
    }
}
