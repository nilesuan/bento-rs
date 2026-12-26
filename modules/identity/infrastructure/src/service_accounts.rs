//! The stores of service accounts and their client secrets: one store
//! answers both ports, since adding a secret checks its account, and the
//! record of their changes (ADR 0041).

use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;
use identity_domain::{
    ChangeLog, ClientSecret, ClientSecretRepository, IdentityError, Revocation, ServiceAccount,
    ServiceAccountRepository, TokenHash,
};
use kernel::{AppError, Change, ChangeFilter, Page, PageRequest, TimeAndId, Timestamp};
use platform::database::{Database, PgTimestamp, list_changes, push_page, record_change};
use sqlx::QueryBuilder;
use uuid::Uuid;

/// Where the module records its changes.
pub(crate) const CHANGES: &str = "identity.changes";

/// A service account's place in the list: when it was created, then its id.
fn sort_key(account: &ServiceAccount) -> TimeAndId {
    TimeAndId::new(account.created_at(), account.id())
}

/// [`ServiceAccountRepository`], [`ClientSecretRepository`] and
/// [`ChangeLog`] kept in memory.
#[derive(Debug, Clone, Default)]
pub struct InMemoryServiceAccountStore {
    state: Arc<Mutex<State>>,
}

#[derive(Debug, Default)]
struct State {
    accounts: Vec<ServiceAccount>,
    secrets: Vec<ClientSecret>,
    changes: Vec<Change>,
}

impl State {
    /// Records `change`, before the write it records, as Postgres does in
    /// the write's transaction: a record whose id is taken fails, as the
    /// primary key does there, and the write must not then happen.
    fn record(&mut self, change: &Change) -> Result<(), AppError> {
        if self.changes.iter().any(|recorded| recorded.id == change.id) {
            return Err(AppError::internal("a change with this id is recorded"));
        }
        self.changes.push(change.clone());
        Ok(())
    }
}

impl InMemoryServiceAccountStore {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Records a change that another store makes, before it does.
    pub(crate) fn record(&self, change: &Change) -> Result<(), AppError> {
        self.state().record(change)
    }
}

#[async_trait]
impl ServiceAccountRepository for InMemoryServiceAccountStore {
    async fn insert(&self, account: &ServiceAccount, change: &Change) -> Result<(), AppError> {
        let mut state = self.state();
        if state
            .accounts
            .iter()
            .any(|other| other.name() == account.name())
        {
            return Err(IdentityError::ServiceAccountNameTaken.into());
        }
        state.record(change)?;
        state.accounts.push(account.clone());
        Ok(())
    }

    async fn find(&self, id: Uuid) -> Result<Option<ServiceAccount>, AppError> {
        Ok(self
            .state()
            .accounts
            .iter()
            .find(|account| account.id() == id)
            .cloned())
    }

    async fn list(&self, page: PageRequest) -> Result<Page<ServiceAccount>, AppError> {
        // Newest first, in Postgres's order.
        page.read(self.state().accounts.iter().cloned(), sort_key)
    }

    async fn delete(&self, id: Uuid, change: &Change) -> Result<bool, AppError> {
        let mut state = self.state();
        if !state.accounts.iter().any(|account| account.id() == id) {
            return Ok(false);
        }
        state.record(change)?;
        state.accounts.retain(|account| account.id() != id);
        state
            .secrets
            .retain(|secret| secret.service_account_id() != id);
        Ok(true)
    }
}

#[async_trait]
impl ClientSecretRepository for InMemoryServiceAccountStore {
    async fn insert(&self, secret: &ClientSecret, change: &Change) -> Result<(), AppError> {
        let mut state = self.state();
        let account = secret.service_account_id();
        if !state.accounts.iter().any(|known| known.id() == account) {
            return Err(IdentityError::UnknownServiceAccount.into());
        }
        let working = state
            .secrets
            .iter()
            .filter(|other| other.service_account_id() == account && other.works_at(change.at))
            .count();
        if working >= ClientSecret::MAX_WORKING {
            return Err(IdentityError::TooManyClientSecrets.into());
        }
        if state
            .secrets
            .iter()
            .any(|other| other.hash() == secret.hash())
        {
            return Err(AppError::internal("duplicate client secret hash"));
        }
        state.record(change)?;
        state.secrets.push(secret.clone());
        Ok(())
    }

    async fn find_by_hash(&self, hash: &TokenHash) -> Result<Option<ClientSecret>, AppError> {
        Ok(self
            .state()
            .secrets
            .iter()
            .find(|secret| secret.hash() == hash)
            .cloned())
    }

    async fn list_working(
        &self,
        service_account_id: Uuid,
        now: Timestamp,
    ) -> Result<Vec<ClientSecret>, AppError> {
        let mut working: Vec<ClientSecret> = self
            .state()
            .secrets
            .iter()
            .filter(|secret| {
                secret.service_account_id() == service_account_id && secret.works_at(now)
            })
            .cloned()
            .collect();
        working.sort_by_key(|secret| std::cmp::Reverse((secret.created_at(), secret.id())));
        Ok(working)
    }

    async fn revoke(
        &self,
        service_account_id: Uuid,
        secret_id: Uuid,
        change: &Change,
    ) -> Result<Revocation, AppError> {
        let mut state = self.state();
        let is_it = |secret: &ClientSecret| {
            secret.id() == secret_id && secret.service_account_id() == service_account_id
        };
        match state.secrets.iter().find(|secret| is_it(secret)) {
            None => return Ok(Revocation::Unknown),
            Some(secret) if secret.revoked_at().is_some() => {
                return Ok(Revocation::AlreadyRevoked);
            }
            Some(_) => {}
        }
        state.record(change)?;
        // Found above, under the same lock.
        if let Some(secret) = state.secrets.iter_mut().find(|secret| is_it(secret)) {
            secret.revoke(change.at);
        }
        Ok(Revocation::Revoked)
    }

    async fn record_use(&self, secret_id: Uuid, at: Timestamp) -> Result<(), AppError> {
        if let Some(secret) = self
            .state()
            .secrets
            .iter_mut()
            .find(|secret| secret.id() == secret_id)
        {
            secret.record_use(at);
        }
        Ok(())
    }

    async fn delete_stopped(&self, before: Timestamp, limit: u32) -> Result<u64, AppError> {
        let mut state = self.state();
        let mut stopped: Vec<(Timestamp, Uuid)> = state
            .secrets
            .iter()
            .filter(|secret| secret.works_until() < before)
            .map(|secret| (secret.works_until(), secret.id()))
            .collect();
        stopped.sort_unstable();
        stopped.truncate(limit as usize);
        state
            .secrets
            .retain(|secret| !stopped.iter().any(|(_, id)| *id == secret.id()));
        Ok(stopped.len() as u64)
    }
}

#[async_trait]
impl ChangeLog for InMemoryServiceAccountStore {
    async fn list(
        &self,
        filter: &ChangeFilter,
        page: PageRequest,
    ) -> Result<Page<Change>, AppError> {
        // Newest first, in Postgres's order.
        let state = self.state();
        page.read(
            state
                .changes
                .iter()
                .filter(|change| filter.matches(change))
                .cloned(),
            Change::sort_key,
        )
    }
}

/// [`ServiceAccountRepository`], [`ClientSecretRepository`] and
/// [`ChangeLog`] over `identity.service_accounts`,
/// `identity.client_secrets` and `identity.changes`.
#[derive(Debug, Clone)]
pub struct PgServiceAccountStore {
    db: Database,
}

impl PgServiceAccountStore {
    pub fn new(db: impl Into<Database>) -> Self {
        Self { db: db.into() }
    }
}

#[derive(sqlx::FromRow)]
struct AccountRow {
    id: Uuid,
    name: String,
    description: String,
    #[sqlx(try_from = "PgTimestamp")]
    created_at: Timestamp,
}

impl From<AccountRow> for ServiceAccount {
    fn from(row: AccountRow) -> Self {
        ServiceAccount::restore(row.id, row.name, row.description, row.created_at)
    }
}

#[derive(sqlx::FromRow)]
struct SecretRow {
    id: Uuid,
    service_account_id: Uuid,
    token_hash: Vec<u8>,
    #[sqlx(try_from = "PgTimestamp")]
    created_at: Timestamp,
    #[sqlx(try_from = "PgTimestamp")]
    expires_at: Timestamp,
    last_used_at: Option<PgTimestamp>,
    revoked_at: Option<PgTimestamp>,
}

impl TryFrom<SecretRow> for ClientSecret {
    type Error = AppError;

    fn try_from(row: SecretRow) -> Result<Self, AppError> {
        // The table's check constraint keeps hashes 32 bytes long.
        let hash = TokenHash::from_slice(&row.token_hash).ok_or_else(|| {
            AppError::internal("identity.client_secrets has a malformed token hash")
        })?;
        Ok(ClientSecret::restore(
            row.id,
            row.service_account_id,
            hash,
            row.created_at,
            row.expires_at,
            row.last_used_at.map(Timestamp::from),
            row.revoked_at.map(Timestamp::from),
        ))
    }
}

#[async_trait]
impl ServiceAccountRepository for PgServiceAccountStore {
    async fn insert(&self, account: &ServiceAccount, change: &Change) -> Result<(), AppError> {
        let mut tx = self.db.writer().begin().await.map_err(AppError::internal)?;
        sqlx::query(
            "INSERT INTO identity.service_accounts (id, name, description, created_at) \
             VALUES ($1, $2, $3, $4)",
        )
        .bind(account.id())
        .bind(account.name())
        .bind(account.description())
        .bind(PgTimestamp::from(account.created_at()))
        .execute(&mut *tx)
        .await
        .map_err(|err| {
            let taken = err
                .as_database_error()
                .is_some_and(|db| db.constraint() == Some("service_accounts_name_key"));
            if taken {
                IdentityError::ServiceAccountNameTaken.into()
            } else {
                AppError::internal(err)
            }
        })?;
        record_change(&mut tx, CHANGES, change).await?;
        tx.commit().await.map_err(AppError::internal)
    }

    async fn find(&self, id: Uuid) -> Result<Option<ServiceAccount>, AppError> {
        let row = sqlx::query_as::<_, AccountRow>(
            "SELECT id, name, description, created_at FROM identity.service_accounts \
             WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        Ok(row.map(ServiceAccount::from))
    }

    // From the reader: a list may lag a moment behind the writes.
    async fn list(&self, page: PageRequest) -> Result<Page<ServiceAccount>, AppError> {
        let mut query = QueryBuilder::new(
            "SELECT id, name, description, created_at FROM identity.service_accounts",
        );
        push_page(&mut query, &page, ("created_at", "id"), false)?;
        let accounts = query
            .build_query_as::<AccountRow>()
            .fetch_all(self.db.reader())
            .await
            .map_err(AppError::internal)?
            .into_iter()
            .map(ServiceAccount::from)
            .collect();
        Ok(page.page(accounts, sort_key))
    }

    async fn delete(&self, id: Uuid, change: &Change) -> Result<bool, AppError> {
        let mut tx = self.db.writer().begin().await.map_err(AppError::internal)?;
        // Its secrets go with it: ON DELETE CASCADE.
        let deleted = sqlx::query("DELETE FROM identity.service_accounts WHERE id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(AppError::internal)?
            .rows_affected()
            > 0;
        if deleted {
            record_change(&mut tx, CHANGES, change).await?;
        }
        tx.commit().await.map_err(AppError::internal)?;
        Ok(deleted)
    }
}

#[async_trait]
impl ClientSecretRepository for PgServiceAccountStore {
    async fn insert(&self, secret: &ClientSecret, change: &Change) -> Result<(), AppError> {
        let mut tx = self.db.writer().begin().await.map_err(AppError::internal)?;
        // Locking the account makes inserts for it wait for each other, so
        // that each counts the secrets of the one before.
        let account =
            sqlx::query("SELECT id FROM identity.service_accounts WHERE id = $1 FOR UPDATE")
                .bind(secret.service_account_id())
                .fetch_optional(&mut *tx)
                .await
                .map_err(AppError::internal)?;
        if account.is_none() {
            return Err(IdentityError::UnknownServiceAccount.into());
        }
        let working: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM identity.client_secrets \
             WHERE service_account_id = $1 AND revoked_at IS NULL AND expires_at > $2",
        )
        .bind(secret.service_account_id())
        .bind(PgTimestamp::from(change.at))
        .fetch_one(&mut *tx)
        .await
        .map_err(AppError::internal)?;
        if usize::try_from(working).unwrap_or(usize::MAX) >= ClientSecret::MAX_WORKING {
            return Err(IdentityError::TooManyClientSecrets.into());
        }
        sqlx::query(
            "INSERT INTO identity.client_secrets \
                 (id, service_account_id, token_hash, created_at, expires_at, last_used_at, \
                  revoked_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7)",
        )
        .bind(secret.id())
        .bind(secret.service_account_id())
        .bind(secret.hash().as_bytes().as_slice())
        .bind(PgTimestamp::from(secret.created_at()))
        .bind(PgTimestamp::from(secret.expires_at()))
        .bind(secret.last_used_at().map(PgTimestamp::from))
        .bind(secret.revoked_at().map(PgTimestamp::from))
        .execute(&mut *tx)
        .await
        .map_err(AppError::internal)?;
        record_change(&mut tx, CHANGES, change).await?;
        tx.commit().await.map_err(AppError::internal)
    }

    async fn find_by_hash(&self, hash: &TokenHash) -> Result<Option<ClientSecret>, AppError> {
        sqlx::query_as::<_, SecretRow>(concat!(
            "SELECT id, service_account_id, token_hash, created_at, expires_at, last_used_at, ",
            "revoked_at FROM identity.client_secrets WHERE token_hash = $1"
        ))
        .bind(hash.as_bytes().as_slice())
        .fetch_optional(self.db.writer())
        .await
        .map_err(AppError::internal)?
        .map(ClientSecret::try_from)
        .transpose()
    }

    // From the writer: a service that rotates its secret lists them right
    // after it adds one.
    async fn list_working(
        &self,
        service_account_id: Uuid,
        now: Timestamp,
    ) -> Result<Vec<ClientSecret>, AppError> {
        sqlx::query_as::<_, SecretRow>(concat!(
            "SELECT id, service_account_id, token_hash, created_at, expires_at, last_used_at, ",
            "revoked_at FROM identity.client_secrets ",
            "WHERE service_account_id = $1 AND revoked_at IS NULL AND expires_at > $2 ",
            "ORDER BY created_at DESC, id DESC"
        ))
        .bind(service_account_id)
        .bind(PgTimestamp::from(now))
        .fetch_all(self.db.writer())
        .await
        .map_err(AppError::internal)?
        .into_iter()
        .map(ClientSecret::try_from)
        .collect()
    }

    async fn revoke(
        &self,
        service_account_id: Uuid,
        secret_id: Uuid,
        change: &Change,
    ) -> Result<Revocation, AppError> {
        let mut tx = self.db.writer().begin().await.map_err(AppError::internal)?;
        let revoked = sqlx::query(
            "UPDATE identity.client_secrets SET revoked_at = $3 \
             WHERE id = $1 AND service_account_id = $2 AND revoked_at IS NULL",
        )
        .bind(secret_id)
        .bind(service_account_id)
        .bind(PgTimestamp::from(change.at))
        .execute(&mut *tx)
        .await
        .map_err(AppError::internal)?
        .rows_affected()
            > 0;
        if revoked {
            record_change(&mut tx, CHANGES, change).await?;
            tx.commit().await.map_err(AppError::internal)?;
            return Ok(Revocation::Revoked);
        }
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM identity.client_secrets \
             WHERE id = $1 AND service_account_id = $2)",
        )
        .bind(secret_id)
        .bind(service_account_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(AppError::internal)?;
        Ok(if exists {
            Revocation::AlreadyRevoked
        } else {
            Revocation::Unknown
        })
    }

    async fn record_use(&self, secret_id: Uuid, at: Timestamp) -> Result<(), AppError> {
        sqlx::query(
            "UPDATE identity.client_secrets SET last_used_at = $2 \
             WHERE id = $1 AND (last_used_at IS NULL OR last_used_at < $2)",
        )
        .bind(secret_id)
        .bind(PgTimestamp::from(at))
        .execute(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        Ok(())
    }

    // No index: a service account has two working secrets at most, and
    // keeps the others only until they are swept, so the table stays small.
    async fn delete_stopped(&self, before: Timestamp, limit: u32) -> Result<u64, AppError> {
        let deleted = sqlx::query(
            "WITH stopped AS ( \
                 SELECT id FROM identity.client_secrets \
                 WHERE expires_at < $1 OR revoked_at < $1 \
                 ORDER BY LEAST(expires_at, revoked_at) \
                 LIMIT $2 \
                 FOR UPDATE SKIP LOCKED \
             ) \
             DELETE FROM identity.client_secrets USING stopped \
             WHERE identity.client_secrets.id = stopped.id",
        )
        .bind(PgTimestamp::from(before))
        .bind(i64::from(limit))
        .execute(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        Ok(deleted.rows_affected())
    }
}

#[async_trait]
impl ChangeLog for PgServiceAccountStore {
    // From the reader: a list may lag a moment behind the writes.
    async fn list(
        &self,
        filter: &ChangeFilter,
        page: PageRequest,
    ) -> Result<Page<Change>, AppError> {
        list_changes(self.db.reader(), CHANGES, filter, &page).await
    }
}
