//! Changes a module's key (ADR 0181): makes a new version, goes over the rows
//! that an older one encrypted or signed, and retires a version once nothing
//! needs it.
//!
//! Every process may do any of it at any time, beside others that do the
//! same, and beside those that read and write the rows. So nothing here goes
//! by what this process alone knows, and whatever it leaves half done, the
//! next one goes on with.

mod check;

use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error as _,
    fmt,
    time::Duration,
};

use kernel::{AppError, Change, ChangeFilter, Page, PageRequest, Timestamp};
use sqlx::{
    PgConnection, Postgres, QueryBuilder, Row,
    postgres::{PgDatabaseError, PgRow, PgSeverity},
};
use tokio::time::Instant;
use uuid::Uuid;

use super::{
    EncryptedColumn, Protected, Replaced, SignedList, SignedRow, SignedTable, Unopened, Why,
    cipher::Standing,
    keys::{
        BEGIN_CHANGE, KeysError, ModuleKeys, NONE, Opener, RowOpener, Sealer, Tie, Version,
        error_chain, needed,
    },
    signed::{StoredRow, bytes_of},
};
use crate::{
    config::EncryptionMode,
    database::{PgTimestamp, list_changes_in},
};

pub use check::Checked;

/// How many rows one transaction writes at most. It writes fewer where
/// Postgres takes too long for as many, as with very long lists.
const BATCH: usize = 500;

/// How many rows, one after the other, are given up for what may be no fault
/// of theirs ([`Refusal::may_be_of_all`]) before their table is.
const IN_A_ROW: usize = 4;

/// About how many bytes of values one transaction reads and writes, unless
/// one row has more: they are all in memory at once.
const BATCH_BYTES: i64 = 8 * 1024 * 1024;

/// Begins a look for the rows to go over, which holds up nobody. Where row
/// policies bind the login, Postgres gives an error: what they hide would be
/// left behind, and the version that it needs be retired.
const BEGIN_LOOK: &str = "BEGIN READ ONLY; \
     SET LOCAL row_security = off; \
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

/// How long it pauses where it waited for such a row, and did not get it.
const LOOKS_AGAIN_AFTER: Duration = Duration::from_secs(1);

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
    /// Whether it counts all the same until `APP_ENCRYPTION` is `on`, for one
    /// that [`check_rows`](ModuleKeys::check_rows) names.
    pub counts_until_on: bool,
    why: String,
}

impl LeftOut {
    fn new(table: &'static str, row: Uuid, why: impl fmt::Display) -> Self {
        Self {
            table,
            row,
            counts_until_on: false,
            why: why.to_string(),
        }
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
    /// `None` for one that `data_keys` does not hold, or where it holds a time
    /// that nobody could have meant.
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
    /// It does not open under the number that it has, but as this version:
    /// somebody has changed the number, and no version that opens has it now.
    Renumbered { own: i32 },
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
    /// These are for reading alone. `None` too for a time that nobody could
    /// have meant, such as `infinity`.
    created_at: Option<PgTimestamp>,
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

/// A row of an [`EncryptedTable`], as it was read, or as it is to be.
#[derive(PartialEq)]
struct StoredValues {
    id: Uuid,
    version: Option<i32>,
    /// For each encrypted column.
    values: Vec<StoredValue>,
    /// What the readable columns hold that values are tied to, but for those
    /// whose place an encrypted one takes.
    ties: Vec<HeldTie>,
}

/// A [`Tie`] that holds its own bytes.
type HeldTie = (&'static str, Option<Vec<u8>>);

/// `ties` as [`RowOpener::tied_to`] takes them.
fn borrowed(ties: &[HeldTie]) -> Vec<Tie<'_>> {
    let ties = ties.iter();
    ties.map(|(name, value)| (*name, value.as_deref()))
        .collect()
}

/// What an encrypted column holds, and those that belong to it: nothing,
/// where it has none.
#[derive(Default, PartialEq)]
struct StoredValue {
    sealed: Option<Vec<u8>>,
    /// The one that it takes the place of.
    readable: Option<String>,
    /// The one that rows are found by.
    fingerprint: Option<Vec<u8>>,
}

/// Which rows of a part of a table to look at.
enum Rows<'i> {
    /// So many of those after this one.
    After(Option<Uuid>, usize),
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
    /// What kept it from the rest of them.
    failed: Option<AppError>,
}

/// What a transaction writes for the rows that it is given.
enum Write<'t> {
    /// What each holds, encrypted or signed anew, while it is still in this
    /// part of the table.
    Anew(&'t Table, &'t str),
    /// A row in the table for each who has none, and something on the list.
    Row(&'t SignedTable, &'t SignedList),
}

impl Write<'_> {
    fn table(&self) -> &'static str {
        match self {
            Self::Anew(table, _) => table.name(),
            Self::Row(table, _) => table.name,
        }
    }

    /// The row `id`, which Postgres does not write.
    fn left(&self, id: Uuid, refusal: &Refusal) -> LeftOut {
        let name = self.table();
        let why = match self {
            Self::Anew(..) => format!("the row {id} of {name} cannot be written: {refusal}"),
            Self::Row(_, list) => format!(
                "{id} has something in {} and no row in {name}, which would sign it, and none \
                 can be made: {refusal}",
                list.table
            ),
        };
        LeftOut::new(name, id, why)
    }
}

/// How it goes with the rows of one table.
struct Pace {
    /// How many to come with the next time.
    at_once: usize,
    /// What Postgres had against each that was given up for what
    /// [may be of all](Refusal::may_be_of_all) since it last wrote one.
    given_up: Vec<Refusal>,
}

impl Pace {
    fn new() -> Self {
        Self {
            at_once: BATCH,
            given_up: Vec::new(),
        }
    }
}

/// The tables that were not gone over to their end.
#[derive(Default)]
struct TablesLeft(Vec<String>);

impl TablesLeft {
    /// Notes what kept the rows of `table` from being gone over, if that is
    /// of this table alone, so that the others are gone over all the same.
    /// Any other error it gives back: where the connection broke, or something
    /// is wrong with the module's key, no other table does better.
    fn note(&mut self, table: &'static str, error: AppError) -> Result<(), AppError> {
        let source = error.source();
        let why = if let Some(KeysError::TablesLeft { why }) = source.and_then(|e| e.downcast_ref())
        {
            why.clone()
        } else if let Some(why) = against_a_table(&error) {
            format!("{table}: {why}")
        } else {
            return Err(error);
        };
        // A table whose rows hold only lists is gone over twice, first for
        // who has no row, and mostly fails for the same both times.
        if !self.0.contains(&why) {
            self.0.push(why);
        }
        Ok(())
    }

    fn into_result(self) -> Result<(), AppError> {
        if self.0.is_empty() {
            return Ok(());
        }
        let why = self.0.join("; ");
        Err(KeysError::TablesLeft { why }.into())
    }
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
            (Self::Signed(_), _, EncryptionMode::Off) => parts.push("key_version > 0".to_owned()),
            (Self::Encrypted(table), _, EncryptionMode::Off) => {
                parts.push("key_version > 0".to_owned());
                let fingerprints: Vec<String> = table
                    .fingerprints()
                    .map(|name| format!("{name} IS NOT NULL"))
                    .collect();
                if !fingerprints.is_empty() {
                    parts.push(format!("{NONE} AND {}", joined(fingerprints, " OR ")));
                }
            }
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
                    joined(readable.iter().map(|column| column.holds_a_value()), " OR ");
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
                // A fingerprint without a value is nobody's, and in the way of
                // the value whose it is.
                let others = table.columns.iter().filter_map(|column| {
                    match (column.replaces, column.fingerprint) {
                        (None, _) => Some(column.name),
                        (Some(_), Some(fingerprint)) => Some(fingerprint.name),
                        (Some(_), None) => None,
                    }
                });
                let others: Vec<String> =
                    others.map(|name| format!("{name} IS NOT NULL")).collect();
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
                        Some(readable) => format!(
                            "({} AND ({name} IS NULL OR {NONE}))",
                            readable.holds_a_value()
                        ),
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
                let readable = table.readable();
                let names = table.columns.iter().map(|column| column.name);
                let sizes = names
                    .chain(readable.iter().map(|column| column.name))
                    .map(|name| format!("coalesce(octet_length({name})::bigint, 0)"));
                joined(sizes, " + ")
            }
        }
    }
}

impl EncryptedTable {
    /// The readable columns that encrypted ones take the place of.
    fn readable(&self) -> Vec<Replaced> {
        let columns = self.columns.iter();
        columns.filter_map(|column| column.replaces).collect()
    }

    /// The columns that rows are found by.
    fn fingerprints(&self) -> impl Iterator<Item = &'static str> {
        let columns = self.columns.iter();
        columns.filter_map(|column| Some(column.fingerprint?.name))
    }

    /// Whether `stored` has an encrypted value that nothing finds it by, as
    /// where the column had no fingerprint yet.
    fn lacks_a_fingerprint(&self, stored: &StoredValues) -> bool {
        let mut values = self.columns.iter().zip(&stored.values);
        values.any(|(column, stored)| {
            column.fingerprint.is_some() && stored.sealed.is_some() && stored.fingerprint.is_none()
        })
    }

    /// The columns that values are tied to, each once, but for those whose
    /// place an encrypted one takes: [`ties_of`](Self::ties_of) opens that.
    fn ties(&self) -> BTreeSet<&'static str> {
        let ties = self.columns.iter().flat_map(|column| column.ties).copied();
        ties.filter(|tie| !self.columns.iter().any(|column| column.stands_for(tie)))
            .collect()
    }

    /// What the values of `stored` are tied to. Of what an encrypted column
    /// takes the place of, it is what `value` makes of the two: that one has
    /// no ties, so that it opens first
    /// ([`EncryptedColumn::tied_to`]). Where they hold no value, it is what
    /// the readable one holds then, an empty text or a null.
    fn ties_of(
        &self,
        stored: &StoredValues,
        value: impl Fn(&EncryptedColumn, &StoredValue) -> Result<Option<Vec<u8>>, Unopened>,
    ) -> Result<Vec<HeldTie>, Unopened> {
        let mut ties = stored.ties.clone();
        for (column, stored) in self.columns.iter().zip(&stored.values) {
            let tied = self.columns.iter().flat_map(|column| column.ties);
            if let Some(tie) = tied.copied().find(|tie| column.stands_for(tie)) {
                let emptied = column.replaces.and_then(Replaced::emptied);
                let emptied = || emptied.map(|text| text.as_bytes().to_vec());
                ties.push((tie, value(column, stored)?.or_else(emptied)));
            }
        }
        Ok(ties)
    }

    /// Reads the rows with the ids bound as `$1` for which `condition` holds,
    /// in the order of their ids.
    fn select(&self, condition: &str, lock: &str) -> QueryBuilder<Postgres> {
        let (name, id) = (self.name, self.id);
        let mut selected = vec![id, "key_version"];
        for column in &self.columns {
            let readable = column.replaces.map_or("NULL::text", |found| found.name);
            let fingerprint = column.fingerprint.map_or("NULL::bytea", |found| found.name);
            selected.extend([column.name, readable, fingerprint]);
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
                .map(|_| {
                    Ok(StoredValue {
                        sealed: row.try_get(next())?,
                        readable: row.try_get(next())?,
                        fingerprint: row.try_get(next())?,
                    })
                })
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
        let held = opener.row(stored.id, stored.version);
        let counts = |held: &RowOpener<'_>, column: &EncryptedColumn, stored: &StoredValue| {
            let (sealed, readable) = (stored.sealed.as_deref(), stored.readable.as_deref());
            value(held, column, sealed, readable, opener.mode, by)
        };
        let ties = match self.ties_of(stored, |column, stored| counts(&held, column, stored)) {
            Ok(ties) => ties,
            Err(unopened) => return Ok(Err(unopened)),
        };
        let ties = borrowed(&ties);
        let held = held.tied_to(&ties);
        let anew = sealer.row_anew(stored.id).tied_to(&ties);
        let row = stored.id;
        let mut values = Vec::new();
        let mut is_done = stored.version == Some(anew.version());
        for (column, stored) in self.columns.iter().zip(&stored.values) {
            let sealed = stored.sealed.as_deref();
            let value = match counts(&held, column, stored) {
                Ok(value) => value,
                Err(unopened) => return Ok(Err(unopened)),
            };
            let made = match (&value, column.replaces) {
                (None, replaced) => StoredValue {
                    readable: replaced.and_then(Replaced::emptied).map(str::to_owned),
                    ..StoredValue::default()
                },
                (Some(value), None) => StoredValue {
                    sealed: Some(anew.seal(column, value)?),
                    ..StoredValue::default()
                },
                (Some(value), Some(_)) => {
                    let value = str::from_utf8(value).map_err(AppError::internal)?;
                    let made = anew.seal_in_place(column, value)?;
                    StoredValue {
                        sealed: made.sealed,
                        readable: made.readable.map(str::to_owned),
                        fingerprint: made.fingerprint,
                    }
                }
            };
            let opened = sealed.and_then(|sealed| held.open(column, sealed).ok());
            let own = opened
                .as_ref()
                .and_then(|value| held.fingerprint(column, value));
            let may_tell = own.is_some() || sealed.is_none();
            if may_tell && stored.fingerprint.is_some() && own != stored.fingerprint {
                tracing::error!(
                    table = self.name,
                    %row,
                    "a row had the fingerprint of a value that it does not hold, which nothing \
                     in Bento wrote, and nothing found it by its own: it is put right"
                );
            }
            is_done = is_done
                && opened == value
                && stored.readable == made.readable
                && stored.fingerprint == made.fingerprint;
            values.push(made);
        }
        Ok(Ok((!is_done).then(|| StoredValues {
            id: stored.id,
            version: Some(anew.version()),
            values,
            ties: stored.ties.clone(),
        })))
    }

    /// Saves what the columns of `rows` are to hold, as `mode` has it, and
    /// checks that they do. Without any it still runs, which shows whether the
    /// database takes one.
    async fn save(
        &self,
        conn: &mut PgConnection,
        rows: &[StoredValues],
        mode: EncryptionMode,
    ) -> Result<(), AppError> {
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
            let readable = column.replaces.map(|readable| (readable.name, "text"));
            let fingerprint = column.fingerprint.map(|found| (found.name, "bytea"));
            for (name, type_) in readable.into_iter().chain(fingerprint) {
                let number = given.len() + 1;
                set.push(format!("{name} = made.v{number}"));
                given.push(format!("${number}::{type_}[]"));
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
            update = update.bind(values().map(|v| v.sealed.clone()).collect::<Vec<_>>());
            if column.replaces.is_some() {
                update = update.bind(values().map(|v| v.readable.clone()).collect::<Vec<_>>());
            }
            if column.fingerprint.is_some() {
                update = update.bind(values().map(|v| v.fingerprint.clone()).collect::<Vec<_>>());
            }
        }
        let updated = update.execute(&mut *conn).await;
        updated.map_err(AppError::internal)?;
        // Without an error, a trigger may leave a row as it was, or change
        // what a value is tied to, which would then not open. One that runs
        // after the update does so too late for a `RETURNING`.
        let ids: Vec<Uuid> = rows.iter().map(|row| row.id).collect();
        let mut query = self.select("TRUE", "");
        let now = query.build().bind(ids).fetch_all(conn).await;
        let now = now.map_err(AppError::internal)?;
        let now = now.iter().map(|row| self.read(row));
        let now: Vec<StoredValues> = now
            .collect::<sqlx::Result<_>>()
            .map_err(AppError::internal)?;
        if now != rows {
            return Err(KeysError::NotWritten { table: self.name }.into());
        }
        Ok(())
    }
}

/// The value of `column`, as it counts for `by`, or `None` where it holds
/// none.
fn value(
    held: &RowOpener<'_>,
    column: &EncryptedColumn,
    sealed: Option<&[u8]>,
    readable: Option<&str>,
    mode: EncryptionMode,
    by: By,
) -> Result<Option<Vec<u8>>, Unopened> {
    let Some(replaced) = column.replaces else {
        return sealed.map(|sealed| held.open(column, sealed)).transpose();
    };
    if by == By::Operator && mode != EncryptionMode::On {
        let text = held.open_in_place(column, sealed, readable)?;
        return Ok(text.map(String::into_bytes));
    }
    let readable = replaced.value(readable);
    let Some(sealed) = sealed else {
        // Without an encrypted value beside it, nothing shows who wrote it.
        return match readable {
            Some(_) => Err(held.unopened(column, Why::Readable)),
            None => Ok(None),
        };
    };
    let text = held.open_text(column, sealed)?;
    // Which of them is right, only a person can say: `on` goes by the
    // encrypted one, but emptying the other would lose it.
    if readable.is_some_and(|readable| readable != text) {
        return Err(held.unopened(column, Why::Differs));
    }
    Ok(Some(text.into_bytes()))
}

/// Why Postgres did not write a batch of rows: mostly for one of them, so that
/// it may well write the others.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Refusal {
    /// A statement took longer than it may. With fewer rows it may not.
    TooSlow,
    /// It gave no error, and left a row as it was, or made something else of
    /// it.
    PassedOver,
    /// It gave this error, such as for a check of the table, or one that a
    /// trigger raises.
    Error {
        code: String,
        constraint: Option<String>,
        /// Whether a function raised it, with a code of its own choice.
        is_raised: bool,
    },
}

/// Nothing else of what Postgres says is told: it may quote the row.
impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooSlow => f.write_str("Postgres takes longer for it than it may (57014)"),
            Self::PassedOver => f.write_str(
                "Postgres leaves it as it is, or makes something else of it, and gives no error, \
                 as where a trigger returns NULL or changes a column",
            ),
            Self::Error {
                code, constraint, ..
            } => {
                let why = if code == "23505" {
                    "another row holds a value of it that one row alone may have, so change or \
                     delete one of the two"
                } else {
                    "Postgres refuses it"
                };
                write!(f, "{why} ({code}")?;
                if let Some(constraint) = constraint {
                    write!(f, ", for {constraint}")?;
                }
                f.write_str(")")
            }
        }
    }
}

impl Refusal {
    /// What `error` has against the rows of a batch. `None` for one that says
    /// nothing of them, such as a connection that broke.
    fn of(error: &AppError) -> Option<Self> {
        if let Some(KeysError::NotSaved { .. } | KeysError::NotWritten { .. }) =
            error.source()?.downcast_ref()
        {
            return Some(Self::PassedOver);
        }
        let error = of_a_statement(error)?;
        let code = error.code();
        // query_canceled: by `statement_timeout`, or by somebody.
        if code == "57014" {
            return Some(Self::TooSlow);
        }
        Some(Self::Error {
            code: code.to_owned(),
            constraint: error.constraint().map(str::to_owned),
            is_raised: error.routine() == Some("exec_stmt_raise"),
        })
    }

    /// Whether the same row may do at another time, since it says more of the
    /// database, as it is just now, than of the row.
    fn may_pass(&self) -> bool {
        // Another connection, the state of the transaction, one that is to be
        // tried again, what the server has too little of, a lock that was not
        // to be had, somebody who stops the server, and the disk.
        let passes = ["08", "25", "40", "53", "55", "57", "58"];
        match self {
            Self::TooSlow => true,
            Self::PassedOver => false,
            // Not where a trigger has chosen such a code for the row.
            Self::Error {
                code, is_raised, ..
            } => !is_raised && passes.iter().any(|class| code.starts_with(class)),
        }
    }

    /// Whether every other row may well meet the same: what [may
    /// pass](Self::may_pass), and a right that the login lacks, where that
    /// shows only once there is a row, as for a function that a check of the
    /// table calls.
    fn may_be_of_all(&self) -> bool {
        let is_a_right = matches!(
            self,
            Self::Error { code, is_raised: false, .. } if code == "42501"
        );
        is_a_right || self.may_pass()
    }
}

/// What Postgres says in `error` of a statement on a table of the module's.
/// `None` where it ended the connection with it, or the error is of something
/// else: a [`KeysError`] is of the versions of the key, also where Postgres is
/// behind it.
fn of_a_statement(error: &AppError) -> Option<&PgDatabaseError> {
    let error = error.source()?.downcast_ref::<sqlx::Error>()?;
    let error: &PgDatabaseError = error.as_database_error()?.try_downcast_ref()?;
    let has_ended = matches!(error.severity(), PgSeverity::Fatal | PgSeverity::Panic);
    (!has_ended).then_some(error)
}

/// Whether what Postgres says in `error` may quote a row, though the statement
/// was given none: one of whatever a function has read, or a value that does
/// not fit its type.
fn may_quote(error: &PgDatabaseError) -> bool {
    // Of an error in a function it says where that was. The other lines that
    // may be there are of the statement itself: its parameters, once
    // `log_parameter_max_length_on_error` is set, and, from Postgres 19 on,
    // the lock that it waited for.
    let others = ["unnamed portal ", "waiting for "];
    let is_other = |line: &str| others.iter().any(|begins| line.starts_with(begins));
    let place = error.r#where().unwrap_or_default();
    !place.lines().all(is_other) || error.code().starts_with("22")
}

/// What is wrong with a table, going by an error of a statement on it that
/// was given no row to write: a right that the login lacks, a column that is
/// not there or is of another type, a lock that somebody holds, or a database
/// that is read-only. It says nothing of the other tables.
fn against_a_table(error: &AppError) -> Option<String> {
    let source = error.source()?.downcast_ref();
    if let Some(error @ sqlx::Error::ColumnDecode { .. }) = source {
        return Some(error.to_string());
    }
    let error = of_a_statement(error)?;
    let said = if may_quote(error) {
        "Postgres gives an error that may quote a row, as one in a function does: its own log has \
         the text"
    } else {
        error.message()
    };
    Some(format!("{said} ({})", error.code()))
}

/// Whether `error` says only that some tables were not gone over to their end
/// ([`TablesLeft`]), so that there is more to do.
fn is_of_tables(error: &AppError) -> bool {
    let error = error.source().and_then(|error| error.downcast_ref());
    matches!(error, Some(KeysError::TablesLeft { .. }))
}

/// Does `call`, which writes `rows` rows, and for an operator tries again what
/// failed, since a connection that broke says nothing of the rest. What
/// Postgres has against a row fails at once, and so does what [may
/// pass](Refusal::may_pass), unless there are no fewer rows to try it with.
async fn persist<T, F>(by: By, rows: usize, call: impl Fn() -> F) -> Result<T, AppError>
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
        let may_pass = Refusal::of(&error).is_none_or(|refusal| rows < 2 && refusal.may_pass());
        let Some(pause) = pauses.next().filter(|_| may_pass) else {
            return Err(error);
        };
        tracing::warn!(
            error = %told(&error),
            "going over a module's rows failed, and is tried again"
        );
        tokio::time::sleep(*pause).await;
    }
}

/// `error` for the log, without what may quote a row.
fn told(error: &AppError) -> String {
    Refusal::of(error).map_or_else(|| error_chain(error), |refusal| refusal.to_string())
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
    /// encrypts and signs ([`check_history`](Self::check_history)), and its
    /// list says nothing that cannot work, which no [`start`](Self::start) may
    /// have looked at: with a value tied to what is written anew, each row
    /// would lose it here, without an error.
    async fn check_tables(&self) -> Result<(), KeysError> {
        if let Some(mistake) = self.0.protected.mistake() {
            return Err(mistake);
        }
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
    /// - While it is `both`, what is readable or not signed counts too, and is
    ///   encrypted or signed as it is, whoever wrote it. So look first at what
    ///   is there.
    /// - While it is `off`, values are written readable, and signatures taken
    ///   away.
    ///
    /// Rows that are written meanwhile, by instances that do not know the
    /// newest version yet, are left to the workers ([`tend`](Self::tend)).
    ///
    /// A row that Postgres does not write is left out, and holds up no other.
    /// Nor does a table that cannot be gone over at all, as where the login
    /// lacks a right or somebody has locked it: the error names each, once the
    /// others are done.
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
    /// What is in the way of a row, or of a table, holds up nothing else, as
    /// in [`renew`](Self::renew).
    ///
    /// It takes only what the module wrote itself, whatever `APP_ENCRYPTION`
    /// is, and does nothing while that is `off`, or once a newer release has
    /// changed the module's tables: that one's workers do it. It ends early,
    /// between two transactions, once `stop` says so.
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
        let (newest, _) = self.to_seal_with(&versions)?;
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

        let gone_over = self
            .go_over(By::Worker, newest, &older, stop, &mut renewed)
            .await;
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
        // What is in the way of a table holds up no version that nothing needs
        // any more.
        let mut goes_on = gone_over.as_ref().err().is_none_or(is_of_tables);
        let mut failed = gone_over.err();
        for version in older {
            if !goes_on {
                break;
            }
            let is_used = if renewed.from.contains(&version) {
                Ok(Some(true))
            } else {
                self.is_used(version, stop).await
            };
            let retired = match is_used {
                Ok(Some(is_used)) => self.retire(version, is_used, &mut tending.unused).await,
                Ok(None) => break,
                Err(error) => Err(error),
            };
            if let Err(error) = retired {
                goes_on = is_of_tables(&error);
                failed.get_or_insert(error);
            }
        }
        failed.map_or(Ok(renewed), Err)
    }

    /// Goes over the rows of each table. What is in the way of one holds up no
    /// other: the error in the end names each that has rows left for it.
    async fn go_over(
        &self,
        by: By,
        newest: i32,
        older: &[i32],
        stop: &(dyn Fn() -> bool + Sync),
        renewed: &mut Renewed,
    ) -> Result<(), AppError> {
        let mut left = TablesLeft::default();
        for table in tables(&self.0.protected) {
            if let (Table::Signed(table), By::Operator) = (&table, by)
                && let Err(error) = self.missing_rows(table, renewed).await
            {
                left.note(table.name, error)?;
            }
            let parts = table.parts(by, self.mode(), newest, older);
            if let Err(error) = self.go_over_one(&table, &parts, by, stop, renewed).await {
                left.note(table.name(), error)?;
            }
        }
        left.into_result()
    }

    async fn go_over_one(
        &self,
        table: &Table,
        parts: &[String],
        by: By,
        stop: &(dyn Fn() -> bool + Sync),
        renewed: &mut Renewed,
    ) -> Result<(), AppError> {
        let mut pace = Pace::new();
        for part in parts {
            let mut passed_over = Vec::new();
            let mut after = None;
            loop {
                if stop() {
                    return Ok(());
                }
                let began = Instant::now();
                let next = || self.look(table, part, Rows::After(after, pace.at_once));
                let (ids, more) = persist(by, 0, next).await?;
                if ids.is_empty() {
                    break;
                }
                let batch = self.batch_or_halves(table, part, &ids, by, &mut pace, stop);
                let batch = batch.await;
                passed_over.extend(ids.iter().filter(|id| !batch.seen.contains(id)));
                renewed.add(batch)?;
                after = ids.last().copied();
                if !more {
                    break;
                }
                rest(began).await;
            }
            if by == By::Operator {
                self.wait_for(table, part, passed_over, &mut pace, renewed)
                    .await?;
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
        pace: &mut Pace,
        renewed: &mut Renewed,
    ) -> Result<(), AppError> {
        let (by, stop) = (By::Operator, &|| false);
        let began = Instant::now();
        loop {
            for ids in std::mem::take(&mut held).chunks(pace.at_once) {
                // Without those that were deleted, or that others have
                // written anew.
                let (ids, _) = persist(by, 0, || self.look(table, part, Rows::With(ids))).await?;
                let batch = self.batch_or_halves(table, part, &ids, by, pace, stop);
                let batch = batch.await;
                held.extend(ids.iter().filter(|id| !batch.seen.contains(id)));
                renewed.add(batch)?;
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
                    // Whoever held it has mostly deleted it, or written it
                    // anew. If not, asking again at once gives no more.
                    if !batch.seen.contains(&first) {
                        tokio::time::sleep(LOOKS_AGAIN_AFTER).await;
                    }
                    held.retain(|id| !batch.seen.contains(id));
                    renewed.add(batch)?;
                }
                // The next look at them all, which gives each its own.
                Err(error) => tracing::debug!(
                    error = %told(&error),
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
        let (which, most) = match rows {
            Rows::After(None, most) => (String::new(), most),
            Rows::After(Some(_), most) => (format!("AND {id} > $1"), most),
            Rows::With(ids) => (format!("AND {id} = ANY($1)"), ids.len()),
        };
        // ast-grep-ignore: no-formatted-sql (names and conditions from code)
        let mut query = QueryBuilder::<Postgres>::new(format!(
            "SELECT {id}, {size} FROM {name} WHERE ({part}) {which} ORDER BY {id} LIMIT {most}"
        ));
        let query = query.build_query_as::<(Uuid, i64)>();
        let query = match rows {
            Rows::After(None, _) => query,
            Rows::After(Some(after), _) => query.bind(after),
            Rows::With(ids) => query.bind(ids),
        };
        let mut tx = self.begin(BEGIN_LOOK).await?;
        let found = query.fetch_all(&mut *tx).await;
        let found = found.map_err(AppError::internal)?;
        tx.commit().await.map_err(AppError::internal)?;
        let all = found.len();
        // Each batch in turn takes those that this one leaves; where the ids
        // are given, all of them are for one.
        let limit = match rows {
            Rows::After(..) => BATCH_BYTES,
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
        let more = ids.len() < all || all == most;
        Ok((ids, more))
    }

    /// Does as [`batch`](Self::batch) with the rows that nobody holds, as
    /// [`in_halves`](Self::in_halves) says.
    async fn batch_or_halves(
        &self,
        table: &Table,
        part: &str,
        ids: &[Uuid],
        by: By,
        pace: &mut Pace,
        stop: &(dyn Fn() -> bool + Sync),
    ) -> Batch {
        let write = Write::Anew(table, part);
        self.in_halves(&write, ids, by, pace, stop).await
    }

    /// Does what `write` says for the rows `ids`. Where Postgres does not
    /// write them all, it gives each half of them a transaction of its own,
    /// and so on, and leaves out only a row that is not written alone either:
    /// that would otherwise hold up all of those after it, for good.
    ///
    /// It goes by what else can be written, and by no code of Postgres's, to
    /// tell what is wrong with a row from what is wrong with the table, or
    /// with the database:
    ///
    /// - Where Postgres refuses the same statements for no row at all, the
    ///   table is given up, with that error.
    /// - Where it writes none of [`IN_A_ROW`] rows, one after the other, for
    ///   what [may be of all](Refusal::may_be_of_all), the table is given up
    ///   as well: each may take as long as a statement may.
    ///
    /// So rows that are never written end no pass, as long as they are fewer
    /// than that, or refused for a reason of their own. Where they are more,
    /// the passes get on all the same: each tries the rows of a batch in
    /// another order, and so not always the same ones first. Only a whole
    /// batch of them, if it comes first, keeps the rows after it from being
    /// tried. And one that is left out for what may pass may be as it should
    /// be: somebody held it, or locked the table, just then. The next pass
    /// takes it.
    ///
    /// `pace` becomes how many to come with the next time: as many as were
    /// written in time, or twice as many as now where all were.
    ///
    /// Once `stop` says so, it tries no more of them.
    async fn in_halves(
        &self,
        write: &Write<'_>,
        ids: &[Uuid],
        by: By,
        pace: &mut Pace,
        stop: &(dyn Fn() -> bool + Sync),
    ) -> Batch {
        let mut all = Batch::default();
        if ids.is_empty() {
            return all;
        }
        let (mut in_time, mut too_slow, mut may_write) = (1, false, false);
        let mut ids = ids.to_vec();
        // In no order, and in another one each time.
        ids.sort_by_cached_key(|_| Uuid::new_v4());
        // The next ones are at the end.
        let mut halves = vec![ids.as_slice()];
        while let Some(ids) = halves.pop() {
            if stop() {
                break;
            }
            if let Some(last) = pace.given_up.get(IN_A_ROW - 1) {
                let why = format!(
                    "{}: none of {IN_A_ROW} rows, one after the other, could be written, as if \
                     the database were at fault, and not they. The last: {last}",
                    write.table()
                );
                all.failed = Some(KeysError::TablesLeft { why }.into());
                break;
            }
            let error = match persist(by, ids.len(), || self.write(write, ids, by)).await {
                Ok(batch) => {
                    in_time = in_time.max(ids.len());
                    if !batch.from.is_empty() {
                        pace.given_up.clear();
                    }
                    all.add(batch);
                    continue;
                }
                Err(error) => error,
            };
            let Some(refusal) = Refusal::of(&error) else {
                all.failed = Some(error);
                break;
            };
            if !may_write {
                if let Err(error) = persist(by, 0, || self.write(write, &[], by)).await {
                    all.failed = Some(error);
                    break;
                }
                may_write = true;
            }
            too_slow |= refusal == Refusal::TooSlow;
            let [id] = ids else {
                let (first, second) = ids.split_at(ids.len() / 2);
                halves.extend([second, first]);
                continue;
            };
            all.seen.insert(*id);
            all.left.push(write.left(*id, &refusal));
            if refusal.may_be_of_all() {
                pace.given_up.push(refusal);
            }
        }
        pace.at_once = if too_slow {
            in_time
        } else {
            BATCH.min(pace.at_once * 2)
        };
        all.left.sort_by_key(|left| left.row);
        all
    }

    /// Does what `write` says for the rows `ids`, in one transaction. For none
    /// it shows whether the database would.
    async fn write(&self, write: &Write<'_>, ids: &[Uuid], by: By) -> Result<Batch, AppError> {
        match write {
            Write::Anew(table, part) => self.batch(table, part, ids, by, Held::Skip).await,
            Write::Row(table, list) => self.make_rows(table, list, ids).await,
        }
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
        match self.batch_on(&mut tx, table, part, ids, by, held).await {
            Ok(batch) => {
                tx.commit().await.map_err(AppError::internal)?;
                Ok(batch)
            }
            Err(error) => {
                // Not once the connection is back in its pool: it would hold
                // the rows until then, and each half of them, which comes
                // next, passes over what somebody holds.
                if let Err(error) = tx.rollback().await {
                    tracing::debug!(%error, "a batch of rows was not rolled back at once");
                }
                Err(error)
            }
        }
    }

    async fn batch_on(
        &self,
        conn: &mut PgConnection,
        table: &Table,
        part: &str,
        ids: &[Uuid],
        by: By,
        held: Held,
    ) -> Result<Batch, AppError> {
        match table {
            Table::Encrypted(table) => {
                let mut query = table.select(part, held.lock());
                let rows = query.build().bind(ids).fetch_all(&mut *conn).await;
                let rows = rows.map_err(AppError::internal)?;
                self.check_history(conn).await?;
                self.encrypt_anew(conn, table, &rows, by).await
            }
            Table::Signed(table) => {
                // ast-grep-ignore: no-formatted-sql (names and conditions from code)
                let mut lock = QueryBuilder::<Postgres>::new(format!(
                    "SELECT id FROM {} WHERE id = ANY($1) AND ({part}) ORDER BY id {}",
                    table.name,
                    held.lock()
                ));
                let lock = lock.build_query_scalar().bind(ids);
                let locked = lock.fetch_all(&mut *conn).await;
                let locked: Vec<Uuid> = locked.map_err(AppError::internal)?;
                self.check_history(conn).await?;
                self.sign_anew(conn, table, &locked, by).await
            }
        }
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
        if !anew.is_empty() || rows.is_empty() {
            table.save(conn, &anew, opener.mode).await?;
        }
        let without = rows.iter().filter(|row| table.lacks_a_fingerprint(row));
        let without = without.count();
        if without > 0 && opener.mode != EncryptionMode::Off {
            tracing::warn!(
                table = table.name,
                rows = without,
                "rows had no fingerprint to be found by, and get one"
            );
        }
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
        let stored = table.rows(conn, locked).await?;
        let mut batch = Batch::default();
        let versions = stored.iter().map(StoredRow::version);
        let (opener, sealer) = self.to_renew_on(conn, versions).await?;
        // While `APP_ENCRYPTION` is `off`, with no version and no signature.
        let is_done = |row: &StoredRow| {
            row.version() == Some(sealer.version()) && (sealer.version() == 0 || opener.fits(row))
        };
        let as_it_is = self.mode() == EncryptionMode::Off
            || (self.mode() == EncryptionMode::Both && by == By::Operator);
        let mut anew = Vec::new();
        for row in stored {
            let version = row.version();
            batch.seen.insert(row.id());
            if is_done(&row) {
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
        if locked.is_empty() {
            table.save(conn, Vec::new(), Vec::new(), Vec::new()).await?;
        }
        if !anew.is_empty() {
            sealer.save_signatures(conn, table, &anew).await?;
            // As in `EncryptedTable::save`: of what is signed, too, a trigger
            // may have made something else.
            let ids: Vec<Uuid> = anew.iter().map(SignedRow::id).collect();
            let now = table.rows(conn, &ids).await?;
            if now.len() != anew.len() || !now.iter().all(is_done) {
                return Err(KeysError::NotWritten { table: table.name }.into());
            }
        }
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
        let mut pace = Pace::new();
        for list in table.lists_alone() {
            let write = Write::Row(table, list);
            let mut after = None;
            loop {
                let began = Instant::now();
                let owners = persist(by, 0, || self.owners(table, list, after)).await?;
                let Some(last) = owners.last().copied() else {
                    break;
                };
                if self.mode() == EncryptionMode::Both {
                    let made = self.in_halves(&write, &owners, by, &mut pace, &|| false);
                    let mut made = made.await;
                    // They count once they are signed, like all of the table.
                    made.from.clear();
                    renewed.add(made)?;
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

    /// Makes a row in `table` for each of `owners` that has none, all of whom
    /// have something on `list`, and leaves out those who still have none: a
    /// trigger may pass one over, without an error.
    async fn make_rows(
        &self,
        table: &SignedTable,
        list: &SignedList,
        owners: &[Uuid],
    ) -> Result<Batch, AppError> {
        let name = table.name;
        let mut tx = self.begin(BEGIN_CHANGE).await?;
        // ast-grep-ignore: no-formatted-sql (the name is from code)
        let mut insert = QueryBuilder::<Postgres>::new(format!(
            "INSERT INTO {name} (id) SELECT made.id FROM UNNEST($1::uuid[]) AS made (id) \
             ORDER BY made.id ON CONFLICT DO NOTHING"
        ));
        let made = insert.build().bind(owners).execute(&mut *tx).await;
        let made = made.map_err(AppError::internal)?.rows_affected();
        // ast-grep-ignore: no-formatted-sql (the name is from code)
        let mut without = QueryBuilder::<Postgres>::new(format!(
            "SELECT owner.id FROM UNNEST($1::uuid[]) AS owner (id) \
             WHERE NOT EXISTS (SELECT 1 FROM {name} AS made WHERE made.id = owner.id) \
             ORDER BY owner.id"
        ));
        let without = without.build_query_scalar().bind(owners);
        let without: Vec<Uuid> = without
            .fetch_all(&mut *tx)
            .await
            .map_err(AppError::internal)?;
        tx.commit().await.map_err(AppError::internal)?;
        let write = Write::Row(table, list);
        let left = without
            .into_iter()
            .map(|owner| write.left(owner, &Refusal::PassedOver));
        Ok(Batch {
            seen: owners.iter().copied().collect(),
            from: vec![None; usize::try_from(made).unwrap_or(usize::MAX)],
            left: left.collect(),
            failed: None,
        })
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
        let found = found.map_err(AppError::internal)?;
        tx.commit().await.map_err(AppError::internal)?;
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
        let mut left = TablesLeft::default();
        for table in tables(&self.0.protected) {
            match self.is_used_in(&table, version, stop).await {
                Ok(Some(false)) => {}
                Ok(found) => return Ok(found),
                Err(error) => left.note(table.name(), error)?,
            }
        }
        left.into_result()?;
        Ok(Some(false))
    }

    async fn is_used_in(
        &self,
        table: &Table,
        version: i32,
        stop: &(dyn Fn() -> bool + Sync),
    ) -> Result<Option<bool>, AppError> {
        let by = By::Worker;
        let part = format!("key_version = {version}");
        let mut after = None;
        loop {
            if stop() {
                return Ok(None);
            }
            let began = Instant::now();
            let next = || self.look(table, &part, Rows::After(after, BATCH));
            let (ids, more) = persist(by, 0, next).await?;
            if ids.is_empty() {
                return Ok(Some(false));
            }
            if persist(by, 0, || self.opens_one(table, &part, &ids)).await? {
                return Ok(Some(true));
            }
            after = ids.last().copied();
            if !more {
                return Ok(Some(false));
            }
            rest(began).await;
        }
    }

    /// Whether a value of the rows `ids` opens that are still in `part` of
    /// `table`, or one of them is as its signature says.
    async fn opens_one(&self, table: &Table, part: &str, ids: &[Uuid]) -> Result<bool, AppError> {
        let mut tx = self.begin(BEGIN_LOOK).await?;
        let found = match table {
            Table::Encrypted(table) => {
                let mut query = table.select(part, "");
                let rows = query.build().bind(ids).fetch_all(&mut *tx).await;
                let rows = rows.map_err(AppError::internal)?;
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
                let rows = rows.map_err(AppError::internal)?;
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
            "unused_since = now() WHERE version = $1 \
             AND (unused_since IS NULL OR unused_since > now())",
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
        // Somebody may have written a time there that no `Timestamp` holds,
        // which is no reason to say nothing of the versions.
        let told = |time: &str| {
            format!("CASE WHEN {time} > '-infinity' AND {time} < '10000-01-01' THEN {time} END")
        };
        // ast-grep-ignore: no-formatted-sql (the names are from code)
        let mut query = QueryBuilder::<Postgres>::new(format!(
            "SELECT version, locked_key, {} AS created_at, {} AS unused_since, \
             {} AS retired_at FROM {module}.data_keys ORDER BY version DESC",
            told("created_at"),
            told("unused_since"),
            told("retired_at")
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

    /// The number that the server gave a version which does not open under the
    /// one that it has. `named` are those that rows name.
    fn own_number(&self, kept: &Kept, named: &[i32]) -> Option<i32> {
        let root = self.0.encryption.root.as_deref()?;
        root.own_number(self.0.module, &kept.locked_key, named)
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
        let named: Vec<i32> = rows.keys().copied().collect();
        let mut versions = Vec::new();
        let mut has_newer = false;
        let kept = self.kept().await?;
        let open: BTreeSet<i32> = kept
            .iter()
            .filter(|kept| self.root_key(kept).is_some())
            .map(|kept| kept.version)
            .collect();
        for kept in kept {
            let root_key = self.root_key(&kept);
            let retired_at = kept.retired_at.map(Timestamp::from);
            let standing = match root_key {
                None => self
                    .own_number(&kept, &named)
                    .filter(|own| !open.contains(own))
                    .map_or(VersionStanding::Locked, |own| VersionStanding::Renumbered {
                        own,
                    }),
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
                made_at: kept.created_at.map(Timestamp::from),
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

impl Batch {
    fn add(&mut self, other: Self) {
        self.seen.extend(other.seen);
        self.from.extend(other.from);
        self.left.extend(other.left);
    }
}

impl Renewed {
    /// Counts what `batch` did, and fails with what kept it from the rest.
    fn add(&mut self, batch: Batch) -> Result<(), AppError> {
        self.rows += u64::try_from(batch.from.len()).unwrap_or(u64::MAX);
        self.from.extend(batch.from.into_iter().flatten());
        for left in batch.left {
            self.leave(left);
        }
        batch.failed.map_or(Ok(()), Err)
    }
}

impl EncryptedTable {
    /// Whether one of the values of `stored` opens.
    fn opens_any(&self, stored: &StoredValues, opener: &Opener) -> bool {
        let held = opener.row(stored.id, stored.version);
        // One that is tied to an encrypted value which does not open may still
        // open beside the readable one.
        let ties = self.ties_of(stored, |column, stored| {
            let sealed = stored.sealed.as_deref();
            let opened = sealed.and_then(|sealed| held.open(column, sealed).ok());
            let readable = column
                .replaces
                .and_then(|found| found.value(stored.readable.as_deref()));
            Ok(opened.or_else(|| readable.map(|readable| readable.as_bytes().to_vec())))
        });
        let ties = ties.unwrap_or_default();
        let ties = borrowed(&ties);
        let held = held.tied_to(&ties);
        let mut values = self.columns.iter().zip(&stored.values);
        values.any(|(column, stored)| {
            let sealed = stored.sealed.as_deref();
            sealed.is_some_and(|sealed| held.open(column, sealed).is_ok())
        })
    }
}

#[cfg(test)]
mod tests {
    mod postgres;
}
