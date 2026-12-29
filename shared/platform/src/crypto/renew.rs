//! Changes a module's key (ADR 0181): makes a new version, goes over the rows
//! that an older one encrypted or signed, and retires a version once nothing
//! needs it.
//!
//! Every process may do any of it at any time, beside others that do the
//! same, and beside those that read and write the rows. So nothing here goes
//! by what this process alone knows, and whatever it leaves half done, the
//! next one goes on with.

use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error as _,
    fmt, slice,
    sync::Arc,
    time::Duration,
};

use kernel::{AppError, Change, ChangeFilter, Page, PageRequest, Timestamp};
use sqlx::{PgConnection, Postgres, QueryBuilder, Row, postgres::PgRow};
use tokio::time::Instant;
use uuid::Uuid;

use super::{
    EncryptedColumn, Protected, SignedList, SignedTable, Unopened, Why,
    cipher::Standing,
    keys::{
        BEGIN_CHANGE, KeysError, ModuleKeys, NONE, Opener, RowOpener, Sealer, Tie, Version, code_of,
    },
    signed::bytes_of,
};
use crate::{
    config::EncryptionMode,
    database::{PgTimestamp, list_changes_in},
};

/// How many rows one transaction writes at most.
const BATCH: usize = 500;

/// About how many bytes of values one transaction reads and writes, unless
/// one row has more: they are all in memory at once.
const BATCH_BYTES: i64 = 8 * 1024 * 1024;

/// Begins a look for the rows to go over, which holds up nobody.
const BEGIN_LOOK: &str = "BEGIN READ ONLY; \
     SET LOCAL statement_timeout = '30s'; \
     SET LOCAL idle_in_transaction_session_timeout = '5s'";

/// How long a look, or a batch, may take from here, the wait for a
/// connection included: longer than Postgres gives their statements, whose
/// own errors say what is wrong. It ends the wait for a connection that a
/// failover left silent.
const ANSWERS_WITHIN: Duration = Duration::from_secs(40);

/// How long an operator's command waits, each time a little longer, before
/// it tries again what failed. A worker does not wait: it comes back in a
/// minute.
const PAUSES: [Duration; 3] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
];

/// How long an operator's command waits in all for the rows of a table that
/// others hold, as while they send the email of one.
const WAITS_FOR: Duration = Duration::from_secs(2 * 60);

/// How long no row may have used a version before it is retired: by the
/// database's clock, whichever instance looked, and by the clock of the
/// instance that retires it, which has to have looked all that time. So
/// neither a clock that jumps nor somebody who changes `unused_since` makes
/// it sooner. Whoever writes with the version still does so for half an hour
/// at most after there is a newer one.
const UNUSED_FOR: Duration = Duration::from_secs(60 * 60);

/// How long a worker rests after it went over rows that it may not touch, and
/// over no other: they are still there the next minute.
const RESTS_FOR: Duration = Duration::from_secs(10 * 60);

/// How many rows that were left out are named. The others are counted.
const NAMED: usize = 1_000;

/// Who goes over the rows, and so which of them count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum By {
    /// An operator's command. While `APP_ENCRYPTION` is `both`, it takes
    /// every row as it counts then, since the operator has looked at them.
    Operator,
    /// A worker, which nobody asked: it takes only what the module wrote.
    Worker,
}

/// What going over a module's rows did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Renewed {
    /// How many rows were written anew.
    pub rows: u64,
    /// The rows that were left as they are, up to a thousand of them.
    pub left: Vec<LeftOut>,
    /// How many more were left.
    pub more_left: u64,
    /// The versions that the rows were on before.
    from: BTreeSet<i32>,
}

impl Renewed {
    /// How many rows were left as they are.
    pub fn left_out(&self) -> u64 {
        u64::try_from(self.left.len()).unwrap_or(u64::MAX) + self.more_left
    }

    fn leave(&mut self, left: LeftOut) {
        if self.left.len() < NAMED {
            self.left.push(left);
        } else {
            self.more_left += 1;
        }
    }
}

/// A row that was left as it is. It says where it is and why, and holds
/// nothing of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftOut {
    pub table: &'static str,
    pub row: Uuid,
    why: String,
}

impl LeftOut {
    fn new(table: &'static str, row: Uuid, why: impl fmt::Display) -> Self {
        let why = why.to_string();
        Self { table, row, why }
    }
}

/// Which row it is, and why it was left.
impl fmt::Display for LeftOut {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.why)
    }
}

/// A module's key, for an operator: `bento keys list`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyStatus {
    /// Each version, the newest first, with those that rows name and
    /// `data_keys` does not hold.
    pub versions: Vec<VersionStatus>,
    /// How many rows hold something that no version encrypted or signed.
    pub without: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionStatus {
    pub version: i32,
    pub standing: VersionStanding,
    /// `None` for one that `data_keys` does not hold.
    pub made_at: Option<Timestamp>,
    /// How many rows name it.
    pub rows: u64,
    /// The root key that locks it. `None` where none in the settings does.
    pub root_key: Option<RootKey>,
}

/// How a version of a key stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VersionStanding {
    /// It encrypts and signs.
    Newest,
    /// It counts, and rows may still need it: since when none does, if so.
    Older { unused_since: Option<Timestamp> },
    /// What needs it does not count while `APP_ENCRYPTION` is `on`.
    Retired { at: Option<Timestamp> },
    /// No root key in the settings opens it, so how it stands is not known.
    Locked,
    /// Rows name it, and `data_keys` does not hold it.
    Missing,
}

/// A root key, as the settings name it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RootKey {
    /// `APP_ENCRYPTION_KEY`.
    Current,
    /// The one with this number in `APP_ENCRYPTION_PREVIOUS_KEYS`.
    Previous(usize),
}

impl RootKey {
    fn numbered(previous: usize) -> Self {
        match previous {
            0 => Self::Current,
            number => Self::Previous(number),
        }
    }
}

/// What locking a module's versions with the current root key did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Relocked {
    /// Those that a previous root key locked before.
    pub anew: Vec<i32>,
    /// Those that the current one had locked already.
    pub already: Vec<i32>,
    /// Those that no root key in the settings opens.
    pub unopened: Vec<i32>,
}

/// What a worker remembers of the last time that it went over the rows.
#[derive(Debug, Default)]
pub(super) struct Tending {
    /// Since when it has found no row that needs the version, each time that
    /// it looked.
    unused: BTreeMap<i32, Instant>,
    /// Until when it rests, unless there is a version newer than this one.
    rests: Option<(i32, Instant)>,
}

/// A version as `data_keys` holds it.
#[derive(sqlx::FromRow)]
struct Kept {
    version: i32,
    locked_key: Vec<u8>,
    #[sqlx(try_from = "PgTimestamp")]
    created_at: Timestamp,
    unused_since: Option<PgTimestamp>,
    retired_at: Option<PgTimestamp>,
}

/// A table whose rows a module's key encrypts, or signs.
enum Table {
    Encrypted(EncryptedTable),
    Signed(SignedTable),
}

/// The encrypted columns of one table.
struct EncryptedTable {
    name: &'static str,
    id: &'static str,
    columns: Vec<EncryptedColumn>,
}

/// A row of an [`EncryptedTable`], as it was read.
struct StoredValues {
    id: Uuid,
    version: Option<i32>,
    /// For each column what it holds, and the readable one that it takes the
    /// place of: nothing, where it takes none.
    values: Vec<(Option<Vec<u8>>, String)>,
    ties: Vec<(&'static str, Option<Vec<u8>>)>,
}

/// Which rows of a part of a table to look at.
enum Rows<'i> {
    After(Option<Uuid>),
    With(&'i [Uuid]),
}

/// What to do about a row that somebody else holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Held {
    /// Pass it over. So two that go over the rows share them, and neither
    /// holds up those that work with one.
    Skip,
    /// Wait for it, for as long as a statement may take. Only for one row at
    /// a time, or two that wait for each other's would never end.
    Wait,
}

impl Held {
    fn lock(self) -> &'static str {
        match self {
            Self::Skip => "FOR NO KEY UPDATE SKIP LOCKED",
            Self::Wait => "FOR NO KEY UPDATE",
        }
    }
}

/// What a transaction did to the rows that it was given.
#[derive(Default)]
struct Batch {
    /// The rows that it got to. Others hold the rest, or nothing is to do for
    /// them any more.
    seen: BTreeSet<Uuid>,
    /// The version that each row was on that it wrote anew.
    from: Vec<Option<i32>>,
    left: Vec<LeftOut>,
}

/// The tables of the lists of `protected`.
fn tables(protected: &Protected) -> Vec<Table> {
    let mut encrypted: Vec<EncryptedTable> = Vec::new();
    for column in protected.encrypted {
        match encrypted
            .iter_mut()
            .find(|table| table.name == column.table)
        {
            Some(table) => table.columns.push(*column),
            None => encrypted.push(EncryptedTable {
                name: column.table,
                id: column.id,
                columns: vec![*column],
            }),
        }
    }
    let signed = protected.signed.iter().copied().map(Table::Signed);
    encrypted
        .into_iter()
        .map(Table::Encrypted)
        .chain(signed)
        .collect()
}

/// `conditions` with `word` between them, in brackets.
fn joined(conditions: impl IntoIterator<Item = String>, word: &str) -> String {
    let conditions: Vec<String> = conditions.into_iter().collect();
    format!("({})", conditions.join(word))
}

impl Table {
    fn name(&self) -> &'static str {
        match self {
            Self::Encrypted(table) => table.name,
            Self::Signed(table) => table.name,
        }
    }

    fn id(&self) -> &'static str {
        match self {
            Self::Encrypted(table) => table.id,
            Self::Signed(_) => "id",
        }
    }

    /// The rows to go over, in parts that have none in common, each of which
    /// an index finds. `older` are the versions before `newest` that count.
    fn parts(&self, by: By, mode: EncryptionMode, newest: i32, older: &[i32]) -> Vec<String> {
        let mut parts = Vec::new();
        let is_older = match by {
            By::Operator => vec![format!("key_version > 0 AND key_version < {newest}")],
            By::Worker if older.is_empty() => Vec::new(),
            By::Worker => {
                let older: Vec<String> = older.iter().map(i32::to_string).collect();
                vec![format!("key_version IN ({})", older.join(", "))]
            }
        };
        match (self, by, mode) {
            // From now on its values are readable, and its rows not signed.
            (_, _, EncryptionMode::Off) => parts.push("key_version > 0".to_owned()),
            // Every row counts.
            (Self::Signed(_), By::Operator, EncryptionMode::Both) => {
                parts.push("TRUE".to_owned());
            }
            (Self::Signed(_), By::Operator, EncryptionMode::On) => {
                parts.extend(is_older);
                parts.push(NONE.to_owned());
            }
            (Self::Signed(_), By::Worker, _) => parts.extend(is_older),
            (Self::Encrypted(table), by, mode) => {
                parts.extend(is_older);
                let readable = table.readable();
                let holds_a_text =
                    joined(readable.iter().map(|name| format!("{name} <> ''")), " OR ");
                if !readable.is_empty() {
                    // One that `on` finds beside its encrypted value was left
                    // by `both`.
                    match (by, mode) {
                        (By::Operator, _) => parts.push(format!(
                            "({NONE} OR key_version = {newest}) AND {holds_a_text}"
                        )),
                        (By::Worker, EncryptionMode::On) => {
                            parts.push(format!("key_version = {newest} AND {holds_a_text}"));
                        }
                        (By::Worker, _) => {}
                    }
                }
                let others = table
                    .columns
                    .iter()
                    .filter(|column| column.replaces.is_none());
                let others: Vec<String> = others
                    .map(|column| format!("{} IS NOT NULL", column.name))
                    .collect();
                if by == By::Operator && !others.is_empty() {
                    let mut part = format!("{NONE} AND {}", joined(others, " OR "));
                    if !readable.is_empty() {
                        part.push_str(&format!(" AND NOT {holds_a_text}"));
                    }
                    parts.push(part);
                }
            }
        }
        parts
    }

    /// The rows that hold something which no version encrypted or signed.
    fn without_a_version(&self) -> String {
        match self {
            Self::Signed(_) => NONE.to_owned(),
            Self::Encrypted(table) => joined(
                table.columns.iter().map(|column| {
                    let name = column.name;
                    match column.replaces {
                        Some(readable) => {
                            format!("({readable} <> '' AND ({name} IS NULL OR {NONE}))")
                        }
                        None => format!("({name} IS NOT NULL AND {NONE})"),
                    }
                }),
                " OR ",
            ),
        }
    }

    /// About how many bytes a row's values have.
    fn size(&self) -> String {
        match self {
            Self::Signed(_) => "0::bigint".to_owned(),
            Self::Encrypted(table) => {
                let names = table.columns.iter().map(|column| column.name);
                let sizes = names
                    .chain(table.readable())
                    .map(|name| format!("coalesce(octet_length({name})::bigint, 0)"));
                joined(sizes, " + ")
            }
        }
    }
}

impl EncryptedTable {
    /// The readable columns that encrypted ones take the place of.
    fn readable(&self) -> Vec<&'static str> {
        let columns = self.columns.iter();
        columns.filter_map(|column| column.replaces).collect()
    }

    /// The columns that values are tied to, each once.
    fn ties(&self) -> BTreeSet<&'static str> {
        let columns = self.columns.iter();
        columns.flat_map(|column| column.ties).copied().collect()
    }

    /// Reads the rows with the ids bound as `$1` for which `condition` holds,
    /// in the order of their ids.
    fn select(&self, condition: &str, lock: &str) -> QueryBuilder<Postgres> {
        let (name, id) = (self.name, self.id);
        let mut selected = vec![id, "key_version"];
        for column in &self.columns {
            selected.extend([column.name, column.replaces.unwrap_or("''::text")]);
        }
        selected.extend(self.ties());
        // ast-grep-ignore: no-formatted-sql (every name is from code)
        QueryBuilder::new(format!(
            "SELECT {} FROM {name} WHERE {id} = ANY($1) AND ({condition}) ORDER BY {id} {lock}",
            selected.join(", ")
        ))
    }

    fn read(&self, row: &PgRow) -> sqlx::Result<StoredValues> {
        let mut index = 0;
        let mut next = || {
            index += 1;
            index - 1
        };
        Ok(StoredValues {
            id: row.try_get(next())?,
            version: row.try_get(next())?,
            values: self
                .columns
                .iter()
                .map(|_| Ok((row.try_get(next())?, row.try_get(next())?)))
                .collect::<sqlx::Result<_>>()?,
            ties: self
                .ties()
                .into_iter()
                .map(|tie| Ok((tie, bytes_of(row, next())?)))
                .collect::<sqlx::Result<_>>()?,
        })
    }

    /// What the columns of `stored` are to hold: its values encrypted with
    /// the key of `sealer`, or readable while `APP_ENCRYPTION` is `off`.
    /// `None` if they do already, and what stands in the way if one of the
    /// values does not count: then the whole row stays as it is.
    fn anew(
        &self,
        stored: &StoredValues,
        opener: &Opener,
        sealer: &Sealer,
        by: By,
    ) -> Result<Result<Option<StoredValues>, Unopened>, AppError> {
        let ties: Vec<Tie<'_>> = stored
            .ties
            .iter()
            .map(|(name, value)| (*name, value.as_deref()))
            .collect();
        let held = opener.row(stored.id, stored.version).tied_to(&ties);
        let row = sealer.row(stored.id).tied_to(&ties);
        let mut values = Vec::new();
        let mut is_done = stored.version == Some(row.version());
        for (column, (sealed, readable)) in self.columns.iter().zip(&stored.values) {
            let sealed = sealed.as_deref();
            let value = match value(&held, column, sealed, readable, opener.mode, by) {
                Ok(value) => value,
                Err(unopened) => return Ok(Err(unopened)),
            };
            let Some(value) = value else {
                values.push((None, String::new()));
                continue;
            };
            let anew = if column.replaces.is_some() {
                let value = str::from_utf8(&value).map_err(AppError::internal)?;
                let anew = row.seal_in_place(column, value)?;
                (anew.sealed, anew.readable.to_owned())
            } else {
                (Some(row.seal(column, &value)?), String::new())
            };
            let opens =
                sealed.is_some_and(|sealed| held.open(column, sealed).as_ref() == Ok(&value));
            is_done = is_done && opens && *readable == anew.1;
            values.push(anew);
        }
        Ok(Ok((!is_done).then(|| StoredValues {
            id: stored.id,
            version: Some(row.version()),
            values,
            ties: Vec::new(),
        })))
    }

    /// Saves what the columns of `rows` are to hold, as `mode` has it.
    async fn save(
        &self,
        conn: &mut PgConnection,
        rows: &[StoredValues],
        mode: EncryptionMode,
    ) -> sqlx::Result<()> {
        if rows.is_empty() {
            return Ok(());
        }
        let (mut set, mut given, mut made) = (
            vec!["key_version = made.key_version".to_owned()],
            vec!["$1::uuid[]".to_owned(), "$2::integer[]".to_owned()],
            vec!["id".to_owned(), "key_version".to_owned()],
        );
        for column in &self.columns {
            let number = given.len() + 1;
            set.push(format!("{} = made.v{number}", column.name));
            if let Some(mark) = column.mark {
                // A row that holds no value looks as one from before.
                set.push(format!(
                    "{} = CASE WHEN made.v{number} IS NULL THEN '{}' ELSE '{}' END",
                    mark.column,
                    mark.readable,
                    mark.of(mode)
                ));
            }
            given.push(format!("${number}::bytea[]"));
            made.push(format!("v{number}"));
            if let Some(readable) = column.replaces {
                let number = number + 1;
                set.push(format!("{readable} = made.v{number}"));
                given.push(format!("${number}::text[]"));
                made.push(format!("v{number}"));
            }
        }
        // ast-grep-ignore: no-formatted-sql (every name is from code)
        let mut update = QueryBuilder::<Postgres>::new(format!(
            "UPDATE {} AS stored SET {} FROM UNNEST({}) AS made ({}) WHERE stored.{} = made.id",
            self.name,
            set.join(", "),
            given.join(", "),
            made.join(", "),
            self.id
        ));
        let mut update = update
            .build()
            .bind(rows.iter().map(|row| row.id).collect::<Vec<_>>())
            .bind(rows.iter().map(|row| row.version).collect::<Vec<_>>());
        for (index, column) in self.columns.iter().enumerate() {
            let values = || rows.iter().filter_map(|row| row.values.get(index));
            let sealed: Vec<Option<Vec<u8>>> = values().map(|(sealed, _)| sealed.clone()).collect();
            update = update.bind(sealed);
            if column.replaces.is_some() {
                let readable: Vec<String> = values().map(|(_, text)| text.clone()).collect();
                update = update.bind(readable);
            }
        }
        update.execute(conn).await?;
        Ok(())
    }
}

/// The value of `column`, as it counts for `by`, or `None` where it holds
/// none.
fn value(
    held: &RowOpener<'_>,
    column: &EncryptedColumn,
    sealed: Option<&[u8]>,
    readable: &str,
    mode: EncryptionMode,
    by: By,
) -> Result<Option<Vec<u8>>, Unopened> {
    if column.replaces.is_none() {
        return sealed.map(|sealed| held.open(column, sealed)).transpose();
    }
    if by == By::Operator && mode != EncryptionMode::On {
        let text = held.open_in_place(column, sealed, readable)?;
        return Ok(text.map(String::into_bytes));
    }
    let Some(sealed) = sealed else {
        let text = held.open_in_place(column, None, readable)?;
        // Without an encrypted value beside it, nothing shows who wrote it.
        return match text {
            Some(text) if !text.is_empty() => Err(held.unopened(column, Why::Readable)),
            _ => Ok(None),
        };
    };
    let text = held.open_text(column, sealed)?;
    // Somebody wrote it after the encrypted one, as an earlier release does
    // that knows of no other. Which of them is right, only a person can say:
    // `on` goes by the encrypted one, but emptying the other would lose it.
    if !readable.is_empty() && readable != text {
        return Err(held.unopened(column, Why::Differs));
    }
    Ok(Some(text.into_bytes()))
}

/// Why Postgres refuses to write a row, such as for a check of its table or
/// one of its triggers: its code, and the constraint. Another try ends the
/// same, and other rows may well be fine. `None` for any other error.
///
/// Nothing else of what Postgres says is told: it may quote the row.
fn refusal(error: &AppError) -> Option<String> {
    let mut cause = error.source();
    while let Some(error) = cause {
        let error_of_sqlx = error
            .downcast_ref::<sqlx::Error>()
            .or_else(|| Some(&**error.downcast_ref::<Arc<sqlx::Error>>()?));
        if let Some(error) = error_of_sqlx {
            let code = code_of(error)?;
            // A value that it does not take, a constraint, an error that a
            // trigger raises, and a limit, as on what an index holds.
            let of_a_row = ["22", "23", "P0", "54"];
            if !of_a_row.iter().any(|class| code.starts_with(class)) {
                return None;
            }
            let constraint = error.as_database_error()?.constraint();
            let constraint = constraint.map(|name| format!(", for {name}"));
            let constraint = constraint.unwrap_or_default();
            return Some(format!("Postgres refuses it ({code}{constraint})"));
        }
        cause = error.source();
    }
    None
}

/// Does `call`, and for an operator tries again what failed, since a
/// connection that broke, or a statement that waited for too long, says
/// nothing of the rest. A row that Postgres refuses to write fails at once.
async fn persist<T, F>(by: By, call: impl Fn() -> F) -> Result<T, AppError>
where
    F: Future<Output = Result<T, AppError>>,
{
    let mut pauses = match by {
        By::Operator => PAUSES.iter(),
        By::Worker => [].iter(),
    };
    loop {
        let error = match tokio::time::timeout(ANSWERS_WITHIN, call()).await {
            Ok(Ok(done)) => return Ok(done),
            Ok(Err(error)) => error,
            Err(_) => AppError::internal(format!(
                "the database did not answer within {ANSWERS_WITHIN:?}"
            )),
        };
        if refusal(&error).is_some() {
            return Err(error);
        }
        let Some(pause) = pauses.next() else {
            return Err(error);
        };
        tracing::warn!(
            error = error.source().unwrap_or(&error),
            details = ?error,
            "going over a module's rows failed, and is tried again"
        );
        tokio::time::sleep(*pause).await;
    }
}

/// Lets the database rest for as long as it has just worked, within limits.
async fn rest(began: Instant) {
    let pause = began
        .elapsed()
        .clamp(Duration::from_millis(5), Duration::from_secs(1));
    tokio::time::sleep(pause).await;
}

impl ModuleKeys {
    /// Goes on only while this program knows all that the module's key
    /// encrypts and signs ([`check_history`](Self::check_history)).
    async fn check_tables(&self) -> Result<(), KeysError> {
        let mut tx = self.begin(BEGIN_LOOK).await?;
        self.check_history(&mut tx).await?;
        tx.commit().await.map_err(|error| self.failed(error))
    }

    /// Makes a new version of the module's key, which encrypts and signs from
    /// now on, records it in the module's table of changes, and returns its
    /// number: other instances write with it within a minute. `None` while
    /// `APP_ENCRYPTION` is `off`, which writes with none.
    ///
    /// Fails, and makes none, where [`start`](Self::start) would not start
    /// either because a version in use does not open, or is lost; and where a
    /// newer release has changed the module's tables
    /// ([`with_migrations`](Self::with_migrations)).
    pub async fn new_version(&self) -> Result<Option<i32>, AppError> {
        if self.mode() == EncryptionMode::Off {
            return Ok(None);
        }
        self.check_tables().await?;
        let versions = self.read_whole().await?;
        self.check_changes().await?;
        let number = self.next_number(&versions)?;
        // Where another command has made it in this moment, it is as new.
        self.make(number).await?;
        // Under this command's root key, or one that it knows.
        self.read_whole().await?;
        Ok(Some(number))
    }

    /// Goes over every row of the module, for an operator, and writes anew
    /// what the newest version of its key has not encrypted or signed.
    /// `renewed` says what it did, also where it fails half way: another run
    /// goes on from there.
    ///
    /// - While `APP_ENCRYPTION` is `on`, what does not count is left as it
    ///   is. It also empties the readable columns that `both` filled.
    /// - While it is `both`, every row counts, and is encrypted or signed as
    ///   it is, whoever wrote it. So look first at what is there.
    /// - While it is `off`, values are written readable, and signatures taken
    ///   away.
    ///
    /// Rows that are written meanwhile, by instances that do not know the
    /// newest version yet, are left to the workers ([`tend`](Self::tend)).
    pub async fn renew(&self, renewed: &mut Renewed) -> Result<(), AppError> {
        self.check_tables().await?;
        let versions = self.read_whole().await?;
        let newest = match versions.newest() {
            Some((newest, _)) => newest,
            None if self.mode() == EncryptionMode::Off => 0,
            None => {
                let module = self.0.module;
                return Err(KeysError::NoVersion { module }.into());
            }
        };
        self.go_over(By::Operator, newest, &[], &|| false, renewed)
            .await
    }

    /// What a worker does each minute: it writes anew the rows that an older
    /// version of the key still encrypts or signs, as after a change of the
    /// key, and retires each older version once no row has needed it for an
    /// hour. There is next to nothing to do when nothing changed: an index
    /// says so.
    ///
    /// It takes only what the module wrote itself, whatever `APP_ENCRYPTION`
    /// is, and does nothing while that is `off`, or once a newer release has
    /// changed the module's tables: that one's workers do it. It ends early,
    /// between two batches, once `stop` says so.
    pub async fn tend(&self, stop: &(dyn Fn() -> bool + Sync)) -> Result<Renewed, AppError> {
        let mut renewed = Renewed::default();
        let mode = self.mode();
        if mode == EncryptionMode::Off {
            return Ok(renewed);
        }
        let mut tending = self.0.tending.lock().await;
        // What the database holds now, so that a version which another
        // instance or a command has just made counts at once.
        let versions = self.read_since(Instant::now(), None).await?;
        let module = self.0.module;
        let (newest, _) = versions.newest().ok_or(KeysError::NoVersion { module })?;
        if tending
            .rests
            .is_some_and(|(before, until)| before == newest && Instant::now() < until)
        {
            return Ok(renewed);
        }
        tending.rests = None;
        match self.check_tables().await {
            Ok(()) => {}
            Err(KeysError::NewerTables { .. }) => {
                tracing::info!(
                    module,
                    "a newer release has changed this module's tables: its workers go over the \
                     rows after a change of the module's key, and these do not"
                );
                tending.rests = Some((newest, Instant::now() + RESTS_FOR));
                return Ok(renewed);
            }
            Err(error) => {
                tending.rests = Some((newest, Instant::now() + RESTS_FOR));
                return Err(error.into());
            }
        }
        let older: Vec<i32> = versions
            .found
            .iter()
            .filter(|(_, version)| matches!(version, Version::Open(Standing::Live, _)))
            .map(|(number, _)| *number)
            .filter(|number| *number < newest)
            .collect();
        tending.unused.retain(|version, _| older.contains(version));

        self.go_over(By::Worker, newest, &older, stop, &mut renewed)
            .await?;
        if renewed.rows > 0 {
            tracing::info!(
                module,
                version = newest,
                rows = renewed.rows,
                "encrypted or signed rows anew with the newest version of the module's key"
            );
        }
        if let Some(first) = renewed.left.first() {
            tracing::error!(
                module,
                rows = renewed.left_out(),
                table = first.table,
                row = %first.row,
                error = %first,
                "rows keep an older version of the module's key, each for a reason of its own: \
                 this is the first. `keys rotate` names them all"
            );
            if renewed.rows == 0 {
                tending.rests = Some((newest, Instant::now() + RESTS_FOR));
            }
        }
        for version in older {
            let is_used = if renewed.from.contains(&version) {
                Some(true)
            } else {
                self.is_used(version, stop).await?
            };
            let Some(is_used) = is_used else {
                break;
            };
            self.retire(version, is_used, &mut tending.unused).await?;
        }
        Ok(renewed)
    }

    async fn go_over(
        &self,
        by: By,
        newest: i32,
        older: &[i32],
        stop: &(dyn Fn() -> bool + Sync),
        renewed: &mut Renewed,
    ) -> Result<(), AppError> {
        for table in tables(&self.0.protected) {
            if let (Table::Signed(table), By::Operator) = (&table, by) {
                self.missing_rows(table, renewed).await?;
            }
            for part in table.parts(by, self.mode(), newest, older) {
                let mut passed_over = Vec::new();
                let mut after = None;
                loop {
                    if stop() {
                        return Ok(());
                    }
                    let began = Instant::now();
                    let (ids, more) =
                        persist(by, || self.look(&table, &part, Rows::After(after))).await?;
                    if ids.is_empty() {
                        break;
                    }
                    let batch = self.batch_or_each(&table, &part, &ids, by).await?;
                    passed_over.extend(ids.iter().filter(|id| !batch.seen.contains(id)));
                    renewed.add(batch);
                    after = ids.last().copied();
                    if !more {
                        break;
                    }
                    rest(began).await;
                }
                if by == By::Operator {
                    self.wait_for(&table, &part, passed_over, renewed).await?;
                }
            }
        }
        Ok(())
    }

    /// Goes over the rows `held` of `part` that others held as their turn
    /// came, once they are done with them.
    async fn wait_for(
        &self,
        table: &Table,
        part: &str,
        mut held: Vec<Uuid>,
        renewed: &mut Renewed,
    ) -> Result<(), AppError> {
        let by = By::Operator;
        let began = Instant::now();
        loop {
            for ids in std::mem::take(&mut held).chunks(BATCH) {
                // Without those that were deleted, or that others have
                // written anew.
                let (ids, _) = persist(by, || self.look(table, part, Rows::With(ids))).await?;
                let batch = self.batch_or_each(table, part, &ids, by).await?;
                held.extend(ids.iter().filter(|id| !batch.seen.contains(id)));
                renewed.add(batch);
            }
            let Some(first) = held.first().copied() else {
                return Ok(());
            };
            if began.elapsed() > WAITS_FOR {
                break;
            }
            // One that many write to, one after the other, is never free as
            // somebody looks: it takes a place in the line.
            match self.batch(table, part, &[first], by, Held::Wait).await {
                Ok(batch) => {
                    held.retain(|id| !batch.seen.contains(id));
                    renewed.add(batch);
                }
                // The next look at them all, which gives each its own.
                Err(error) => tracing::debug!(
                    error = error.source().unwrap_or(&error),
                    "waiting for a row that another transaction holds"
                ),
            }
        }
        let name = table.name();
        // They take what the module wrote, and a second run makes another
        // version, and goes over all of the rows again.
        let later = match self.mode() {
            EncryptionMode::On => "the workers write it anew once it is free",
            EncryptionMode::Both => {
                "the workers write it anew once it is free, if the module has encrypted or \
                 signed it before. If not, run this again"
            }
            EncryptionMode::Off => "run this again",
        };
        for id in held {
            let why = format!(
                "the row {id} of {name} was locked by other transactions all the while: {later}"
            );
            renewed.leave(LeftOut::new(name, id, why));
        }
        Ok(())
    }

    /// The ids of the next `rows` of `part` of `table`, in their order, and
    /// whether more may follow.
    async fn look(
        &self,
        table: &Table,
        part: &str,
        rows: Rows<'_>,
    ) -> Result<(Vec<Uuid>, bool), AppError> {
        let (name, id, size) = (table.name(), table.id(), table.size());
        let which = match rows {
            Rows::After(None) => String::new(),
            Rows::After(Some(_)) => format!("AND {id} > $1"),
            Rows::With(_) => format!("AND {id} = ANY($1)"),
        };
        // ast-grep-ignore: no-formatted-sql (names and conditions from code)
        let mut query = QueryBuilder::<Postgres>::new(format!(
            "SELECT {id}, {size} FROM {name} WHERE ({part}) {which} ORDER BY {id} LIMIT {BATCH}"
        ));
        let query = query.build_query_as::<(Uuid, i64)>();
        let query = match rows {
            Rows::After(None) => query,
            Rows::After(Some(after)) => query.bind(after),
            Rows::With(ids) => query.bind(ids),
        };
        let mut tx = self.begin(BEGIN_LOOK).await?;
        let found = query.fetch_all(&mut *tx).await;
        let found = found.map_err(|error| self.failed(error))?;
        tx.commit().await.map_err(|error| self.failed(error))?;
        let all = found.len();
        // Each batch in turn takes those that this one leaves; where the ids
        // are given, all of them are for one.
        let limit = match rows {
            Rows::After(_) => BATCH_BYTES,
            Rows::With(_) => i64::MAX,
        };
        let mut bytes: i64 = 0;
        let mut ids = Vec::new();
        for (id, size) in found {
            bytes = bytes.saturating_add(size);
            if bytes > limit && !ids.is_empty() {
                break;
            }
            ids.push(id);
        }
        let more = ids.len() < all || all == BATCH;
        Ok((ids, more))
    }

    /// Does as [`batch`](Self::batch) with the rows that nobody holds. Where
    /// Postgres refuses to write one of them, it gives each a transaction of
    /// its own, and leaves out only what is refused then: a row that cannot
    /// be written would otherwise hold up all of those after it, for good.
    async fn batch_or_each(
        &self,
        table: &Table,
        part: &str,
        ids: &[Uuid],
        by: By,
    ) -> Result<Batch, AppError> {
        let batch = persist(by, || self.batch(table, part, ids, by, Held::Skip)).await;
        match batch {
            Err(error) if refusal(&error).is_some() => {}
            batch => return batch,
        }
        let mut all = Batch::default();
        for id in ids {
            let only = slice::from_ref(id);
            let one = persist(by, || self.batch(table, part, only, by, Held::Skip)).await;
            let one = match one {
                Ok(one) => one,
                Err(error) => match refusal(&error) {
                    Some(refusal) => {
                        let name = table.name();
                        let why = format!("the row {id} of {name} cannot be written: {refusal}");
                        Batch {
                            seen: BTreeSet::from([*id]),
                            left: vec![LeftOut::new(name, *id, why)],
                            ..Batch::default()
                        }
                    }
                    None => return Err(error),
                },
            };
            all.seen.extend(one.seen);
            all.from.extend(one.from);
            all.left.extend(one.left);
        }
        Ok(all)
    }

    /// Writes anew what it may of the rows `ids`, which were in `part` of
    /// `table` a moment ago, in one transaction.
    async fn batch(
        &self,
        table: &Table,
        part: &str,
        ids: &[Uuid],
        by: By,
        held: Held,
    ) -> Result<Batch, AppError> {
        // For each batch, since there may be a newer version by now, and
        // before the transaction, which holds a connection already.
        self.recent(None).await?;
        let mut tx = self.begin(BEGIN_CHANGE).await?;
        let batch = match table {
            Table::Encrypted(table) => {
                let mut query = table.select(part, held.lock());
                let rows = query.build().bind(ids).fetch_all(&mut *tx).await;
                let rows = rows.map_err(|error| self.failed(error))?;
                self.check_history(&mut tx).await?;
                self.encrypt_anew(&mut tx, table, &rows, by).await?
            }
            Table::Signed(table) => {
                // ast-grep-ignore: no-formatted-sql (names and conditions from code)
                let mut lock = QueryBuilder::<Postgres>::new(format!(
                    "SELECT id FROM {} WHERE id = ANY($1) AND ({part}) ORDER BY id {}",
                    table.name,
                    held.lock()
                ));
                let lock = lock.build_query_scalar().bind(ids);
                let locked: Vec<Uuid> = lock
                    .fetch_all(&mut *tx)
                    .await
                    .map_err(|error| self.failed(error))?;
                self.check_history(&mut tx).await?;
                self.sign_anew(&mut tx, table, &locked, by).await?
            }
        };
        tx.commit().await.map_err(|error| self.failed(error))?;
        Ok(batch)
    }

    async fn encrypt_anew(
        &self,
        conn: &mut PgConnection,
        table: &EncryptedTable,
        rows: &[PgRow],
        by: By,
    ) -> Result<Batch, AppError> {
        let rows = rows.iter().map(|row| table.read(row));
        let rows: Vec<StoredValues> = rows
            .collect::<sqlx::Result<_>>()
            .map_err(AppError::internal)?;
        let versions = rows.iter().map(|row| row.version);
        let (opener, sealer) = self.to_renew_on(conn, versions).await?;
        let mut batch = Batch::default();
        let mut anew = Vec::new();
        for row in &rows {
            batch.seen.insert(row.id);
            match table.anew(row, &opener, &sealer, by)? {
                Ok(None) => {}
                Ok(Some(values)) => {
                    batch.from.push(row.version);
                    anew.push(values);
                }
                Err(unopened) => {
                    let left = LeftOut::new(table.name, row.id, unopened);
                    batch.left.push(left);
                }
            }
        }
        let saved = table.save(conn, &anew, opener.mode).await;
        saved.map_err(|error| self.failed(error))?;
        Ok(batch)
    }

    async fn sign_anew(
        &self,
        conn: &mut PgConnection,
        table: &SignedTable,
        locked: &[Uuid],
        by: By,
    ) -> Result<Batch, AppError> {
        // As `ModuleKeys::lock` does: whoever changes a list holds the lock
        // of the row that it belongs to, so that this sees all of the change
        // or nothing.
        let rows = table
            .select()
            .build()
            .bind(locked)
            .fetch_all(&mut *conn)
            .await;
        let rows = rows.map_err(|error| self.failed(error))?;
        let mut batch = Batch::default();
        let mut stored = Vec::new();
        for row in &rows {
            stored.push(table.read(row).map_err(AppError::internal)?);
        }
        let versions = stored.iter().map(|row| row.version());
        let (opener, sealer) = self.to_renew_on(conn, versions).await?;
        let as_it_is = self.mode() == EncryptionMode::Off
            || (self.mode() == EncryptionMode::Both && by == By::Operator);
        let mut anew = Vec::new();
        for row in stored {
            let version = row.version();
            batch.seen.insert(row.id());
            if version == Some(sealer.version()) && opener.fits(&row) {
                continue;
            }
            match opener.to_sign_anew(row, as_it_is) {
                Ok(row) => {
                    batch.from.push(version);
                    anew.push(row);
                }
                Err(unsigned) => {
                    let left = LeftOut::new(table.name, unsigned.row, &unsigned);
                    batch.left.push(left);
                }
            }
        }
        sealer.save_signatures(conn, table, &anew).await?;
        Ok(batch)
    }

    /// For a table whose rows hold only their lists, the rows that are
    /// missing: a list was there before the table was. While `APP_ENCRYPTION`
    /// is `both`, what is on such a list counts, and this makes its row. While
    /// it is `on`, that does not count, and is left out.
    async fn missing_rows(
        &self,
        table: &SignedTable,
        renewed: &mut Renewed,
    ) -> Result<(), AppError> {
        let by = By::Operator;
        if self.mode() == EncryptionMode::Off {
            return Ok(());
        }
        for list in table.lists_alone() {
            let mut after = None;
            loop {
                let began = Instant::now();
                let owners = persist(by, || self.owners(table, list, after)).await?;
                let Some(last) = owners.last().copied() else {
                    break;
                };
                if self.mode() == EncryptionMode::Both {
                    persist(by, || self.make_rows(table, &owners)).await?;
                } else {
                    for owner in owners {
                        let why = format!(
                            "{owner} has something in {} and no row in {}, which would sign it",
                            list.table, table.name
                        );
                        renewed.leave(LeftOut::new(table.name, owner, why));
                    }
                }
                after = Some(last);
                rest(began).await;
            }
        }
        Ok(())
    }

    /// Makes a row in `table` for each of `owners` that has none.
    async fn make_rows(&self, table: &SignedTable, owners: &[Uuid]) -> Result<(), AppError> {
        let mut tx = self.begin(BEGIN_CHANGE).await?;
        // ast-grep-ignore: no-formatted-sql (the name is from code)
        let mut insert = QueryBuilder::<Postgres>::new(format!(
            "INSERT INTO {} (id) SELECT made.id FROM UNNEST($1::uuid[]) AS made (id) \
             ORDER BY made.id ON CONFLICT DO NOTHING",
            table.name
        ));
        let made = insert.build().bind(owners).execute(&mut *tx).await;
        made.map_err(|error| self.failed(error))?;
        tx.commit().await.map_err(|error| self.failed(error))?;
        Ok(())
    }

    /// The next of those who have something on `list`, and no row in `table`,
    /// in the order of their ids.
    async fn owners(
        &self,
        table: &SignedTable,
        list: &SignedList,
        after: Option<Uuid>,
    ) -> Result<Vec<Uuid>, AppError> {
        let SignedList {
            table: of, owner, ..
        } = list;
        let has_none = list.has_no_owner(table);
        let which = after.map_or_else(String::new, |_| format!("AND list.{owner} > $1"));
        // ast-grep-ignore: no-formatted-sql (every name is from code)
        let mut query = QueryBuilder::<Postgres>::new(format!(
            "SELECT DISTINCT list.{owner} FROM {of} AS list WHERE {has_none} {which} \
             ORDER BY list.{owner} LIMIT {BATCH}"
        ));
        let mut query = query.build_query_scalar();
        if let Some(after) = after {
            query = query.bind(after);
        }
        let mut tx = self.begin(BEGIN_LOOK).await?;
        let found = query.fetch_all(&mut *tx).await;
        let found = found.map_err(|error| self.failed(error))?;
        tx.commit().await.map_err(|error| self.failed(error))?;
        Ok(found)
    }

    /// Whether a row needs `version`: one with a value that it opens, or that
    /// it signed. Rows that nothing opens do not count, whoever put them
    /// there: they would keep a version from being retired for ever. `None`
    /// if it was told to stop before it knew.
    async fn is_used(
        &self,
        version: i32,
        stop: &(dyn Fn() -> bool + Sync),
    ) -> Result<Option<bool>, AppError> {
        let by = By::Worker;
        let part = format!("key_version = {version}");
        for table in tables(&self.0.protected) {
            let mut after = None;
            loop {
                if stop() {
                    return Ok(None);
                }
                let began = Instant::now();
                let (ids, more) =
                    persist(by, || self.look(&table, &part, Rows::After(after))).await?;
                if ids.is_empty() {
                    break;
                }
                if persist(by, || self.opens_one(&table, &part, &ids)).await? {
                    return Ok(Some(true));
                }
                after = ids.last().copied();
                if !more {
                    break;
                }
                rest(began).await;
            }
        }
        Ok(Some(false))
    }

    /// Whether a value of the rows `ids` opens that are still in `part` of
    /// `table`, or one of them is as its signature says.
    async fn opens_one(&self, table: &Table, part: &str, ids: &[Uuid]) -> Result<bool, AppError> {
        let mut tx = self.begin(BEGIN_LOOK).await?;
        let found = match table {
            Table::Encrypted(table) => {
                let mut query = table.select(part, "");
                let rows = query.build().bind(ids).fetch_all(&mut *tx).await;
                let rows = rows.map_err(|error| self.failed(error))?;
                let rows = rows.iter().map(|row| table.read(row));
                let rows: Vec<StoredValues> = rows
                    .collect::<sqlx::Result<_>>()
                    .map_err(AppError::internal)?;
                let versions = rows.iter().map(|row| row.version);
                let (opener, _) = self.to_renew_on(&mut tx, versions).await?;
                rows.iter().any(|row| table.opens_any(row, &opener))
            }
            Table::Signed(table) => {
                let rows = table.select().build().bind(ids).fetch_all(&mut *tx).await;
                let rows = rows.map_err(|error| self.failed(error))?;
                let rows = rows.iter().map(|row| table.read(row));
                let rows: Vec<_> = rows
                    .collect::<sqlx::Result<_>>()
                    .map_err(AppError::internal)?;
                let versions = rows.iter().map(|row| row.version());
                let (opener, _) = self.to_renew_on(&mut tx, versions).await?;
                rows.iter().any(|row| opener.fits(row))
            }
        };
        tx.commit().await.map_err(|error| self.failed(error))?;
        Ok(found)
    }

    /// Retires `version`, an older one, once no row has needed it for an hour.
    /// `is_used` says whether this instance has just found one that does, and
    /// `unused` remembers since when it has found none.
    async fn retire(
        &self,
        version: i32,
        is_used: bool,
        unused: &mut BTreeMap<i32, Instant>,
    ) -> Result<(), AppError> {
        let module = self.0.module;
        if is_used {
            unused.remove(&version);
            self.note(
                version,
                "unused_since = NULL WHERE version = $1 AND unused_since IS NOT NULL",
            )
            .await?;
            return Ok(());
        }
        let since = *unused.entry(version).or_insert_with(Instant::now);
        self.note(
            version,
            "unused_since = now() WHERE version = $1 AND unused_since IS NULL",
        )
        .await?;
        if since.elapsed() < UNUSED_FOR {
            return Ok(());
        }
        let Some(kept) = self
            .kept()
            .await?
            .into_iter()
            .find(|kept| kept.version == version)
        else {
            return Ok(());
        };
        let root = self.0.encryption.root.as_deref();
        let Some(root) = root else {
            return Ok(());
        };
        let Some(unlocked) = root.open(module, version, &kept.locked_key) else {
            return Err(self.locked(version).into());
        };
        // Another instance was faster.
        if unlocked.standing == Standing::Retired {
            return Ok(());
        }
        let retired = root.restand(module, version, Standing::Retired, &unlocked);
        let mut tx = self.begin(BEGIN_CHANGE).await?;
        // A newer release may have rows that need it in a table of its own.
        self.check_history(&mut tx).await?;
        // Only while all of it still holds: nobody has locked it anew, or
        // found a row that needs it, since this instance looked, and there is
        // a newer one to write with.
        // ast-grep-ignore: no-formatted-sql (`module` is a name from code)
        let mut update = QueryBuilder::<Postgres>::new(format!(
            "UPDATE {module}.data_keys AS old SET locked_key = $2, retired_at = now() \
             WHERE version = $1 AND locked_key = $3 \
               AND unused_since <= now() - make_interval(secs => $4) \
               AND EXISTS (SELECT 1 FROM {module}.data_keys AS newer \
                           WHERE newer.version > old.version AND newer.retired_at IS NULL)"
        ));
        let update = update
            .build()
            .bind(version)
            .bind(retired)
            .bind(kept.locked_key)
            .bind(UNUSED_FOR.as_secs_f64())
            .execute(&mut *tx)
            .await;
        let updated = update.map_err(|error| self.failed(error))?.rows_affected();
        tx.commit().await.map_err(|error| self.failed(error))?;
        if updated == 1 {
            unused.remove(&version);
            tracing::info!(
                module,
                version,
                "retired a version of the module's key, which no row has needed for an hour"
            );
            self.read_since(Instant::now(), None).await?;
        }
        Ok(())
    }

    /// Notes something of `version` in `data_keys`: what `set` says, which is
    /// from code.
    async fn note(&self, version: i32, set: &str) -> Result<(), KeysError> {
        let module = self.0.module;
        let mut tx = self.begin(BEGIN_CHANGE).await?;
        // ast-grep-ignore: no-formatted-sql (names and conditions from code)
        let mut set = QueryBuilder::<Postgres>::new(format!("UPDATE {module}.data_keys SET {set}"));
        let updated = set.build().bind(version).execute(&mut *tx).await;
        updated.map_err(|error| self.failed(error))?;
        tx.commit().await.map_err(|error| self.failed(error))
    }

    /// Every version, as `data_keys` holds it now, the newest first.
    async fn kept(&self) -> Result<Vec<Kept>, KeysError> {
        let module = self.0.module;
        // ast-grep-ignore: no-formatted-sql (`module` is a name from code)
        let mut query = QueryBuilder::<Postgres>::new(format!(
            "SELECT version, locked_key, created_at, unused_since, retired_at \
             FROM {module}.data_keys ORDER BY version DESC"
        ));
        let mut tx = self.begin(BEGIN_LOOK).await?;
        let kept = query.build_query_as().fetch_all(&mut *tx).await;
        let kept = kept.map_err(|error| self.failed(error))?;
        tx.commit().await.map_err(|error| self.failed(error))?;
        Ok(kept)
    }

    /// Locks every version of the module's key with the current root key,
    /// those that were retired as well, each as it stands, and writes no row
    /// of data. Those that a previous root key in the settings opens, that
    /// is: the others stay as they are, and `relocked` names them.
    pub async fn relock(&self) -> Result<Relocked, KeysError> {
        let module = self.0.module;
        let mut relocked = Relocked::default();
        for Kept { version, .. } in self.kept().await? {
            let versions = match self.relock_one(version).await? {
                None => &mut relocked.unopened,
                Some(RootKey::Current) => &mut relocked.already,
                Some(RootKey::Previous(_)) => {
                    tracing::info!(
                        module,
                        version,
                        "locked a version with the current root key"
                    );
                    &mut relocked.anew
                }
            };
            versions.push(version);
        }
        Ok(relocked)
    }

    /// Locks one version with the current root key, and returns the root key
    /// that locked it before, if one in the settings did.
    async fn relock_one(&self, version: i32) -> Result<Option<RootKey>, KeysError> {
        let module = self.0.module;
        let Some(root) = self.0.encryption.root.as_deref() else {
            return Ok(None);
        };
        loop {
            let kept = self.kept().await?;
            let Some(kept) = kept.into_iter().find(|kept| kept.version == version) else {
                return Ok(None);
            };
            let Some(unlocked) = root.open(module, version, &kept.locked_key) else {
                return Ok(None);
            };
            if unlocked.previous == 0 {
                return Ok(Some(RootKey::Current));
            }
            let locked = root.lock(module, version, unlocked.standing, &unlocked.secret);
            let mut tx = self.begin(BEGIN_CHANGE).await?;
            // ast-grep-ignore: no-formatted-sql (`module` is a name from code)
            let mut update = QueryBuilder::<Postgres>::new(format!(
                "UPDATE {module}.data_keys SET locked_key = $2 \
                 WHERE version = $1 AND locked_key = $3"
            ));
            let updated = update
                .build()
                .bind(version)
                .bind(locked)
                .bind(kept.locked_key)
                .execute(&mut *tx)
                .await;
            let updated = updated.map_err(|error| self.failed(error))?.rows_affected();
            tx.commit().await.map_err(|error| self.failed(error))?;
            // Otherwise somebody locked it since it was read, or a worker
            // retired it: look at it again.
            if updated == 1 {
                return Ok(Some(RootKey::Previous(unlocked.previous)));
            }
        }
    }

    /// The previous root keys in the settings that still lock a version of
    /// the module's key, by their number in the list.
    pub async fn previous_root_keys(&self) -> Result<BTreeSet<usize>, KeysError> {
        let kept = self.kept().await?;
        let locks = kept.iter().filter_map(|kept| match self.root_key(kept) {
            Some((RootKey::Previous(number), _)) => Some(number),
            _ => None,
        });
        Ok(locks.collect())
    }

    /// The root key that locks a version, and how that one stands.
    fn root_key(&self, kept: &Kept) -> Option<(RootKey, Standing)> {
        let root = self.0.encryption.root.as_deref()?;
        let unlocked = root.open(self.0.module, kept.version, &kept.locked_key)?;
        Some((RootKey::numbered(unlocked.previous), unlocked.standing))
    }

    /// Each version of the module's key, and how many rows are on it. It only
    /// reads, and does so where [`start`](Self::start) would not start.
    pub async fn status(&self) -> Result<KeyStatus, KeysError> {
        let mut rows = BTreeMap::new();
        let mut without = 0;
        for table in tables(&self.0.protected) {
            let (on_each, on_none) = self.count(&table).await?;
            for (version, count) in on_each {
                *rows.entry(version).or_default() += count;
            }
            without += on_none;
        }
        let mut versions = Vec::new();
        let mut has_newer = false;
        for kept in self.kept().await? {
            let root_key = self.root_key(&kept);
            let retired_at = kept.retired_at.map(Timestamp::from);
            let standing = match root_key {
                None => VersionStanding::Locked,
                Some((_, Standing::Retired)) => VersionStanding::Retired { at: retired_at },
                Some((_, Standing::Live)) if has_newer => VersionStanding::Older {
                    unused_since: kept.unused_since.map(Timestamp::from),
                },
                Some((_, Standing::Live)) => {
                    has_newer = true;
                    VersionStanding::Newest
                }
            };
            versions.push(VersionStatus {
                version: kept.version,
                standing,
                made_at: Some(kept.created_at),
                rows: rows.remove(&kept.version).unwrap_or_default(),
                root_key: root_key.map(|(root_key, _)| root_key),
            });
        }
        versions.extend(rows.into_iter().map(|(version, rows)| VersionStatus {
            version,
            standing: VersionStanding::Missing,
            made_at: None,
            rows,
            root_key: None,
        }));
        versions.sort_by_key(|status| std::cmp::Reverse(status.version));
        Ok(KeyStatus { versions, without })
    }

    /// How many rows of `table` are on each version, and how many hold
    /// something and are on none.
    async fn count(&self, table: &Table) -> Result<(Vec<(i32, u64)>, u64), KeysError> {
        let counted = |count: i64| u64::try_from(count).unwrap_or_default();
        let name = table.name();
        let mut tx = self.begin(BEGIN_LOOK).await?;
        // ast-grep-ignore: no-formatted-sql (the name is from code)
        let mut query = QueryBuilder::<Postgres>::new(format!(
            "SELECT key_version, count(*) FROM {name} WHERE key_version > 0 GROUP BY key_version"
        ));
        let on_each: Vec<(i32, i64)> = query
            .build_query_as()
            .fetch_all(&mut *tx)
            .await
            .map_err(|error| self.failed(error))?;
        // ast-grep-ignore: no-formatted-sql (names and conditions from code)
        let mut query = QueryBuilder::<Postgres>::new(format!(
            "SELECT count(*) FROM {name} WHERE {}",
            table.without_a_version()
        ));
        let mut without: i64 = query
            .build_query_scalar()
            .fetch_one(&mut *tx)
            .await
            .map_err(|error| self.failed(error))?;
        if let Table::Signed(table) = table {
            for list in table.lists_alone() {
                let SignedList {
                    table: of, owner, ..
                } = list;
                // ast-grep-ignore: no-formatted-sql (every name is from code)
                let mut query = QueryBuilder::<Postgres>::new(format!(
                    "SELECT count(DISTINCT list.{owner}) FROM {of} AS list WHERE {}",
                    list.has_no_owner(table)
                ));
                let missing: i64 = query
                    .build_query_scalar()
                    .fetch_one(&mut *tx)
                    .await
                    .map_err(|error| self.failed(error))?;
                without += missing;
            }
        }
        tx.commit().await.map_err(|error| self.failed(error))?;
        let on_each = on_each
            .into_iter()
            .map(|(version, count)| (version, counted(count)))
            .collect();
        Ok((on_each, counted(without)))
    }

    /// The records of the versions of the module's key that `filter` lists.
    /// Not what else its table of changes holds: whether anyone reads that is
    /// the module's to say.
    pub async fn list_changes(
        &self,
        filter: &ChangeFilter,
        page: &PageRequest,
    ) -> Result<Page<Change>, AppError> {
        let reader = self.0.database.reader();
        let made = self.make_key();
        list_changes_in(reader, &self.changes(), Some(&made), filter, page).await
    }
}

impl Renewed {
    fn add(&mut self, batch: Batch) {
        self.rows += u64::try_from(batch.from.len()).unwrap_or(u64::MAX);
        self.from.extend(batch.from.into_iter().flatten());
        for left in batch.left {
            self.leave(left);
        }
    }
}

impl EncryptedTable {
    /// Whether one of the values of `stored` opens.
    fn opens_any(&self, stored: &StoredValues, opener: &Opener) -> bool {
        let ties: Vec<Tie<'_>> = stored
            .ties
            .iter()
            .map(|(name, value)| (*name, value.as_deref()))
            .collect();
        let held = opener.row(stored.id, stored.version).tied_to(&ties);
        let mut values = self.columns.iter().zip(&stored.values);
        values.any(|(column, (sealed, _))| {
            sealed
                .as_deref()
                .is_some_and(|sealed| held.open(column, sealed).is_ok())
        })
    }
}

#[cfg(test)]
mod tests {
    mod postgres;
}
