//! The stores of service accounts and their client secrets: one store
//! answers both ports, since adding a secret checks its account, and the
//! record of their changes (ADR 0041).

use std::{
    collections::BTreeSet,
    sync::{Arc, Mutex, PoisonError},
};

use async_trait::async_trait;
use identity_domain::{
    ChangeLog, ClientSecret, ClientSecretRepository, IdentityError, Revocation, ServiceAccount,
    ServiceAccountRepository, TokenHash, authorization::CREATE_SERVICE_ACCOUNT,
};
use kernel::{AppError, Change, ChangeFilter, Page, PageRequest, TimeAndId, Timestamp};
use platform::{
    crypto::{ModuleKeys, OfSignedTable, Signed, SignedTable},
    database::{Database, PgTimestamp, list_changes, record_change},
};
use sqlx::QueryBuilder;
use uuid::Uuid;

use crate::postgres::{asked_for, page_of_signed, set_time};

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

    async fn among(&self, ids: &[Uuid]) -> Result<Vec<Uuid>, AppError> {
        let state = self.state();
        let known = state.accounts.iter().map(ServiceAccount::id);
        Ok(known.filter(|id| ids.contains(id)).collect())
    }

    async fn ever_among(&self, ids: &[Uuid]) -> Result<Vec<Uuid>, AppError> {
        let state = self.state();
        let ever = |id: &Uuid| {
            let made = |change: &Change| {
                change.action == CREATE_SERVICE_ACCOUNT.name() && change.principal == Some(*id)
            };
            state.accounts.iter().any(|account| account.id() == *id)
                || state.changes.iter().any(made)
        };
        let asked: BTreeSet<Uuid> = ids.iter().copied().collect();
        Ok(asked.into_iter().filter(ever).collect())
    }

    async fn list(&self, page: PageRequest) -> Result<Page<ServiceAccount>, AppError> {
        // Newest first, in Postgres's order.
        page.read(self.state().accounts.iter().cloned(), sort_key)
    }

    async fn is_there(&self, id: Uuid) -> Result<bool, AppError> {
        let state = self.state();
        Ok(state.accounts.iter().any(|account| account.id() == id))
    }

    async fn checks_out(&self, id: Uuid) -> Result<bool, AppError> {
        // Nobody else writes here.
        self.is_there(id).await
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
    keys: ModuleKeys,
}

impl PgServiceAccountStore {
    pub fn new(db: impl Into<Database>, keys: ModuleKeys) -> Self {
        let db = db.into();
        Self { db, keys }
    }
}

/// Its name and description too: admins tell by them which account they give
/// something to.
pub(crate) const SERVICE_ACCOUNTS: SignedTable = SignedTable::new(
    "identity.service_accounts",
    &["name", "description", "created_at"],
);

/// All but when it was last used, which is only shown.
pub(crate) const CLIENT_SECRETS: SignedTable = SignedTable::new(
    "identity.client_secrets",
    &[
        "service_account_id",
        "token_hash",
        "created_at",
        "expires_at",
        "revoked_at",
    ],
);

/// What a service account is read from.
const ACCOUNT: &str = "SELECT id, name, description, created_at, key_version, signature \
     FROM identity.service_accounts";

/// What a client secret is read from.
const SECRET: &str = "SELECT id, service_account_id, token_hash, created_at, expires_at, \
     last_used_at, revoked_at, key_version, signature FROM identity.client_secrets";

#[derive(sqlx::FromRow)]
struct AccountRow {
    id: Uuid,
    name: String,
    description: String,
    #[sqlx(try_from = "PgTimestamp")]
    created_at: Timestamp,
}

impl OfSignedTable for AccountRow {
    const TABLE: SignedTable = SERVICE_ACCOUNTS;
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

impl OfSignedTable for SecretRow {
    const TABLE: SignedTable = CLIENT_SECRETS;
    const UNSIGNED: &'static [&'static str] = &["last_used_at"];
}

impl SecretRow {
    /// Whether it is of `account`, and works at `now`.
    fn works_for(&self, account: Uuid, now: Timestamp) -> bool {
        self.service_account_id == account && self.revoked_at.is_none() && self.expires_at > now
    }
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
        let created_at = PgTimestamp::from(account.created_at());
        let row = SERVICE_ACCOUNTS.new_row(
            account.id(),
            &[
                ("name", &account.name()),
                ("description", &account.description()),
                ("created_at", &created_at),
            ],
        )?;
        let signature = self.keys.to_write().await?.sign(&row)?;
        let mut tx = self.db.writer().begin().await.map_err(AppError::internal)?;
        sqlx::query(
            "INSERT INTO identity.service_accounts \
                 (id, name, description, created_at, key_version, signature) \
             VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(account.id())
        .bind(account.name())
        .bind(account.description())
        .bind(created_at)
        .bind(signature.version)
        .bind(signature.code)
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
        let row = QueryBuilder::new(ACCOUNT)
            .push(" WHERE id = $1")
            .build_query_as::<Signed<AccountRow>>()
            .bind(id)
            .fetch_optional(self.db.writer())
            .await
            .map_err(AppError::internal)?;
        let row = self.keys.signed_rows(row).await?;
        let row = asked_for(row, |account| account.id == id).pop();
        Ok(row.map(|(account, _)| account.into()))
    }

    async fn among(&self, ids: &[Uuid]) -> Result<Vec<Uuid>, AppError> {
        let rows = QueryBuilder::new(ACCOUNT)
            .push(" WHERE id = ANY($1)")
            .build_query_as::<Signed<AccountRow>>()
            .bind(ids)
            .fetch_all(self.db.writer())
            .await
            .map_err(AppError::internal)?;
        let rows = self.keys.signed_rows(rows).await?;
        let accounts = asked_for(rows, |account| ids.contains(&account.id));
        Ok(accounts.into_iter().map(|(row, _)| row.id).collect())
    }

    async fn ever_among(&self, ids: &[Uuid]) -> Result<Vec<Uuid>, AppError> {
        // By the id that a record concerns, and not by the resource's name:
        // that may begin with what the project was called before.
        let found: Vec<Uuid> = sqlx::query_scalar(
            "SELECT id FROM identity.service_accounts WHERE id = ANY($1) \
             UNION SELECT principal_id FROM identity.changes \
                 WHERE principal_id = ANY($1) AND action = $2",
        )
        .bind(ids)
        .bind(CREATE_SERVICE_ACCOUNT.name())
        .fetch_all(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        // Whatever else the database gives for them, as `asked_for` says.
        Ok(found.into_iter().filter(|id| ids.contains(id)).collect())
    }

    async fn list(&self, page: PageRequest) -> Result<Page<ServiceAccount>, AppError> {
        let select = || QueryBuilder::new(ACCOUNT);
        let every_one = |_: &AccountRow| true;
        let rows: Vec<AccountRow> = page_of_signed(
            &self.db,
            &self.keys,
            &page,
            "created_at",
            false,
            select,
            every_one,
        )
        .await?;
        let accounts = rows.into_iter().map(ServiceAccount::from).collect();
        Ok(page.page(accounts, sort_key))
    }

    async fn is_there(&self, id: Uuid) -> Result<bool, AppError> {
        let found: Option<Uuid> =
            sqlx::query_scalar("SELECT id FROM identity.service_accounts WHERE id = $1")
                .bind(id)
                .fetch_optional(self.db.writer())
                .await
                .map_err(AppError::internal)?;
        // Whatever else the database gives for it, as `asked_for` says.
        Ok(found == Some(id))
    }

    async fn checks_out(&self, id: Uuid) -> Result<bool, AppError> {
        let row = QueryBuilder::new(ACCOUNT)
            .push(" WHERE id = $1")
            .build_query_as::<Signed<AccountRow>>()
            .bind(id)
            .fetch_optional(self.db.writer())
            .await
            .map_err(AppError::internal)?;
        let opener = self.keys.to_read(row.iter().map(Signed::version)).await?;
        let Some(row) = row.filter(|row| opener.checks_out(row)) else {
            return Ok(false);
        };
        // The signature may be that of another one's row, as `asked_for` says.
        Ok(opener.signed(row)?.id == id)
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
        let hash = secret.hash().as_bytes().as_slice();
        let created_at = PgTimestamp::from(secret.created_at());
        let expires_at = PgTimestamp::from(secret.expires_at());
        let revoked_at = secret.revoked_at().map(PgTimestamp::from);
        let row = CLIENT_SECRETS.new_row(
            secret.id(),
            &[
                ("service_account_id", &secret.service_account_id()),
                ("token_hash", &hash),
                ("created_at", &created_at),
                ("expires_at", &expires_at),
                ("revoked_at", &revoked_at),
            ],
        )?;
        let signature = self.keys.to_write().await?.sign(&row)?;
        let mut tx = self.db.writer().begin().await.map_err(AppError::internal)?;
        // Locking the account makes inserts for it wait for each other, so
        // that each counts the secrets of the one before.
        let account = QueryBuilder::new(ACCOUNT)
            .push(" WHERE id = $1 FOR UPDATE")
            .build_query_as::<Signed<AccountRow>>()
            .bind(secret.service_account_id())
            .fetch_optional(&mut *tx)
            .await
            .map_err(AppError::internal)?;
        let account = self.keys.signed_rows_on(&mut tx, account).await?;
        let asked = secret.service_account_id();
        if asked_for(account, |account| account.id == asked).is_empty() {
            return Err(IdentityError::UnknownServiceAccount.into());
        }
        let working = QueryBuilder::new(SECRET)
            .push(" WHERE service_account_id = $1 AND revoked_at IS NULL AND expires_at > $2")
            .build_query_as::<Signed<SecretRow>>()
            .bind(secret.service_account_id())
            .bind(PgTimestamp::from(change.at))
            .fetch_all(&mut *tx)
            .await
            .map_err(AppError::internal)?;
        let working = self.keys.signed_rows_on(&mut tx, working).await?;
        let working = asked_for(working, |secret| secret.works_for(asked, change.at));
        if working.len() >= ClientSecret::MAX_WORKING {
            return Err(IdentityError::TooManyClientSecrets.into());
        }
        sqlx::query(
            "INSERT INTO identity.client_secrets \
                 (id, service_account_id, token_hash, created_at, expires_at, last_used_at, \
                  revoked_at, key_version, signature) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
        )
        .bind(secret.id())
        .bind(secret.service_account_id())
        .bind(hash)
        .bind(created_at)
        .bind(expires_at)
        .bind(secret.last_used_at().map(PgTimestamp::from))
        .bind(revoked_at)
        .bind(signature.version)
        .bind(signature.code)
        .execute(&mut *tx)
        .await
        .map_err(AppError::internal)?;
        record_change(&mut tx, CHANGES, change).await?;
        tx.commit().await.map_err(AppError::internal)
    }

    async fn find_by_hash(&self, hash: &TokenHash) -> Result<Option<ClientSecret>, AppError> {
        let row = QueryBuilder::new(SECRET)
            .push(" WHERE token_hash = $1")
            .build_query_as::<Signed<SecretRow>>()
            .bind(hash.as_bytes().as_slice())
            .fetch_optional(self.db.writer())
            .await
            .map_err(AppError::internal)?;
        let row = self.keys.signed_rows(row).await?;
        let row = asked_for(row, |secret| secret.token_hash == hash.as_bytes()).pop();
        row.map(|(secret, _)| secret.try_into()).transpose()
    }

    // From the writer: a service that rotates its secret lists them right
    // after it adds one.
    async fn list_working(
        &self,
        service_account_id: Uuid,
        now: Timestamp,
    ) -> Result<Vec<ClientSecret>, AppError> {
        let rows = QueryBuilder::new(SECRET)
            .push(
                " WHERE service_account_id = $1 AND revoked_at IS NULL AND expires_at > $2 \
                 ORDER BY created_at DESC, id DESC",
            )
            .build_query_as::<Signed<SecretRow>>()
            .bind(service_account_id)
            .bind(PgTimestamp::from(now))
            .fetch_all(self.db.writer())
            .await
            .map_err(AppError::internal)?;
        let rows = self.keys.signed_rows(rows).await?;
        let rows = asked_for(rows, |secret| secret.works_for(service_account_id, now));
        let secrets = rows.into_iter().map(|(secret, _)| secret.try_into());
        secrets.collect()
    }

    async fn revoke(
        &self,
        service_account_id: Uuid,
        secret_id: Uuid,
        change: &Change,
    ) -> Result<Revocation, AppError> {
        let key = self.keys.to_write().await?;
        let mut tx = self.db.writer().begin().await.map_err(AppError::internal)?;
        let secret = QueryBuilder::new(SECRET)
            .push(" WHERE id = $1 AND service_account_id = $2 FOR NO KEY UPDATE")
            .build_query_as::<Signed<SecretRow>>()
            .bind(secret_id)
            .bind(service_account_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(AppError::internal)?;
        let secret = self.keys.signed_rows_on(&mut tx, secret).await?;
        let secret = asked_for(secret, |secret| {
            (secret.id, secret.service_account_id) == (secret_id, service_account_id)
        });
        let Some((secret, row)) = secret.into_iter().next() else {
            return Ok(Revocation::Unknown);
        };
        if secret.revoked_at.is_some() {
            return Ok(Revocation::AlreadyRevoked);
        }
        set_time(
            &mut tx,
            &key,
            &CLIENT_SECRETS,
            "revoked_at",
            [row],
            change.at,
        )
        .await?;
        record_change(&mut tx, CHANGES, change).await?;
        tx.commit().await.map_err(AppError::internal)?;
        Ok(Revocation::Revoked)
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
