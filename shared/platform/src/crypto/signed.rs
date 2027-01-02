//! Signatures over rows, so that what says who someone is, or what they may
//! do, counts only as this module wrote it (ADR 0182).

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt, slice,
    sync::Arc,
};

use kernel::AppError;
use sqlx::{
    Column, ColumnIndex, Connection, Encode, FromRow, PgConnection, Postgres, QueryBuilder, Row,
    encode::IsNull,
    postgres::{PgArgumentBuffer, PgRow, PgValueFormat},
};
use uuid::Uuid;

use super::{
    cipher::Standing,
    keys::{KeysError, ModuleKeys, Opener, Sealer, Version},
    names_no_tenant,
};
use crate::config::EncryptionMode;

/// A table whose rows count only while each holds what the module wrote:
/// whoever can change the database cannot make one, change one, or move what
/// one says to another. A module's Postgres code names it in its list:
///
/// ```
/// use platform::crypto::{SignedList, SignedTable};
///
/// pub const TEAMS: SignedTable =
///     SignedTable::new("clubs.teams", &["name", "club_id"]).with_lists(&[MEMBERS]);
/// pub const MEMBERS: SignedList = SignedList::new("clubs.team_members", "team_id", "user_id");
/// pub const SIGNED: &[SignedTable] = &[TEAMS];
/// ```
///
/// The table has an `id UUID PRIMARY KEY`, a `signature BYTEA`, which only
/// the module's key can make, and a `key_version INTEGER`, which says which
/// version of the key made it. The signature covers the row's id and each of
/// the columns on the list, whatever the code reads of them, and in whatever
/// order the list has them.
///
/// # Changing the columns later
///
/// During a rollout, two releases run side by side, and each has to find that
/// what the other signed fits. A null is left out of a signature, as a column
/// is that a release does not know. So a column comes and goes while it is
/// null:
///
/// - **A new one** may be null, and has no `DEFAULT`. That would fill it in
///   the rows that are there, and in those that the release before writes,
///   and none of them would count. The release that adds the column puts it
///   on the list, and leaves it null. The next one fills it, and then there is
///   no way back to a release that does not know it.
/// - **One that every row is to fill** begins the same way. Once no process of
///   the release before runs any more, the module's own code goes over the
///   rows that are there: it locks some ([`ModuleKeys::lock_all`]), fills the
///   column, and signs them. The `UPDATE` of a migration signs nothing. A
///   later migration makes the column `NOT NULL`.
/// - **One that is to go** is written null first, by the module's code, and
///   in the rows that are there as well. The next release takes it off the
///   list, and the one after that drops it.
/// - **`tenant_id`**, which says whose the row is (ADR 0220), has a `DEFAULT`
///   of all zeros from the start: where it names no tenant, it is left out as
///   a null is.
///
/// Its name and its type stay as they are, since a signature covers the one,
/// and the bytes of the other: add another column instead. A list
/// ([`with_lists`](Self::with_lists)) comes and goes as a column does, with
/// nothing on it where that is null.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SignedTable {
    pub(crate) name: &'static str,
    pub(crate) columns: &'static [&'static str],
    pub(crate) lists: &'static [SignedList],
}

/// The rows of a link table that belong to one row of a [`SignedTable`],
/// such as the members of a team. The signature of that row covers the whole
/// list: nobody misses a row that is gone, so a signature on each would not
/// do.
///
/// # Deleting what is on lists
///
/// What goes may be on the lists of many, such as a role that people have,
/// and each of their signatures covers it. So the module's code takes it off
/// every list first, all in one transaction:
///
/// 1. It locks the item's own row with `FOR UPDATE`. Whoever puts the item on
///    a list just then holds that row `FOR KEY SHARE`, as the check of a
///    foreign key does, or a statement of their own where there is none. So
///    this waits for them, and those who come later wait for this.
/// 2. It asks who has the item, locks their rows
///    ([`ModuleKeys::lock_all`]), takes it off each, there and in the
///    database, and saves their signatures.
/// 3. It deletes the item.
///
/// Who has it is asked after the lock, and not before: somebody may get it
/// in between, and their row would count no more.
///
/// So whoever changes a list writes only what is new on it, and what goes.
/// Code that takes everything off, and puts most of it back in the same
/// transaction, holds the row that the list belongs to and then waits for the
/// item's, while the deletion holds that one and waits for the other: Postgres
/// ends one of the two (40P01). Where it cannot write the difference alone, it
/// locks the items' rows first, `FOR KEY SHARE` and in the order of their ids.
///
/// A foreign key must not take the item off in the code's place, since it
/// signs nothing: leave out `ON DELETE CASCADE`, and Postgres refuses to
/// delete what is still on a list. `platform::testing::signed_tables_are_there`
/// refuses a key that does, unless the list says that its
/// [items are taken off first](Self::items_taken_off_first).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SignedList {
    pub(crate) table: &'static str,
    /// The column with the id of the row that the list belongs to.
    pub(crate) owner: &'static str,
    /// The column with the ids that are on the list.
    pub(crate) item: &'static str,
    /// Whether the code answers for a foreign key that deletes them.
    pub(crate) items_taken_off_first: bool,
}

impl SignedList {
    /// The list of the `item` of each row of `table`, written with its
    /// schema, that has the same `owner`. Both are a `UUID NOT NULL`, and an
    /// index finds the rows of one `owner`.
    pub const fn new(table: &'static str, owner: &'static str, item: &'static str) -> Self {
        Self {
            table,
            owner,
            item,
            items_taken_off_first: false,
        }
    }

    /// Promises that wherever the module's code deletes an item, it has taken
    /// it off every list first, and signed whose they are, in the [steps
    /// above](Self#deleting-what-is-on-lists).
    ///
    /// For a table whose migration was merged before its rows were signed,
    /// with `ON DELETE CASCADE` on the item: that then finds nothing left to
    /// delete. Where the code forgets a list, the key takes the item off
    /// without a word, and who had it counts no more. So a new table does
    /// without both.
    #[must_use]
    pub const fn items_taken_off_first(mut self) -> Self {
        self.items_taken_off_first = true;
        self
    }

    /// The link table, with its schema.
    pub const fn table(&self) -> &'static str {
        self.table
    }

    /// The condition that a row of the link table, called `list`, is on the
    /// list of who has no row in `signed`.
    pub(super) fn has_no_owner(&self, signed: &SignedTable) -> String {
        format!(
            "NOT EXISTS (SELECT 1 FROM {} AS signed WHERE signed.id = list.{})",
            signed.name, self.owner
        )
    }
}

impl SignedTable {
    /// The table `name`, written with its schema, whose signatures cover
    /// `columns`. Name every column that has a say in who someone is or what
    /// they may do.
    pub const fn new(name: &'static str, columns: &'static [&'static str]) -> Self {
        Self {
            name,
            columns,
            lists: &[],
        }
    }

    /// The signature of each row covers these lists as well, each in a link
    /// table of its own. Delete a row together with what is on its lists:
    /// what is left there, nobody signed. A foreign key may do it, with `ON
    /// DELETE CASCADE` from the list to the row's `id`, or from both to the
    /// same row of a third table. And before something that is on
    /// lists goes, such as a role, take it off each of them, and sign whose
    /// they are: [`SignedList`] has the steps.
    pub const fn with_lists(mut self, lists: &'static [SignedList]) -> Self {
        self.lists = lists;
        self
    }

    /// Its name, with its schema.
    pub const fn name(&self) -> &'static str {
        self.name
    }

    /// The lists that its signatures cover.
    pub const fn lists(&self) -> &'static [SignedList] {
        self.lists
    }

    /// Its lists, where its rows hold nothing else. Who has nothing on them
    /// needs no row, and whoever has something and no row can be given one.
    pub(super) fn lists_alone(&self) -> &'static [SignedList] {
        if self.columns.is_empty() {
            self.lists
        } else {
            &[]
        }
    }

    /// A row that this code makes, with nothing on its lists yet. Give what
    /// each of the table's signed columns takes, as it is bound, in the type
    /// of the column: an `i64` for a `BIGINT`, whose bytes are not those of an
    /// `i32`, and for a `JSON` its text.
    ///
    /// ```
    /// # use platform::crypto::SignedTable;
    /// # use uuid::Uuid;
    /// # const TEAMS: SignedTable = SignedTable::new("clubs.teams", &["name", "club_id"]);
    /// # let club_id = Uuid::nil();
    /// let team = TEAMS.new_row(Uuid::now_v7(), &[("name", &"Reds"), ("club_id", &club_id)])?;
    /// # Ok::<(), kernel::AppError>(())
    /// ```
    ///
    /// Never for a row that is in the database already: what that one holds
    /// may be someone else's, and would then be signed.
    /// [`ModuleKeys::lock`] gives it once it checks out.
    pub fn new_row(
        &self,
        id: Uuid,
        columns: &[(&'static str, &dyn Encode<'_, Postgres>)],
    ) -> Result<SignedRow, AppError> {
        let mut row = SignedRow {
            table: *self,
            id,
            columns: BTreeMap::new(),
            lists: BTreeMap::new(),
            checked: true,
            read: Signature::default(),
        };
        for (column, value) in columns {
            row.set(column, *value)?;
        }
        // Here, so that whoever forgot one hears of it before the row is
        // written.
        row.parts()?;
        Ok(row)
    }

    /// What `row`, which was read, holds of this table: its `id`, each of the
    /// signed columns by its own name, its `key_version` and its `signature`,
    /// and, by the name of its table, each list, as an array of ids. A query
    /// that selects less gets an error, so that none can forget one.
    pub(super) fn read(&self, row: &PgRow) -> sqlx::Result<StoredRow> {
        let mut columns = BTreeMap::new();
        for column in self.columns {
            columns.insert(*column, bytes_of(row, *column)?);
        }
        let mut lists = BTreeMap::new();
        for list in self.lists {
            let items: Vec<Uuid> = row.try_get(list.table)?;
            lists.insert(list.table, items.into_iter().collect());
        }
        Ok(StoredRow {
            row: SignedRow {
                table: *self,
                id: row.try_get("id")?,
                columns,
                lists,
                checked: false,
                read: Signature::default(),
            },
            version: row.try_get("key_version")?,
            code: row.try_get("signature")?,
        })
    }

    /// Fails if `row` has a column that its signature does not cover, and that
    /// is not one of `unsigned`. Whatever reads the row beside its signature
    /// would take what somebody else put there for what was signed.
    fn covers(&self, row: &PgRow, unsigned: &[&str]) -> Result<(), KeysError> {
        let table = self.name;
        let columns = row.columns();
        for (index, column) in columns.iter().enumerate() {
            let column = column.name();
            let is_covered = ["id", "key_version", "signature"].contains(&column)
                || self.columns.contains(&column)
                || self.lists.iter().any(|list| list.table == column);
            if !is_covered && !unsigned.contains(&column) {
                let column = column.to_owned();
                return Err(KeysError::NotCovered { table, column });
            }
            // One of the two is checked, and the other may be what is read.
            if columns
                .iter()
                .take(index)
                .any(|before| before.name() == column)
            {
                let column = column.to_owned();
                return Err(KeysError::SelectedTwice { table, column });
            }
        }
        Ok(())
    }

    /// Reads the rows with the ids bound as `$1`, for [`read`](Self::read),
    /// in the order of their ids.
    pub(super) fn select(&self) -> QueryBuilder<Postgres> {
        let mut selected = vec![
            "id".to_owned(),
            "key_version".to_owned(),
            "signature".to_owned(),
        ];
        selected.extend(self.columns.iter().map(|column| (*column).to_owned()));
        selected.extend(self.lists.iter().map(|list| {
            let SignedList {
                table, owner, item, ..
            } = list;
            format!(
                "ARRAY(SELECT list.{item} FROM {table} AS list \
                       WHERE list.{owner} = signed.id) AS \"{table}\""
            )
        }));
        // ast-grep-ignore: no-formatted-sql (every name is from code)
        QueryBuilder::new(format!(
            "SELECT {} FROM {} AS signed WHERE id = ANY($1) ORDER BY id",
            selected.join(", "),
            self.name
        ))
    }

    /// The rows with these `ids`, as they are now, in the order of their ids.
    pub(super) async fn rows(
        &self,
        conn: &mut PgConnection,
        ids: &[Uuid],
    ) -> Result<Vec<StoredRow>, AppError> {
        let rows = self.select().build().bind(ids).fetch_all(conn).await;
        let rows = rows.map_err(AppError::internal)?;
        let rows = rows.iter().map(|row| self.read(row));
        rows.collect::<sqlx::Result<_>>()
            .map_err(AppError::internal)
    }

    /// Saves the signatures of the rows `ids`, of each the version of the key
    /// that made it, and its code. Without any it still runs, which shows
    /// whether the database takes one.
    pub(super) async fn save(
        &self,
        conn: &mut PgConnection,
        ids: Vec<Uuid>,
        versions: Vec<Option<i32>>,
        codes: Vec<Option<Vec<u8>>>,
    ) -> Result<(), AppError> {
        let rows = u64::try_from(ids.len());
        // ast-grep-ignore: no-formatted-sql (the name is from code)
        let mut update = QueryBuilder::<Postgres>::new(format!(
            "UPDATE {} AS signed SET key_version = made.key_version, signature = made.signature \
             FROM UNNEST($1::uuid[], $2::integer[], $3::bytea[]) \
                 AS made (id, key_version, signature) \
             WHERE signed.id = made.id",
            self.name
        ));
        let saved = update
            .build()
            .bind(ids)
            .bind(versions)
            .bind(codes)
            .execute(conn)
            .await
            .map_err(AppError::internal)?
            .rows_affected();
        if rows != Ok(saved) {
            return Err(KeysError::NotSaved { table: self.name }.into());
        }
        Ok(())
    }
}

/// What Postgres sends for a column of `row`, in binary. `None` for a null.
pub(super) fn bytes_of<I>(row: &PgRow, column: I) -> sqlx::Result<Option<Vec<u8>>>
where
    I: ColumnIndex<PgRow> + fmt::Display + Copy,
{
    let value = row.try_get_raw(column)?;
    if sqlx::ValueRef::is_null(&value) {
        return Ok(None);
    }
    let bytes = if value.format() == PgValueFormat::Binary {
        value.as_bytes()
    } else {
        Err("only a prepared query reads the bytes that a key goes by".into())
    };
    bytes
        .map(|bytes| Some(bytes.to_vec()))
        .map_err(|source| sqlx::Error::ColumnDecode {
            index: column.to_string(),
            source,
        })
}

/// What one row of a [`SignedTable`] holds, with its lists, as its signature
/// covers it: a new row, or one that [`ModuleKeys::lock`] or
/// [`ModuleKeys::signed_rows`] found to be as the module wrote it.
#[derive(Clone)]
pub struct SignedRow {
    table: SignedTable,
    id: Uuid,
    /// What Postgres sends for each column, in binary. `None` for a null.
    columns: BTreeMap<&'static str, Option<Vec<u8>>>,
    /// By the name of their table.
    lists: BTreeMap<&'static str, BTreeSet<Uuid>>,
    /// Whether the module wrote it, so that it may be signed.
    checked: bool,
    /// The signature that it was read with.
    read: Signature,
}

/// Shows nothing that it holds.
impl fmt::Debug for SignedRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SignedRow")
            .field("table", &self.table.name)
            .field("id", &self.id)
            .field("checked", &self.checked)
            .finish_non_exhaustive()
    }
}

impl SignedRow {
    pub fn id(&self) -> Uuid {
        self.id
    }

    /// The signature that the row had when it was read, whatever has changed
    /// in it since. Both parts are `None` for a new row, and for one that
    /// had none.
    ///
    /// As long as the database still holds it, the row holds what was read:
    /// that is how [a change without a lock](ModuleKeys::signed_rows) knows.
    /// Not where there is none, as in every row that is written while
    /// `APP_ENCRYPTION` is `off`: somebody may have changed such a row since,
    /// and nothing tells. Nor does the change make a signature wrong, since it
    /// signs nothing then.
    pub fn signature(&self) -> &Signature {
        &self.read
    }

    /// From now on `column` holds `value`. Write the same to the database.
    pub fn set(
        &mut self,
        column: &'static str,
        value: &dyn Encode<'_, Postgres>,
    ) -> Result<(), AppError> {
        let table = self.table.name;
        if !self.table.columns.contains(&column) {
            return Err(KeysError::NotSigned { table, column }.into());
        }
        let mut bytes = PgArgumentBuffer::default();
        let encoded = value
            .encode_by_ref(&mut bytes)
            .map_err(AppError::internal)?;
        let held = match encoded {
            IsNull::No => Some(bytes.to_vec()),
            IsNull::Yes => None,
        };
        self.columns.insert(column, held);
        Ok(())
    }

    /// What is on `list`.
    pub fn items(&self, list: &SignedList) -> impl Iterator<Item = Uuid> + use<'_> {
        self.lists.get(list.table).into_iter().flatten().copied()
    }

    /// Whether `item` is on `list`.
    pub fn has(&self, list: &SignedList, item: Uuid) -> bool {
        self.lists
            .get(list.table)
            .is_some_and(|items| items.contains(&item))
    }

    /// From now on `item` is on `list`. Returns whether it was not. Write the
    /// same to the database.
    pub fn add(&mut self, list: &SignedList, item: Uuid) -> bool {
        self.lists.entry(list.table).or_default().insert(item)
    }

    /// From now on `item` is not on `list`. Returns whether it was. Write the
    /// same to the database.
    pub fn remove(&mut self, list: &SignedList, item: Uuid) -> bool {
        self.lists
            .get_mut(list.table)
            .is_some_and(|items| items.remove(&item))
    }

    /// What the signature covers: whose it is, then the name of each column
    /// and what it holds, then the name of each list and its ids. Columns,
    /// lists and ids are in the order of their names and bytes, so that it
    /// does not matter in which one the code lists them. Nulls and empty
    /// lists are left out, and so is a `tenant_id` that names no tenant.
    fn parts(&self) -> Result<Vec<Vec<u8>>, KeysError> {
        let table = self.table.name;
        let mut columns = self.table.columns.iter();
        if let Some(column) = columns.find(|column| !self.columns.contains_key(*column)) {
            return Err(KeysError::NotGiven { table, column });
        }
        let mut parts = vec![
            b"row".to_vec(),
            table.as_bytes().to_vec(),
            self.id.as_bytes().to_vec(),
        ];
        for (column, held) in &self.columns {
            if let Some(held) = held
                && !names_no_tenant(column, Some(held))
            {
                parts.push(column.as_bytes().to_vec());
                parts.push(held.clone());
            }
        }
        for (list, items) in &self.lists {
            if !self.table.lists.iter().any(|listed| listed.table == *list) {
                let column = *list;
                return Err(KeysError::NotSigned { table, column });
            }
            if !items.is_empty() {
                parts.push(list.as_bytes().to_vec());
                parts.push(items.iter().flat_map(|item| *item.as_bytes()).collect());
            }
        }
        Ok(parts)
    }
}

/// A row as it was read, which nobody has checked yet.
#[derive(Debug, Clone)]
pub(super) struct StoredRow {
    row: SignedRow,
    version: Option<i32>,
    code: Option<Vec<u8>>,
}

impl StoredRow {
    /// The version of the module's key that its signature names.
    pub fn version(&self) -> Option<i32> {
        self.version
    }

    /// The id of the row.
    pub fn id(&self) -> Uuid {
        self.row.id
    }

    /// Whether nothing is on its lists.
    fn has_empty_lists(&self) -> bool {
        self.row.lists.values().all(BTreeSet::is_empty)
    }
}

/// What a query reads from a [`SignedTable`], for [`Signed`].
///
/// The query selects the row's `id`, its `key_version` and its `signature`,
/// each of the signed columns by its own name, and each list, by the name of
/// its table, as an array of ids: all that the signature covers, whatever the
/// type reads of it.
///
/// # Where the rows hold their lists alone
///
/// In such a table, most people have no row, since they hold nothing, and a
/// query for theirs finds none. It would find none either where somebody put
/// something on a list of theirs, or deleted the row that signed one. So ask
/// for the people, with the row and the lists of each, and leave out who has
/// neither. Whoever has something on a list, and no row, then comes without a
/// signature, and does not count while `APP_ENCRYPTION` is `on`:
///
/// ```sql
/// SELECT asked.id, person.key_version, person.signature,
///        ARRAY(SELECT role_id FROM clubs.person_roles
///              WHERE person_id = asked.id) AS "clubs.person_roles"
/// FROM UNNEST($1::uuid[]) AS asked (id)
///     LEFT JOIN clubs.people AS person ON person.id = asked.id
/// WHERE person.id IS NOT NULL
///     OR EXISTS (SELECT 1 FROM clubs.person_roles WHERE person_id = asked.id)
/// ```
///
/// [`ModuleKeys::lock`] asks by itself.
pub trait OfSignedTable {
    const TABLE: SignedTable;
    /// What else the query selects, by the names of its columns there. Nobody
    /// signed it, and whoever can write to the database can change it: name
    /// only that from which nobody gains anything, such as when a token was
    /// last used, or what a query over several tables gives as null for this
    /// one. A column that is neither signed nor named here is an error.
    const UNSIGNED: &'static [&'static str] = &[];
}

/// A `T` that a query read, with all that its row's signature covers: use it
/// in the place of `T` in `sqlx::query_as`, and get the `T` from
/// [`ModuleKeys::only_signed`] or [`Opener::signed`], if it counts.
///
/// The two are read from the same columns of the same row, so what was
/// checked is what the `T` holds, but for what it names itself as
/// [unsigned](OfSignedTable::UNSIGNED).
pub struct Signed<T> {
    /// Or why it could not be read. That is told only of a row that counts:
    /// one into which somebody else put what no `T` holds is left out, and
    /// takes no other row of its query with it.
    value: sqlx::Result<T>,
    stored: StoredRow,
}

impl<T> Signed<T> {
    /// The version of the module's key that its signature names, for
    /// [`ModuleKeys::to_read`].
    pub fn version(&self) -> Option<i32> {
        self.stored.version
    }
}

/// Shows nothing that it holds.
impl<T> fmt::Debug for Signed<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.stored.fmt(f)
    }
}

impl<'r, T: OfSignedTable + FromRow<'r, PgRow>> FromRow<'r, PgRow> for Signed<T> {
    fn from_row(row: &'r PgRow) -> sqlx::Result<Self> {
        let covered = T::TABLE.covers(row, T::UNSIGNED);
        covered.map_err(|error| sqlx::Error::Decode(error.into()))?;
        Ok(Self {
            value: T::from_row(row),
            stored: T::TABLE.read(row)?,
        })
    }
}

/// A row that does not count, since nothing shows that this module wrote
/// what it holds. It says which row it is, and nothing of what it holds.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("the row {row} of {table} {why}")]
pub struct Unsigned {
    pub(super) table: &'static str,
    pub(super) row: Uuid,
    why: WhyUnsigned,
}

/// The row is broken, which is no caller's mistake.
impl From<Unsigned> for AppError {
    fn from(unsigned: Unsigned) -> Self {
        Self::internal(unsigned)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
enum WhyUnsigned {
    #[error("is not signed, which does not count while APP_ENCRYPTION is on")]
    Unsigned,
    #[error(
        "needs version {0} of the module's key, which is not in its data_keys, or which no root \
         key in the settings opens"
    )]
    NoSuchVersion(i32),
    #[error("needs version {0} of the module's key, which no root key in the settings opens")]
    LockedVersion(i32),
    #[error("needs version {0} of the module's key, which was retired")]
    RetiredVersion(i32),
    #[error(
        "is not what was signed with version {0} of the module's key: it was changed, or is \
         from another row, or something was put on one of its lists or taken off"
    )]
    Changed(i32),
    #[error("is not there, though something is on one of its lists, which nobody signed")]
    NoRow,
}

impl WhyUnsigned {
    /// For the metric.
    fn name(&self) -> &'static str {
        match self {
            Self::Unsigned => "unsigned",
            Self::NoSuchVersion(_) => "unknown_key",
            Self::LockedVersion(_) => "locked_key",
            Self::RetiredVersion(_) => "retired_key",
            Self::Changed(_) => "changed",
            Self::NoRow => "missing_row",
        }
    }
}

/// Goes on only within a transaction. Outside one, a lock ends with its
/// statement, and a row and its signature are not saved together.
fn in_a_transaction(conn: &PgConnection, table: &SignedTable) -> Result<(), KeysError> {
    if conn.is_in_transaction() {
        return Ok(());
    }
    Err(KeysError::NoTransaction { table: table.name })
}

impl Opener {
    /// `stored`, if it is as the module wrote it. While `APP_ENCRYPTION` is
    /// `both` or `off`, every row counts; but one that does not check out is
    /// not signed when it is written again either.
    pub(super) fn check(&self, stored: StoredRow) -> Result<SignedRow, Unsigned> {
        let StoredRow {
            mut row,
            version,
            code,
        } = stored;
        let why = self.why_unsigned(&row, version, code.as_deref());
        row.checked = why.is_none();
        row.read = Signature { version, code };
        match why {
            Some(why) if self.mode == EncryptionMode::On => {
                Err(self.unsigned(&row.table, row.id, why))
            }
            _ => Ok(row),
        }
    }

    /// Counts that the row `id` of `table` does not count.
    fn unsigned(&self, table: &SignedTable, id: Uuid, why: WhyUnsigned) -> Unsigned {
        self.refused(table.name, why.name());
        Unsigned {
            table: table.name,
            row: id,
            why,
        }
    }

    /// The `T` that was read, if its row is as the module wrote it. Where it
    /// is not, the source of the error is an [`Unsigned`].
    ///
    /// That says nothing of which row it is: compare what the query looked for
    /// with what the `T` holds, as with [`ModuleKeys::only_signed`].
    pub fn signed<T: OfSignedTable>(&self, read: Signed<T>) -> Result<T, AppError> {
        self.lists(&T::TABLE)?;
        self.check(read.stored)?;
        read.value.map_err(AppError::internal)
    }

    /// Whether the row that was read is as the module wrote it. While
    /// `APP_ENCRYPTION` is `both` or `off`, [`signed`](Self::signed) gives it
    /// either way. A change that goes by a row that is not, such as by the
    /// name of the role that somebody is to get, signs nothing
    /// ([`Sealer::sign_nothing`]).
    pub fn checks_out<T>(&self, read: &Signed<T>) -> bool {
        self.fits(&read.stored)
    }

    /// The `T` that was read, whether its row counts or not, and why nothing
    /// shows that the module wrote it, if nothing does. It is for whoever
    /// looks at what is stored: decide from what [`signed`](Self::signed)
    /// gives.
    pub fn look<T: OfSignedTable>(
        &self,
        read: Signed<T>,
    ) -> Result<(T, Option<Unsigned>), AppError> {
        self.lists(&T::TABLE)?;
        let StoredRow { row, version, code } = read.stored;
        let (table, id) = (row.table.name, row.id);
        let value = read.value.map_err(|source| KeysError::Unreadable {
            table,
            row: id,
            source: Arc::new(source),
        })?;
        let why = self.why_unsigned(&row, version, code.as_deref());
        let unsigned = why.map(|why| Unsigned {
            table,
            row: id,
            why,
        });
        Ok((value, unsigned))
    }

    /// `stored`, to sign anew: if it is as the module wrote it, or, where the
    /// row counts `as_it_is`, whatever it holds.
    pub(super) fn to_sign_anew(
        &self,
        stored: StoredRow,
        as_it_is: bool,
    ) -> Result<SignedRow, Unsigned> {
        let StoredRow {
            mut row,
            version,
            code,
        } = stored;
        match self.why_unsigned(&row, version, code.as_deref()) {
            Some(why) if !as_it_is => Err(Unsigned {
                table: row.table.name,
                row: row.id,
                why,
            }),
            _ => {
                row.checked = true;
                row.read = Signature { version, code };
                Ok(row)
            }
        }
    }

    /// Whether `stored` is as the module wrote it.
    pub(super) fn fits(&self, stored: &StoredRow) -> bool {
        let StoredRow { row, version, code } = stored;
        self.why_unsigned(row, *version, code.as_deref()).is_none()
    }

    /// The `rows` that count, and an error in the log for each other one.
    /// Fails if one that counts holds what no `T` does.
    fn signed_ones<T>(&self, rows: Vec<Signed<T>>) -> Result<Vec<(T, SignedRow)>, AppError> {
        let mut signed = Vec::new();
        for Signed { value, stored } in rows {
            match self.check(stored) {
                Ok(row) => signed.push((value.map_err(AppError::internal)?, row)),
                Err(unsigned) => tracing::error!(
                    error = &unsigned as &dyn std::error::Error,
                    table = unsigned.table,
                    row = %unsigned.row,
                    "a row was left out: nothing shows that Bento wrote what it holds"
                ),
            }
        }
        Ok(signed)
    }

    fn why_unsigned(
        &self,
        row: &SignedRow,
        version: Option<i32>,
        code: Option<&[u8]>,
    ) -> Option<WhyUnsigned> {
        let (Some(version), Some(code)) = (version.filter(|version| *version > 0), code) else {
            return Some(WhyUnsigned::Unsigned);
        };
        let key = match self.versions.found.get(&version) {
            Some(Version::Open(Standing::Live, key)) => key,
            Some(Version::Open(Standing::Retired, _)) => {
                return Some(WhyUnsigned::RetiredVersion(version));
            }
            Some(Version::Locked { .. }) => return Some(WhyUnsigned::LockedVersion(version)),
            None => return Some(WhyUnsigned::NoSuchVersion(version)),
        };
        let fits = row.parts().is_ok_and(|parts| {
            let parts: Vec<&[u8]> = parts.iter().map(Vec::as_slice).collect();
            key.rows.checks(&parts, code)
        });
        (!fits).then_some(WhyUnsigned::Changed(version))
    }
}

/// What the columns `key_version` and `signature` of a row take, or held.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Signature {
    /// The version of the module's key that made it. 0 while
    /// `APP_ENCRYPTION` is `off`, and `None` for a row that did not check out
    /// before it was changed.
    pub version: Option<i32>,
    pub code: Option<Vec<u8>>,
}

impl Sealer {
    /// From here on, leaves each row that it is to sign without a signature,
    /// while `APP_ENCRYPTION` is `both`. For a change that went by a row that
    /// did not [check out](Opener::checks_out), and wrote what that one said
    /// into others: whoever gives a role the name of another has an admin
    /// give away the wrong one. With `on` the change is refused. So what it
    /// writes counts no longer than the row that it went by, until somebody
    /// has looked, and `keys rotate --all` signs both.
    pub fn sign_nothing(&mut self) {
        self.signs_nothing = true;
    }

    /// Signs what `row` holds now, for its columns `key_version` and
    /// `signature`. Write all of it in the transaction that locked the row.
    ///
    /// While `APP_ENCRYPTION` is `both`, a row that did not check out counts,
    /// and stays without a signature, whatever changed in it: else a change
    /// that is as it should be would sign what somebody else put there. So
    /// does every row, once the change [signs nothing](Self::sign_nothing).
    pub fn sign(&self, row: &SignedRow) -> Result<Signature, AppError> {
        self.keys.lists(&row.table)?;
        let parts = row.parts()?;
        Ok(match self.key()? {
            None => Signature {
                version: Some(0),
                code: None,
            },
            Some(_) if !row.checked || self.signs_nothing => Signature {
                version: None,
                code: None,
            },
            Some((version, key)) => {
                let parts: Vec<&[u8]> = parts.iter().map(Vec::as_slice).collect();
                Signature {
                    version: Some(*version),
                    code: Some(key.rows.sign(&parts)),
                }
            }
        })
    }

    /// Signs what `rows`, all of `table`, hold now, and saves the signatures.
    /// In the transaction of `conn`, which locked the rows, write what
    /// changed in them as well, and a new row before its signature: it is an
    /// error if one of them is not there.
    pub async fn save_signatures(
        &self,
        conn: &mut PgConnection,
        table: &SignedTable,
        rows: &[SignedRow],
    ) -> Result<(), AppError> {
        in_a_transaction(conn, table)?;
        let (mut ids, mut versions, mut codes) = (Vec::new(), Vec::new(), Vec::new());
        for row in rows {
            if row.table != *table {
                let (table, column) = (table.name, row.table.name);
                return Err(KeysError::NotSigned { table, column }.into());
            }
            let Signature { version, code } = self.sign(row)?;
            ids.push(row.id);
            versions.push(version);
            codes.push(code);
        }
        if ids.is_empty() {
            return Ok(());
        }
        table.save(conn, ids, versions, codes).await
    }

    /// As [`ModuleKeys::lock`], for a table whose rows hold their lists
    /// alone: makes the row, if there is none, and signs it at once, so that
    /// it counts even if the caller then finds nothing to change.
    ///
    /// Something may be on a list of a row that has to be made, which nobody
    /// signed then. That is an error while `APP_ENCRYPTION` is `on`. While it
    /// is `both`, it counts, and the row stays without a signature.
    pub async fn lock_or_make(
        &self,
        conn: &mut PgConnection,
        table: &SignedTable,
        id: Uuid,
    ) -> Result<SignedRow, AppError> {
        self.keys.lists(table)?;
        in_a_transaction(conn, table)?;
        let new = table.new_row(id, &[])?;
        // Somebody may delete the row once it is found there, and before it is
        // locked: then it is made after all. That does not happen each time,
        // so whatever keeps the row from being there is an error in the end.
        for _ in 0..10 {
            // ast-grep-ignore: no-formatted-sql (the name is from code)
            let mut insert = QueryBuilder::<Postgres>::new(format!(
                "INSERT INTO {} (id) VALUES ($1) ON CONFLICT DO NOTHING",
                table.name
            ));
            let made = insert
                .build()
                .bind(id)
                .execute(&mut *conn)
                .await
                .map_err(AppError::internal)?
                .rows_affected();
            let Some(row) = self.keys.read_locked(conn, table, &[id]).await?.pop() else {
                continue;
            };
            let is_new = made == 1;
            if is_new && row.has_empty_lists() {
                self.save_signatures(conn, table, slice::from_ref(&new))
                    .await?;
                return Ok(new);
            }
            let opener = self.keys.to_read_on(conn, [row.version()]).await?;
            if is_new && self.keys.mode() == EncryptionMode::On {
                return Err(opener.unsigned(table, id, WhyUnsigned::NoRow).into());
            }
            return Ok(opener.check(row)?);
        }
        Err(AppError::internal(sqlx::Error::RowNotFound))
    }
}

impl ModuleKeys {
    /// What `rows`, which were read, hold. One that does not count is left
    /// out, as if it were not there, and an error in the log names it. It
    /// fails when the settings lack the root key that a version is locked
    /// with, which says nothing of the rows, and where a row counts and does
    /// not hold what a `T` does.
    ///
    /// It says nothing of a row that is not there at all: where rows hold
    /// their lists alone, [the query asks](OfSignedTable) for those too.
    ///
    /// **Nor does it say that a row is the one that the query looked for**,
    /// only that the module wrote it. Whoever can change more of the database
    /// than its rows can have a query give another one, which the module wrote
    /// for somebody else: with a view in the table's place, or with an
    /// operator of their own, for which any two names are equal. So before
    /// anything goes by a `T`, compare what you asked for with what it holds:
    /// the id, a name, the hash of a token.
    pub async fn only_signed<T: OfSignedTable>(
        &self,
        rows: impl IntoIterator<Item = Signed<T>>,
    ) -> Result<Vec<T>, AppError> {
        let signed = self.signed_rows(rows).await?;
        Ok(signed.into_iter().map(|(value, _)| value).collect())
    }

    /// As [`only_signed`](Self::only_signed), within the transaction of
    /// `conn`: it takes no other connection.
    ///
    /// Where that locks the rows, and they have lists, read them in a
    /// statement after the lock, as [`signed_rows_on`](Self::signed_rows_on)
    /// says.
    pub async fn only_signed_on<T: OfSignedTable>(
        &self,
        conn: &mut PgConnection,
        rows: impl IntoIterator<Item = Signed<T>>,
    ) -> Result<Vec<T>, AppError> {
        let signed = self.signed_rows_on(conn, rows).await?;
        Ok(signed.into_iter().map(|(value, _)| value).collect())
    }

    /// As [`only_signed`](Self::only_signed), each with the row that it was
    /// read from, to change that one in the database and here alike, and
    /// [sign](Sealer::sign) it.
    ///
    /// Without a lock on the rows, somebody else may change one between the
    /// read and the change. What is signed would not be what the row holds
    /// then, and it would count no more. So change it only while it still has
    /// the [signature that was read](SignedRow::signature), beside the
    /// condition that has the change happen once, and where that changes no
    /// row, read it again:
    ///
    /// ```sql
    /// UPDATE clubs.passes SET used_at = $2, key_version = $3, signature = $4
    /// WHERE id = $1 AND used_at IS NULL AND signature IS NOT DISTINCT FROM $5
    /// ```
    ///
    /// Where the rows have lists, [lock](Self::lock) them instead.
    pub async fn signed_rows<T: OfSignedTable>(
        &self,
        rows: impl IntoIterator<Item = Signed<T>>,
    ) -> Result<Vec<(T, SignedRow)>, AppError> {
        self.lists(&T::TABLE)?;
        let rows: Vec<_> = rows.into_iter().collect();
        let opener = self.to_read(rows.iter().map(Signed::version)).await?;
        opener.signed_ones(rows)
    }

    /// As [`signed_rows`](Self::signed_rows), within the transaction of
    /// `conn`, which locked the rows: it takes no other connection.
    ///
    /// Where the rows have lists, lock them in one statement, and read them
    /// in the next. A `SELECT … FOR NO KEY UPDATE` that reads the lists too,
    /// and has to wait for whoever changes one, gives the row as it is after
    /// that change, and the lists as they were before. The two do not fit: a
    /// row that is as it should be would not count, or, while
    /// `APP_ENCRYPTION` is `both`, lose its signature when it is saved.
    /// [`lock_all`](Self::lock_all) does it right.
    pub async fn signed_rows_on<T: OfSignedTable>(
        &self,
        conn: &mut PgConnection,
        rows: impl IntoIterator<Item = Signed<T>>,
    ) -> Result<Vec<(T, SignedRow)>, AppError> {
        self.lists(&T::TABLE)?;
        let rows: Vec<_> = rows.into_iter().collect();
        let versions = rows.iter().map(Signed::version);
        let opener = self.to_read_on(conn, versions).await?;
        opener.signed_ones(rows)
    }

    /// The row `id` of `table`, locked until the transaction of `conn` ends,
    /// to change what it or one of its lists holds. `None` if there is none,
    /// and an error if it does not count.
    ///
    /// Then change it in the database and in what this returns alike, and
    /// save its signature with [`Sealer::save_signatures`]. What is signed is
    /// so what this code made of a row that checked out, never what the
    /// database holds after the change: someone else may have had a hand in
    /// that.
    ///
    /// It is the row `id`, and no other: it fails where the database gives one
    /// that nobody asked for.
    pub async fn lock(
        &self,
        conn: &mut PgConnection,
        table: &SignedTable,
        id: Uuid,
    ) -> Result<Option<SignedRow>, AppError> {
        let locked = self.lock_all(conn, table, &[id]).await?.pop();
        Ok(locked.transpose()?)
    }

    /// As [`lock`](Self::lock), for the rows with these `ids`, locked in the
    /// order of their ids, and returned in it. One that is not there is left
    /// out. One that somebody deleted and made again while this waited for its
    /// lock is locked after the others: two that wait for such a row may end
    /// up waiting for each other, and Postgres ends one of them.
    ///
    /// Unless something is on one of its lists, that is: nobody signed that,
    /// so it does not count while `APP_ENCRYPTION` is `on`. In the other modes
    /// it does, and [`Sealer::lock_or_make`] makes its row.
    ///
    /// Two transactions that lock rows of several tables take the tables in
    /// the same order, or each ends up waiting for the other.
    pub async fn lock_all(
        &self,
        conn: &mut PgConnection,
        table: &SignedTable,
        ids: &[Uuid],
    ) -> Result<Vec<Result<SignedRow, Unsigned>>, AppError> {
        let rows = self.read_locked(conn, table, ids).await?;
        let listed = self.listed_without_a_row(conn, table, ids, &rows).await?;
        let versions = rows.iter().map(StoredRow::version);
        let opener = self.to_read_on(conn, versions).await?;
        let without = |id| (id, Err(opener.unsigned(table, id, WhyUnsigned::NoRow)));
        let mut locked: BTreeMap<Uuid, _> = listed.into_iter().map(without).collect();
        locked.extend(rows.into_iter().map(|row| (row.id(), opener.check(row))));
        Ok(locked.into_values().collect())
    }

    /// The rows of `table` with these `ids`, as they are once each is locked,
    /// in the order of their ids.
    async fn read_locked(
        &self,
        conn: &mut PgConnection,
        table: &SignedTable,
        ids: &[Uuid],
    ) -> Result<Vec<StoredRow>, AppError> {
        self.lists(table)?;
        in_a_transaction(conn, table)?;
        let asked: BTreeSet<Uuid> = ids.iter().copied().collect();
        let mut locked = BTreeSet::new();
        // Somebody may delete a row, and make it again, while this waits for
        // its lock: that then finds none, and the read finds one that is not
        // locked. That does not happen each time.
        for _ in 0..10 {
            let missing: Vec<Uuid> = asked.difference(&locked).copied().collect();
            // ast-grep-ignore: no-formatted-sql (the name is from code)
            let mut lock = QueryBuilder::<Postgres>::new(format!(
                "SELECT id FROM {} WHERE id = ANY($1) ORDER BY id FOR NO KEY UPDATE",
                table.name
            ));
            let found: Vec<Uuid> = lock
                .build_query_scalar()
                .bind(missing)
                .fetch_all(&mut *conn)
                .await
                .map_err(AppError::internal)?;
            locked.extend(found);
            // Not in one statement with the lock, which would see the lists
            // as they were before the transaction that it waited for.
            let rows = table.select().build().bind(ids).fetch_all(&mut *conn).await;
            let rows: Vec<StoredRow> = rows
                .map_err(AppError::internal)?
                .iter()
                .map(|row| table.read(row).map_err(AppError::internal))
                .collect::<Result<_, _>>()?;
            let read: BTreeSet<Uuid> = rows.iter().map(StoredRow::id).collect();
            // Each that is locked is there, and once.
            if !read.is_subset(&asked) || !locked.is_subset(&read) || read.len() < rows.len() {
                return Err(KeysError::AnotherRow { table: table.name }.into());
            }
            if locked == read {
                return Ok(rows);
            }
        }
        Err(AppError::internal(sqlx::Error::RowNotFound))
    }

    /// Of `ids`, those that have no row in `table`, as `rows` has none of
    /// theirs, and that something is on a list of. While `APP_ENCRYPTION` is
    /// `on`, that does not count. In the other modes it does, and this gives
    /// none.
    async fn listed_without_a_row(
        &self,
        conn: &mut PgConnection,
        table: &SignedTable,
        ids: &[Uuid],
        rows: &[StoredRow],
    ) -> Result<Vec<Uuid>, AppError> {
        let there: BTreeSet<Uuid> = rows.iter().map(StoredRow::id).collect();
        let others = ids.iter().copied().filter(|id| !there.contains(id));
        let others: Vec<Uuid> = others.collect();
        if self.mode() != EncryptionMode::On || table.lists.is_empty() || others.is_empty() {
            return Ok(Vec::new());
        }
        let owners = table.lists.iter().map(|list| {
            let SignedList {
                table: of, owner, ..
            } = list;
            format!(
                "SELECT DISTINCT list.{owner} FROM {of} AS list \
                 WHERE list.{owner} = ANY($1) AND {}",
                list.has_no_owner(table)
            )
        });
        // One statement, which asks for the row again: whoever has made it
        // since, with what is on its lists, is seen to have done both. Every
        // name in it is from code.
        let mut query = QueryBuilder::<Postgres>::new(owners.collect::<Vec<_>>().join(" UNION "));
        let query = query.build_query_scalar().bind(&others);
        let found: Vec<Uuid> = query.fetch_all(conn).await.map_err(AppError::internal)?;
        if found.iter().any(|id| !others.contains(id)) {
            return Err(KeysError::AnotherRow { table: table.name }.into());
        }
        Ok(found)
    }
}

#[cfg(test)]
mod tests {
    use std::{sync::Arc, time::Duration};

    use kernel::Timestamp;

    use super::*;
    use crate::{
        crypto::{
            EncryptedColumn,
            cipher::{DataKey, RootKeys, tests::unhex},
            keys::tests::{CHANGES, DATA_KEYS, counted, counted_opener, opener, version},
        },
        database::PgTimestamp,
        testing::unread_module_keys,
    };

    const TEAMS: SignedTable =
        SignedTable::new("things.teams", &["name", "open", "club_id"]).with_lists(LISTS);
    const LISTS: &[SignedList] = &[MEMBERS, RULES];
    const MEMBERS: SignedList = SignedList::new("things.team_members", "team_id", "user_id");
    const RULES: SignedList = SignedList::new("things.team_rules", "team_id", "rule_id");
    const LISTED: &[SignedTable] = &[TEAMS];

    const MODES: [EncryptionMode; 3] = [
        EncryptionMode::On,
        EncryptionMode::Both,
        EncryptionMode::Off,
    ];

    fn key(version: &Version) -> Arc<DataKey> {
        let Version::Open(_, key) = version else {
            panic!("it is open");
        };
        Arc::clone(key)
    }

    /// As it was read, with the signature that `key` makes of `signed`.
    fn stored(row: &SignedRow, version: i32, key: &DataKey, signed: &SignedRow) -> StoredRow {
        let parts = signed.parts().expect("every column");
        let parts: Vec<&[u8]> = parts.iter().map(Vec::as_slice).collect();
        StoredRow {
            row: row.clone(),
            version: Some(version),
            code: Some(key.rows.sign(&parts)),
        }
    }

    fn a_team(id: Uuid) -> SignedRow {
        let mut team = TEAMS
            .new_row(id, &[("name", &"Reds"), ("open", &true), ("club_id", &id)])
            .expect("a row");
        for number in 1..4 {
            team.add(&MEMBERS, Uuid::from_u128(number));
        }
        team
    }

    #[test]
    fn a_row_counts_only_as_it_was_signed() {
        type Change<'c> = &'c dyn Fn(&mut SignedRow);
        let root = RootKeys::random();
        let live = version(&root, 1, Standing::Live);
        let key = key(&live);
        let keys = opener(EncryptionMode::On, [(1, live)]);
        let (id, other_id) = (Uuid::now_v7(), Uuid::now_v7());
        let team = a_team(id);
        let why = |row: &SignedRow| {
            let checked = keys.check(stored(row, 1, &key, &team));
            checked.err().map(|unsigned| unsigned.why)
        };
        let with = |change: Change<'_>| {
            let mut changed = team.clone();
            change(&mut changed);
            why(&changed)
        };

        assert_eq!(why(&team), None);
        let changes: [(&str, Change<'_>); 9] = [
            ("another row", &|row| row.id = other_id),
            ("another table", &|row| row.table.name = "things.clubs"),
            ("a value", &|row| row.set("name", &"Blues").expect("set")),
            ("a flag", &|row| row.set("open", &false).expect("set")),
            ("a null", &|row| {
                row.set("club_id", &None::<Uuid>).expect("set");
            }),
            ("one more", &|row| {
                row.add(&MEMBERS, other_id);
            }),
            ("one less", &|row| {
                row.remove(&MEMBERS, Uuid::from_u128(2));
            }),
            ("another list", &|row| {
                let members = row.lists.remove(MEMBERS.table).expect("members");
                row.lists.insert(RULES.table, members);
            }),
            ("two values the other way round", &|row| {
                let held = row.columns.remove("name").expect("a name");
                let name = row.columns.insert("club_id", held).expect("a club");
                row.columns.insert("name", name);
            }),
        ];
        for (what, change) in changes {
            assert_eq!(with(change), Some(WhyUnsigned::Changed(1)), "{what}");
        }
        assert_eq!(with(&|row| row.set("name", &"Reds").expect("set")), None);
    }

    #[test]
    fn a_signature_counts_while_its_version_does() {
        let root = RootKeys::random();
        let (live, retired) = (
            version(&root, 2, Standing::Live),
            version(&root, 1, Standing::Retired),
        );
        let (new, old) = (key(&live), key(&retired));
        let locked = Version::Locked { retired: false };
        let keys = opener(EncryptionMode::On, [(1, retired), (2, live), (3, locked)]);
        let team = a_team(Uuid::now_v7());
        let why = |stored| {
            let checked = keys.check(stored);
            checked.err().map(|unsigned| unsigned.why)
        };
        let with = |version, code: Option<Vec<u8>>| StoredRow {
            row: team.clone(),
            version,
            code,
        };
        let code = stored(&team, 2, &new, &team).code;

        assert_eq!(why(with(Some(2), code.clone())), None);
        for version in [None, Some(0), Some(-1)] {
            let why = why(with(version, code.clone()));
            assert_eq!(why, Some(WhyUnsigned::Unsigned), "{version:?}");
        }
        assert_eq!(why(with(Some(2), None)), Some(WhyUnsigned::Unsigned));
        for wrong in [Vec::new(), vec![0; 32]] {
            let why = why(with(Some(2), Some(wrong)));
            assert_eq!(why, Some(WhyUnsigned::Changed(2)));
        }
        let locked = why(with(Some(3), code.clone()));
        assert_eq!(locked, Some(WhyUnsigned::LockedVersion(3)));
        let nowhere = why(with(Some(4), code.clone()));
        assert_eq!(nowhere, Some(WhyUnsigned::NoSuchVersion(4)));
        let old = stored(&team, 1, &old, &team);
        assert_eq!(why(old), Some(WhyUnsigned::RetiredVersion(1)));
    }

    /// So that a column which a release adds, null until the next one fills
    /// it, does not take the release before its rows away.
    #[test]
    fn a_null_and_an_empty_list_leave_a_signature_as_it_was() {
        const BEFORE: SignedTable = SignedTable::new("things.teams", &["name", "club_id"]);
        let id = Uuid::now_v7();
        let club = ("club_id", &id as &dyn Encode<'_, Postgres>);

        let before = BEFORE.new_row(id, &[("name", &"Reds"), club]);
        let since = TEAMS.new_row(id, &[("name", &"Reds"), club, ("open", &None::<bool>)]);

        let parts = |row: Result<SignedRow, AppError>| row.expect("a row").parts().expect("parts");
        assert_eq!(parts(before), parts(since));
    }

    /// The deployment's own rows were signed before there were tenants, and a
    /// row of one tenant does not count in another.
    #[test]
    fn a_signature_covers_whose_a_row_is_once_that_names_a_tenant() {
        const BEFORE: SignedTable = SignedTable::new("things.teams", &["name"]);
        const SINCE: SignedTable = SignedTable::new("things.teams", &["name", "tenant_id"]);
        let id = Uuid::now_v7();
        let parts = |row: Result<SignedRow, AppError>| row.expect("a row").parts().expect("parts");
        let of =
            |tenant: Uuid| parts(SINCE.new_row(id, &[("name", &"Reds"), ("tenant_id", &tenant)]));

        let before = parts(BEFORE.new_row(id, &[("name", &"Reds")]));
        let (acme, globex) = (Uuid::now_v7(), Uuid::now_v7());

        assert_eq!(of(Uuid::nil()), before);
        assert_ne!(of(acme), before);
        assert_ne!(of(acme), of(globex));
    }

    /// Else a release that sorts its list in another way would find no row of
    /// the one before.
    #[test]
    fn the_order_of_the_columns_on_the_list_does_not_matter() {
        const OTHERWISE: SignedTable =
            SignedTable::new("things.teams", &["club_id", "name", "open"])
                .with_lists(&[RULES, MEMBERS]);
        let id = Uuid::now_v7();
        let name: (&str, &dyn Encode<'_, Postgres>) = ("name", &"Reds");
        let open: (&str, &dyn Encode<'_, Postgres>) = ("open", &true);

        let listed = TEAMS.new_row(id, &[name, open, ("club_id", &id)]);
        let otherwise = OTHERWISE.new_row(id, &[("club_id", &id), open, name]);

        let parts = |row: Result<SignedRow, AppError>| {
            let mut row = row.expect("a row");
            row.add(&RULES, id);
            row.add(&MEMBERS, id);
            row.parts().expect("parts")
        };
        assert_eq!(parts(listed), parts(otherwise));
    }

    /// Each null is left out, so only the names say which column held what.
    #[test]
    fn a_value_is_told_from_the_same_in_the_null_beside_it_and_empty_from_null() {
        const NOTES: SignedTable = SignedTable::new("things.notes", &["first", "second"]);
        let id = Uuid::now_v7();
        let parts = |first: Option<&'static str>, second: Option<&'static str>| {
            let row = NOTES.new_row(id, &[("first", &first), ("second", &second)]);
            row.expect("a row").parts().expect("parts")
        };

        assert_ne!(parts(Some("text"), None), parts(None, Some("text")));
        assert_ne!(parts(Some("text"), Some("")), parts(Some("text"), None));
        assert_ne!(parts(Some(""), None), parts(None, None));
    }

    #[test]
    fn a_new_row_names_each_signed_column_and_no_other() {
        let id = Uuid::now_v7();
        let said = |columns: &[(&'static str, &dyn Encode<'_, Postgres>)]| {
            let refused = TEAMS.new_row(id, columns).expect_err("refused");
            format!("{refused:?}")
        };

        let forgotten = said(&[("name", &"Reds"), ("open", &true)]);
        assert!(forgotten.contains("covers club_id"), "{forgotten}");
        let unknown = said(&[("name", &"Reds"), ("colour", &"red")]);
        assert!(unknown.contains("covers no colour"), "{unknown}");
        let mut team = a_team(id);
        assert!(team.set("colour", &"red").is_err());
        team.add(&SignedList::new("things.others", "team_id", "id"), id);
        assert!(team.parts().is_err(), "the list is not the table's");
    }

    #[test]
    fn a_list_holds_each_id_once() {
        let mut team = a_team(Uuid::now_v7());
        let (known, new) = (Uuid::from_u128(1), Uuid::from_u128(9));

        assert!(team.has(&MEMBERS, known));
        assert!(!team.add(&MEMBERS, known));
        assert!(!team.has(&MEMBERS, new));
        assert!(!team.remove(&MEMBERS, new));
        assert!(!team.remove(&RULES, known), "a list with nothing on it");
        assert!(team.add(&MEMBERS, new));
        assert!(team.remove(&MEMBERS, known));

        let members: Vec<_> = team.items(&MEMBERS).map(|id| id.as_u128()).collect();
        assert_eq!(members, [2, 3, 9]);
        assert_eq!(team.items(&RULES).count(), 0);
    }

    #[test]
    fn what_does_not_count_says_which_row_it_is_and_nothing_of_what_it_holds() {
        let keys = opener(EncryptionMode::On, []);
        let id = Uuid::now_v7();
        let unsigned = StoredRow {
            row: a_team(id),
            version: None,
            code: None,
        };

        let shown = format!("{unsigned:?}");
        let refused = keys.check(unsigned).expect_err("it is not signed");

        let text = format!("{refused} {refused:?} {shown}");
        assert!(text.contains("things.teams"));
        assert!(text.contains(&id.to_string()));
        assert!(!text.contains("Reds"));
        // Nor as the bytes that it is kept as.
        assert!(!text.contains("82, 101, 100, 115"));
    }

    /// While both kinds of row count, a change that is as it should be does
    /// not sign what somebody else put into the row before.
    #[tokio::test]
    async fn only_a_row_that_checked_out_is_signed_again() {
        let nowhere = sqlx::PgPool::connect_lazy("postgres://nobody@127.0.0.1:1/none");
        let nowhere = unread_module_keys(&nowhere.expect("a pool"), "things", LISTED);
        let root = RootKeys::random();
        let team = a_team(Uuid::now_v7());

        for mode in MODES {
            let live = version(&root, 7, Standing::Live);
            let key = key(&live);
            let keys = opener(mode, [(7, live)]);
            let sealer = Sealer {
                read_at: tokio::time::Instant::now(),
                keys: nowhere.clone(),
                key: (mode != EncryptionMode::Off).then(|| (7, Arc::clone(&key))),
                signs_nothing: false,
            };
            let signature = |row: &SignedRow| {
                let Signature { version, code } = sealer.sign(row).expect("signed");
                (version, code.is_some())
            };
            let expected = match mode {
                EncryptionMode::Off => (Some(0), false),
                _ => (Some(7), true),
            };
            assert_eq!(signature(&team), expected, "a new row, {mode:?}");

            let proven = keys.check(stored(&team, 7, &key, &team));
            let mut proven = proven.expect("it checks out");
            proven.set("name", &"Blues").expect("set");
            assert_eq!(signature(&proven), expected, "one that checked out");
            let signed = sealer.sign(&proven).expect("signed");
            if let Some(code) = signed.code {
                let read = StoredRow {
                    row: proven,
                    version: signed.version,
                    code: Some(code),
                };
                assert!(keys.check(read).is_ok_and(|row| row.checked));
            }

            let mut forged = team.clone();
            forged.add(&RULES, Uuid::now_v7());
            for unproven in [
                stored(&forged, 7, &key, &team),
                StoredRow {
                    row: forged.clone(),
                    version: None,
                    code: None,
                },
            ] {
                let checked = keys.check(unproven);
                if mode == EncryptionMode::On {
                    assert!(checked.is_err(), "it does not count");
                    continue;
                }
                let mut unproven = checked.expect("it counts");
                unproven.set("name", &"Blues").expect("set");
                let expected = match mode {
                    EncryptionMode::Off => (Some(0), false),
                    _ => (None, false),
                };
                assert_eq!(signature(&unproven), expected, "{mode:?}");
            }
        }
    }

    /// While both kinds of row count, a change that went by one that did not
    /// check out signs no other either, be it new or as it should be.
    #[tokio::test]
    async fn a_change_that_went_by_a_row_that_does_not_check_out_signs_nothing() {
        let nowhere = sqlx::PgPool::connect_lazy("postgres://nobody@127.0.0.1:1/none");
        let live = version(&RootKeys::random(), 7, Standing::Live);
        let key = key(&live);
        let keys = opener(EncryptionMode::Both, [(7, live)]);
        let mut sealer = Sealer {
            read_at: tokio::time::Instant::now(),
            keys: unread_module_keys(&nowhere.expect("a pool"), "things", LISTED),
            key: Some((7, Arc::clone(&key))),
            signs_nothing: false,
        };
        let team = a_team(Uuid::now_v7());
        let mut renamed = team.clone();
        renamed.set("name", &"Blues").expect("set");
        let read = |row: &SignedRow| Signed {
            value: Ok(()),
            stored: stored(row, 7, &key, &team),
        };
        assert!(keys.checks_out(&read(&team)));
        assert!(!keys.checks_out(&read(&renamed)));

        assert!(sealer.sign(&team).expect("signed").code.is_some());
        sealer.sign_nothing();
        let proven = keys.check(read(&team).stored).expect("it checks out");
        for row in [team, proven] {
            assert_eq!(sealer.sign(&row).expect("unsigned"), Signature::default());
        }
    }

    /// What a release stored, each later one has to read: the secret of a
    /// version, as the root key locks it, a value, and a signature. If this
    /// fails, no database that is there opens any more. Never put what the
    /// code makes now in the place of what it made then.
    #[test]
    fn what_the_first_release_stored_is_read_as_it_was() {
        // In hex: `APP_ENCRYPTION_KEY`, which is a text, and `locked_key` of
        // version 1.
        const ROOT: &str = "74686520726f6f74206b6579206f66206f6e6520746573742c20616e64206f66\
             206e6f206461746162617365";
        const LOCKED: &str = "10e15b5e4e550922b350c54d0ca577343e8c7d8669a361d7edfc37bce317991f\
             69e6e76d28f2cc5888271d55eda151a0418fbb1d6435e2526eb2eec2a1d74185\
             69d75ca8c22588cb";
        // The column `link` of a row, and the `signature` of another.
        const SEALED: &str = "fb6a62e5035fed74b55ce6cc7e191d3f6af548feffbda9ea04e38a778f9f68ac\
             f0a9a8448e2784d82676aedf43faa44fd40e67a92038d2b8c373aca176673106\
             f2";
        const CODE: &str = "f05920899b33e6b96e4bab5b423216a57894486710065a06a1d8766bdff0fa98";
        const LINK: EncryptedColumn =
            EncryptedColumn::new("things.links", "link").tied_to(&["address", "owner_id"]);
        const PASSES: SignedTable = SignedTable::new(
            "things.passes",
            &["holder", "hash", "uses", "open", "starts_at", "ends_at"],
        )
        .with_lists(LISTS);
        let id = Uuid::parse_str("0193f2c4-5b6a-7c8d-9e0f-a1b2c3d4e5f6").expect("an id");
        let starts_at = Timestamp::from_timestamp(1_798_761_600, 250_000_000);
        let mut pass = PASSES
            .new_row(
                id,
                &[
                    ("holder", &"Zoë"),
                    ("hash", &b"\x00\xff".as_slice()),
                    ("uses", &-3),
                    ("open", &true),
                    ("starts_at", &starts_at.map(PgTimestamp)),
                    ("ends_at", &None::<PgTimestamp>),
                ],
            )
            .expect("a row");
        for number in [2, 1] {
            pass.add(&MEMBERS, Uuid::from_u128(number));
        }
        let owner = [
            ("address", Some(b"zoe@example.com".as_slice())),
            ("owner_id", None),
        ];

        let root = String::from_utf8(unhex(ROOT)).expect("a text");
        let root = RootKeys::new(&root, []);
        let (standing, key) = root.unlock("things", 1, &unhex(LOCKED)).expect("it opens");
        assert_eq!(standing, Standing::Live);
        let keys = opener(
            EncryptionMode::On,
            [(1, Version::Open(standing, Arc::clone(&key)))],
        );
        let link = keys
            .row(id, 1)
            .tied_to(&owner)
            .open_text(&LINK, &unhex(SEALED));
        assert_eq!(link.as_deref(), Ok("https://example.com/#Zoë"));
        // The release before reads what this one signs, too.
        assert_eq!(stored(&pass, 1, &key, &pass).code, Some(unhex(CODE)));
        let read = StoredRow {
            row: pass,
            version: Some(1),
            code: Some(unhex(CODE)),
        };
        assert!(keys.check(read).is_ok_and(|row| row.checked));
    }

    /// As one that encrypts: its version may be retired by the time that the
    /// row is saved.
    #[tokio::test(start_paused = true)]
    async fn an_old_sealer_signs_nothing() {
        let nowhere = sqlx::PgPool::connect_lazy("postgres://nobody@127.0.0.1:1/none");
        let live = version(&RootKeys::random(), 1, Standing::Live);
        let sealer = Sealer {
            read_at: tokio::time::Instant::now(),
            keys: unread_module_keys(&nowhere.expect("a pool"), "things", LISTED),
            key: Some((1, key(&live))),
            signs_nothing: false,
        };
        let team = a_team(Uuid::now_v7());

        tokio::time::advance(Duration::from_secs(29 * 60)).await;
        sealer.sign(&team).expect("in time");
        tokio::time::advance(Duration::from_secs(2 * 60)).await;

        let refused = sealer.sign(&team).expect_err("too late");
        assert!(
            format!("{refused:?}").contains("taken more than"),
            "{refused:?}"
        );
    }

    #[tokio::test]
    async fn signs_no_row_of_a_table_that_is_not_on_the_list() {
        const OTHERS: SignedTable = SignedTable::new("things.others", &["name"]);
        let nowhere = sqlx::PgPool::connect_lazy("postgres://nobody@127.0.0.1:1/none");
        let sealer = Sealer {
            read_at: tokio::time::Instant::now(),
            keys: unread_module_keys(&nowhere.expect("a pool"), "things", LISTED),
            key: None,
            signs_nothing: false,
        };
        let other = OTHERS.new_row(Uuid::now_v7(), &[("name", &"other")]);

        let refused = sealer.sign(&other.expect("a row")).expect_err("refused");

        assert!(format!("{refused:?}").contains("things.others is not on the list"));
    }

    #[test]
    fn what_does_not_count_is_counted_by_table_and_reason() {
        let root = RootKeys::random();
        let (live, retired) = (
            version(&root, 2, Standing::Live),
            version(&root, 1, Standing::Retired),
        );
        let (new, old) = (key(&live), key(&retired));
        let locked = Version::Locked { retired: true };
        let found = [(1, retired), (2, live), (3, locked)];
        let (team, other) = (a_team(Uuid::now_v7()), a_team(Uuid::now_v7()));

        let counts = counted(|meter| {
            let keys = counted_opener(EncryptionMode::On, found, meter);
            for (row, version, key, signed) in [
                (&team, 2, &new, &team),
                (&team, 2, &new, &other),
                (&team, 2, &new, &other),
                (&team, 1, &old, &team),
                (&team, 0, &new, &team),
                (&team, 3, &new, &team),
                (&team, 9, &new, &team),
            ] {
                let _ = keys.check(stored(row, version, key, signed));
            }
            let _ = keys.unsigned(&TEAMS, Uuid::now_v7(), WhyUnsigned::NoRow);
            let column = crate::crypto::EncryptedColumn::new("things.others", "name");
            let _ = keys.row(Uuid::now_v7(), 2).open(&column, b"changed");
        });

        assert_eq!(
            counts,
            [
                ("changed things.others".to_owned(), 1),
                ("changed things.teams".to_owned(), 2),
                ("locked_key things.teams".to_owned(), 1),
                ("missing_row things.teams".to_owned(), 1),
                ("retired_key things.teams".to_owned(), 1),
                ("things.teams unknown_key".to_owned(), 1),
                ("things.teams unsigned".to_owned(), 1),
            ]
        );
    }

    mod postgres {
        use std::error::Error as _;

        use kernel::testing::TracedErrors;
        use sqlx::{AssertSqlSafe, PgPool, postgres::PgPoolOptions};

        use super::*;
        use crate::{
            crypto::{Encryption, Renewed},
            testing::{
                SIGNED_TYPES, every_column_has_its_place, module_keys, signed_tables_are_there,
            },
        };

        /// One column of each type that a signed table has.
        const PASSES: SignedTable = SignedTable::new(
            "things.passes",
            &[
                "holder",
                "hash",
                "team_id",
                "uses",
                "open",
                "rules",
                "starts_at",
                "ends_at",
            ],
        );
        /// Nothing but ids and what hangs on them.
        const PEOPLE: SignedTable =
            SignedTable::new("things.people", &[]).with_lists(&[MEMBERSHIPS]);
        const MEMBERSHIPS: SignedList =
            SignedList::new("things.memberships", "person_id", "team_id");
        const ALL: &[SignedTable] = &[TEAMS, PASSES, PEOPLE];

        async fn migrate(pool: &PgPool) {
            for statement in [
                "CREATE SCHEMA things",
                DATA_KEYS,
                CHANGES,
                "CREATE TABLE things.teams (id UUID PRIMARY KEY, name TEXT NOT NULL, \
                     open BOOLEAN, club_id UUID, key_version INTEGER, signature BYTEA)",
                "CREATE INDEX teams_key_version_idx ON things.teams (key_version)",
                "CREATE TABLE things.team_members (team_id UUID NOT NULL, \
                     user_id UUID NOT NULL, added_at TIMESTAMPTZ NOT NULL DEFAULT now(), \
                     PRIMARY KEY (team_id, user_id))",
                "CREATE TABLE things.team_rules (team_id UUID NOT NULL, \
                     rule_id UUID NOT NULL, PRIMARY KEY (team_id, rule_id))",
                "CREATE TABLE things.passes (id UUID PRIMARY KEY, holder TEXT NOT NULL, \
                     hash BYTEA NOT NULL, team_id UUID NOT NULL, uses INTEGER NOT NULL, \
                     open BOOLEAN NOT NULL, rules JSON NOT NULL, \
                     starts_at TIMESTAMPTZ NOT NULL, ends_at TIMESTAMPTZ, \
                     key_version INTEGER, signature BYTEA)",
                "CREATE INDEX passes_key_version_idx ON things.passes (key_version)",
                "CREATE TABLE things.people (id UUID PRIMARY KEY, key_version INTEGER, \
                     signature BYTEA)",
                "CREATE INDEX people_key_version_idx ON things.people (key_version)",
                "CREATE TABLE things.memberships (person_id UUID NOT NULL, \
                     team_id UUID NOT NULL, PRIMARY KEY (person_id, team_id))",
            ] {
                run(pool, statement).await;
            }
        }

        async fn run(pool: &PgPool, statements: &'static str) {
            let done = sqlx::raw_sql(statements).execute(pool).await;
            done.expect(statements);
        }

        async fn keys(pool: &PgPool, mode: EncryptionMode) -> ModuleKeys {
            module_keys(pool, "things", ALL, mode).await
        }

        async fn start(pool: &PgPool, mode: EncryptionMode) -> Result<ModuleKeys, KeysError> {
            let encryption = Encryption::for_tests().with_mode(mode);
            ModuleKeys::start("things", pool.clone().into(), ALL, &encryption).await
        }

        /// What an error says that a caller only sees as an internal one.
        fn said(error: &AppError) -> String {
            let source = error.source().expect("what is behind it");
            source.to_string()
        }

        /// Waits until as many sessions of this database wait for a lock.
        async fn waiting(pool: &PgPool, count: i64) {
            for _ in 0..1000 {
                let waiting: i64 = sqlx::query_scalar(
                    "SELECT count(*) FROM pg_stat_activity \
                     WHERE datname = current_database() AND wait_event_type = 'Lock'",
                )
                .fetch_one(pool)
                .await
                .expect("the sessions");
                if waiting == count {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            panic!("{count} do not wait");
        }

        /// Whether a transaction holds the row `id` of `table`, so that nobody
        /// else changes it.
        async fn is_locked(pool: &PgPool, table: &SignedTable, id: Uuid) -> bool {
            let name = table.name;
            let taken = sqlx::query(AssertSqlSafe(format!(
                "SELECT 1 FROM {name} WHERE id = $1 FOR NO KEY UPDATE NOWAIT"
            )));
            match taken.bind(id).execute(pool).await {
                Ok(_) => false,
                Err(error) => {
                    // lock_not_available
                    let code = error.as_database_error().and_then(|error| error.code());
                    assert_eq!(code.as_deref(), Some("55P03"), "{error}");
                    true
                }
            }
        }

        /// Gives a person a team, as an adapter does.
        async fn give(pool: &PgPool, keys: &ModuleKeys, person: Uuid, team: Uuid) {
            let sealer = keys.to_write().await.expect("a key");
            let mut tx = pool.begin().await.expect("begin");
            let made = sealer.lock_or_make(&mut tx, &PEOPLE, person).await;
            let mut row = made.expect("a person");
            row.add(&MEMBERSHIPS, team);
            put_into(&mut tx, person, team).await;
            let saved = sealer.save_signatures(&mut tx, &PEOPLE, &[row]).await;
            saved.expect("signed");
            tx.commit().await.expect("commit");
        }

        /// Puts a team on the list of a person, and signs nothing.
        async fn put_into(conn: &mut PgConnection, person: Uuid, team: Uuid) {
            sqlx::query("INSERT INTO things.memberships VALUES ($1, $2)")
                .bind(person)
                .bind(team)
                .execute(conn)
                .await
                .expect("a membership");
        }

        #[derive(Debug, PartialEq, sqlx::FromRow)]
        struct Pass {
            id: Uuid,
            holder: String,
            #[sqlx(try_from = "PgTimestamp")]
            starts_at: Timestamp,
        }

        impl OfSignedTable for Pass {
            const TABLE: SignedTable = PASSES;
        }

        async fn save_a_pass(pool: &PgPool, keys: &ModuleKeys, holder: &str) -> Uuid {
            let id = Uuid::now_v7();
            // Postgres keeps no more of it than the microseconds.
            let starts_at = Timestamp::from_timestamp(1_700_000_000, 123_456_789);
            let starts_at = PgTimestamp(starts_at.expect("a time"));
            let rules = r#"{ "b": 1,  "a": [true, null] }"#;
            let (hash, uses, ends_at) = (b"\0\xff".as_slice(), -7, None::<PgTimestamp>);
            let sealer = keys.to_write().await.expect("a key");
            let pass = PASSES.new_row(
                id,
                &[
                    ("holder", &holder),
                    ("hash", &hash),
                    ("team_id", &id),
                    ("uses", &uses),
                    ("open", &true),
                    ("rules", &rules),
                    ("starts_at", &starts_at),
                    ("ends_at", &ends_at),
                ],
            );
            let signature = sealer.sign(&pass.expect("a pass")).expect("signed");
            sqlx::query(
                "INSERT INTO things.passes (id, holder, hash, team_id, uses, open, rules, \
                     starts_at, ends_at, key_version, signature) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7::json, $8, $9, $10, $11)",
            )
            .bind(id)
            .bind(holder)
            .bind(hash)
            .bind(id)
            .bind(uses)
            .bind(true)
            .bind(rules)
            .bind(starts_at)
            .bind(ends_at)
            .bind(signature.version)
            .bind(signature.code)
            .execute(pool)
            .await
            .expect("insert");
            id
        }

        async fn passes(pool: &PgPool, keys: &ModuleKeys) -> Vec<Pass> {
            let rows: Vec<Signed<Pass>> = sqlx::query_as("SELECT * FROM things.passes ORDER BY id")
                .fetch_all(pool)
                .await
                .expect("the passes");
            keys.only_signed(rows).await.expect("the keys")
        }

        /// What the code binds and what Postgres sends back are the same
        /// bytes, for each type that a signed table has.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn a_row_checks_out_as_it_comes_back(pool: PgPool) {
            migrate(&pool).await;

            for mode in MODES {
                let keys = keys(&pool, mode).await;
                let id = save_a_pass(&pool, &keys, "Grüße").await;

                let found = passes(&pool, &keys).await;

                let [pass] = found.as_slice() else {
                    panic!("{mode:?}: {found:?}");
                };
                assert_eq!((pass.id, pass.holder.as_str()), (id, "Grüße"));
                assert_eq!(pass.starts_at.timestamp_subsec_nanos(), 123_456_000);
                run(&pool, "DELETE FROM things.passes").await;
            }
        }

        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn whatever_is_changed_with_sql_no_longer_counts(pool: PgPool) {
            migrate(&pool).await;
            let on = keys(&pool, EncryptionMode::On).await;

            for change in [
                "holder = 'eve'",
                "hash = 'x'",
                "team_id = gen_random_uuid()",
                "uses = uses + 1",
                "open = NOT open",
                // It means the same, and is another text.
                "rules = '{\"b\": 1, \"a\": [true, null]}'",
                "starts_at = starts_at + interval '1 microsecond'",
                "ends_at = starts_at",
                "id = gen_random_uuid()",
                "signature = NULL",
                "key_version = NULL",
                "key_version = 0",
                "key_version = 2",
                "signature = (SELECT signature FROM things.passes WHERE holder = 'other')",
            ] {
                let id = save_a_pass(&pool, &on, "ada").await;
                let other = save_a_pass(&pool, &on, "other").await;
                assert_eq!(passes(&pool, &on).await.len(), 2);

                let errors = TracedErrors::start();
                let change = format!("UPDATE things.passes SET {change} WHERE holder = 'ada'");
                sqlx::query(AssertSqlSafe(change.clone()))
                    .execute(&pool)
                    .await
                    .expect("changed");

                let left: Vec<_> = passes(&pool, &on)
                    .await
                    .iter()
                    .map(|pass| pass.id)
                    .collect();
                assert_eq!(left, [other], "{change}");
                let logged = format!("{:?}", errors.events());
                assert!(logged.contains("things.passes"), "{change}: {logged}");
                if !change.contains("SET id") {
                    assert!(logged.contains(&id.to_string()), "{change}: {logged}");
                }
                assert!(!logged.contains("eve"), "{logged}");
                run(&pool, "DELETE FROM things.passes").await;
            }
        }

        /// The members of a team as the database holds them, and whether the
        /// team checks out.
        async fn team(pool: &PgPool, keys: &ModuleKeys, id: Uuid) -> Option<Vec<u128>> {
            let mut tx = pool.begin().await.expect("begin");
            let team = keys.lock(&mut tx, &TEAMS, id).await.ok()??;
            let members = team.items(&MEMBERS).map(|id| id.as_u128()).collect();
            Some(members)
        }

        async fn save_a_team(pool: &PgPool, keys: &ModuleKeys) -> Uuid {
            let id = Uuid::now_v7();
            save_a_team_as(pool, keys, id).await;
            id
        }

        async fn save_a_team_as(pool: &PgPool, keys: &ModuleKeys, id: Uuid) {
            let sealer = keys.to_write().await.expect("a key");
            let columns: [(&str, &dyn Encode<'_, Postgres>); 3] =
                [("name", &"Reds"), ("open", &true), ("club_id", &id)];
            let signature = sealer
                .sign(&TEAMS.new_row(id, &columns).expect("a team"))
                .expect("signed");
            sqlx::query("INSERT INTO things.teams VALUES ($1, 'Reds', true, $1, $2, $3)")
                .bind(id)
                .bind(signature.version)
                .bind(signature.code)
                .execute(pool)
                .await
                .expect("insert");
        }

        /// Adds a member as an adapter does.
        async fn join(
            pool: &PgPool,
            keys: &ModuleKeys,
            team: Uuid,
            member: u128,
        ) -> Result<(), AppError> {
            let member = Uuid::from_u128(member);
            let sealer = keys.to_write().await?;
            let mut tx = pool.begin().await.map_err(AppError::internal)?;
            let locked = keys.lock(&mut tx, &TEAMS, team).await?;
            let mut locked = locked.expect("there is such a team");
            if locked.add(&MEMBERS, member) {
                sqlx::query("INSERT INTO things.team_members VALUES ($1, $2)")
                    .bind(team)
                    .bind(member)
                    .execute(&mut *tx)
                    .await
                    .map_err(AppError::internal)?;
                sealer.save_signatures(&mut tx, &TEAMS, &[locked]).await?;
            }
            tx.commit().await.map_err(AppError::internal)
        }

        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn who_changes_one_list_at_the_same_moment_waits_for_the_other(pool: PgPool) {
            migrate(&pool).await;
            let (one, other) = (
                keys(&pool, EncryptionMode::On).await,
                keys(&pool, EncryptionMode::On).await,
            );
            let id = save_a_team(&pool, &one).await;

            for round in 0..10 {
                let joined = tokio::join!(
                    join(&pool, &one, id, round * 3 + 1),
                    join(&pool, &other, id, round * 3 + 2),
                    join(&pool, &one, id, round * 3 + 3),
                );
                assert!(joined.0.is_ok() && joined.1.is_ok() && joined.2.is_ok());
            }

            let everyone: Vec<u128> = (1..=30).collect();
            assert_eq!(team(&pool, &other, id).await, Some(everyone));
        }

        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn a_row_that_was_forged_is_never_signed_by_the_next_change(pool: PgPool) {
            migrate(&pool).await;
            let on = keys(&pool, EncryptionMode::On).await;
            let both = keys(&pool, EncryptionMode::Both).await;
            let off = keys(&pool, EncryptionMode::Off).await;

            for forgery in [
                "INSERT INTO things.team_members SELECT id, gen_random_uuid() FROM things.teams",
                "DELETE FROM things.team_members WHERE user_id = \
                     '00000000-0000-0000-0000-000000000001'",
                "UPDATE things.teams SET name = 'Blues'",
            ] {
                let id = save_a_team(&pool, &on).await;
                for member in [1, 2] {
                    join(&pool, &on, id, member).await.expect("joined");
                }
                assert_eq!(team(&pool, &on, id).await, Some(vec![1, 2]));
                run(&pool, forgery).await;

                assert!(join(&pool, &on, id, 3).await.is_err(), "{forgery}");
                assert_eq!(team(&pool, &on, id).await, None);
                // It counts, but nothing says from now on that Bento wrote it.
                join(&pool, &both, id, 4).await.expect("it counts");
                assert!(team(&pool, &both, id).await.is_some());
                assert_eq!(team(&pool, &on, id).await, None);
                assert_eq!(signature(&pool, id).await, (None, false));
                join(&pool, &off, id, 5).await.expect("it counts");
                assert_eq!(signature(&pool, id).await, (Some(0), false));
                run(&pool, "DELETE FROM things.teams").await;
                run(&pool, "DELETE FROM things.team_members").await;
            }
        }

        async fn signature(pool: &PgPool, team: Uuid) -> (Option<i32>, bool) {
            signature_of(pool, &TEAMS, team).await
        }

        /// The version that a row names, and whether it has a signature.
        async fn signature_of(pool: &PgPool, table: &SignedTable, id: Uuid) -> (Option<i32>, bool) {
            let name = table.name;
            let held =
                format!("SELECT key_version, signature IS NOT NULL FROM {name} WHERE id = $1");
            let held = sqlx::query_as(AssertSqlSafe(held)).bind(id);
            held.fetch_one(pool).await.expect("the row")
        }

        /// As a query of a module's own reads and locks them.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn rows_that_were_read_are_changed_and_signed_again(pool: PgPool) {
            migrate(&pool).await;
            let on = keys(&pool, EncryptionMode::On).await;
            let both = keys(&pool, EncryptionMode::Both).await;
            for (keys, counting) in [(&on, 1), (&both, 2)] {
                let ada = save_a_pass(&pool, &on, "ada").await;
                save_a_pass(&pool, &on, "eve").await;
                run(
                    &pool,
                    "UPDATE things.passes SET uses = 9 WHERE holder = 'eve'",
                )
                .await;
                let sealer = keys.to_write().await.expect("a key");

                let mut tx = pool.begin().await.expect("begin");
                let read: Vec<Signed<Pass>> =
                    sqlx::query_as("SELECT * FROM things.passes ORDER BY id FOR NO KEY UPDATE")
                        .fetch_all(&mut *tx)
                        .await
                        .expect("the passes");
                let mut rows = Vec::new();
                for (pass, mut row) in keys.signed_rows_on(&mut tx, read).await.expect("the keys") {
                    assert_eq!(row.id(), pass.id);
                    row.set("open", &false).expect("set");
                    rows.push(row);
                }
                sqlx::query("UPDATE things.passes SET open = false")
                    .execute(&mut *tx)
                    .await
                    .expect("changed");
                let saved = sealer.save_signatures(&mut tx, &PASSES, &rows).await;
                saved.expect("signed");
                tx.commit().await.expect("commit");

                assert_eq!(rows.len(), counting);
                let left: Vec<_> = passes(&pool, &on)
                    .await
                    .iter()
                    .map(|pass| pass.id)
                    .collect();
                assert_eq!(left, [ada], "what was forged is not signed");
                run(&pool, "DELETE FROM things.passes").await;
            }
        }

        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn several_rows_are_locked_and_signed_at_once(pool: PgPool) {
            migrate(&pool).await;
            let on = keys(&pool, EncryptionMode::On).await;
            let (one, two, forged) = (
                save_a_team(&pool, &on).await,
                save_a_team(&pool, &on).await,
                save_a_team(&pool, &on).await,
            );
            sqlx::query("UPDATE things.teams SET name = 'Blues' WHERE id = $1")
                .bind(forged)
                .execute(&pool)
                .await
                .expect("forged");
            let sealer = on.to_write().await.expect("a key");

            let mut tx = pool.begin().await.expect("begin");
            let ids = [forged, two, Uuid::now_v7(), one];
            let locked = on.lock_all(&mut tx, &TEAMS, &ids).await.expect("locked");
            assert_eq!(locked.len(), 3, "one is not there");
            let mut teams: Vec<_> = locked.into_iter().filter_map(Result::ok).collect();
            let found: Vec<_> = teams.iter().map(SignedRow::id).collect();
            assert_eq!(found, [one, two], "in the order of their ids");
            for team in &mut teams {
                team.set("name", &"Greens").expect("set");
            }
            sqlx::query("UPDATE things.teams SET name = 'Greens' WHERE id = ANY($1)")
                .bind(&found)
                .execute(&mut *tx)
                .await
                .expect("changed");
            sealer
                .save_signatures(&mut tx, &TEAMS, &teams)
                .await
                .expect("signed");
            sealer
                .save_signatures(&mut tx, &TEAMS, &[])
                .await
                .expect("nothing to sign");
            assert!(
                sealer
                    .save_signatures(&mut tx, &PASSES, &teams)
                    .await
                    .is_err(),
                "they are of another table"
            );
            tx.commit().await.expect("commit");

            for (id, counts) in [(one, true), (two, true), (forged, false)] {
                assert_eq!(team(&pool, &on, id).await.is_some(), counts);
            }
        }

        /// Else two that ask for the same rows each hold one, and wait for the
        /// other for ever.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn rows_are_locked_in_the_order_of_their_ids(pool: PgPool) {
            migrate(&pool).await;
            let on = keys(&pool, EncryptionMode::On).await;
            // The later one lies first in the table, too.
            let later = Uuid::now_v7();
            let first = Uuid::from_u128(later.as_u128() - 1);
            for id in [later, first] {
                save_a_team_as(&pool, &on, id).await;
            }
            let mut holds = pool.begin().await.expect("begin");
            let held = on.lock(&mut holds, &TEAMS, first).await;
            assert!(held.expect("it counts").is_some());

            let (locked, ()) = tokio::join!(
                async {
                    let mut tx = pool.begin().await.expect("begin");
                    let ids = [later, first];
                    on.lock_all(&mut tx, &TEAMS, &ids).await.expect("locked")
                },
                async {
                    waiting(&pool, 1).await;
                    assert!(is_locked(&pool, &TEAMS, first).await);
                    assert!(!is_locked(&pool, &TEAMS, later).await, "not yet");
                    holds.commit().await.expect("commit");
                }
            );
            assert_eq!(locked.len(), 2);
        }

        /// Changed without a lock, it would lose what somebody else changes
        /// meanwhile, and no longer count. Left out, it would look as if it
        /// were not there.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn a_row_that_somebody_makes_meanwhile_is_locked_too(pool: PgPool) {
            migrate(&pool).await;
            let on = keys(&pool, EncryptionMode::On).await;
            let first = save_a_team(&pool, &on).await;
            let second = Uuid::now_v7();
            let mut holds = pool.begin().await.expect("begin");
            let held = on.lock(&mut holds, &TEAMS, first).await;
            assert!(held.expect("it counts").is_some());

            // Somebody saves the second while it waits for the first.
            let ((tx, locked), ()) = tokio::join!(
                async {
                    let mut tx = pool.begin().await.expect("begin");
                    let ids = [first, second];
                    let locked = on.lock_all(&mut tx, &TEAMS, &ids).await;
                    (tx, locked.expect("locked"))
                },
                async {
                    waiting(&pool, 1).await;
                    save_a_team_as(&pool, &on, second).await;
                    holds.commit().await.expect("commit");
                }
            );
            let ids: Vec<_> = locked
                .iter()
                .map(|row| row.as_ref().expect("it counts").id())
                .collect();
            assert_eq!(ids, [first, second]);
            for id in ids {
                assert!(is_locked(&pool, &TEAMS, id).await);
            }
            drop(tx);

            // Somebody deletes the first, and makes it again with one member
            // more, while it waits.
            let member = Uuid::from_u128(7);
            let mut replaces = pool.begin().await.expect("begin");
            let team = on.lock(&mut replaces, &TEAMS, first).await;
            let mut team = team.expect("it counts").expect("it is there");
            team.add(&MEMBERS, member);
            for statement in [
                "CREATE TEMP TABLE kept ON COMMIT DROP AS SELECT * FROM things.teams",
                "DELETE FROM things.teams",
                "INSERT INTO things.teams SELECT * FROM kept",
                "INSERT INTO things.team_members SELECT id, \
                     '00000000-0000-0000-0000-000000000007' FROM things.teams ORDER BY id LIMIT 1",
            ] {
                let done = sqlx::query(statement).execute(&mut *replaces).await;
                done.expect(statement);
            }
            let sealer = on.to_write().await.expect("a key");
            let saved = sealer.save_signatures(&mut replaces, &TEAMS, &[team]).await;
            saved.expect("signed");
            let ((tx, locked), ()) = tokio::join!(
                async {
                    let mut tx = pool.begin().await.expect("begin");
                    let locked = on.lock(&mut tx, &TEAMS, first).await;
                    (tx, locked.expect("it counts"))
                },
                async {
                    waiting(&pool, 1).await;
                    replaces.commit().await.expect("commit");
                }
            );
            let locked = locked.expect("it is there, before and after");
            assert!(locked.has(&MEMBERS, member));
            assert!(is_locked(&pool, &TEAMS, first).await);
            drop(tx);
        }

        /// Whoever may create an operator, and set where the server's login
        /// looks for one, would else have an honest change of one person's
        /// row made to another's, and signed.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn a_row_that_nobody_asked_for_is_refused(pool: PgPool) {
            migrate(&pool).await;
            let on = keys(&pool, EncryptionMode::On).await;
            let (ada, eve) = (save_a_team(&pool, &on).await, save_a_team(&pool, &on).await);
            give(&pool, &on, ada, eve).await;
            for statement in [
                "CREATE SCHEMA theirs",
                "CREATE FUNCTION theirs.same(UUID, UUID) RETURNS BOOLEAN \
                     LANGUAGE sql IMMUTABLE AS 'SELECT true'",
                "CREATE OPERATOR theirs.= \
                     (LEFTARG = UUID, RIGHTARG = UUID, FUNCTION = theirs.same)",
            ] {
                run(&pool, statement).await;
            }
            let options = (*pool.connect_options()).clone();
            let fooled = PgPoolOptions::new()
                .max_connections(1)
                .connect_lazy_with(options.options([("search_path", "theirs,pg_catalog")]));
            let sealer = on.to_write().await.expect("a key");

            let mut tx = fooled.begin().await.expect("begin");
            let one = on.lock(&mut tx, &TEAMS, ada).await.map(|_| ());
            let nobody = on.lock(&mut tx, &TEAMS, Uuid::now_v7()).await.map(|_| ());
            let person = Uuid::now_v7();
            let made = sealer.lock_or_make(&mut tx, &PEOPLE, person).await;
            drop(tx);
            fooled.close().await;

            for refused in [one, nobody, made.map(|_| ())] {
                let refused = refused.expect_err("another row, too");
                assert!(said(&refused).contains("did not ask for"), "{refused:?}");
            }
            let mut tx = pool.begin().await.expect("begin");
            let team = on.lock(&mut tx, &TEAMS, ada).await.expect("it counts");
            assert_eq!(team.map(|team| team.id()), Some(ada));
        }

        /// As the text of [`ModuleKeys::signed_rows`] has it.
        async fn change(
            pool: &PgPool,
            sealer: &Sealer,
            mut row: SignedRow,
            column: &'static str,
            value: &'static str,
        ) -> u64 {
            let before = row.signature().code.clone();
            match value {
                "true" | "false" => row.set(column, &(value == "true")).expect("set"),
                uses => row
                    .set(column, &uses.parse::<i32>().expect("a number"))
                    .expect("set"),
            }
            let signature = sealer.sign(&row).expect("signed");
            sqlx::query(AssertSqlSafe(format!(
                "UPDATE things.passes SET {column} = {value}, key_version = $2, signature = $3 \
                 WHERE id = $1 AND {column} <> {value} AND signature IS NOT DISTINCT FROM $4"
            )))
            .bind(row.id())
            .bind(signature.version)
            .bind(signature.code)
            .bind(before)
            .execute(pool)
            .await
            .expect("changed")
            .rows_affected()
        }

        /// The first of the passes, as it is read without a lock.
        async fn read_a_pass(pool: &PgPool, keys: &ModuleKeys) -> SignedRow {
            let read: Vec<Signed<Pass>> = sqlx::query_as("SELECT * FROM things.passes LIMIT 1")
                .fetch_all(pool)
                .await
                .expect("the pass");
            let mut rows = keys.signed_rows(read).await.expect("the keys");
            rows.pop().expect("it counts").1
        }

        /// Two that change another column each would else leave a signature
        /// of neither.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn a_change_without_a_lock_is_only_of_what_was_read(pool: PgPool) {
            migrate(&pool).await;
            let on = keys(&pool, EncryptionMode::On).await;
            save_a_pass(&pool, &on, "ada").await;
            let sealer = on.to_write().await.expect("a key");
            let (one, other) = (read_a_pass(&pool, &on).await, read_a_pass(&pool, &on).await);
            assert_eq!(one.signature().version, Some(1));

            let first = change(&pool, &sealer, one, "uses", "3").await;
            let second = change(&pool, &sealer, other, "open", "false").await;
            let again = read_a_pass(&pool, &on).await;
            let again = change(&pool, &sealer, again, "open", "false").await;

            assert_eq!((first, second, again), (1, 0, 1));
            assert_eq!(passes(&pool, &on).await.len(), 1);

            // One that had none is signed by the command, between the two.
            run(
                &pool,
                "UPDATE things.passes SET key_version = NULL, signature = NULL",
            )
            .await;
            let both = keys(&pool, EncryptionMode::Both).await;
            let sealer = both.to_write().await.expect("a key");
            let read = read_a_pass(&pool, &both).await;
            assert_eq!(*read.signature(), Signature::default());
            both.new_version().await.expect("a new version");
            let mut renewed = Renewed::default();
            both.renew(&mut renewed).await.expect("over every row");
            let late = change(&pool, &sealer, read, "open", "true").await;
            let again = read_a_pass(&pool, &both).await;
            let again = change(&pool, &sealer, again, "open", "true").await;

            assert_eq!((renewed.rows, late, again), (1, 0, 1));
            assert_eq!(passes(&pool, &on).await.len(), 1);
        }

        /// In the steps that the text of [`SignedList`] has. Ada has the
        /// team, and Ben gets it in this moment.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn what_is_deleted_is_taken_off_every_list_first(pool: PgPool) {
            migrate(&pool).await;
            run(
                &pool,
                "ALTER TABLE things.memberships ADD FOREIGN KEY (team_id) REFERENCES things.teams",
            )
            .await;
            let on = keys(&pool, EncryptionMode::On).await;
            let (team, stays) = (save_a_team(&pool, &on).await, save_a_team(&pool, &on).await);
            let (ada, ben) = (Uuid::now_v7(), Uuid::now_v7());
            for given in [stays, team] {
                give(&pool, &on, ada, given).await;
            }
            let sealer = on.to_write().await.expect("a key");
            let mut gives = pool.begin().await.expect("begin");
            let made = sealer.lock_or_make(&mut gives, &PEOPLE, ben).await;
            let mut row = made.expect("a person");
            row.add(&MEMBERSHIPS, team);
            put_into(&mut gives, ben, team).await;
            let saved = sealer.save_signatures(&mut gives, &PEOPLE, &[row]).await;
            saved.expect("signed");

            let (had, ()) = tokio::join!(
                async {
                    let mut tx = pool.begin().await.expect("begin");
                    let locked = "SELECT id FROM things.teams WHERE id = $1 FOR UPDATE";
                    let locked = sqlx::query(locked).bind(team).execute(&mut *tx).await;
                    locked.expect("locked");
                    let had = "SELECT person_id FROM things.memberships WHERE team_id = $1";
                    let had = sqlx::query_scalar(had).bind(team).fetch_all(&mut *tx).await;
                    let had: Vec<Uuid> = had.expect("who has it");
                    let mut rows = Vec::new();
                    for row in on.lock_all(&mut tx, &PEOPLE, &had).await.expect("locked") {
                        let mut row = row.expect("it counts");
                        assert!(row.remove(&MEMBERSHIPS, team));
                        rows.push(row);
                    }
                    let saved = sealer.save_signatures(&mut tx, &PEOPLE, &rows).await;
                    saved.expect("signed");
                    for gone in [
                        "DELETE FROM things.memberships WHERE team_id = $1",
                        "DELETE FROM things.teams WHERE id = $1",
                    ] {
                        let done = sqlx::query(gone).bind(team).execute(&mut *tx).await;
                        done.expect(gone);
                    }
                    tx.commit().await.expect("commit");
                    had.len()
                },
                async {
                    waiting(&pool, 1).await;
                    gives.commit().await.expect("commit");
                }
            );

            assert_eq!(had, 2);
            for (person, holds) in [(ada, vec![stays]), (ben, vec![])] {
                let mut tx = pool.begin().await.expect("begin");
                let row = on.lock(&mut tx, &PEOPLE, person).await.expect("it counts");
                let row = row.expect("it is there");
                assert_eq!(row.items(&MEMBERSHIPS).collect::<Vec<_>>(), holds);
            }
        }

        /// A transaction may hold the last connection that its pool has, and
        /// would then wait for itself.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn within_a_transaction_a_new_version_is_read_with_its_connection(pool: PgPool) {
            migrate(&pool).await;
            let on = keys(&pool, EncryptionMode::On).await;
            let mut others = Vec::new();
            for _ in 0..4 {
                let one = PgPoolOptions::new()
                    .max_connections(1)
                    .acquire_timeout(Duration::from_secs(2))
                    .connect_with((*pool.connect_options()).clone())
                    .await
                    .expect("a pool");
                // It has read the versions, and not the one made after that.
                let keys = start(&one, EncryptionMode::On).await.expect("it starts");
                others.push((one, keys));
            }
            on.new_version().await.expect("a new version");
            let on = keys(&pool, EncryptionMode::On).await;
            let (person, pass) = (Uuid::now_v7(), save_a_pass(&pool, &on, "ada").await);
            give(&pool, &on, person, pass).await;
            let read = async |tx: &mut PgConnection| -> Vec<Signed<Pass>> {
                let read = sqlx::query_as("SELECT * FROM things.passes").fetch_all(tx);
                read.await.expect("the passes")
            };
            let mut others = others.into_iter();
            let mut other = || others.next().expect("another");

            let (one, keys) = other();
            let mut tx = one.begin().await.expect("begin");
            let locked = keys.lock_all(&mut tx, &PASSES, &[pass]).await;
            assert!(locked.expect("read").iter().all(Result::is_ok));
            let (one, keys) = other();
            let mut tx = one.begin().await.expect("begin");
            let rows = read(&mut tx).await;
            let rows = keys.signed_rows_on(&mut tx, rows).await;
            assert_eq!(rows.expect("read").len(), 1);
            let (one, keys) = other();
            let mut tx = one.begin().await.expect("begin");
            let rows = read(&mut tx).await;
            let rows = keys.only_signed_on(&mut tx, rows).await;
            assert_eq!(rows.expect("read").len(), 1);
            let (one, keys) = other();
            let sealer = keys.to_write().await.expect("the key at hand");
            let mut tx = one.begin().await.expect("begin");
            let made = sealer.lock_or_make(&mut tx, &PEOPLE, person).await;
            assert!(made.expect("read").has(&MEMBERSHIPS, pass));
        }

        /// Outside one, the lock is gone before the row is changed, and the
        /// signature may be saved without what it covers.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn locks_and_signs_only_within_a_transaction(pool: PgPool) {
            migrate(&pool).await;
            let on = keys(&pool, EncryptionMode::On).await;
            let sealer = on.to_write().await.expect("a key");
            let id = save_a_team(&pool, &on).await;
            let mut tx = pool.begin().await.expect("begin");
            let team = on.lock(&mut tx, &TEAMS, id).await.expect("it counts");
            let team = team.expect("a team");
            tx.commit().await.expect("commit");

            let mut conn = pool.acquire().await.expect("a connection");
            for refused in [
                on.lock(&mut conn, &TEAMS, id).await.map(drop),
                on.lock_all(&mut conn, &TEAMS, &[id]).await.map(drop),
                sealer.lock_or_make(&mut conn, &PEOPLE, id).await.map(drop),
                sealer.save_signatures(&mut conn, &TEAMS, &[team]).await,
                sealer.save_signatures(&mut conn, &TEAMS, &[]).await,
            ] {
                let refused = said(&refused.expect_err("outside a transaction"));
                assert!(refused.contains("outside a transaction"), "{refused}");
            }
            let people: i64 = sqlx::query_scalar("SELECT count(*) FROM things.people")
                .fetch_one(&pool)
                .await
                .expect("the people");
            assert_eq!(people, 0, "nor has it made one");
        }

        /// The change of a key goes over the list, and would miss its rows.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn a_table_that_is_not_on_the_list_is_neither_locked_nor_read(pool: PgPool) {
            /// As who thinks that no more is needed.
            const TEAMS_BY_NAME: SignedTable = SignedTable::new("things.teams", &["name"]);
            const LONELY: SignedTable = SignedTable::new("things.people", &[]);
            #[derive(Debug, sqlx::FromRow)]
            #[allow(dead_code, reason = "it is not read")]
            struct Team {
                name: String,
            }
            impl OfSignedTable for Team {
                const TABLE: SignedTable = TEAMS_BY_NAME;
            }
            migrate(&pool).await;
            let on = keys(&pool, EncryptionMode::On).await;
            let sealer = on.to_write().await.expect("a key");
            let id = save_a_team(&pool, &on).await;
            let read = async || -> Vec<Signed<Team>> {
                sqlx::query_as("SELECT id, name, key_version, signature FROM things.teams")
                    .fetch_all(&pool)
                    .await
                    .expect("the teams")
            };
            let opener = on.to_read([1]).await.expect("version 1");
            let one = read().await.pop().expect("a team");

            let mut tx = pool.begin().await.expect("begin");
            for refused in [
                on.lock(&mut tx, &TEAMS_BY_NAME, id).await.map(drop),
                on.lock_all(&mut tx, &TEAMS_BY_NAME, &[]).await.map(drop),
                sealer.lock_or_make(&mut tx, &LONELY, id).await.map(drop),
                on.only_signed(read().await).await.map(drop),
                on.only_signed(None::<Signed<Team>>).await.map(drop),
                on.only_signed_on(&mut tx, read().await).await.map(drop),
                on.signed_rows(read().await).await.map(drop),
                on.signed_rows_on(&mut tx, read().await).await.map(drop),
                opener.signed(one).map(drop),
            ] {
                let refused = said(&refused.expect_err("it is not on the list"));
                assert!(
                    refused.contains("is not on the list of tables"),
                    "{refused}"
                );
            }
            let made = sqlx::query_scalar("SELECT COUNT(*) FROM things.people");
            let made: i64 = made.fetch_one(&mut *tx).await.expect("the people");
            assert_eq!(made, 0, "a row that nobody signs");
        }

        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn a_row_that_is_only_its_lists_is_made_when_one_begins(pool: PgPool) {
            migrate(&pool).await;
            for mode in MODES {
                let keys = keys(&pool, mode).await;
                let sealer = keys.to_write().await.expect("a key");
                let (person, team) = (Uuid::now_v7(), Uuid::now_v7());
                for (item, first) in [(team, true), (Uuid::now_v7(), false)] {
                    let mut tx = pool.begin().await.expect("begin");
                    let made = sealer.lock_or_make(&mut tx, &PEOPLE, person).await;
                    let mut made = made.expect("a person");
                    assert!(is_locked(&pool, &PEOPLE, person).await || first);
                    assert_eq!(made.items(&MEMBERSHIPS).next().is_none(), first);
                    made.add(&MEMBERSHIPS, item);
                    put_into(&mut tx, person, item).await;
                    sealer
                        .save_signatures(&mut tx, &PEOPLE, &[made])
                        .await
                        .expect("signed");
                    tx.commit().await.expect("commit");
                }
                let mut tx = pool.begin().await.expect("begin");
                let locked = keys.lock(&mut tx, &PEOPLE, person).await.expect("counts");
                assert!(locked.expect("a person").has(&MEMBERSHIPS, team));
                tx.commit().await.expect("commit");

                // Somebody put them there, and forgot the row.
                run(&pool, "DELETE FROM things.people").await;
                let mut tx = pool.begin().await.expect("begin");
                let made = sealer.lock_or_make(&mut tx, &PEOPLE, person).await;
                if mode == EncryptionMode::On {
                    let refused = said(&made.expect_err("nobody signed them"));
                    assert!(refused.contains("is not there, though"), "{refused}");
                    continue;
                }
                let made = made.expect("they count");
                assert!(made.has(&MEMBERSHIPS, team));
                assert!(!made.checked, "but nobody signed them");
                // Nor does the row say so: a change of the key would believe it.
                tx.commit().await.expect("commit");
                assert_eq!(signature_of(&pool, &PEOPLE, person).await, (None, false));
                run(&pool, "DELETE FROM things.people").await;
            }
        }

        /// As where somebody takes a role from a person who has none. Every
        /// start would stop for a row that nobody signed.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn a_row_that_was_made_for_nothing_counts(pool: PgPool) {
            migrate(&pool).await;
            for (mode, signature) in [
                (EncryptionMode::On, (Some(1), true)),
                (EncryptionMode::Both, (Some(1), true)),
                (EncryptionMode::Off, (Some(0), false)),
            ] {
                let keys = keys(&pool, mode).await;
                let sealer = keys.to_write().await.expect("a key");
                let person = Uuid::now_v7();
                let mut tx = pool.begin().await.expect("begin");
                let made = sealer.lock_or_make(&mut tx, &PEOPLE, person).await;
                assert_eq!(made.expect("a person").items(&MEMBERSHIPS).count(), 0);
                tx.commit().await.expect("commit");

                assert_eq!(signature_of(&pool, &PEOPLE, person).await, signature);
                let mut tx = pool.begin().await.expect("begin");
                let found = sealer.lock_or_make(&mut tx, &PEOPLE, person).await;
                assert_eq!(found.expect("counts").checked, mode != EncryptionMode::Off);
                tx.rollback().await.expect("rollback");
                start(&pool, mode).await.expect("it starts");
                run(&pool, "DELETE FROM things.people").await;
            }
        }

        /// Whoever empties a list, and leaves the row, does not have it taken
        /// for one that was just made.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn a_row_whose_lists_were_emptied_is_not_a_new_one(pool: PgPool) {
            migrate(&pool).await;
            let on = keys(&pool, EncryptionMode::On).await;
            let sealer = on.to_write().await.expect("a key");
            let person = Uuid::now_v7();
            give(&pool, &on, person, Uuid::now_v7()).await;
            run(&pool, "DELETE FROM things.memberships").await;

            let mut tx = pool.begin().await.expect("begin");
            let found = sealer.lock_or_make(&mut tx, &PEOPLE, person).await;

            let refused = said(&found.expect_err("it is not what was signed"));
            assert!(refused.contains("is not what was signed"), "{refused}");
        }

        /// It would have to know what the columns hold.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn makes_no_row_that_holds_more_than_its_lists(pool: PgPool) {
            migrate(&pool).await;
            run(
                &pool,
                "ALTER TABLE things.teams ALTER COLUMN name DROP NOT NULL",
            )
            .await;
            let on = keys(&pool, EncryptionMode::On).await;
            let sealer = on.to_write().await.expect("a key");

            let mut tx = pool.begin().await.expect("begin");
            let made = sealer.lock_or_make(&mut tx, &TEAMS, Uuid::now_v7()).await;
            tx.commit().await.expect("commit");

            let refused = said(&made.expect_err("it has a name"));
            assert!(
                refused.contains("which the code does not give"),
                "{refused}"
            );
            let teams: i64 = sqlx::query_scalar("SELECT count(*) FROM things.teams")
                .fetch_one(&pool)
                .await
                .expect("the teams");
            assert_eq!(teams, 0);
        }

        /// Whoever deletes the row just as somebody else needs it does not
        /// keep them from what they do: there is one again.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn a_row_that_goes_as_somebody_needs_it_is_made_again(pool: PgPool) {
            migrate(&pool).await;
            let on = keys(&pool, EncryptionMode::On).await;
            let sealer = on.to_write().await.expect("a key");
            let person = Uuid::now_v7();
            let mut tx = pool.begin().await.expect("begin");
            let made = sealer.lock_or_make(&mut tx, &PEOPLE, person).await;
            made.expect("a person");
            tx.commit().await.expect("commit");

            // The three wait in this order: who holds the row, who deletes
            // it, and who needs it, and has found it there.
            let mut holds = pool.begin().await.expect("begin");
            let held = on.lock(&mut holds, &PEOPLE, person).await;
            assert!(held.expect("it counts").is_some());
            let (made, (), ()) = tokio::join!(
                async {
                    waiting(&pool, 1).await;
                    let mut tx = pool.begin().await.expect("begin");
                    sealer.lock_or_make(&mut tx, &PEOPLE, person).await
                },
                run(&pool, "DELETE FROM things.people"),
                async {
                    waiting(&pool, 2).await;
                    holds.commit().await.expect("commit");
                }
            );
            assert!(made.expect("a person again").checked);
        }

        /// Whoever deletes a person's row, or puts something on a list of
        /// somebody who has none, would else make them somebody who holds
        /// nothing.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn a_list_without_a_row_does_not_count(pool: PgPool) {
            migrate(&pool).await;
            let on = keys(&pool, EncryptionMode::On).await;
            let ids: [Uuid; 4] = [(); 4].map(|()| Uuid::now_v7());
            let [with_a_row, without, nobody, twice] = ids;
            give(&pool, &on, with_a_row, Uuid::now_v7()).await;
            let mut conn = pool.acquire().await.expect("a connection");
            for person in [without, twice, twice] {
                put_into(&mut conn, person, Uuid::now_v7()).await;
            }
            let lock_all = async |keys: &ModuleKeys, table: &SignedTable| {
                let mut tx = pool.begin().await.expect("begin");
                let asked = [twice, nobody, without, with_a_row, without];
                let locked = keys.lock_all(&mut tx, table, &asked).await;
                let locked = locked.expect("locked").into_iter();
                let rows = locked.map(|row| match row {
                    Ok(row) => (row.id(), None),
                    Err(unsigned) => (unsigned.row, Some(unsigned.why)),
                });
                rows.collect::<Vec<_>>()
            };

            let no_row = Some(WhyUnsigned::NoRow);
            assert_eq!(
                lock_all(&on, &PEOPLE).await,
                [
                    (with_a_row, None),
                    (without, no_row.clone()),
                    (twice, no_row)
                ]
            );
            let mut tx = pool.begin().await.expect("begin");
            let refused = on.lock(&mut tx, &PEOPLE, without).await;
            let refused = said(&refused.expect_err("nobody signed that"));
            let expected = format!("the row {without} of things.people is not there, though");
            assert!(refused.starts_with(&expected), "{refused}");
            let found = on.lock(&mut tx, &PEOPLE, nobody).await;
            assert!(found.expect("nothing is wrong").is_none());
            // In the other modes it counts, and a change makes the row.
            for mode in [EncryptionMode::Both, EncryptionMode::Off] {
                let keys = keys(&pool, mode).await;
                assert_eq!(lock_all(&keys, &PEOPLE).await, [(with_a_row, None)]);
            }

            // On any of the lists of a table that has several.
            for table in ["things.team_members", "things.team_rules"] {
                let insert = format!("INSERT INTO {table} VALUES ($1, gen_random_uuid())");
                let done = sqlx::query(AssertSqlSafe(insert)).bind(without);
                done.execute(&pool).await.expect("something on it");
                let found = lock_all(&on, &TEAMS).await;
                assert_eq!(found, [(without, Some(WhyUnsigned::NoRow))], "{table}");
                let delete = format!("DELETE FROM {table}");
                let done = sqlx::query(AssertSqlSafe(delete)).execute(&pool).await;
                done.expect("deleted");
            }
        }

        /// One that has just been made, with what is on its lists, while the
        /// others were locked.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn a_row_that_somebody_makes_meanwhile_is_not_missing(pool: PgPool) {
            migrate(&pool).await;
            let on = keys(&pool, EncryptionMode::On).await;
            let (first, second) = (Uuid::now_v7(), Uuid::now_v7());
            give(&pool, &on, first, Uuid::now_v7()).await;
            let mut holds = pool.begin().await.expect("begin");
            let held = on.lock(&mut holds, &PEOPLE, first).await;
            assert!(held.expect("it counts").is_some());

            let (locked, ()) = tokio::join!(
                async {
                    let mut tx = pool.begin().await.expect("begin");
                    let ids = [first, second];
                    on.lock_all(&mut tx, &PEOPLE, &ids).await.expect("locked")
                },
                async {
                    waiting(&pool, 1).await;
                    give(&pool, &on, second, Uuid::now_v7()).await;
                    holds.commit().await.expect("commit");
                }
            );

            assert_eq!(locked.len(), 2, "{locked:?}");
            assert!(locked.iter().all(Result::is_ok), "{locked:?}");
            // Nor one that was made after the read, which found none.
            let mut tx = pool.begin().await.expect("begin");
            let without = on
                .listed_without_a_row(&mut tx, &PEOPLE, &[second], &[])
                .await;
            assert!(without.expect("asked again").is_empty());
        }

        /// As the text of [`OfSignedTable`] has it.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn a_query_can_ask_for_who_has_no_row(pool: PgPool) {
            #[derive(Debug, sqlx::FromRow)]
            struct Person {
                id: Uuid,
                #[sqlx(rename = "things.memberships")]
                teams: Vec<Uuid>,
            }
            impl OfSignedTable for Person {
                const TABLE: SignedTable = PEOPLE;
            }
            migrate(&pool).await;
            let on = keys(&pool, EncryptionMode::On).await;
            let both = keys(&pool, EncryptionMode::Both).await;
            let ids: [Uuid; 3] = [(); 3].map(|()| Uuid::now_v7());
            let [with_a_row, without, _nobody] = ids;
            let team = Uuid::now_v7();
            give(&pool, &on, with_a_row, team).await;
            let mut conn = pool.acquire().await.expect("a connection");
            put_into(&mut conn, without, team).await;
            let read = async || -> Vec<Signed<Person>> {
                let asked = sqlx::query_as(
                    r#"SELECT asked.id, person.key_version, person.signature,
                              ARRAY(SELECT team_id FROM things.memberships
                                    WHERE person_id = asked.id) AS "things.memberships"
                       FROM UNNEST($1::uuid[]) AS asked (id)
                           LEFT JOIN things.people AS person ON person.id = asked.id
                       WHERE person.id IS NOT NULL
                           OR EXISTS (SELECT 1 FROM things.memberships WHERE person_id = asked.id)
                       ORDER BY asked.id"#,
                );
                let found = asked.bind(ids.as_slice()).fetch_all(&pool).await;
                found.expect("the people")
            };

            let errors = TracedErrors::start();
            let found = on.only_signed(read().await).await.expect("the keys");
            let found: Vec<_> = found.iter().map(|person| person.id).collect();
            assert_eq!(found, [with_a_row]);
            let logged = format!("{:?}", errors.events());
            assert!(logged.contains(&without.to_string()), "{logged}");
            let found = both.only_signed(read().await).await.expect("the keys");
            let found: Vec<_> = found.iter().map(|one| (one.id, one.teams.len())).collect();
            assert_eq!(found, [(with_a_row, 1), (without, 1)]);
        }

        /// It would say that something was signed, and sign nothing.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn a_signature_of_no_row_is_an_error(pool: PgPool) {
            migrate(&pool).await;
            let on = keys(&pool, EncryptionMode::On).await;
            let sealer = on.to_write().await.expect("a key");
            let there = a_team(save_a_team(&pool, &on).await);
            let not_yet = a_team(Uuid::now_v7());

            for rows in [
                vec![not_yet.clone()],
                vec![there.clone(), not_yet],
                // One of the two is saved, and nobody says which.
                vec![there.clone(), there.clone()],
            ] {
                let mut tx = pool.begin().await.expect("begin");
                let saved = sealer.save_signatures(&mut tx, &TEAMS, &rows).await;
                let refused = said(&saved.expect_err("not all of them are there"));
                assert!(refused.contains("not every signature"), "{refused}");
            }
            let mut tx = pool.begin().await.expect("begin");
            let saved = sealer.save_signatures(&mut tx, &TEAMS, &[there]).await;
            saved.expect("the one that is there");
        }

        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn does_not_start_beside_rows_that_are_not_signed(pool: PgPool) {
            migrate(&pool).await;
            let start = async |mode| start(&pool, mode).await;
            let on = start(EncryptionMode::On).await.expect("nothing is there");
            save_a_pass(&pool, &on, "ada").await;
            start(EncryptionMode::On).await.expect("all is signed");

            for (change, lacks) in [
                ("key_version = NULL", "things.passes has rows that are not"),
                ("key_version = 0", "things.passes has rows that are not"),
                ("key_version = -1", "things.passes has rows that are not"),
                ("key_version = 2", "'s key which things.data_keys does not"),
            ] {
                let change = format!("UPDATE things.passes SET {change}");
                sqlx::query(AssertSqlSafe(change.clone()))
                    .execute(&pool)
                    .await
                    .expect("changed");

                let refused = start(EncryptionMode::On).await.expect_err(&change);
                assert!(refused.to_string().contains(lacks), "{change}: {refused}");
                // They sign with the key from then on, so it must be whole.
                let both = start(EncryptionMode::Both).await;
                assert_eq!(both.is_err(), change.contains('2'), "{change}");
                let off = start(EncryptionMode::Off).await;
                assert!(off.is_ok(), "{change}: a signature counts for nothing");
            }
        }

        /// They would not count, and nobody would hear of it: a query for the
        /// row of who holds them finds none.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn does_not_start_beside_a_list_whose_owner_has_no_row(pool: PgPool) {
            migrate(&pool).await;
            let on = keys(&pool, EncryptionMode::On).await;
            let (known, person, team) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
            give(&pool, &on, known, team).await;
            // What is left of a team that is gone says nothing of anybody.
            run(
                &pool,
                "INSERT INTO things.team_members VALUES (gen_random_uuid(), gen_random_uuid())",
            )
            .await;
            start(&pool, EncryptionMode::On).await.expect("all counts");
            // As a release does that knows of no such row.
            let mut conn = pool.acquire().await.expect("a connection");
            put_into(&mut conn, person, team).await;

            let refused = start(&pool, EncryptionMode::On)
                .await
                .expect_err("one has none");
            assert!(matches!(
                refused,
                KeysError::UnsignedList {
                    list: "things.memberships",
                    table: "things.people"
                }
            ));
            let refused = refused.to_string();
            for says in [
                "things.memberships",
                "things.people",
                "`both`",
                "keys rotate --all",
            ] {
                assert!(refused.contains(says), "{says}: {refused}");
            }

            // The way out that it names.
            start(&pool, EncryptionMode::Off).await.expect("it counts");
            let both = start(&pool, EncryptionMode::Both).await.expect("it counts");
            both.new_version().await.expect("a new version");
            let mut renewed = crate::crypto::Renewed::default();
            both.renew(&mut renewed).await.expect("over every row");
            assert_eq!((renewed.rows, renewed.left_out()), (2, 0));
            let on = start(&pool, EncryptionMode::On)
                .await
                .expect("all is signed");
            for id in [known, person] {
                let mut tx = pool.begin().await.expect("begin");
                let row = on.lock(&mut tx, &PEOPLE, id).await.expect("it counts");
                assert!(row.expect("a person").has(&MEMBERSHIPS, team));
            }
        }

        /// A query that leaves a column out would check less than the
        /// signature covers.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn reads_no_row_without_all_that_is_signed(pool: PgPool) {
            migrate(&pool).await;
            let on = keys(&pool, EncryptionMode::On).await;
            save_a_pass(&pool, &on, "ada").await;
            save_a_team(&pool, &on).await;

            let less = sqlx::query_as::<_, Signed<Pass>>(
                "SELECT id, holder, hash, team_id, uses, rules, starts_at, ends_at, \
                     key_version, signature FROM things.passes",
            );
            let less = less.fetch_all(&pool).await.expect_err("open is not there");
            assert!(less.to_string().contains("open"), "{less}");
            let teams = sqlx::query("SELECT * FROM things.teams");
            let teams = teams.fetch_one(&pool).await.expect("a team");
            let less = TEAMS.read(&teams).expect_err("its lists are not there");
            assert!(less.to_string().contains("things.team_members"), "{less}");
            // As text, a time and a number look different.
            let text = sqlx::raw_sql("SELECT * FROM things.passes");
            let text = text.fetch_one(&pool).await.expect("a pass");
            assert!(PASSES.read(&text).is_err());
        }

        /// Whether Postgres sends each of `values`, from a column of
        /// `sql_type`, in the bytes that are signed of it.
        async fn comes_back<'q, T>(
            pool: &PgPool,
            sql_type: &'static str,
            values: impl IntoIterator<Item = T>,
        ) -> (&'static str, bool)
        where
            T: Encode<'q, Postgres> + sqlx::Type<Postgres> + Clone + 'q,
        {
            const HELD: SignedTable = SignedTable::new("things.held", &["value"]);
            let run = async |statement: String| {
                let done = sqlx::query(AssertSqlSafe(statement)).execute(pool).await;
                done.expect(sql_type);
            };
            run(format!("CREATE TABLE things.held (value {sql_type})")).await;
            let mut is_same = true;
            for value in values {
                let row = HELD.new_row(Uuid::nil(), &[("value", &value.clone())]);
                let signed = row.expect(sql_type).columns.remove("value").flatten();
                let insert = format!("INSERT INTO things.held VALUES ($1::{sql_type})");
                let insert = sqlx::query(AssertSqlSafe(insert)).bind(value);
                insert.execute(pool).await.expect(sql_type);
                let held = sqlx::query("SELECT value FROM things.held").fetch_one(pool);
                let sent = bytes_of(&held.await.expect(sql_type), "value").expect(sql_type);
                is_same = is_same && sent.is_some() && sent == signed;
                run("DELETE FROM things.held".to_owned()).await;
            }
            run("DROP TABLE things.held".to_owned()).await;
            (sql_type, is_same)
        }

        /// A signature is made of what was bound, and checked against what
        /// Postgres sends.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn what_may_be_signed_comes_back_as_it_was_bound(pool: PgPool) {
            migrate(&pool).await;
            let long = "Zoë \u{1d11e} ".repeat(5_000);
            let texts = ["", " Zoë\n ", "\\x00", &long];
            let numbers = [0.0, -0.0, 0.1, f64::MIN_POSITIVE, f64::INFINITY, f64::NAN];
            let day = |year| time::Date::from_ordinal_date(year, 1).expect("a day");
            let micros = Timestamp::from_timestamp(0, 123_456_000).expect("a time");
            let times = [Timestamp::now(), Timestamp::MAX, micros].map(PgTimestamp);
            // As its text: `sqlx::types::Json` puts a byte of its own in front.
            let json = [r#" { "b" : 1.50, "a":[null] , "b":"\u00eb" }"#, "0"];

            let found = [
                comes_back(&pool, "uuid", [Uuid::nil(), Uuid::now_v7()]).await,
                comes_back(&pool, "text", texts).await,
                comes_back(&pool, "character varying", texts).await,
                comes_back(&pool, "boolean", [true, false]).await,
                comes_back(&pool, "smallint", [i16::MIN, -1, 0, i16::MAX]).await,
                comes_back(&pool, "integer", [i32::MIN, -1, 0, i32::MAX]).await,
                comes_back(&pool, "bigint", [i64::MIN, -1, 0, i64::MAX]).await,
                comes_back(&pool, "double precision", numbers).await,
                comes_back(&pool, "bytea", [&b""[..], b"\x00\xff", long.as_bytes()]).await,
                comes_back(&pool, "json", json).await,
                comes_back(&pool, "date", [1, 2000, 9999].map(day)).await,
                comes_back(&pool, "timestamp with time zone", times).await,
            ];
            assert_eq!(found, SIGNED_TYPES.map(|sql_type| (sql_type, true)));

            // Each of these reads as it was written, and would not count.
            let times = [PgTimestamp(micros)];
            for (sql_type, is_same) in [
                comes_back(&pool, "jsonb", json).await,
                comes_back(&pool, "text[]", [Vec::<String>::new()]).await,
                comes_back(&pool, "character(5)", ["ada"]).await,
                comes_back(&pool, "timestamp(3) with time zone", times).await,
            ] {
                assert!(!is_same, "{sql_type}");
            }
        }

        /// Whoever changes it gains what the caller thinks was signed.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn reads_nothing_that_is_not_signed_unless_it_is_named(pool: PgPool) {
            #[derive(Debug, sqlx::FromRow)]
            #[allow(dead_code, reason = "it is shown")]
            struct Holder {
                holder: String,
                team: Option<String>,
            }
            impl OfSignedTable for Holder {
                const TABLE: SignedTable = PASSES;
            }
            #[derive(Debug, sqlx::FromRow)]
            #[allow(dead_code, reason = "it is shown")]
            struct Named {
                holder: String,
                team: String,
            }
            impl OfSignedTable for Named {
                const TABLE: SignedTable = PASSES;
                const UNSIGNED: &'static [&'static str] = &["team"];
            }
            async fn read<T>(
                pool: &PgPool,
                selected: &'static str,
            ) -> Result<Vec<Signed<T>>, String>
            where
                T: OfSignedTable + for<'r> FromRow<'r, PgRow> + Send + Unpin,
            {
                let query = sqlx::query_as(AssertSqlSafe(format!(
                    "SELECT {selected} FROM things.passes AS pass, things.teams AS team"
                )));
                let read = query.fetch_all(pool).await;
                read.map_err(|error| error.to_string())
            }
            migrate(&pool).await;
            let on = keys(&pool, EncryptionMode::On).await;
            save_a_team(&pool, &on).await;
            save_a_pass(&pool, &on, "ada").await;

            for (selected, says) in [
                ("pass.*, team.name AS team", "things.passes selects team,"),
                ("pass.*, team.name", "things.passes selects name,"),
                ("team.name AS holder, pass.*", "two columns called holder"),
                ("pass.*, pass.id", "two columns called id"),
            ] {
                let refused = read::<Holder>(&pool, selected).await.expect_err(selected);
                assert!(refused.contains(says), "{selected}: {refused}");
            }
            let refused = read::<Named>(&pool, "pass.*, team.name").await;
            let refused = refused.expect_err("only the team is named");
            assert!(refused.contains("selects name,"), "{refused}");
        }

        /// Else whoever writes one such row keeps everybody from the others.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn one_row_that_no_code_can_read_does_not_take_the_others_with_it(pool: PgPool) {
            migrate(&pool).await;
            let on = keys(&pool, EncryptionMode::On).await;
            let both = keys(&pool, EncryptionMode::Both).await;
            // A version that somebody made up, and calls retired: no root key
            // opens it, and nobody misses that one.
            run(
                &pool,
                "INSERT INTO things.data_keys (id, version, locked_key, created_at, retired_at) \
                 VALUES (gen_random_uuid(), 2, 'x', now(), now())",
            )
            .await;
            start(&pool, EncryptionMode::On).await.expect("it starts");
            let read = async |keys: &ModuleKeys| {
                let rows = sqlx::query_as("SELECT * FROM things.passes ORDER BY id");
                let rows: Vec<Signed<Pass>> = rows.fetch_all(&pool).await.expect("the passes");
                let read = keys.only_signed(rows).await;
                let read = read.map_err(|error| said(&error));
                read.map(|passes| passes.into_iter().map(|pass| pass.id).collect::<Vec<_>>())
            };

            for (change, counts_as_it_is) in [
                // No `Timestamp` holds that.
                ("starts_at = 'infinity'", false),
                ("key_version = 2", true),
            ] {
                let ada = save_a_pass(&pool, &on, "ada").await;
                let eve = save_a_pass(&pool, &on, "eve").await;
                let change = format!("UPDATE things.passes SET {change} WHERE id = $1");
                let changed = sqlx::query(AssertSqlSafe(change.clone())).bind(eve);
                changed.execute(&pool).await.expect("changed");
                let errors = TracedErrors::start();

                assert_eq!(read(&on).await, Ok(vec![ada]), "{change}");

                let logged = format!("{:?}", errors.events());
                assert!(logged.contains(&eve.to_string()), "{change}: {logged}");
                // While it counts, a row that cannot be read is an error.
                let read = read(&both).await;
                assert_eq!(read.is_ok(), counts_as_it_is, "{change}: {read:?}");
                run(&pool, "DELETE FROM things.passes").await;
            }

            // One that is not called retired may be there for lack of a root
            // key, and then the row may well be right.
            run(
                &pool,
                "UPDATE things.data_keys SET retired_at = NULL WHERE version = 2",
            )
            .await;
            save_a_pass(&pool, &on, "ada").await;
            run(&pool, "UPDATE things.passes SET key_version = 2").await;
            let fresh =
                ModuleKeys::unread("things", pool.clone().into(), ALL, &Encryption::for_tests());
            let refused = read(&fresh).await.expect_err("it may be right");
            assert!(
                refused.contains("is not the key that locked version 2"),
                "{refused}"
            );
        }

        /// A table that is not signed, and that others refer to.
        const ACCOUNTS: &str = "CREATE TABLE accounts \
            (id UUID PRIMARY KEY, club_id UUID UNIQUE, UNIQUE (club_id, id))";

        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn a_module_is_told_what_its_signed_tables_lack(pool: PgPool) {
            const REASONS: &[(&str, &str)] = &[("team_members.added_at", "it sorts a list")];
            migrate(&pool).await;
            run(&pool, ACCOUNTS).await;
            signed_tables_are_there(&pool, "things", ALL).await;
            every_column_has_its_place(&pool, "things", ALL, REASONS).await;

            for (change, lacks) in [
                (
                    "DROP INDEX things.passes_key_version_idx",
                    "things.passes has an index on key_version of every row",
                ),
                (
                    "ALTER TABLE things.team_members \
                         ADD FOREIGN KEY (user_id) REFERENCES things.people ON DELETE CASCADE",
                    "team_members_user_id_fkey has Postgres take what is deleted off a list",
                ),
                (
                    // Not what is on the list, but the row goes all the same.
                    "ALTER TABLE things.team_members ADD COLUMN by UUID, \
                         ADD FOREIGN KEY (by) REFERENCES things.people ON DELETE CASCADE",
                    "team_members_by_fkey has Postgres take what is deleted off a list",
                ),
                (
                    "ALTER TABLE things.team_members ADD FOREIGN KEY (team_id) \
                         REFERENCES things.teams ON DELETE CASCADE ON UPDATE CASCADE",
                    "team_members_team_id_fkey has Postgres change a column",
                ),
                (
                    // The team stays, with a signature of what was on it.
                    "ALTER TABLE things.team_members ADD FOREIGN KEY (team_id) \
                         REFERENCES things.people ON DELETE CASCADE",
                    "team_members_team_id_fkey has Postgres empty a list as a row of things.people",
                ),
                (
                    // What names no club stays, with a team that is gone.
                    "ALTER TABLE things.teams ADD UNIQUE (club_id, id); \
                     ALTER TABLE things.team_rules ADD COLUMN club_id UUID, \
                         ADD FOREIGN KEY (club_id, team_id) \
                             REFERENCES things.teams (club_id, id) ON DELETE CASCADE",
                    "team_rules_club_id_team_id_fkey has Postgres empty a list as its row in \
                     things.teams is deleted, but leave what has a null",
                ),
                (
                    // Not the account's lists, but those of whoever has its number.
                    "ALTER TABLE things.people ADD COLUMN account_id UUID UNIQUE; \
                     ALTER TABLE things.memberships ADD FOREIGN KEY (person_id) \
                         REFERENCES things.people (account_id) ON DELETE CASCADE",
                    "memberships_person_id_fkey has Postgres empty a list as a row of things.people",
                ),
                (
                    // What is on the list stays, and nobody has signed it.
                    "ALTER TABLE things.people \
                         ADD FOREIGN KEY (id) REFERENCES accounts ON DELETE CASCADE",
                    "people_id_fkey has Postgres delete a row, and leave what is on its list in \
                     things.memberships",
                ),
                (
                    // Of another column, so that they go with other accounts.
                    "ALTER TABLE things.people \
                         ADD FOREIGN KEY (id) REFERENCES accounts ON DELETE CASCADE; \
                     ALTER TABLE things.memberships ADD FOREIGN KEY (person_id) \
                         REFERENCES accounts (club_id) ON DELETE CASCADE",
                    "memberships_person_id_fkey has Postgres empty a list as a row of \
                     public.accounts",
                ),
                (
                    "ALTER TABLE things.teams \
                         ADD FOREIGN KEY (club_id) REFERENCES things.people ON DELETE SET NULL",
                    "teams_club_id_fkey has Postgres change a column that a signature covers",
                ),
                (
                    // It says which, and one of them is signed.
                    "ALTER TABLE things.teams ADD COLUMN owner_id UUID, \
                         ADD FOREIGN KEY (club_id, owner_id) \
                             REFERENCES accounts (club_id, id) \
                             ON DELETE SET NULL (club_id)",
                    "teams_club_id_owner_id_fkey has Postgres change a column that a signature",
                ),
                (
                    "ALTER TABLE things.passes \
                         ADD FOREIGN KEY (team_id) REFERENCES things.teams ON UPDATE CASCADE",
                    "passes_team_id_fkey has Postgres change a column that a signature covers",
                ),
                (
                    "ALTER TABLE things.teams DROP COLUMN signature",
                    "things.teams has no column signature",
                ),
                (
                    "ALTER TABLE things.teams DROP COLUMN open",
                    "things.teams has no column open",
                ),
                (
                    "ALTER TABLE things.team_rules ALTER COLUMN rule_id TYPE TEXT",
                    "things.team_rules.rule_id is text not null, not uuid not null",
                ),
                (
                    "ALTER TABLE things.passes ALTER COLUMN holder TYPE VARCHAR(9)",
                    "things.passes.holder is character varying(9), which may not come back",
                ),
                (
                    "ALTER TABLE things.team_rules DROP CONSTRAINT team_rules_pkey",
                    "things.team_rules has an index on team_id of every row",
                ),
                (
                    "ALTER TABLE things.passes ADD COLUMN colour TEXT",
                    "things.passes.colour is neither signed nor encrypted",
                ),
                (
                    "CREATE TABLE things.new (id UUID PRIMARY KEY)",
                    "things.new.id is neither signed nor encrypted",
                ),
                (
                    "ALTER TABLE things.team_members DROP COLUMN added_at",
                    "things has no team_members.added_at",
                ),
            ] {
                run(&pool, "DROP SCHEMA things CASCADE").await;
                migrate(&pool).await;
                run(&pool, change).await;

                let pool = pool.clone();
                let check = async move {
                    signed_tables_are_there(&pool, "things", ALL).await;
                    every_column_has_its_place(&pool, "things", ALL, REASONS).await;
                };
                let refused = tokio::spawn(check).await.expect_err(change).into_panic();

                let said = refused.downcast_ref::<String>().cloned();
                let said = said.or_else(|| refused.downcast_ref::<&str>().map(|&said| said.into()));
                let said = said.expect("a message");
                assert!(said.contains(lacks), "{change}: {said}");
            }
        }

        /// A whole row may go, with all that is on its lists. So may what is
        /// on one, where the code answers for it.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn a_foreign_key_that_leaves_every_signature_as_it_was_is_fine(pool: PgPool) {
            const PROMISED: &[SignedTable] =
                &[
                    SignedTable::new("things.teams", &["name", "open", "club_id"])
                        .with_lists(&[MEMBERS.items_taken_off_first()]),
                ];
            migrate(&pool).await;
            run(&pool, ACCOUNTS).await;
            for keys in [
                "ALTER TABLE things.team_members \
                     ADD FOREIGN KEY (team_id) REFERENCES things.teams ON DELETE CASCADE",
                "ALTER TABLE things.team_members ADD FOREIGN KEY (user_id) REFERENCES things.people",
                "ALTER TABLE things.teams \
                     ADD FOREIGN KEY (club_id) REFERENCES things.people ON DELETE CASCADE",
                // Those of the same club alone, of which each has one.
                "ALTER TABLE things.teams ADD UNIQUE (club_id, id); \
                 ALTER TABLE things.team_rules ADD COLUMN club_id UUID NOT NULL, \
                     ADD FOREIGN KEY (club_id, team_id) REFERENCES things.teams (club_id, id) \
                         ON DELETE CASCADE",
                // Or without that, where Postgres refuses one that has none.
                "ALTER TABLE things.team_rules ALTER COLUMN club_id DROP NOT NULL, \
                     DROP CONSTRAINT team_rules_club_id_team_id_fkey, \
                     ADD FOREIGN KEY (club_id, team_id) REFERENCES things.teams (club_id, id) \
                         MATCH FULL ON DELETE CASCADE",
                // It sets the one that is not signed.
                "ALTER TABLE things.teams ADD COLUMN owner_id UUID, \
                     ADD FOREIGN KEY (club_id, owner_id) REFERENCES accounts (club_id, id) \
                         ON DELETE SET NULL (owner_id)",
                // A person and what they have both go with their account.
                "ALTER TABLE things.people \
                     ADD FOREIGN KEY (id) REFERENCES accounts ON DELETE CASCADE; \
                 ALTER TABLE things.memberships \
                     ADD FOREIGN KEY (person_id) REFERENCES accounts ON DELETE CASCADE",
                // Or what they have goes with the person.
                "ALTER TABLE things.memberships DROP CONSTRAINT memberships_person_id_fkey, \
                     ADD FOREIGN KEY (person_id) REFERENCES things.people ON DELETE CASCADE",
            ] {
                run(&pool, keys).await;
                signed_tables_are_there(&pool, "things", ALL).await;
            }

            let taken_off = "ALTER TABLE things.team_members \
                 ADD FOREIGN KEY (user_id) REFERENCES things.people ON DELETE CASCADE";
            run(&pool, taken_off).await;

            signed_tables_are_there(&pool, "things", PROMISED).await;
        }

        /// Without quotes, `user` is who is connected: the signature of each
        /// row would be checked against that.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn a_name_that_needs_quotes_is_refused(pool: PgPool) {
            const NAMED: [(&str, &[SignedTable]); 4] = [
                ("user", &[SignedTable::new("things.passes", &["user"])]),
                ("Passes", &[SignedTable::new("things.Passes", &["holder"])]),
                (
                    "order",
                    &[PEOPLE.with_lists(&[SignedList::new(
                        "things.order",
                        "person_id",
                        "team_id",
                    )])],
                ),
                (
                    "group",
                    &[PEOPLE.with_lists(&[SignedList::new(
                        "things.memberships",
                        "person_id",
                        "group",
                    )])],
                ),
            ];
            migrate(&pool).await;
            run(
                &pool,
                "ALTER TABLE things.passes RENAME COLUMN holder TO \"user\"",
            )
            .await;

            for (name, tables) in NAMED {
                let pool = pool.clone();
                let check = async move { signed_tables_are_there(&pool, "things", tables).await };
                let refused = tokio::spawn(check).await.expect_err(name).into_panic();

                let said = refused.downcast_ref::<String>().expect("a message");
                let expected = format!("takes `{name}` for something else");
                assert!(said.contains(&expected), "{said}");
            }
        }
    }
}
