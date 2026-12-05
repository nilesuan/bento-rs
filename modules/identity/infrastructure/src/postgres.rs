//! Postgres stores, over the tables in the `identity` schema. Each behaves
//! like its in-memory twin in `memory.rs`.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use identity_domain::{
    Credential, CredentialRepository, ExternalIdentity, ExternalIdentityRepository, OneTimeToken,
    OneTimeTokenRepository, PasswordHash, RefreshToken, RefreshTokenRepository, SessionId,
    TokenHash, TokenPurpose,
};
use kernel::AppError;
use platform::database::Database;
use uuid::Uuid;

/// A stored hash that is not 32 bytes long: the table's check constraint
/// forbids it, so this means corruption.
fn token_hash(bytes: &[u8], table: &str) -> Result<TokenHash, AppError> {
    TokenHash::from_slice(bytes)
        .ok_or_else(|| AppError::internal(format!("identity.{table} has a malformed token hash")))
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
    email_verified_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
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
                row.email_verified_at,
                row.created_at,
                row.updated_at,
            )
        }))
    }

    async fn save(&self, credential: &Credential) -> Result<(), AppError> {
        sqlx::query(
            "INSERT INTO identity.credentials \
                 (user_id, password_hash, email_verified_at, created_at, updated_at) \
             VALUES ($1, $2, $3, $4, $5) \
             ON CONFLICT (user_id) DO UPDATE SET \
                 password_hash = EXCLUDED.password_hash, \
                 email_verified_at = EXCLUDED.email_verified_at, \
                 updated_at = EXCLUDED.updated_at",
        )
        .bind(credential.user_id())
        .bind(credential.password_hash().as_str())
        .bind(credential.email_verified_at())
        .bind(credential.created_at())
        .bind(credential.updated_at())
        .execute(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        Ok(())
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
    issued_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
    used_at: Option<DateTime<Utc>>,
    revoked_at: Option<DateTime<Utc>>,
}

#[async_trait]
impl RefreshTokenRepository for PgRefreshTokenRepository {
    async fn insert(&self, token: &RefreshToken) -> Result<(), AppError> {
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
        .bind(token.issued_at())
        .bind(token.expires_at())
        .bind(token.used_at())
        .bind(token.revoked_at())
        .execute(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        Ok(())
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
                row.used_at,
                row.revoked_at,
            ))
        })
        .transpose()
    }

    async fn mark_used(&self, hash: &TokenHash, at: DateTime<Utc>) -> Result<bool, AppError> {
        let result = sqlx::query(
            "UPDATE identity.refresh_tokens SET used_at = $2 \
             WHERE token_hash = $1 AND used_at IS NULL AND revoked_at IS NULL",
        )
        .bind(hash.as_bytes().as_slice())
        .bind(at)
        .execute(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        Ok(result.rows_affected() == 1)
    }

    async fn revoke_session(
        &self,
        session_id: SessionId,
        at: DateTime<Utc>,
    ) -> Result<(), AppError> {
        sqlx::query(
            "UPDATE identity.refresh_tokens SET revoked_at = $2 \
             WHERE session_id = $1 AND revoked_at IS NULL",
        )
        .bind(session_id.as_uuid())
        .bind(at)
        .execute(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        Ok(())
    }

    async fn revoke_all(
        &self,
        user_id: Uuid,
        at: DateTime<Utc>,
        issued_since: DateTime<Utc>,
    ) -> Result<Vec<SessionId>, AppError> {
        // The update runs whether or not the query reads it, and the query
        // sees the rows as they were: issued_at does not change.
        let sessions: Vec<Uuid> = sqlx::query_scalar(
            "WITH revoked AS ( \
                 UPDATE identity.refresh_tokens SET revoked_at = $2 \
                 WHERE user_id = $1 AND revoked_at IS NULL \
             ) \
             SELECT DISTINCT session_id FROM identity.refresh_tokens \
             WHERE user_id = $1 AND issued_at >= $3",
        )
        .bind(user_id)
        .bind(at)
        .bind(issued_since)
        .fetch_all(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        Ok(sessions.into_iter().map(SessionId::from_uuid).collect())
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
    issued_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
    used_at: Option<DateTime<Utc>>,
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
        .bind(token.issued_at())
        .bind(token.expires_at())
        .bind(token.used_at())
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
                row.used_at,
            ))
        })
        .transpose()
    }

    async fn mark_used(&self, hash: &TokenHash, at: DateTime<Utc>) -> Result<bool, AppError> {
        let result = sqlx::query(
            "UPDATE identity.one_time_tokens SET used_at = $2 \
             WHERE token_hash = $1 AND used_at IS NULL",
        )
        .bind(hash.as_bytes().as_slice())
        .bind(at)
        .execute(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        Ok(result.rows_affected() == 1)
    }

    async fn invalidate_all(
        &self,
        user_id: Uuid,
        purpose: TokenPurpose,
        at: DateTime<Utc>,
    ) -> Result<(), AppError> {
        sqlx::query(
            "UPDATE identity.one_time_tokens SET used_at = $3 \
             WHERE user_id = $1 AND purpose = $2 AND used_at IS NULL",
        )
        .bind(user_id)
        .bind(purpose_name(purpose))
        .bind(at)
        .execute(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        Ok(())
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
        at: DateTime<Utc>,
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
        .bind(at)
        .fetch_one(self.db.writer())
        .await
        .map_err(AppError::internal)
    }
}
