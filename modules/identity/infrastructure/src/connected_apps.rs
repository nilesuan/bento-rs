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
use platform::{
    crypto::{ModuleKeys, OfSignedTable, Signed, SignedTable},
    database::{Database, PgTimestamp, record_change},
};
use sqlx::QueryBuilder;
use uuid::Uuid;

use crate::{
    InMemoryRefreshTokenRepository, InMemoryServiceAccountStore,
    memory::{end_session, first_expired, insert_refresh_token},
    postgres::{
        REFRESH_TOKEN, REFRESH_TOKENS, RefreshTokenRow, all_changed, asked_for, end_session_in,
        insert_refresh_token as insert_refresh_token_in, lock_user, page_of_signed, set_time,
    },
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
    keys: ModuleKeys,
}

impl PgConnectedAppRepository {
    pub fn new(db: impl Into<Database>, keys: ModuleKeys) -> Self {
        let db = db.into();
        Self { db, keys }
    }
}

/// All but when it was last used, which is only shown.
pub(crate) const CONNECTED_APPS: SignedTable = SignedTable::new(
    "identity.connected_apps",
    &[
        "user_id",
        "address",
        "name",
        "resource",
        "return_address",
        "code_challenge",
        "connected_at",
        "expires_at",
    ],
);

/// What a connected app is read from.
const APP: &str = "SELECT id, user_id, address, name, resource, return_address, code_challenge, \
     connected_at, last_used_at, expires_at, key_version, signature FROM identity.connected_apps";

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

impl OfSignedTable for AppRow {
    const TABLE: SignedTable = CONNECTED_APPS;
    const UNSIGNED: &'static [&'static str] = &["last_used_at"];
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
        let challenge = app.challenge().as_bytes().as_slice();
        let connected_at = PgTimestamp::from(app.connected_at());
        let expires_at = PgTimestamp::from(app.expires_at());
        let row = CONNECTED_APPS.new_row(
            app.id().as_uuid(),
            &[
                ("user_id", &app.user_id()),
                ("address", &app.address()),
                ("name", &app.name()),
                ("resource", &app.resource()),
                ("return_address", &app.return_address()),
                ("code_challenge", &challenge),
                ("connected_at", &connected_at),
                ("expires_at", &expires_at),
            ],
        )?;
        let key = self.keys.to_write().await?;
        let signature = key.sign(&row)?;
        let mut tx = self.db.writer().begin().await.map_err(AppError::internal)?;
        lock_user(&mut tx, app.user_id()).await?;
        sqlx::query(
            "INSERT INTO identity.connected_apps \
                 (id, user_id, address, name, resource, return_address, code_challenge, \
                  connected_at, last_used_at, expires_at, key_version, signature) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)",
        )
        .bind(app.id().as_uuid())
        .bind(app.user_id())
        .bind(app.address())
        .bind(app.name())
        .bind(app.resource())
        .bind(app.return_address())
        .bind(challenge)
        .bind(connected_at)
        .bind(app.last_used_at().map(PgTimestamp::from))
        .bind(expires_at)
        .bind(signature.version)
        .bind(signature.code)
        .execute(&mut *tx)
        .await
        .map_err(AppError::internal)?;
        insert_refresh_token_in(&mut tx, &key, code).await?;
        record_change(&mut tx, CHANGES, change).await?;
        tx.commit().await.map_err(AppError::internal)
    }

    async fn find(&self, id: SessionId) -> Result<Option<ConnectedApp>, AppError> {
        let row = QueryBuilder::new(APP)
            .push(" WHERE id = $1")
            .build_query_as::<Signed<AppRow>>()
            .bind(id.as_uuid())
            .fetch_optional(self.db.writer())
            .await
            .map_err(AppError::internal)?;
        let row = self.keys.signed_rows(row).await?;
        let row = asked_for(row, |app| app.id == id.as_uuid()).pop();
        row.map(|(app, _)| app.try_into()).transpose()
    }

    async fn exchange(&self, used: &TokenHash, next: &RefreshToken) -> Result<Exchange, AppError> {
        let session = next.session_id().as_uuid();
        let (at, expires_at) = (next.issued_at(), PgTimestamp::from(next.expires_at()));
        let key = self.keys.to_write().await?;
        let mut tx = self.db.writer().begin().await.map_err(AppError::internal)?;
        // Whatever ends a session of the user, or deletes their tokens or
        // apps, takes this lock, so what is read below holds until the
        // commit.
        lock_user(&mut tx, next.user_id()).await?;
        let token = QueryBuilder::new(REFRESH_TOKEN)
            .push(
                " WHERE token_hash = $1 AND session_id = $2 AND revoked_at IS NULL \
                 FOR NO KEY UPDATE",
            )
            .build_query_as::<Signed<RefreshTokenRow>>()
            .bind(used.as_bytes().as_slice())
            .bind(session)
            .fetch_optional(&mut *tx)
            .await
            .map_err(AppError::internal)?;
        let token = self.keys.signed_rows_on(&mut tx, token).await?;
        let token = asked_for(token, |token| {
            token.token_hash == used.as_bytes()
                && (token.session_id, token.user_id) == (session, next.user_id())
                && token.revoked_at.is_none()
        });
        let Some((token, row)) = token.into_iter().next() else {
            return Ok(Exchange::Ended);
        };
        if token.used_at.is_some() {
            return Ok(Exchange::UsedBefore);
        }
        let app = QueryBuilder::new(APP)
            .push(" WHERE id = $1 AND user_id = $2 FOR NO KEY UPDATE")
            .build_query_as::<Signed<AppRow>>()
            .bind(session)
            .bind(next.user_id())
            .fetch_optional(&mut *tx)
            .await
            .map_err(AppError::internal)?;
        let app = self.keys.signed_rows_on(&mut tx, app).await?;
        let app = asked_for(app, |app| {
            (app.id, app.user_id) == (session, next.user_id())
        });
        // Deleted, as by the erasure of its user, which has yet to delete
        // the tokens.
        let Some((_, mut app)) = app.into_iter().next() else {
            return Ok(Exchange::Ended);
        };
        set_time(&mut tx, &key, &REFRESH_TOKENS, "used_at", [row], at).await?;
        app.set("expires_at", &expires_at)?;
        let signature = key.sign(&app)?;
        sqlx::query(
            "UPDATE identity.connected_apps \
             SET last_used_at = $2, expires_at = $3, key_version = $4, signature = $5 \
             WHERE id = $1",
        )
        .bind(session)
        .bind(PgTimestamp::from(at))
        .bind(expires_at)
        .bind(signature.version)
        .bind(signature.code)
        .execute(&mut *tx)
        .await
        .map_err(AppError::internal)
        .and_then(|done| all_changed(&done, 1, CONNECTED_APPS.name()))?;
        insert_refresh_token_in(&mut tx, &key, next).await?;
        tx.commit().await.map_err(AppError::internal)?;
        Ok(Exchange::Done)
    }

    async fn list(
        &self,
        user_id: Uuid,
        now: Timestamp,
        page: PageRequest,
    ) -> Result<Page<ConnectedApp>, AppError> {
        let select = || {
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
            query
        };
        let theirs = |app: &AppRow| app.user_id == user_id;
        let rows: Vec<AppRow> = page_of_signed(
            &self.db,
            &self.keys,
            &page,
            "connected_at",
            true,
            select,
            theirs,
        )
        .await?;
        let apps = rows.into_iter().map(ConnectedApp::try_from);
        Ok(page.page(apps.collect::<Result<_, _>>()?, sort_key))
    }

    async fn end(&self, id: SessionId, change: &Change) -> Result<bool, AppError> {
        let key = self.keys.to_write().await?;
        let Some(app) = self.find(id).await? else {
            return Ok(false);
        };
        let mut tx = self.db.writer().begin().await.map_err(AppError::internal)?;
        lock_user(&mut tx, app.user_id()).await?;
        let ended = end_session_in(&mut tx, &self.keys, &key, id, change.at).await?;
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
