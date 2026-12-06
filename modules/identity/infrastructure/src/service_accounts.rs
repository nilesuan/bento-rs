//! The stores of service accounts and their client secrets: one store
//! answers both ports, since adding a secret checks its account.

use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use identity_domain::{
    ClientSecret, ClientSecretRepository, IdentityError, ServiceAccount, ServiceAccountRepository,
    TokenHash,
};
use kernel::{AppError, Page, PageRequest, TimeAndId};
use platform::database::{Database, push_page};
use sqlx::QueryBuilder;
use uuid::Uuid;

/// A service account's place in the list: when it was created, then its id.
fn sort_key(account: &ServiceAccount) -> TimeAndId {
    TimeAndId::new(account.created_at(), account.id())
}

/// [`ServiceAccountRepository`] and [`ClientSecretRepository`] kept in
/// memory.
#[derive(Debug, Clone, Default)]
pub struct InMemoryServiceAccountStore {
    state: Arc<Mutex<State>>,
}

#[derive(Debug, Default)]
struct State {
    accounts: Vec<ServiceAccount>,
    secrets: Vec<ClientSecret>,
}

impl InMemoryServiceAccountStore {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[async_trait]
impl ServiceAccountRepository for InMemoryServiceAccountStore {
    async fn insert(&self, account: &ServiceAccount) -> Result<(), AppError> {
        let mut state = self.state();
        if state
            .accounts
            .iter()
            .any(|other| other.name() == account.name())
        {
            return Err(IdentityError::ServiceAccountNameTaken.into());
        }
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

    async fn delete(&self, id: Uuid) -> Result<bool, AppError> {
        let mut state = self.state();
        let before = state.accounts.len();
        state.accounts.retain(|account| account.id() != id);
        state
            .secrets
            .retain(|secret| secret.service_account_id() != id);
        Ok(state.accounts.len() < before)
    }
}

#[async_trait]
impl ClientSecretRepository for InMemoryServiceAccountStore {
    async fn insert(&self, secret: &ClientSecret, now: DateTime<Utc>) -> Result<(), AppError> {
        let mut state = self.state();
        let account = secret.service_account_id();
        if !state.accounts.iter().any(|known| known.id() == account) {
            return Err(IdentityError::UnknownServiceAccount.into());
        }
        let working = state
            .secrets
            .iter()
            .filter(|other| other.service_account_id() == account && other.works_at(now))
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
        now: DateTime<Utc>,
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
        at: DateTime<Utc>,
    ) -> Result<bool, AppError> {
        let mut state = self.state();
        let secret = state.secrets.iter_mut().find(|secret| {
            secret.id() == secret_id && secret.service_account_id() == service_account_id
        });
        Ok(secret.map(|secret| secret.revoke(at)).is_some())
    }

    async fn record_use(&self, secret_id: Uuid, at: DateTime<Utc>) -> Result<(), AppError> {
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

    async fn delete_stopped(&self, before: DateTime<Utc>, limit: u32) -> Result<u64, AppError> {
        let mut state = self.state();
        let mut stopped: Vec<(DateTime<Utc>, Uuid)> = state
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

/// [`ServiceAccountRepository`] and [`ClientSecretRepository`] over
/// `identity.service_accounts` and `identity.client_secrets`.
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
    created_at: DateTime<Utc>,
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
    created_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
    last_used_at: Option<DateTime<Utc>>,
    revoked_at: Option<DateTime<Utc>>,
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
            row.last_used_at,
            row.revoked_at,
        ))
    }
}

#[async_trait]
impl ServiceAccountRepository for PgServiceAccountStore {
    async fn insert(&self, account: &ServiceAccount) -> Result<(), AppError> {
        sqlx::query(
            "INSERT INTO identity.service_accounts (id, name, description, created_at) \
             VALUES ($1, $2, $3, $4)",
        )
        .bind(account.id())
        .bind(account.name())
        .bind(account.description())
        .bind(account.created_at())
        .execute(self.db.writer())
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
        Ok(())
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

    async fn delete(&self, id: Uuid) -> Result<bool, AppError> {
        // Its secrets go with it: ON DELETE CASCADE.
        let deleted = sqlx::query("DELETE FROM identity.service_accounts WHERE id = $1")
            .bind(id)
            .execute(self.db.writer())
            .await
            .map_err(AppError::internal)?;
        Ok(deleted.rows_affected() > 0)
    }
}

#[async_trait]
impl ClientSecretRepository for PgServiceAccountStore {
    async fn insert(&self, secret: &ClientSecret, now: DateTime<Utc>) -> Result<(), AppError> {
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
        .bind(now)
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
        .bind(secret.created_at())
        .bind(secret.expires_at())
        .bind(secret.last_used_at())
        .bind(secret.revoked_at())
        .execute(&mut *tx)
        .await
        .map_err(AppError::internal)?;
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
        now: DateTime<Utc>,
    ) -> Result<Vec<ClientSecret>, AppError> {
        sqlx::query_as::<_, SecretRow>(concat!(
            "SELECT id, service_account_id, token_hash, created_at, expires_at, last_used_at, ",
            "revoked_at FROM identity.client_secrets ",
            "WHERE service_account_id = $1 AND revoked_at IS NULL AND expires_at > $2 ",
            "ORDER BY created_at DESC, id DESC"
        ))
        .bind(service_account_id)
        .bind(now)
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
        at: DateTime<Utc>,
    ) -> Result<bool, AppError> {
        let revoked = sqlx::query(
            "UPDATE identity.client_secrets SET revoked_at = COALESCE(revoked_at, $3) \
             WHERE id = $1 AND service_account_id = $2",
        )
        .bind(secret_id)
        .bind(service_account_id)
        .bind(at)
        .execute(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        Ok(revoked.rows_affected() > 0)
    }

    async fn record_use(&self, secret_id: Uuid, at: DateTime<Utc>) -> Result<(), AppError> {
        sqlx::query(
            "UPDATE identity.client_secrets SET last_used_at = $2 \
             WHERE id = $1 AND (last_used_at IS NULL OR last_used_at < $2)",
        )
        .bind(secret_id)
        .bind(at)
        .execute(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        Ok(())
    }

    // No index: a service account has two working secrets at most, and
    // keeps the others only until they are swept, so the table stays small.
    async fn delete_stopped(&self, before: DateTime<Utc>, limit: u32) -> Result<u64, AppError> {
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
        .bind(before)
        .bind(i64::from(limit))
        .execute(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        Ok(deleted.rows_affected())
    }
}
