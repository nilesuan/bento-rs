use async_trait::async_trait;
use kernel::{
    AppError, Change, ChangeFilter, CursorKey as _, Direction, Page, PageRequest, TimeAndId,
    TimeDelta, Timestamp,
};
use platform::{
    crypto::{EncryptedColumn, InPlace, KeysError, ModuleKeys, Opener, Same, Unopened},
    database::{Database, PgTimestamp, list_changes, push_page, record_change},
};
use sqlx::{FromRow as _, QueryBuilder, Row as _, postgres::types::PgInterval};
use users_domain::{
    ChangeLog, Corrected, Correction, Email, Erasure, Erasures, LastPass, StoredAddress, User,
    UserError, UserId, UserName, UserRepository,
};
use uuid::Uuid;

/// The module's records of changes (ADR 0049).
const CHANGES: &str = "users.changes";

/// Someone's address, which they are found by, and which one account has: to
/// the letter, since the domain brings each into lower case.
const EMAIL: EncryptedColumn = EncryptedColumn::new("users.users", "encrypted_email")
    .in_place_of_nullable("email")
    .unique_by("email_fingerprint", Same::Exact);

const NAME: EncryptedColumn =
    EncryptedColumn::new("users.users", "encrypted_name").in_place_of_nullable("name");

/// What the module encrypts (ADR 0184).
pub const ENCRYPTED: &[EncryptedColumn] = &[EMAIL, NAME];

/// The columns that a [`UserRow`] is read from. A macro, as the next, so
/// queries can `concat!` it and stay static strings, which sqlx requires.
macro_rules! user_columns {
    () => {
        "id, email, name, encrypted_email, encrypted_name, key_version, created_at"
    };
}

macro_rules! select_users {
    () => {
        concat!("SELECT ", user_columns!(), " FROM users.users")
    };
}

/// [`UserRepository`] backed by the `users.users` table, [`ChangeLog`] by
/// `users.changes`, and [`Erasures`] by `users.erasures`.
///
/// An address and a name are encrypted, each for the row that it is in, so
/// nobody without the module's key can give an account another address. A row
/// that does not open is broken, and is nobody's until it is corrected:
///
/// - nobody signs in by it: [`find_by_email`] does not find it, whatever of
///   it is broken, and answers as for an address that nobody has. Whoever
///   signs up with the address hears that it is taken all the same, but
///   where the address does not open, only until the module's key changes;
/// - [`find_by_id`] fails, rather than say that there is no such user, which
///   others would go by;
/// - [`list`] leaves it out, and reads others in its place, so that one row
///   does not take a page away from an admin.
///
/// The log names it. `users correct` puts it right, and an admin can delete
/// the user, which needs nothing of what the row holds.
///
/// A row counts for the id that it has. Whoever can create an operator in the
/// database chooses which rows a query finds, so each is compared with what
/// was asked for (ADR 0182).
///
/// Bento gives no account a time that [`Timestamp`] does not hold, such as
/// `infinity`, and no page could go on after one: the list does not even read
/// such a row, and [`find_by_id`] fails.
///
/// [`find_by_email`]: UserRepository::find_by_email
/// [`find_by_id`]: UserRepository::find_by_id
/// [`list`]: UserRepository::list
#[derive(Debug, Clone)]
pub struct PgUserRepository {
    db: Database,
    keys: ModuleKeys,
}

impl PgUserRepository {
    /// The users in `db`, whose addresses and names `keys` encrypt: the
    /// module's own, for the columns of [`ENCRYPTED`].
    pub fn new(db: impl Into<Database>, keys: ModuleKeys) -> Self {
        Self {
            db: db.into(),
            keys,
        }
    }

    /// The row with this id, and what opens it.
    async fn row(&self, id: UserId) -> Result<Option<(UserRow, Opener)>, AppError> {
        let row: Option<UserRow> = sqlx::query_as(concat!(select_users!(), " WHERE id = $1"))
            .bind(id.as_uuid())
            .fetch_optional(self.db.writer())
            .await
            .map_err(AppError::internal)?;
        let Some(row) = row else {
            return Ok(None);
        };
        let row = row.asked_for(&[id.as_uuid()])?;
        let keys = self.keys.to_read([row.address.key_version]).await?;
        Ok(Some((row, keys)))
    }

    /// Puts `correction` in the user's row, and saves `change`, the record of
    /// it, if there is one, in the same transaction. Returns what that left of
    /// the user, or `None` if there is none.
    ///
    /// Whoever writes one of the two encrypted values writes both, since a
    /// row has one version of the key: so a new name goes through here too.
    async fn put(
        &self,
        id: UserId,
        correction: &Correction,
        change: Option<&Change>,
    ) -> Result<Option<Corrected>, AppError> {
        loop {
            // The address is claimed for a new name too, and before the row
            // is locked: whoever claims an address may be waiting for it.
            let address = match correction {
                Correction::Email(email) => email.as_str().to_owned(),
                Correction::Name(_) => match self.row(id).await? {
                    Some((row, keys)) => row.address.open(&keys)?,
                    None => return Ok(None),
                },
            };
            let mut tx = self.db.writer().begin().await.map_err(AppError::internal)?;
            let claimed = self
                .keys
                .claim(&mut tx, &EMAIL, id.as_uuid(), &address)
                .await?
                .ok_or(UserError::EmailTaken)?;
            // Whoever corrects an address answers for whose it is, and a row
            // that has its fingerprint, and does not open, is nobody's.
            claimed.free_the_value(&mut tx).await?;
            let row: Option<UserRow> =
                sqlx::query_as(concat!(select_users!(), " WHERE id = $1 FOR UPDATE"))
                    .bind(id.as_uuid())
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(AppError::internal)?;
            let Some(row) = row else {
                return Ok(None);
            };
            let row = row.asked_for(&[id.as_uuid()])?;
            let version = row.address.key_version;
            let keys = self.keys.to_read_on(&mut tx, [version]).await?;
            let name = match correction {
                Correction::Name(name) => {
                    if row.address.open(&keys)? != address {
                        // Another correction was first: begin again.
                        continue;
                    }
                    Some(name.as_str().to_owned())
                }
                Correction::Email(_) => match row.open_name(&keys) {
                    // The settings lack what opens it: it is not lost.
                    Err(unopened) if unopened.lacks_a_root_key() => return Err(unopened.into()),
                    name => name.ok().flatten(),
                },
            };

            let seals = claimed.row();
            let email = seals.seal_in_place(&EMAIL, &address)?;
            let name = match &name {
                Some(name) => seals.seal_in_place(&NAME, name)?,
                // It does not count, whatever somebody did to it, so it is
                // left as it is, for whoever corrects it next, or finds out
                // what was done to it.
                None => InPlace {
                    readable: row.name.as_deref(),
                    sealed: row.encrypted_name,
                    fingerprint: None,
                    mark: None,
                },
            };
            let row: UserRow = sqlx::query_as(concat!(
                "UPDATE users.users \
                 SET email = $2, name = $3, encrypted_email = $4, encrypted_name = $5, \
                     email_fingerprint = $6, key_version = $7 \
                 WHERE id = $1 RETURNING ",
                user_columns!()
            ))
            .bind(id.as_uuid())
            .bind(email.readable)
            .bind(name.readable)
            .bind(email.sealed)
            .bind(name.sealed)
            .bind(email.fingerprint)
            .bind(seals.version())
            .fetch_one(&mut *tx)
            .await
            .map_err(taken_or_internal)?;
            if let Some(change) = change {
                record_change(&mut tx, CHANGES, change).await?;
            }
            // Read anew: a name that did not open may do so now, where all
            // that was wrong is the version that the row named.
            let version = row.address.key_version;
            let keys = self.keys.to_read_on(&mut tx, [version]).await?;
            let corrected = match row.name(&keys) {
                Ok(_) => Corrected::Whole,
                Err(_) => Corrected::NameUnreadable,
            };
            tx.commit().await.map_err(AppError::internal)?;
            return Ok(Some(corrected));
        }
    }
}

#[derive(sqlx::FromRow)]
struct UserRow {
    #[sqlx(flatten)]
    address: AddressRow,
    name: Option<String>,
    encrypted_name: Option<Vec<u8>>,
    #[sqlx(try_from = "PgTimestamp")]
    created_at: Timestamp,
}

/// Whose a row is, and what their address is read from.
#[derive(sqlx::FromRow)]
struct AddressRow {
    id: Uuid,
    email: Option<String>,
    encrypted_email: Option<Vec<u8>>,
    key_version: Option<i32>,
}

/// Why a row is no user, though one is there: Bento validates each on the way
/// in, and reads an address and a name as any release may have stored them.
#[derive(Debug, thiserror::Error)]
enum Broken {
    #[error(transparent)]
    Unopened(#[from] Unopened),
    #[error("users.users row {id} has an invalid {field}")]
    Invalid { id: Uuid, field: &'static str },
}

/// It is no caller's mistake.
impl From<Broken> for AppError {
    fn from(broken: Broken) -> Self {
        match broken {
            Broken::Unopened(unopened) => unopened.into(),
            invalid @ Broken::Invalid { .. } => Self::internal(invalid),
        }
    }
}

impl UserRow {
    /// This row, if its id is one of `ids`, which the query asked for.
    fn asked_for(self, ids: &[Uuid]) -> Result<Self, KeysError> {
        self.address.is_asked_for(ids).map(|()| self)
    }

    fn into_user(self, keys: &Opener) -> Result<User, Broken> {
        Ok(User::restore(
            UserId::from_uuid(self.address.id),
            self.address.email(keys)?,
            self.name(keys)?,
            self.created_at,
        ))
    }

    fn name(&self, keys: &Opener) -> Result<UserName, Broken> {
        let invalid = || self.address.invalid("name");
        let name = self.open_name(keys)?.ok_or_else(invalid)?;
        UserName::from_stored(&name).map_err(|_| invalid())
    }

    /// The name, as it is stored, if the row has any.
    fn open_name(&self, keys: &Opener) -> Result<Option<String>, Unopened> {
        keys.row(self.address.id, self.address.key_version)
            .open_in_place(&NAME, self.encrypted_name.as_deref(), self.name.as_deref())
    }
}

impl AddressRow {
    /// Fails unless its id is one of `ids`, which the query asked for.
    fn is_asked_for(&self, ids: &[Uuid]) -> Result<(), KeysError> {
        if ids.contains(&self.id) {
            return Ok(());
        }
        Err(ANOTHER_ROW)
    }

    fn email(&self, keys: &Opener) -> Result<Email, Broken> {
        Email::from_stored(&self.open(keys)?).map_err(|_| self.invalid("email"))
    }

    /// The address, as it is stored.
    fn open(&self, keys: &Opener) -> Result<String, Broken> {
        keys.row(self.id, self.key_version)
            .open_in_place(
                &EMAIL,
                self.encrypted_email.as_deref(),
                self.email.as_deref(),
            )?
            .ok_or_else(|| self.invalid("email"))
    }

    fn invalid(&self, field: &'static str) -> Broken {
        Broken::Invalid { id: self.id, field }
    }
}

#[async_trait]
impl UserRepository for PgUserRepository {
    async fn insert(&self, user: &User) -> Result<(), AppError> {
        let id = user.id().as_uuid();
        let address = user.email().as_str();
        let mut tx = self.db.writer().begin().await.map_err(AppError::internal)?;
        let claimed = self.keys.claim(&mut tx, &EMAIL, id, address).await?;
        let claimed = claimed.ok_or(UserError::EmailTaken)?;
        let row = claimed.row();
        let email = row.seal_in_place(&EMAIL, address)?;
        let name = row.seal_in_place(&NAME, user.name().as_str())?;
        sqlx::query(
            "INSERT INTO users.users (id, email, name, encrypted_email, encrypted_name, \
                                      email_fingerprint, key_version, created_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
        )
        .bind(id)
        .bind(email.readable)
        .bind(name.readable)
        .bind(email.sealed)
        .bind(name.sealed)
        .bind(email.fingerprint)
        .bind(row.version())
        .bind(PgTimestamp::from(user.created_at()))
        .execute(&mut *tx)
        .await
        .map_err(taken_or_internal)?;
        tx.commit().await.map_err(AppError::internal)
    }

    async fn find_by_id(&self, id: UserId) -> Result<Option<User>, AppError> {
        let Some((row, keys)) = self.row(id).await? else {
            return Ok(None);
        };
        Ok(Some(row.into_user(&keys)?))
    }

    // Neither the name nor the time, which may be one that Bento does not
    // hold: it is read of rows that somebody else wrote, too.
    async fn address_of(&self, id: UserId) -> Result<Option<StoredAddress>, AppError> {
        let row: Option<AddressRow> = sqlx::query_as(
            "SELECT id, email, encrypted_email, key_version FROM users.users WHERE id = $1",
        )
        .bind(id.as_uuid())
        .fetch_optional(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        let Some(row) = row else {
            return Ok(None);
        };
        row.is_asked_for(&[id.as_uuid()])?;
        let keys = self.keys.to_read([row.key_version]).await?;
        match row.email(&keys) {
            Ok(email) => Ok(Some(StoredAddress::Known(email))),
            // The settings lack what opens it: it is not lost.
            Err(Broken::Unopened(unopened)) if unopened.lacks_a_root_key() => Err(unopened.into()),
            Err(broken) => {
                tracing::error!(
                    error = &broken as &dyn std::error::Error,
                    user.id = %id,
                    "the address of a user cannot be read, since their row is broken"
                );
                Ok(Some(StoredAddress::Unreadable))
            }
        }
    }

    async fn among(&self, ids: &[UserId]) -> Result<Vec<UserId>, AppError> {
        let ids: Vec<Uuid> = ids.iter().map(|id| id.as_uuid()).collect();
        let users: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM users.users WHERE id = ANY($1)")
            .bind(&ids)
            .fetch_all(self.db.writer())
            .await
            .map_err(AppError::internal)?;
        if users.iter().any(|user| !ids.contains(user)) {
            return Err(ANOTHER_ROW.into());
        }
        Ok(users.into_iter().map(UserId::from_uuid).collect())
    }

    // Whether somebody has the address is not to be told from how long this
    // takes, or from an error (ADR 0146): it runs the same two statements for
    // an address that nobody has, and finds nobody where a row is broken.
    async fn find_by_email(&self, email: &Email) -> Result<Option<User>, AppError> {
        // One at most, unless somebody wrote to the table without Bento.
        let ids = self.keys.find(&EMAIL, email.as_str()).await?;
        let rows = sqlx::query(concat!(select_users!(), " WHERE id = ANY($1) ORDER BY id"))
            .bind(&ids)
            .fetch_all(self.db.writer())
            .await
            .map_err(AppError::internal)?;
        let mut users = Vec::new();
        for row in &rows {
            match UserRow::from_row(row) {
                Ok(row) => users.push(row.asked_for(&ids)?),
                Err(error) => not_found(row.try_get("id").ok(), &error),
            }
        }
        let versions = users.iter().map(|row| row.address.key_version);
        let keys = self.keys.to_read(versions).await?;
        for row in users {
            let id = row.address.id;
            match row.into_user(&keys) {
                // Unless it has another address by now.
                Ok(user) if user.email() == email => return Ok(Some(user)),
                Ok(_) => {}
                Err(Broken::Unopened(unopened)) if unopened.lacks_a_root_key() => {
                    return Err(unopened.into());
                }
                Err(broken) => not_found(Some(id), &broken),
            }
        }
        Ok(None)
    }

    // From the reader: a list may lag a moment behind the writes.
    async fn list(&self, page: PageRequest) -> Result<Page<User>, AppError> {
        let wanted = page.fetch() as usize;
        let mut users = Vec::new();
        let mut next = page.clone();
        loop {
            let mut query = QueryBuilder::new(concat!(
                select_users!(),
                " WHERE created_at > '-infinity' AND created_at < '10000-01-01 00:00:00+00'"
            ));
            push_page(&mut query, &next, ("created_at", "id"), true)?;
            let rows: Vec<UserRow> = query
                .build_query_as()
                .fetch_all(self.db.reader())
                .await
                .map_err(AppError::internal)?;
            let last = rows.last().filter(|_| rows.len() == wanted);
            let last = last.map(|row| TimeAndId::new(row.created_at, row.address.id).to_cursor());
            let versions = rows.iter().map(|row| row.address.key_version);
            let keys = self.keys.to_read(versions).await?;
            for row in rows {
                let id = row.address.id;
                match row.into_user(&keys) {
                    Ok(user) => users.push(user),
                    Err(broken) => tracing::error!(
                        error = &broken as &dyn std::error::Error,
                        user.id = %id,
                        "a user was left out of a list, since their row is broken: {} puts it \
                         right",
                        kernel::document!(
                            "docs/product/runbook.md#rb-12-find-someone-or-correct-their-address-or-name"
                        )
                    ),
                }
            }
            let Some(last) = last.filter(|_| users.len() < wanted) else {
                users.truncate(wanted);
                return Ok(page.page(users, sort_key));
            };
            next = match page.direction() {
                Direction::Forward => PageRequest::after(last, page.limit())?,
                Direction::Backward => PageRequest::before(last, page.limit())?,
            };
        }
    }

    async fn correct(
        &self,
        id: UserId,
        correction: &Correction,
        change: &Change,
    ) -> Result<Option<Corrected>, AppError> {
        self.put(id, correction, Some(change)).await
    }

    async fn delete(&self, id: UserId, change: &Change) -> Result<bool, AppError> {
        let mut tx = self.db.writer().begin().await.map_err(AppError::internal)?;
        let result = sqlx::query("DELETE FROM users.users WHERE id = $1")
            .bind(id.as_uuid())
            .execute(&mut *tx)
            .await
            .map_err(AppError::internal)?;
        let deleted = result.rows_affected() > 0;
        if deleted {
            record_change(&mut tx, CHANGES, change).await?;
        }
        tx.commit().await.map_err(AppError::internal)?;
        Ok(deleted)
    }
}

#[async_trait]
impl ChangeLog for PgUserRepository {
    async fn list(
        &self,
        filter: &ChangeFilter,
        page: PageRequest,
    ) -> Result<Page<Change>, AppError> {
        list_changes(self.db.reader(), CHANGES, filter, &page).await
    }
}

#[async_trait]
impl Erasures for PgUserRepository {
    async fn begin_erasure(
        &self,
        id: UserId,
        erasure: Uuid,
        at: Timestamp,
        pass: Option<Uuid>,
    ) -> Result<Uuid, AppError> {
        // On a conflict, the update locks the row and returns it, though a
        // deletion that began at once committed it after this statement
        // began, where DO NOTHING would return none. It leaves an erasure
        // that has not ended as it is, but for `pass`, which takes the place
        // of a latest last pass only once a first pass has succeeded, and
        // replaces one that has ended: each expression reads the row as it
        // was.
        let (begun,): (Uuid,) = sqlx::query_as(
            "INSERT INTO users.erasures (user_id, erasure_id, begun_at, latest_pass) \
             VALUES ($1, $2, $3, $4) \
             ON CONFLICT (user_id) DO UPDATE SET \
             erasure_id = CASE WHEN users.erasures.ended_at IS NULL \
             THEN users.erasures.erasure_id ELSE EXCLUDED.erasure_id END, \
             first_pass_done = users.erasures.first_pass_done \
             AND users.erasures.ended_at IS NULL, \
             latest_pass = CASE WHEN users.erasures.ended_at IS NOT NULL \
             THEN EXCLUDED.latest_pass \
             WHEN users.erasures.latest_pass IS NULL OR users.erasures.first_pass_done \
             THEN COALESCE(EXCLUDED.latest_pass, users.erasures.latest_pass) \
             ELSE users.erasures.latest_pass END, \
             begun_at = CASE WHEN users.erasures.ended_at IS NULL \
             THEN users.erasures.begun_at ELSE EXCLUDED.begun_at END, \
             ended_at = NULL \
             RETURNING erasure_id",
        )
        .bind(id.as_uuid())
        .bind(erasure)
        .bind(PgTimestamp::from(at))
        .bind(pass)
        .fetch_one(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        Ok(begun)
    }

    // From the writer: a pass that read a lagging copy could erase after
    // the erasure has ended.
    async fn erasure(&self, id: UserId) -> Result<Option<Erasure>, AppError> {
        let row: Option<(Uuid, bool, Option<Uuid>, bool)> = sqlx::query_as(
            "SELECT erasure_id, first_pass_done, latest_pass, ended_at IS NOT NULL \
             FROM users.erasures WHERE user_id = $1",
        )
        .bind(id.as_uuid())
        .fetch_optional(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        Ok(
            row.map(|(id, first_pass_done, latest_pass, ended)| Erasure {
                id,
                first_pass_done,
                latest_pass,
                ended,
            }),
        )
    }

    async fn set_latest_pass(
        &self,
        id: UserId,
        erasure: Uuid,
        pass: Uuid,
        first_pass_done: bool,
    ) -> Result<bool, AppError> {
        let set = sqlx::query(
            "UPDATE users.erasures \
             SET latest_pass = $3, first_pass_done = first_pass_done OR $4 \
             WHERE user_id = $1 AND erasure_id = $2 AND ended_at IS NULL",
        )
        .bind(id.as_uuid())
        .bind(erasure)
        .bind(pass)
        .bind(first_pass_done)
        .execute(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        Ok(set.rows_affected() > 0)
    }

    // The database's clock, which every instance shares, as the moment the
    // row ends: `clock_timestamp()`, not the statement's start, which a
    // wait for the row's lock would put earlier, and the id would be freed
    // sooner.
    async fn end_erasure(&self, id: UserId, pass: LastPass) -> Result<bool, AppError> {
        let query = match pass {
            LastPass::Named(pass) => sqlx::query(
                "UPDATE users.erasures SET ended_at = clock_timestamp() \
                 WHERE user_id = $1 AND ended_at IS NULL \
                 AND latest_pass = $2 AND first_pass_done",
            )
            .bind(id.as_uuid())
            .bind(pass),
            // Postgres holds no time before 4714 BC, and refuses one bound
            // to a query: no erasure began before it.
            LastPass::Unnamed(due) if !PgTimestamp::holds(due) => return Ok(false),
            LastPass::Unnamed(due) => sqlx::query(
                "UPDATE users.erasures SET ended_at = clock_timestamp() \
                 WHERE user_id = $1 AND ended_at IS NULL AND latest_pass IS NULL \
                 AND begun_at < $2",
            )
            .bind(id.as_uuid())
            .bind(PgTimestamp::from(due)),
        };
        let ended = query
            .execute(self.db.writer())
            .await
            .map_err(AppError::internal)?;
        Ok(ended.rows_affected() > 0)
    }

    // From the writer, by the database's clock: `now()`, the statement's
    // start, no later than when the row is read.
    async fn holds(&self, id: UserId, window: TimeDelta) -> Result<bool, AppError> {
        let (holds,): (bool,) = sqlx::query_as(
            "SELECT EXISTS (SELECT 1 FROM users.erasures WHERE user_id = $1 \
             AND (ended_at IS NULL OR now() - ended_at < $2))",
        )
        .bind(id.as_uuid())
        .bind(interval(window))
        .fetch_one(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        Ok(holds)
    }

    async fn forget_ended(&self, window: TimeDelta, limit: u32) -> Result<u64, AppError> {
        let forgotten = sqlx::query(
            "DELETE FROM users.erasures WHERE user_id IN ( \
             SELECT user_id FROM users.erasures \
             WHERE ended_at IS NOT NULL AND now() - ended_at >= $1 \
             LIMIT $2 FOR UPDATE SKIP LOCKED)",
        )
        .bind(interval(window))
        .bind(i64::from(limit))
        .execute(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        Ok(forgotten.rows_affected())
    }
}

/// The database gave a row for another id than it was asked for.
const ANOTHER_ROW: KeysError = KeysError::AnotherRow {
    table: "users.users",
};

/// Logs that whoever looked for the address of the user `id` was told that
/// nobody has it, since their row is broken.
fn not_found(id: Option<Uuid>, error: &(dyn std::error::Error + 'static)) {
    tracing::error!(
        error,
        user.id = id.map(tracing::field::display),
        "a user was not found by their address, since their row is broken: {} puts it right",
        kernel::document!(
            "docs/product/runbook.md#rb-12-find-someone-or-correct-their-address-or-name"
        )
    );
}

/// `window` as an interval, in microseconds, as Postgres keeps one: the
/// longest it holds past an `i64` of them. A difference of two times is
/// compared with it, so that no time is moved past the years Postgres
/// holds.
fn interval(window: TimeDelta) -> PgInterval {
    PgInterval {
        months: 0,
        days: 0,
        microseconds: window.num_microseconds().unwrap_or(i64::MAX),
    }
}

/// A user's place in the list: when they registered, then their id.
pub(crate) fn sort_key(user: &User) -> TimeAndId {
    // To the microsecond, as Postgres keeps it, so that in memory the list
    // is in the same order, with the same cursors.
    TimeAndId::new(user.created_at().trunc_subsecs(6), user.id().as_uuid())
}

/// What a write of a user's row failed with. Of its unique columns, all but
/// the id hold the address: another user has it, whom the claim could not see
/// yet, such as one that an earlier release signs up at this moment.
fn taken_or_internal(err: sqlx::Error) -> AppError {
    let violated = err
        .as_database_error()
        .filter(|db| db.is_unique_violation())
        .map(|db| db.constraint().unwrap_or_default());
    match violated {
        Some(constraint) if constraint != "users_pkey" => UserError::EmailTaken.into(),
        _ => AppError::internal(err),
    }
}
