//! Finds rows by a value that is encrypted, and keeps such a value unique
//! (ADR 0184), by a fingerprint of it.
//!
//! While a key changes, the fingerprints of some rows are the old version's,
//! and those of others the new one's. Two rules make that no matter:
//!
//! 1. **Whoever writes a unique value takes a lock on it**, under each version
//!    whose rows count, and only then looks for it.
//! 2. **What looks for a value also reads which version is the newest**, in
//!    the same statement. An instance that does not know that one loads it,
//!    and looks again.
//!
//! Both are in [`ModuleKeys::find`] and [`ModuleKeys::claim`], which write the
//! statements themselves, so that no adapter can leave one out.

use std::{borrow::Cow, fmt, sync::Arc};

use kernel::AppError;
use sqlx::{PgConnection, Postgres, QueryBuilder, Row, Transaction, postgres::PgRow};
use tokio::time::Instant;
use uuid::Uuid;

use super::{
    EncryptedColumn, Replaced,
    cipher::{DataKey, Standing},
    keys::{KeysError, ModuleKeys, Opener, RowSealer, Sealer, Tie, Version, Versions},
    signed::bytes_of,
};
use crate::config::EncryptionMode;

/// How many rows one statement reads at most: their values are opened here.
const PAGE: usize = if cfg!(test) { 3 } else { 1_000 };

/// How often one look begins again since the key has changed meanwhile.
const TRIES: usize = 10;

/// When two values of a column are the same one, for who looks for a row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Same {
    /// To the letter: for a value that the domain has brought into one form
    /// already, such as an address in lower case.
    Exact,
    /// In any letter case. While `APP_ENCRYPTION` is `on`, that is as
    /// [`str::to_lowercase`] has it; and with `both` and `off`, where the value
    /// is readable, as Postgres's `lower()` does, by the database's
    /// `LC_CTYPE`. The two need not agree for each letter, such as `İ`, or a
    /// `Σ` at the end of a word; and with the `LC_CTYPE` `C`, they do for
    /// ASCII alone. So it is for what somebody looks for, and not for what one
    /// row alone may have ([`EncryptedColumn::unique_by`]).
    AnyCase,
}

impl Same {
    /// The form that all values have in common which are the same one.
    fn form(self, value: &str) -> Cow<'_, str> {
        match self {
            Self::Exact => Cow::Borrowed(value),
            Self::AnyCase => Cow::Owned(value.to_lowercase()),
        }
    }

    /// What Postgres compares, of `value`, a column or a parameter.
    pub(crate) fn in_sql(self, value: &str) -> String {
        match self {
            Self::Exact => value.to_owned(),
            Self::AnyCase => format!("lower({value})"),
        }
    }
}

/// The column beside an encrypted one that its rows are found by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Fingerprint {
    pub(crate) name: &'static str,
    pub(crate) same: Same,
    /// Whether one row alone may have a value.
    pub(crate) unique: bool,
}

impl Fingerprint {
    /// What it holds beside `value` of `column`, encrypted with `key`: a code
    /// that only this module's key makes, and for this column alone.
    pub(super) fn of(self, key: &DataKey, column: &EncryptedColumn, value: &str) -> Vec<u8> {
        key.fingerprints.sign(&[
            column.table.as_bytes(),
            column.name.as_bytes(),
            self.same.form(value).as_bytes(),
        ])
    }
}

/// A value to look for in a column.
struct Wanted<'v> {
    column: EncryptedColumn,
    replaced: Replaced,
    fingerprint: Fingerprint,
    value: &'v str,
}

/// A row that may hold what is looked for.
struct Candidate {
    id: Uuid,
    version: Option<i32>,
    sealed: Option<Vec<u8>>,
    /// What its readable column holds, where that counts.
    readable: Option<String>,
    /// Whether that is what is looked for, as Postgres compares the two.
    is_readable: bool,
    ties: Vec<(&'static str, Option<Vec<u8>>)>,
}

/// The rows that a look for a value found.
#[derive(Default)]
struct Found {
    /// Those that hold it.
    holding: Vec<Uuid>,
    /// Those that have its fingerprint, or hold it readable, and do not
    /// count: nothing shows that Bento wrote them so.
    passed_over: Vec<Uuid>,
}

/// That a row may take a unique value: no other row has it, and none gets it
/// before the transaction ends which [`ModuleKeys::claim`] was given.
pub struct Claimed {
    sealer: Sealer,
    column: EncryptedColumn,
    fingerprint: Fingerprint,
    row: Uuid,
    value: String,
    codes: Vec<Vec<u8>>,
    passed_over: Vec<Uuid>,
}

/// Shows no value.
impl fmt::Debug for Claimed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Claimed")
            .field("column", &self.column)
            .field("row", &self.row)
            .finish_non_exhaustive()
    }
}

impl Claimed {
    /// Encrypts the values of the row, the one that was claimed among them,
    /// with the key that the claim holds for.
    pub fn row(&self) -> RowSealer<'_> {
        self.sealer.claimed_row(self.row, self)
    }

    /// Takes the fingerprint of the value off each other row that has it and
    /// does not hold it, in the transaction `tx` that the value was claimed
    /// in, and names each in the log. Something other than Bento put it there,
    /// or changed the row since. Such a row is nobody's, and the claim passes
    /// over it, but the unique index does not: it refuses the value to
    /// whoever it is.
    ///
    /// So a write that a person answers for calls it, such as an operator's
    /// who has made sure whose the value is. One that anybody can ask for does
    /// not: whoever broke somebody's row, or knows that it is, would get the
    /// value of theirs. It leaves alone a value that is readable there.
    pub async fn free_the_value(&self, tx: &mut Transaction<'_, Postgres>) -> Result<(), AppError> {
        if self.passed_over.is_empty() {
            return Ok(());
        }
        let EncryptedColumn { table, id, .. } = self.column;
        let name = self.fingerprint.name;
        // Another in its place, by which nothing is found: a start stops where
        // a value has none.
        // ast-grep-ignore: no-formatted-sql (names from code)
        let mut freed = QueryBuilder::<Postgres>::new(format!(
            "UPDATE {table} SET {name} = sha256(gen_random_uuid()::text::bytea) \
             WHERE {id} = ANY($1) AND {name} = ANY($2) RETURNING {id}"
        ));
        let freed: Vec<Uuid> = freed
            .build_query_scalar()
            .bind(&self.passed_over)
            .bind(&self.codes)
            .fetch_all(&mut **tx)
            .await
            .map_err(AppError::internal)?;
        for row in freed {
            tracing::error!(
                table,
                %row,
                "a row had the fingerprint of a value that it does not hold, and that is another \
                 row's now: it was taken off"
            );
        }
        Ok(())
    }

    /// Whether `value` of `column` is what was claimed.
    pub(super) fn covers(&self, column: &EncryptedColumn, value: &str) -> bool {
        let same = self.fingerprint.same;
        self.column == *column && same.form(value) == same.form(&self.value)
    }
}

impl ModuleKeys {
    /// The ids of the rows whose `column` holds `value`, in their order, as
    /// they count now: mostly one, or none. It reads from the writer.
    ///
    /// ```
    /// # use kernel::AppError;
    /// # use platform::crypto::{EncryptedColumn, ModuleKeys, Same};
    /// # use sqlx::PgPool;
    /// const PHONE: EncryptedColumn =
    ///     EncryptedColumn::new("customers.customers", "encrypted_phone")
    ///         .in_place_of_nullable("phone")
    ///         .found_by("phone_fingerprint", Same::Exact);
    ///
    /// # async fn delete(keys: &ModuleKeys, pool: &PgPool, phone: &str) -> Result<(), AppError> {
    /// let ids = keys.find(&PHONE, phone).await?;
    /// sqlx::query("DELETE FROM customers.customers WHERE id = ANY($1)")
    ///     .bind(ids)
    /// #   .execute(pool)
    /// #   .await
    /// #   .map_err(AppError::internal)?;
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// A fingerprint is an index, and proves nothing: whoever can write to
    /// the database can put one that is there already on another row. So a
    /// row counts only if its value opens, and is the one that was asked for.
    ///
    /// Where nobody may learn from the time it takes whether a value is
    /// there, as a sign-in must hide who has an account, read the rows of
    /// `ids` also when there are none.
    ///
    /// A row may have changed by the time that you read it. This takes a
    /// connection of its own: do not wait for it in a transaction, or those
    /// that hold every connection could each wait for one more.
    pub async fn find(&self, column: &EncryptedColumn, value: &str) -> Result<Vec<Uuid>, AppError> {
        let wanted = self.wanted(column, value)?;
        // Before this takes a connection, which others could be waiting for.
        let versions = self.recent(None).await?;
        let conn = self.0.database.writer().acquire().await;
        let mut conn = conn.map_err(AppError::internal)?;
        let (found, _) = self.search(&mut conn, &wanted, versions, false).await?;
        conn.done().await.map_err(AppError::internal)?;
        Ok(found.holding)
    }

    /// Claims `value` of the unique `column` for the row `id`, which `tx` is
    /// about to write, new or not. `None` where another row has it.
    ///
    /// ```
    /// # use kernel::AppError;
    /// # use platform::crypto::{EncryptedColumn, ModuleKeys, Same};
    /// # use sqlx::PgPool;
    /// # use uuid::Uuid;
    /// const EMAIL: EncryptedColumn =
    ///     EncryptedColumn::new("customers.customers", "encrypted_email")
    ///         .in_place_of_nullable("email")
    ///         .unique_by("email_fingerprint", Same::Exact);
    ///
    /// # async fn insert(keys: &ModuleKeys, pool: &PgPool, id: Uuid, email: &str)
    /// #     -> Result<(), AppError> {
    /// let mut tx = pool.begin().await.map_err(AppError::internal)?;
    /// let Some(claimed) = keys.claim(&mut tx, &EMAIL, id, email).await? else {
    ///     return Err(AppError::conflict("customers.email_taken", "…"));
    /// };
    /// let row = claimed.row();
    /// let email = row.seal_in_place(&EMAIL, email)?;
    /// sqlx::query(
    ///     "INSERT INTO customers.customers \
    ///          (id, email, encrypted_email, email_fingerprint, key_version) \
    ///      VALUES ($1, $2, $3, $4, $5)",
    /// )
    /// .bind(id)
    /// .bind(email.readable)
    /// .bind(email.sealed)
    /// .bind(email.fingerprint)
    /// .bind(row.version())
    /// .execute(&mut *tx)
    /// .await
    /// .map_err(AppError::internal)?; // Or "taken", where it violates one of the unique indexes.
    /// tx.commit().await.map_err(AppError::internal)
    /// # }
    /// ```
    ///
    /// Every write of the column needs it, also of a value that the row has
    /// already, as where something else in it changes: a row is encrypted
    /// whole.
    ///
    /// Whoever else claims the value waits until `tx` ends, and then sees
    /// what it did, at `READ COMMITTED`, which the server makes sure of
    /// (ADR 0130). So keep `tx` short. Claim before you lock a row, and
    /// several values in one order, or two transactions could each wait for
    /// the other.
    pub async fn claim(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        column: &EncryptedColumn,
        id: Uuid,
        value: &str,
    ) -> Result<Option<Claimed>, AppError> {
        let wanted = self.wanted(column, value)?;
        if !wanted.fingerprint.unique {
            let column = column.full_name();
            return Err(KeysError::NotUnique { column }.into());
        }
        let versions = self.recent(Some(&mut **tx)).await?;
        let (found, versions) = self.search(tx, &wanted, versions, true).await?;
        if found.holding.iter().any(|other| *other != id) {
            return Ok(None);
        }
        let passed_over = found.passed_over.into_iter();
        Ok(Some(Claimed {
            codes: self.codes(&wanted, &versions)?,
            passed_over: passed_over.filter(|other| *other != id).collect(),
            // Not with a version that is newer still: the lock is on the
            // value under these.
            sealer: self.sealer(&versions)?,
            column: *column,
            fingerprint: wanted.fingerprint,
            row: id,
            value: value.to_owned(),
        }))
    }

    /// A code of `parts` that only this module's key makes, and that stays as
    /// it is when the key changes: for what others may guess, and rows are
    /// found by for a while, where nothing keeps the value itself, from which
    /// a [fingerprint](EncryptedColumn::found_by) would be made anew. `None`
    /// while `APP_ENCRYPTION` is `off`.
    ///
    /// ```
    /// # use kernel::AppError;
    /// # use platform::crypto::ModuleKeys;
    /// # async fn code(keys: &ModuleKeys, phone: &str) -> Result<(), AppError> {
    /// let code = keys.lasting_code(&[b"customers.calls", phone.as_bytes()]).await?;
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// The oldest version that opens makes it, whether that one still counts
    /// or not. So whoever has got hold of that version can check a guess, as
    /// long as the module has it, however often the key has changed since.
    /// Begin `parts` with the name of what holds the code. Ask for it before
    /// a transaction begins: it may take a connection of its own.
    pub async fn lasting_code(&self, parts: &[&[u8]]) -> Result<Option<[u8; 32]>, AppError> {
        if self.mode() == EncryptionMode::Off {
            return Ok(None);
        }
        let versions = self.recent(None).await?;
        let oldest = versions.found.values().find_map(|version| match version {
            Version::Open(_, key) => Some(key),
            Version::Locked { .. } => None,
        });
        let module = self.module();
        let key = oldest.ok_or(KeysError::NoVersion { module })?;
        let code = key.fingerprints.sign(parts);
        Ok(Some(*code.first_chunk().expect("a code has 32 bytes")))
    }

    fn wanted<'v>(
        &self,
        column: &EncryptedColumn,
        value: &'v str,
    ) -> Result<Wanted<'v>, KeysError> {
        self.encrypts(column)?;
        let (Some(replaced), Some(fingerprint)) = (column.replaces, column.fingerprint) else {
            let column = column.full_name();
            return Err(KeysError::NotFoundBy { column });
        };
        Ok(Wanted {
            column: *column,
            replaced,
            fingerprint,
            value,
        })
    }

    /// The rows that hold `wanted`, and the versions of the key under which
    /// they were looked for: all that there were as the last of them was
    /// read. Where `locks`, it takes the lock on `wanted` under each of them
    /// before it looks.
    async fn search(
        &self,
        conn: &mut PgConnection,
        wanted: &Wanted<'_>,
        mut versions: Arc<Versions>,
        locks: bool,
    ) -> Result<(Found, Arc<Versions>), AppError> {
        let mut found = Found::default();
        let mut after = None;
        let mut tries = 0;
        loop {
            let codes = self.codes(wanted, &versions)?;
            if locks {
                lock(conn, &codes).await?;
            }
            let (newest, candidates) = self.candidates(conn, wanted, &codes, after).await?;
            if newest > versions.last() {
                // The row may have this version's fingerprint already.
                tries += 1;
                if tries == TRIES {
                    let module = self.module();
                    return Err(KeysError::Restless { module }.into());
                }
                versions = self.read_since(Instant::now(), Some(&mut *conn)).await?;
                continue;
            }
            let all = candidates.len();
            after = candidates.last().map(|candidate| candidate.id);
            let opener = self.opener_of(&versions);
            for row in &candidates {
                match holds(row, wanted, &opener) {
                    Some(true) => found.holding.push(row.id),
                    Some(false) => found.passed_over.push(row.id),
                    None => {}
                }
            }
            if all < PAGE {
                return Ok((found, versions));
            }
        }
    }

    /// The fingerprints of `wanted` under each version of the key whose rows
    /// count, the oldest first. Fails where one of those does not open: the
    /// row could have its fingerprint, and would look as if it were not there.
    fn codes(&self, wanted: &Wanted<'_>, versions: &Versions) -> Result<Vec<Vec<u8>>, KeysError> {
        let mode = self.mode();
        let mut codes = Vec::new();
        for (number, version) in &versions.found {
            let (standing, key) = match version {
                Version::Open(standing, key) => (*standing, key),
                Version::Locked { retired: false } if mode != EncryptionMode::Off => {
                    return Err(self.locked(*number));
                }
                Version::Locked { .. } => continue,
            };
            if standing == Standing::Live || mode != EncryptionMode::On {
                let fingerprint = wanted.fingerprint;
                codes.push(fingerprint.of(key, &wanted.column, wanted.value));
            }
        }
        Ok(codes)
    }

    /// The next rows that may hold `wanted`, in the order of their ids, and
    /// the newest version that `data_keys` held as they were read: one
    /// statement reads both, so that no row can have a version that is not
    /// there yet.
    async fn candidates(
        &self,
        conn: &mut PgConnection,
        wanted: &Wanted<'_>,
        codes: &[Vec<u8>],
        after: Option<Uuid>,
    ) -> Result<(Option<i32>, Vec<Candidate>), AppError> {
        let module = self.module();
        let EncryptedColumn {
            table,
            id,
            name,
            ties,
            ..
        } = wanted.column;
        let fingerprint = format!("{} = ANY($1)", wanted.fingerprint.name);
        let Replaced { name: readable, .. } = wanted.replaced;
        let (readable, is_readable, may_hold_it, value) = match self.mode() {
            // Postgres does not get to see the value, nor does its log.
            EncryptionMode::On => ("NULL::text", "FALSE".to_owned(), fingerprint, None),
            mode => {
                let same = wanted.fingerprint.same;
                let has_one = wanted.replaced.holds_a_value();
                let is_it = format!(
                    "({has_one} AND {} = {})",
                    same.in_sql(readable),
                    same.in_sql("$2")
                );
                let may_hold_it = if mode == EncryptionMode::Off {
                    // What the readable column holds comes first.
                    format!("{is_it} OR ({fingerprint} AND NOT ({has_one}))")
                } else {
                    // Either counts. A row that has another value there is
                    // looked at too, and named.
                    format!("{is_it} OR {fingerprint}")
                };
                (readable, is_it, may_hold_it, Some(wanted.value))
            }
        };
        let further = match (after, value) {
            (None, _) => String::new(),
            (Some(_), None) => format!("AND {id} > $2"),
            (Some(_), Some(_)) => format!("AND {id} > $3"),
        };
        let ties_too: String = ties.iter().map(|tie| format!(", {tie}")).collect();
        // ast-grep-ignore: no-formatted-sql (names and conditions from code)
        let mut query = QueryBuilder::<Postgres>::new(format!(
            "SELECT keys.newest, found.* \
             FROM (SELECT max(version) AS newest FROM {module}.data_keys) AS keys \
             LEFT JOIN LATERAL ( \
                 SELECT {id}, key_version, {name}, {readable}, {is_readable}{ties_too} \
                 FROM {table} WHERE ({may_hold_it}) {further} \
                 ORDER BY {id} LIMIT {PAGE} \
             ) AS found ON TRUE"
        ));
        let mut query = query.build().bind(codes);
        if let Some(value) = value {
            query = query.bind(value);
        }
        if let Some(after) = after {
            query = query.bind(after);
        }
        let rows = query.fetch_all(conn).await.map_err(AppError::internal)?;
        let newest = match rows.first() {
            Some(row) => row.try_get(0).map_err(AppError::internal)?,
            None => None,
        };
        let candidates = rows
            .iter()
            .filter_map(|row| Candidate::read(row, ties).transpose())
            .collect::<sqlx::Result<_>>()
            .map_err(AppError::internal)?;
        Ok((newest, candidates))
    }
}

impl Candidate {
    /// `None` for the row that holds the newest version alone.
    fn read(row: &PgRow, ties: &'static [&'static str]) -> sqlx::Result<Option<Self>> {
        let Some(id) = row.try_get(1)? else {
            return Ok(None);
        };
        let ties = ties.iter().zip(6..);
        Ok(Some(Self {
            id,
            version: row.try_get(2)?,
            sealed: row.try_get(3)?,
            readable: row.try_get(4)?,
            is_readable: row.try_get(5)?,
            ties: ties
                .map(|(tie, index)| Ok((*tie, bytes_of(row, index)?)))
                .collect::<sqlx::Result<_>>()?,
        }))
    }
}

/// Whether `row` holds what is looked for, and not only its fingerprint.
/// `None` where nobody can tell, since the settings lack what opens it.
fn holds(row: &Candidate, wanted: &Wanted<'_>, opener: &Opener) -> Option<bool> {
    let Candidate { id, version, .. } = *row;
    let EncryptedColumn { table, .. } = wanted.column;
    let ties: Vec<Tie<'_>> = row
        .ties
        .iter()
        .map(|(name, value)| (*name, value.as_deref()))
        .collect();
    let opened = opener.row(id, version).tied_to(&ties).open_in_place(
        &wanted.column,
        row.sealed.as_deref(),
        row.readable.as_deref(),
    );
    let same = wanted.fingerprint.same;
    match opened {
        // Its text is the readable one then, which Postgres has compared.
        Ok(Some(_)) if row.is_readable => return Some(true),
        Ok(Some(value)) if same.form(&value) == same.form(wanted.value) => return Some(true),
        Ok(_) => {
            opener.refused(table, "changed");
            tracing::error!(
                table,
                row = %id,
                "a row was left out: it has the fingerprint of a value that it does not hold, \
                 which nothing in Bento wrote"
            );
        }
        Err(unopened) => {
            tracing::error!(
                error = &unopened as &dyn std::error::Error,
                table,
                row = %id,
                "a row was left out: nothing shows that Bento wrote what it holds"
            );
            if unopened.lacks_a_root_key() {
                return None;
            }
        }
    }
    Some(false)
}

/// Takes a lock on a value, by its fingerprints under each version of the
/// key, until the transaction of `conn` ends. Any two that write the value
/// have the newest version of one of them in common, whichever each has heard
/// of. Each takes them in the order of the versions, so that they never wait
/// for each other in a circle.
///
/// Postgres gets no value here, only a number that nobody makes without the
/// key.
async fn lock(conn: &mut PgConnection, codes: &[Vec<u8>]) -> Result<(), AppError> {
    let numbers: Vec<i64> = codes
        .iter()
        .map(|code| *code.first_chunk().expect("a code of 32 bytes has 8"))
        .map(i64::from_be_bytes)
        .collect();
    sqlx::query("SELECT pg_advisory_xact_lock(number) FROM UNNEST($1::bigint[]) AS number")
        .bind(numbers)
        .execute(conn)
        .await
        .map_err(AppError::internal)?;
    Ok(())
}

#[cfg(test)]
mod tests;
