//! The stores of the apps that people connected, over the refresh tokens
//! that their sessions are made of, and the record of the module's changes.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use async_trait::async_trait;
use identity_domain::{
    CodeChallenge, ConnectedApp, ConnectedAppRepository, Exchange, RefreshToken, SessionId,
    StoredConnectedApp, TokenHash,
};
use kernel::{AppError, Change, Page, PageRequest, TimeAndId, Timestamp};
use platform::database::{Database, PgTimestamp, push_page, record_change};
use sqlx::QueryBuilder;
use uuid::Uuid;

use crate::{
    InMemoryRefreshTokenRepository, InMemoryServiceAccountStore,
    memory::{end_session, first_expired, insert_refresh_token},
    postgres::{end_session_in, insert_refresh_token as insert_refresh_token_in, lock_user},
    service_accounts::CHANGES,
};

/// An app's place in the list: when it was connected, then its id.
fn sort_key(app: &ConnectedApp) -> TimeAndId {
    TimeAndId::new(app.connected_at(), app.id().as_uuid())
}

/// [`ConnectedAppRepository`] kept in memory, over the stores that keep the
/// refresh tokens and the record of changes.
#[derive(Debug, Clone, Default)]
pub struct InMemoryConnectedAppRepository {
    apps: Arc<Mutex<HashMap<SessionId, ConnectedApp>>>,
    tokens: InMemoryRefreshTokenRepository,
    changes: InMemoryServiceAccountStore,
}

impl InMemoryConnectedAppRepository {
    pub fn new(
        tokens: InMemoryRefreshTokenRepository,
        changes: InMemoryServiceAccountStore,
    ) -> Self {
        Self {
            tokens,
            changes,
            ..Self::default()
        }
    }

    /// The apps, locked before the tokens, and those before the changes:
    /// always in this order, so that no two calls wait for each other.
    fn apps(&self) -> MutexGuard<'_, HashMap<SessionId, ConnectedApp>> {
        self.apps.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[async_trait]
impl ConnectedAppRepository for InMemoryConnectedAppRepository {
    async fn insert(
        &self,
        app: &ConnectedApp,
        code: &RefreshToken,
        change: &Change,
    ) -> Result<(), AppError> {
        let mut apps = self.apps();
        let mut tokens = self.tokens.lock();
        if apps.contains_key(&app.id()) {
            return Err(AppError::internal("duplicate connected app"));
        }
        insert_refresh_token(&mut tokens, code)?;
        if let Err(err) = self.changes.record(change) {
            tokens.remove(code.hash());
            return Err(err);
        }
        apps.insert(app.id(), app.clone());
        Ok(())
    }

    async fn find(&self, id: SessionId) -> Result<Option<ConnectedApp>, AppError> {
        Ok(self.apps().get(&id).cloned())
    }

    async fn exchange(&self, used: &TokenHash, next: &RefreshToken) -> Result<Exchange, AppError> {
        let mut apps = self.apps();
        let mut tokens = self.tokens.lock();
        let session = next.session_id();
        let app = apps
            .get_mut(&session)
            .filter(|app| app.user_id() == next.user_id());
        let used = tokens
            .get(used)
            .filter(|token| token.session_id() == session && token.revoked_at().is_none())
            .cloned();
        let (Some(app), Some(mut used)) = (app, used) else {
            return Ok(Exchange::Ended);
        };
        if !used.mark_used(next.issued_at()) {
            return Ok(Exchange::UsedBefore);
        }
        insert_refresh_token(&mut tokens, next)?;
        tokens.insert(*used.hash(), used);
        app.renew(next);
        Ok(Exchange::Done)
    }

    async fn list(
        &self,
        user_id: Uuid,
        now: Timestamp,
        page: PageRequest,
    ) -> Result<Page<ConnectedApp>, AppError> {
        let apps = self.apps();
        let tokens = self.tokens.lock();
        let goes_on = |app: &ConnectedApp| {
            tokens.values().any(|token| {
                token.session_id() == app.id()
                    && token.revoked_at().is_none()
                    && token.expires_at() > now
            })
        };
        // Newest first, in Postgres's order.
        page.read(
            apps.values()
                .filter(|app| app.user_id() == user_id && goes_on(app))
                .cloned(),
            sort_key,
        )
    }

    async fn end(&self, id: SessionId, change: &Change) -> Result<bool, AppError> {
        let apps = self.apps();
        let mut tokens = self.tokens.lock();
        let has_ended = tokens
            .values()
            .all(|token| token.session_id() != id || token.revoked_at().is_some());
        if has_ended || !apps.contains_key(&id) {
            return Ok(false);
        }
        self.changes.record(change)?;
        Ok(end_session(&mut tokens, id, change.at))
    }

    async fn delete_all(&self, user_id: Uuid) -> Result<(), AppError> {
        self.apps().retain(|_, app| app.user_id() != user_id);
        Ok(())
    }

    async fn delete_expired(&self, before: Timestamp, limit: u32) -> Result<u64, AppError> {
        let mut apps = self.apps();
        let expired = first_expired(
            apps.values().map(|app| (app.expires_at(), app.id())),
            before,
            limit,
        );
        for id in &expired {
            apps.remove(id);
        }
        Ok(expired.len() as u64)
    }
}

/// [`ConnectedAppRepository`] over `identity.connected_apps`,
/// `identity.refresh_tokens` and `identity.changes`.
#[derive(Debug, Clone)]
pub struct PgConnectedAppRepository {
    db: Database,
}

impl PgConnectedAppRepository {
    pub fn new(db: impl Into<Database>) -> Self {
        Self { db: db.into() }
    }
}

/// What a connected app is read from.
const APP: &str = "SELECT id, user_id, address, name, resource, return_address, code_challenge, \
     connected_at, last_used_at, expires_at FROM identity.connected_apps";

#[derive(sqlx::FromRow)]
struct AppRow {
    id: Uuid,
    user_id: Uuid,
    address: String,
    name: Option<String>,
    resource: String,
    return_address: String,
    code_challenge: Vec<u8>,
    #[sqlx(try_from = "PgTimestamp")]
    connected_at: Timestamp,
    last_used_at: Option<PgTimestamp>,
    #[sqlx(try_from = "PgTimestamp")]
    expires_at: Timestamp,
}

impl TryFrom<AppRow> for ConnectedApp {
    type Error = AppError;

    fn try_from(row: AppRow) -> Result<Self, AppError> {
        // The table's check constraint keeps challenges 32 bytes long.
        let challenge = CodeChallenge::from_slice(&row.code_challenge).ok_or_else(|| {
            AppError::internal("identity.connected_apps has a malformed code challenge")
        })?;
        Ok(ConnectedApp::restore(StoredConnectedApp {
            id: SessionId::from_uuid(row.id),
            user_id: row.user_id,
            address: row.address,
            name: row.name,
            resource: row.resource,
            return_address: row.return_address,
            challenge,
            connected_at: row.connected_at,
            last_used_at: row.last_used_at.map(Timestamp::from),
            expires_at: row.expires_at,
        }))
    }
}

#[async_trait]
impl ConnectedAppRepository for PgConnectedAppRepository {
    async fn insert(
        &self,
        app: &ConnectedApp,
        code: &RefreshToken,
        change: &Change,
    ) -> Result<(), AppError> {
        let mut tx = self.db.writer().begin().await.map_err(AppError::internal)?;
        lock_user(&mut tx, app.user_id()).await?;
        sqlx::query(
            "INSERT INTO identity.connected_apps \
                 (id, user_id, address, name, resource, return_address, code_challenge, \
                  connected_at, last_used_at, expires_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
        )
        .bind(app.id().as_uuid())
        .bind(app.user_id())
        .bind(app.address())
        .bind(app.name())
        .bind(app.resource())
        .bind(app.return_address())
        .bind(app.challenge().as_bytes().as_slice())
        .bind(PgTimestamp::from(app.connected_at()))
        .bind(app.last_used_at().map(PgTimestamp::from))
        .bind(PgTimestamp::from(app.expires_at()))
        .execute(&mut *tx)
        .await
        .map_err(AppError::internal)?;
        insert_refresh_token_in(&mut tx, code).await?;
        record_change(&mut tx, CHANGES, change).await?;
        tx.commit().await.map_err(AppError::internal)
    }

    async fn find(&self, id: SessionId) -> Result<Option<ConnectedApp>, AppError> {
        QueryBuilder::new(APP)
            .push(" WHERE id = ")
            .push_bind(id.as_uuid())
            .build_query_as::<AppRow>()
            .fetch_optional(self.db.writer())
            .await
            .map_err(AppError::internal)?
            .map(ConnectedApp::try_from)
            .transpose()
    }

    async fn exchange(&self, used: &TokenHash, next: &RefreshToken) -> Result<Exchange, AppError> {
        let session = next.session_id().as_uuid();
        let mut tx = self.db.writer().begin().await.map_err(AppError::internal)?;
        // Whatever ends a session of the user, or deletes their tokens or
        // apps, takes this lock, so what is read below holds until the
        // commit.
        lock_user(&mut tx, next.user_id()).await?;
        let marked = sqlx::query(
            "UPDATE identity.refresh_tokens SET used_at = $3 \
             WHERE token_hash = $1 AND session_id = $2 AND used_at IS NULL AND revoked_at IS NULL",
        )
        .bind(used.as_bytes().as_slice())
        .bind(session)
        .bind(PgTimestamp::from(next.issued_at()))
        .execute(&mut *tx)
        .await
        .map_err(AppError::internal)?;
        if marked.rows_affected() == 0 {
            let used_before: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM identity.refresh_tokens \
                 WHERE token_hash = $1 AND session_id = $2 AND revoked_at IS NULL)",
            )
            .bind(used.as_bytes().as_slice())
            .bind(session)
            .fetch_one(&mut *tx)
            .await
            .map_err(AppError::internal)?;
            return Ok(if used_before {
                Exchange::UsedBefore
            } else {
                Exchange::Ended
            });
        }
        let renewed = sqlx::query(
            "UPDATE identity.connected_apps SET last_used_at = $3, expires_at = $4 \
             WHERE id = $1 AND user_id = $2",
        )
        .bind(session)
        .bind(next.user_id())
        .bind(PgTimestamp::from(next.issued_at()))
        .bind(PgTimestamp::from(next.expires_at()))
        .execute(&mut *tx)
        .await
        .map_err(AppError::internal)?;
        if renewed.rows_affected() == 0 {
            // Deleted, as by the erasure of its user, which has yet to
            // delete the tokens. Nothing is kept of what this began.
            return Ok(Exchange::Ended);
        }
        insert_refresh_token_in(&mut tx, next).await?;
        tx.commit().await.map_err(AppError::internal)?;
        Ok(Exchange::Done)
    }

    // From the reader: a list may lag a moment behind the writes.
    async fn list(
        &self,
        user_id: Uuid,
        now: Timestamp,
        page: PageRequest,
    ) -> Result<Page<ConnectedApp>, AppError> {
        let mut query = QueryBuilder::new(APP);
        query
            .push(" WHERE user_id = ")
            .push_bind(user_id)
            .push(
                " AND EXISTS (SELECT 1 FROM identity.refresh_tokens \
                 WHERE session_id = identity.connected_apps.id AND revoked_at IS NULL \
                 AND identity.refresh_tokens.expires_at > ",
            )
            .push_bind(PgTimestamp::from(now))
            .push(")");
        push_page(&mut query, &page, ("connected_at", "id"), true)?;
        let apps = query
            .build_query_as::<AppRow>()
            .fetch_all(self.db.reader())
            .await
            .map_err(AppError::internal)?
            .into_iter()
            .map(ConnectedApp::try_from)
            .collect::<Result<_, _>>()?;
        Ok(page.page(apps, sort_key))
    }

    async fn end(&self, id: SessionId, change: &Change) -> Result<bool, AppError> {
        let mut tx = self.db.writer().begin().await.map_err(AppError::internal)?;
        let owner: Option<Uuid> =
            sqlx::query_scalar("SELECT user_id FROM identity.connected_apps WHERE id = $1")
                .bind(id.as_uuid())
                .fetch_optional(&mut *tx)
                .await
                .map_err(AppError::internal)?;
        let Some(owner) = owner else {
            return Ok(false);
        };
        lock_user(&mut tx, owner).await?;
        let ended = end_session_in(&mut tx, id, change.at).await?;
        if ended {
            record_change(&mut tx, CHANGES, change).await?;
        }
        tx.commit().await.map_err(AppError::internal)?;
        Ok(ended)
    }

    async fn delete_all(&self, user_id: Uuid) -> Result<(), AppError> {
        let mut tx = self.db.writer().begin().await.map_err(AppError::internal)?;
        lock_user(&mut tx, user_id).await?;
        sqlx::query("DELETE FROM identity.connected_apps WHERE user_id = $1")
            .bind(user_id)
            .execute(&mut *tx)
            .await
            .map_err(AppError::internal)?;
        tx.commit().await.map_err(AppError::internal)
    }

    async fn delete_expired(&self, before: Timestamp, limit: u32) -> Result<u64, AppError> {
        // SKIP LOCKED: an exchange that holds a row keeps it, and sweeps
        // that run at once take different rows.
        let deleted = sqlx::query(
            "WITH expired AS ( \
                 SELECT id FROM identity.connected_apps \
                 WHERE expires_at < $1 \
                 ORDER BY expires_at \
                 LIMIT $2 \
                 FOR UPDATE SKIP LOCKED \
             ) \
             DELETE FROM identity.connected_apps USING expired \
             WHERE identity.connected_apps.id = expired.id",
        )
        .bind(PgTimestamp::from(before))
        .bind(i64::from(limit))
        .execute(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        Ok(deleted.rows_affected())
    }
}
