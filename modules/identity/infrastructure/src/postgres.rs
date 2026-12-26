//! Postgres stores, over the tables in the `identity` schema. Each behaves
//! like its in-memory twin in `memory.rs`.

use std::time::Duration;

use async_trait::async_trait;
use identity_domain::{
    Credential, CredentialRepository, ExternalIdentity, ExternalIdentityRepository, IdentityError,
    OneTimeToken, OneTimeTokenRepository, OtherSessions, PasswordHash, RefreshToken,
    RefreshTokenRepository, SessionId, TokenHash, TokenPurpose,
};
use kernel::{AppError, Timestamp};
use platform::database::{Database, PgTimestamp};
use uuid::Uuid;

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

/// Revokes every token of the session, in `tx`, which holds its user's
/// lock. Returns whether that ended it: whether it had a token to revoke.
pub(crate) async fn end_session_in(
    tx: &mut sqlx::PgTransaction<'_>,
    session_id: SessionId,
    at: Timestamp,
) -> Result<bool, AppError> {
    let revoked = sqlx::query(
        "UPDATE identity.refresh_tokens SET revoked_at = $2 \
         WHERE session_id = $1 AND revoked_at IS NULL",
    )
    .bind(session_id.as_uuid())
    .bind(PgTimestamp::from(at))
    .execute(&mut **tx)
    .await
    .map_err(AppError::internal)?;
    Ok(revoked.rows_affected() > 0)
}

/// Revokes every token of every session of the user, in `tx`, which holds
/// their lock, and returns the sessions that issued a token at or after
/// `issued_since`, revoked before or not: what
/// [`OneTimeTokenRepository::complete_reset`] and
/// [`OneTimeTokenRepository::change_password`] return.
async fn revoke_every_session(
    tx: &mut sqlx::PgTransaction<'_>,
    user_id: Uuid,
    at: Timestamp,
    issued_since: Timestamp,
) -> Result<Vec<SessionId>, AppError> {
    sqlx::query(
        "UPDATE identity.refresh_tokens SET revoked_at = $2 \
         WHERE user_id = $1 AND revoked_at IS NULL",
    )
    .bind(user_id)
    .bind(PgTimestamp::from(at))
    .execute(&mut **tx)
    .await
    .map_err(AppError::internal)?;
    // Revoked before or not: issued_at does not change.
    let sessions: Vec<Uuid> = sqlx::query_scalar(
        "SELECT DISTINCT session_id FROM identity.refresh_tokens \
         WHERE user_id = $1 AND issued_at >= $2",
    )
    .bind(user_id)
    .bind(PgTimestamp::from(issued_since))
    .fetch_all(&mut **tx)
    .await
    .map_err(AppError::internal)?;
    Ok(sessions.into_iter().map(SessionId::from_uuid).collect())
}

/// Stores a refresh token, in `tx`, which holds its user's lock. Refuses the
/// token of a session that has ended.
pub(crate) async fn insert_refresh_token(
    tx: &mut sqlx::PgTransaction<'_>,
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
    sqlx::query(
        "INSERT INTO identity.refresh_tokens \
             (id, token_hash, session_id, user_id, issued_at, expires_at, used_at, revoked_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
    )
    // The row's key; the token is found by its hash (ADR 0028).
    .bind(Uuid::now_v7())
    .bind(token.hash().as_bytes().as_slice())
    .bind(token.session_id().as_uuid())
    .bind(token.user_id())
    .bind(PgTimestamp::from(token.issued_at()))
    .bind(PgTimestamp::from(token.expires_at()))
    .bind(token.used_at().map(PgTimestamp::from))
    .bind(token.revoked_at().map(PgTimestamp::from))
    .execute(&mut **tx)
    .await
    .map_err(AppError::internal)?;
    Ok(())
}

/// [`CredentialRepository`] over `identity.credentials`.
#[derive(Debug, Clone)]
pub struct PgCredentialRepository {
    db: Database,
}

impl PgCredentialRepository {
    pub fn new(db: impl Into<Database>) -> Self {
        Self { db: db.into() }
    }
}

#[derive(sqlx::FromRow)]
struct CredentialRow {
    user_id: Uuid,
    password_hash: String,
    email_verified_at: Option<PgTimestamp>,
    #[sqlx(try_from = "PgTimestamp")]
    created_at: Timestamp,
    #[sqlx(try_from = "PgTimestamp")]
    updated_at: Timestamp,
}

#[async_trait]
impl CredentialRepository for PgCredentialRepository {
    async fn find(&self, user_id: Uuid) -> Result<Option<Credential>, AppError> {
        let row = sqlx::query_as::<_, CredentialRow>(
            "SELECT user_id, password_hash, email_verified_at, created_at, updated_at \
             FROM identity.credentials WHERE user_id = $1",
        )
        .bind(user_id)
        .fetch_optional(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        Ok(row.map(|row| {
            Credential::restore(
                row.user_id,
                PasswordHash::from_phc(row.password_hash),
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
        let result = sqlx::query(
            "INSERT INTO identity.credentials \
                 (user_id, password_hash, email_verified_at, created_at, updated_at) \
             VALUES ($1, $2, $3, $4, $5) \
             ON CONFLICT (user_id) DO NOTHING",
        )
        .bind(credential.user_id())
        .bind(credential.password_hash().as_str())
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
            let mut tx = self.db.writer().begin_with(BEGIN_REPLACE_HASH).await?;
            // One statement, which compares the hash in the row that it
            // locks, so a password that a reset or a change has set meanwhile
            // stays; and an UPDATE brings back no row that an erasure has
            // deleted. SKIP LOCKED: it leaves a row that another transaction
            // holds, however long that one takes, since a sign-in waits for
            // the answer.
            let result = sqlx::query(
                "WITH unchanged AS ( \
                     SELECT user_id FROM identity.credentials \
                     WHERE user_id = $1 AND password_hash = $2 \
                     FOR UPDATE SKIP LOCKED \
                 ) \
                 UPDATE identity.credentials SET password_hash = $3, updated_at = $4 \
                 FROM unchanged WHERE identity.credentials.user_id = unchanged.user_id",
            )
            .bind(user_id)
            .bind(current.as_str())
            .bind(new.as_str())
            .bind(PgTimestamp::from(at))
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
            Ok::<_, sqlx::Error>(result.rows_affected() == 1)
        };
        tokio::time::timeout(REPLACE_HASH_WITHIN, replace)
            .await
            .map_err(|_| {
                AppError::internal(format!(
                    "the identity database did not answer within {}s",
                    REPLACE_HASH_WITHIN.as_secs()
                ))
            })?
            .map_err(AppError::internal)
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
}

impl PgRefreshTokenRepository {
    pub fn new(db: impl Into<Database>) -> Self {
        Self { db: db.into() }
    }
}

#[derive(sqlx::FromRow)]
struct RefreshTokenRow {
    token_hash: Vec<u8>,
    session_id: Uuid,
    user_id: Uuid,
    #[sqlx(try_from = "PgTimestamp")]
    issued_at: Timestamp,
    #[sqlx(try_from = "PgTimestamp")]
    expires_at: Timestamp,
    used_at: Option<PgTimestamp>,
    revoked_at: Option<PgTimestamp>,
}

#[async_trait]
impl RefreshTokenRepository for PgRefreshTokenRepository {
    async fn insert(&self, token: &RefreshToken) -> Result<(), AppError> {
        let mut tx = self.db.writer().begin().await.map_err(AppError::internal)?;
        lock_user(&mut tx, token.user_id()).await?;
        insert_refresh_token(&mut tx, token).await?;
        tx.commit().await.map_err(AppError::internal)
    }

    async fn find(&self, hash: &TokenHash) -> Result<Option<RefreshToken>, AppError> {
        let row = sqlx::query_as::<_, RefreshTokenRow>(
            "SELECT token_hash, session_id, user_id, issued_at, expires_at, used_at, revoked_at \
             FROM identity.refresh_tokens WHERE token_hash = $1",
        )
        .bind(hash.as_bytes().as_slice())
        .fetch_optional(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        row.map(|row| {
            Ok(RefreshToken::restore(
                token_hash(&row.token_hash, "refresh_tokens")?,
                SessionId::from_uuid(row.session_id),
                row.user_id,
                row.issued_at,
                row.expires_at,
                row.used_at.map(Timestamp::from),
                row.revoked_at.map(Timestamp::from),
            ))
        })
        .transpose()
    }

    async fn mark_used(&self, hash: &TokenHash, at: Timestamp) -> Result<bool, AppError> {
        let result = sqlx::query(
            "UPDATE identity.refresh_tokens SET used_at = $2 \
             WHERE token_hash = $1 AND used_at IS NULL AND revoked_at IS NULL",
        )
        .bind(hash.as_bytes().as_slice())
        .bind(PgTimestamp::from(at))
        .execute(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        Ok(result.rows_affected() == 1)
    }

    async fn revoke_session(&self, session_id: SessionId, at: Timestamp) -> Result<bool, AppError> {
        let mut tx = self.db.writer().begin().await.map_err(AppError::internal)?;
        let owner: Option<Uuid> = sqlx::query_scalar(
            "SELECT user_id FROM identity.refresh_tokens WHERE session_id=$1 LIMIT 1",
        )
        .bind(session_id.as_uuid())
        .fetch_optional(&mut *tx)
        .await
        .map_err(AppError::internal)?;
        let Some(owner) = owner else {
            return Ok(false);
        };
        lock_user(&mut tx, owner).await?;
        let ended = end_session_in(&mut tx, session_id, at).await?;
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
        // Each session that issued a token lately, and whether this call
        // ended it: whether it had a token to revoke.
        let others: Vec<(Uuid, bool)> = sqlx::query_as(
            "WITH ended AS ( \
                 UPDATE identity.refresh_tokens SET revoked_at = $3 \
                 WHERE user_id = $1 AND session_id <> $2 AND revoked_at IS NULL \
                 RETURNING session_id \
             ) \
             SELECT DISTINCT session_id, session_id IN (SELECT session_id FROM ended) \
             FROM identity.refresh_tokens \
             WHERE user_id = $1 AND session_id <> $2 AND issued_at >= $4",
        )
        .bind(user_id)
        .bind(keep.as_uuid())
        .bind(PgTimestamp::from(at))
        .bind(PgTimestamp::from(issued_since))
        .fetch_all(&mut *tx)
        .await
        .map_err(AppError::internal)?;
        tx.commit().await.map_err(AppError::internal)?;
        let mut sessions = OtherSessions::default();
        for (session, ended_by_this) in others {
            let session = SessionId::from_uuid(session);
            if ended_by_this {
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
}

impl PgOneTimeTokenRepository {
    pub fn new(db: impl Into<Database>) -> Self {
        Self { db: db.into() }
    }
}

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
        sqlx::query(
            "INSERT INTO identity.one_time_tokens \
                 (id, token_hash, user_id, purpose, issued_at, expires_at, used_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7)",
        )
        // The row's key; the token is found by its hash (ADR 0028).
        .bind(Uuid::now_v7())
        .bind(token.hash().as_bytes().as_slice())
        .bind(token.user_id())
        .bind(purpose_name(token.purpose()))
        .bind(PgTimestamp::from(token.issued_at()))
        .bind(PgTimestamp::from(token.expires_at()))
        .bind(token.used_at().map(PgTimestamp::from))
        .execute(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        Ok(())
    }

    async fn find(&self, hash: &TokenHash) -> Result<Option<OneTimeToken>, AppError> {
        let row = sqlx::query_as::<_, OneTimeTokenRow>(
            "SELECT token_hash, user_id, purpose, issued_at, expires_at, used_at \
             FROM identity.one_time_tokens WHERE token_hash = $1",
        )
        .bind(hash.as_bytes().as_slice())
        .fetch_optional(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        row.map(|row| {
            Ok(OneTimeToken::restore(
                token_hash(&row.token_hash, "one_time_tokens")?,
                row.user_id,
                purpose_from(&row.purpose)?,
                row.issued_at,
                row.expires_at,
                row.used_at.map(Timestamp::from),
            ))
        })
        .transpose()
    }

    async fn mark_used(&self, hash: &TokenHash, at: Timestamp) -> Result<bool, AppError> {
        let result = sqlx::query(
            "UPDATE identity.one_time_tokens SET used_at = $2 \
             WHERE token_hash = $1 AND used_at IS NULL",
        )
        .bind(hash.as_bytes().as_slice())
        .bind(PgTimestamp::from(at))
        .execute(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        Ok(result.rows_affected() == 1)
    }

    async fn claim_for_reset(
        &self,
        hash: &TokenHash,
        at: Timestamp,
    ) -> Result<Option<Uuid>, AppError> {
        // One statement spends the link and returns its user, so a request
        // that stops here leaves the link used in the database before any
        // password is hashed: the fix for the slot-exhaustion advisory.
        sqlx::query_scalar::<_, Uuid>(
            "UPDATE identity.one_time_tokens SET used_at=$2 \
             WHERE token_hash=$1 AND purpose='reset_password' AND used_at IS NULL AND expires_at>$2 \
             RETURNING user_id",
        )
        .bind(hash.as_bytes().as_slice())
        .bind(PgTimestamp::from(at))
        .fetch_optional(self.db.writer())
        .await
        .map_err(AppError::internal)
    }

    async fn complete_reset(
        &self,
        hash: &TokenHash,
        user_id: Uuid,
        password: PasswordHash,
        at: Timestamp,
        issued_since: Timestamp,
    ) -> Result<Option<Vec<SessionId>>, AppError> {
        let mut tx = self.db.writer().begin().await.map_err(AppError::internal)?;
        lock_user(&mut tx, user_id).await?;
        // The link, read under the user's lock, which an erasure takes to
        // delete the password once it has deleted the links: a link that is
        // gone means nothing to write; one that goes after this read means a
        // password that the erasure deletes once this commits.
        let kept: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM identity.one_time_tokens \
             WHERE token_hash = $1 AND user_id = $2 AND purpose = 'reset_password')",
        )
        .bind(hash.as_bytes().as_slice())
        .bind(user_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(AppError::internal)?;
        if !kept {
            return Ok(None);
        }
        sqlx::query(
            "INSERT INTO identity.credentials (user_id, password_hash, email_verified_at, created_at, \
             updated_at) VALUES ($1, $2, $3, $3, $3) ON CONFLICT (user_id) DO UPDATE SET \
             password_hash=EXCLUDED.password_hash, updated_at=EXCLUDED.updated_at, \
             email_verified_at=COALESCE(identity.credentials.email_verified_at, \
             EXCLUDED.email_verified_at)",
        )
            .bind(user_id).bind(password.as_str()).bind(PgTimestamp::from(at)).execute(&mut *tx).await.map_err(AppError::internal)?;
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
        let sessions = revoke_every_session(&mut tx, user_id, at, issued_since).await?;
        tx.commit().await.map_err(AppError::internal)?;
        Ok(Some(sessions))
    }

    async fn change_password(
        &self,
        current: &PasswordHash,
        new: PasswordHash,
        first: &RefreshToken,
        issued_since: Timestamp,
    ) -> Result<Option<Vec<SessionId>>, AppError> {
        let (user_id, at) = (first.user_id(), first.issued_at());
        let mut tx = self.db.writer().begin().await.map_err(AppError::internal)?;
        // A reset, another change and an erasure of the user take this lock
        // too, so each of them finds all of this, or none.
        lock_user(&mut tx, user_id).await?;
        // A sign-in that hashes the password again does not take it: the
        // UPDATE waits for the row, then compares the hash that it finds.
        let changed = sqlx::query(
            "UPDATE identity.credentials SET password_hash = $3, updated_at = $4 \
             WHERE user_id = $1 AND password_hash = $2",
        )
        .bind(user_id)
        .bind(current.as_str())
        .bind(new.as_str())
        .bind(PgTimestamp::from(at))
        .execute(&mut *tx)
        .await
        .map_err(AppError::internal)?;
        if changed.rows_affected() == 0 {
            return Ok(None);
        }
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
        let sessions = revoke_every_session(&mut tx, user_id, at, issued_since).await?;
        // After the others end, so that it is neither revoked nor returned.
        insert_refresh_token(&mut tx, first).await?;
        tx.commit().await.map_err(AppError::internal)?;
        Ok(Some(sessions))
    }

    async fn invalidate_all(
        &self,
        user_id: Uuid,
        purpose: TokenPurpose,
        at: Timestamp,
    ) -> Result<(), AppError> {
        sqlx::query(
            "UPDATE identity.one_time_tokens SET used_at = $3 \
             WHERE user_id = $1 AND purpose = $2 AND used_at IS NULL",
        )
        .bind(user_id)
        .bind(purpose_name(purpose))
        .bind(PgTimestamp::from(at))
        .execute(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        Ok(())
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
}

impl PgExternalIdentityRepository {
    pub fn new(db: impl Into<Database>) -> Self {
        Self { db: db.into() }
    }
}

#[async_trait]
impl ExternalIdentityRepository for PgExternalIdentityRepository {
    // From the writer: a link made a moment ago must be found, or the
    // account would be made again.
    async fn find(&self, identity: &ExternalIdentity) -> Result<Option<Uuid>, AppError> {
        sqlx::query_scalar(
            "SELECT user_id FROM identity.external_identities \
             WHERE issuer = $1 AND subject = $2",
        )
        .bind(&identity.issuer)
        .bind(&identity.subject)
        .fetch_optional(self.db.writer())
        .await
        .map_err(AppError::internal)
    }

    async fn link(
        &self,
        identity: &ExternalIdentity,
        user_id: Uuid,
        at: Timestamp,
    ) -> Result<Uuid, AppError> {
        // A link that exists stays as it is. The no-op update makes
        // RETURNING give its account too.
        sqlx::query_scalar(
            "INSERT INTO identity.external_identities (id, issuer, subject, user_id, linked_at) \
             VALUES ($1, $2, $3, $4, $5) \
             ON CONFLICT (issuer, subject) DO UPDATE SET issuer = EXCLUDED.issuer \
             RETURNING user_id",
        )
        // The row's key, kept by a link that exists (ADR 0028).
        .bind(Uuid::now_v7())
        .bind(&identity.issuer)
        .bind(&identity.subject)
        .bind(user_id)
        .bind(PgTimestamp::from(at))
        .fetch_one(self.db.writer())
        .await
        .map_err(AppError::internal)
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
