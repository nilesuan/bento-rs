//! Encrypts what must not be readable in a module's database (ADR 0180), and
//! signs what nobody else may write there (ADR 0182).
//!
//! - **Which values**: a module's Postgres code lists its encrypted columns
//!   ([`EncryptedColumn`]) and its signed tables ([`SignedTable`]), and reads
//!   and writes them through the module's keys. Nothing else sees that they
//!   are encrypted or signed.
//! - **With which key**: each module has one of its own ([`ModuleKeys`]), in
//!   numbered versions, which it makes by itself and keeps, locked, in its
//!   table `data_keys`. Each row says which version encrypted it.
//! - **What locks those**: the root key, `APP_ENCRYPTION_KEY`, which is
//!   never in the database.
//! - **Whether to**: `APP_ENCRYPTION` ([`EncryptionMode`]), on by default.
//! - **When a key changes** (ADR 0181): `keys rotate` makes a new version, and
//!   the command and the workers write anew what an older one encrypted or
//!   signed ([`ModuleKeys::renew`], [`ModuleKeys::tend`]).
//! - **To find a row by an encrypted value** (ADR 0184), a fingerprint of the
//!   value stands beside it ([`EncryptedColumn::found_by`],
//!   [`ModuleKeys::find`]), which keeps it unique as well
//!   ([`EncryptedColumn::unique_by`], [`ModuleKeys::claim`]).
//! - **What does not count**: `keys check` names each such row
//!   ([`ModuleKeys::check_rows`]).

mod cipher;
mod found;
mod keys;
mod renew;
mod signed;

use std::{
    collections::BTreeSet,
    fmt,
    sync::{Arc, LazyLock},
};

use kernel::AppError;
use uuid::Uuid;

use crate::config::{EncryptionConfig, EncryptionMode};
use cipher::RootKeys;
pub(crate) use found::Fingerprint;
pub use found::{Claimed, Same};
pub use keys::{InPlace, KeysError, ModuleKeys, Opener, RowOpener, RowSealer, Sealer, Tie};
pub use renew::{
    Checked, KeyStatus, LeftOut, Relocked, Renewed, RootKey, VersionStanding, VersionStatus,
};
pub use signed::{OfSignedTable, Signature, Signed, SignedList, SignedRow, SignedTable, Unsigned};

/// A column whose values are encrypted, which a module's Postgres code
/// names in its list:
///
/// ```
/// use platform::crypto::EncryptedColumn;
///
/// pub const PHONE: EncryptedColumn = EncryptedColumn::new("customers.customers", "phone");
/// pub const ENCRYPTED: &[EncryptedColumn] = &[PHONE];
/// ```
///
/// The column is a `BYTEA`, and its table has an `id UUID PRIMARY KEY`, which
/// each value is tied to, and a `key_version INTEGER`, which says which
/// version of the module's key encrypted the row's values, whatever their
/// columns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EncryptedColumn {
    pub(crate) table: &'static str,
    /// The table's primary key, a UUID.
    pub(crate) id: &'static str,
    pub(crate) name: &'static str,
    pub(crate) replaces: Option<Replaced>,
    pub(crate) mark: Option<&'static Mark>,
    pub(crate) fingerprint: Option<Fingerprint>,
    pub(crate) ties: &'static [&'static str],
}

/// A readable column whose place an encrypted one takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Replaced {
    pub(crate) name: &'static str,
    /// Whether it may be null, and is where it holds no value. A `TEXT NOT
    /// NULL` holds an empty text then, which counts as none.
    pub(crate) nullable: bool,
}

impl Replaced {
    /// What the column holds where it holds no value.
    pub(crate) fn emptied(self) -> Option<&'static str> {
        if self.nullable { None } else { Some("") }
    }

    /// The value that `stored`, what the column holds, is. `None` for none.
    pub(crate) fn value(self, stored: Option<&str>) -> Option<&str> {
        stored.filter(|stored| self.nullable || !stored.is_empty())
    }

    /// As [`value`](Self::value), for Postgres: whether the column holds a
    /// value. It is always true or false, and never null, so that `NOT` turns
    /// it round.
    pub(crate) fn holds_a_value(self) -> String {
        let name = self.name;
        if self.nullable {
            format!("{name} IS NOT NULL")
        } else {
            format!("{name} <> ''")
        }
    }
}

/// Another column of a row, which says how the row holds a value that has a
/// readable column too ([`EncryptedColumn::marked`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mark {
    /// Its name.
    pub column: &'static str,
    /// What it holds while the value is readable, encrypted too or not.
    pub readable: &'static str,
    /// What it holds while the value is encrypted alone.
    pub encrypted: &'static str,
}

impl Mark {
    pub(crate) fn of(&self, mode: EncryptionMode) -> &'static str {
        match mode {
            EncryptionMode::On => self.encrypted,
            EncryptionMode::Both | EncryptionMode::Off => self.readable,
        }
    }
}

impl EncryptedColumn {
    /// `name` in `table`, which is written with its schema:
    /// `customers.customers`.
    pub const fn new(table: &'static str, name: &'static str) -> Self {
        Self {
            table,
            id: "id",
            name,
            replaces: None,
            mark: None,
            fingerprint: None,
            ties: &[],
        }
    }

    /// The table's primary key is `id`, such as the `user_id` of a table that
    /// holds one row for each user. Every column of a table names the same.
    pub const fn with_id(mut self, id: &'static str) -> Self {
        self.id = id;
        self
    }

    /// The column takes the place of `readable`, a `TEXT NOT NULL` that held
    /// the value before it was encrypted. That one stays empty while
    /// `APP_ENCRYPTION` is `on`, and does not count. While it is `both` or
    /// `off`, it is filled as before, and what it holds counts
    /// ([how](RowOpener::open_in_place)).
    ///
    /// The table has a trigger: where an `UPDATE` changes the readable column
    /// and leaves the encrypted one as it was, it empties that, and its
    /// fingerprint. A release from before this one changes a value like that.
    /// Without the trigger, the row would hold two values, and the one before
    /// would come back. `platform::testing::encrypted_columns_are_there` asks
    /// for it, and docs/guides/encrypt-sensitive-data.md has one to copy.
    ///
    /// It does the same where the `UPDATE` changes a column that the value is
    /// [tied to](Self::tied_to), if the readable one holds the value too.
    /// Else the encrypted one would open no more, and keep the readable one
    /// from counting. Where that one holds none, the trigger leaves what is
    /// encrypted: it does not open, so whoever has changed the other column
    /// gains nothing. Nothing tells an empty text from none here, so it is
    /// lost with such a change: where a release from before makes one, take
    /// [`in_place_of_nullable`](Self::in_place_of_nullable).
    ///
    /// The rows that a table has when this is set are encrypted by
    /// `keys rotate --all`, while `APP_ENCRYPTION` is `both` (ADR 0181). A
    /// start with `on` stops until they are.
    pub const fn in_place_of(self, readable: &'static str) -> Self {
        self.replacing(readable, false)
    }

    /// As [`in_place_of`](Self::in_place_of), where `readable` is a `TEXT`
    /// that may be null: it is null, and not empty, where it holds no value.
    /// So an empty text is a value like any other, and an earlier release,
    /// which knows of no null there, fails on the row and does not take an
    /// empty text for what it holds.
    pub const fn in_place_of_nullable(self, readable: &'static str) -> Self {
        self.replacing(readable, true)
    }

    const fn replacing(mut self, name: &'static str, nullable: bool) -> Self {
        self.replaces = Some(Replaced { name, nullable });
        self
    }

    /// With a column that says whether the readable one holds the value too.
    /// So an earlier release, which would take the empty one for the value,
    /// can leave the row to one that knows better: as with an email on a
    /// channel that it does not know.
    pub const fn marked(mut self, mark: &'static Mark) -> Self {
        self.mark = Some(mark);
        self
    }

    /// Rows are found by the whole value ([`ModuleKeys::find`]). `fingerprint`
    /// is a `BYTEA` that may be null, with an index: it holds a code of the
    /// value, which the module's key makes, always the same for values that
    /// are the `same`, and which says nothing of the value to anybody who
    /// lacks the key. Without it, nothing could find the row, since a value
    /// looks different each time that it is encrypted.
    ///
    /// Only for a column that takes a readable one's place, which is searched
    /// while `APP_ENCRYPTION` is `both` or `off`, and has an index too.
    pub const fn found_by(self, fingerprint: &'static str, same: Same) -> Self {
        self.fingerprinted(fingerprint, same, false)
    }

    /// As [`found_by`](Self::found_by), for a value that one row alone may
    /// have, such as the address that someone signs in with. Whoever writes
    /// it claims it first ([`ModuleKeys::claim`]). Both indexes are unique.
    ///
    /// A table has one such column at most. Its values are the `same` only to
    /// the letter: a start refuses [`Same::AnyCase`] here.
    pub const fn unique_by(self, fingerprint: &'static str, same: Same) -> Self {
        self.fingerprinted(fingerprint, same, true)
    }

    const fn fingerprinted(mut self, name: &'static str, same: Same, unique: bool) -> Self {
        self.fingerprint = Some(Fingerprint { name, same, unique });
        self
    }

    /// The value counts only beside what `columns` of its row held when it
    /// was written: a link, say, only beside the address that it goes to.
    /// Whoever changes one with SQL takes the value away with it. Code that
    /// changes one writes the value again.
    ///
    /// A release from before knows of no such value, and writes none again.
    /// Where a readable column holds it too, it counts there from then on
    /// ([`in_place_of`](Self::in_place_of)). Where none does, it is lost. So
    /// tie a value that has no readable copy to nothing that the release
    /// before changes.
    ///
    /// The list is fixed once a row holds a value: with a column more, one
    /// less, or the same in another order, none that was written before opens.
    /// Only `tenant_id`, which says whose the row is (ADR 0220), may join it
    /// later, at its end: where that names no tenant, being null or all zeros,
    /// the value is as one that is not tied to it.
    ///
    /// Each is a `UUID`, a `TEXT` or a `VARCHAR` without a length. The code
    /// gives the [bytes that Postgres sends](Tie) for it, and of another type,
    /// such as a time, it would easily give others: then the value opens
    /// until the module's key is changed, and never again.
    ///
    /// Either it stays readable, or it is the readable column whose place
    /// another encrypted one of the table takes
    /// ([`in_place_of`](Self::in_place_of)). Then the tie is to the value that
    /// counts there, whichever of the two holds it, so that neither a new key
    /// nor another `APP_ENCRYPTION` changes it: open that one first, and give
    /// what it says. Where that is nothing, and the readable column may not be
    /// null, give an empty text, as that column holds, and not a null. That it
    /// is encrypted is not enough: while
    /// `APP_ENCRYPTION` is `both`, an instance encrypts what it finds
    /// readable, so also an address that somebody else put there.
    ///
    /// A start refuses a tie to any other column that is written anew with the
    /// module's key, to one whose encrypted value has ties itself, and to an
    /// encrypted value where this one has a fingerprint.
    pub const fn tied_to(mut self, columns: &'static [&'static str]) -> Self {
        assert!(
            self.ties.is_empty(),
            "a column has one list of what its values are tied to: name all of it at once"
        );
        self.ties = columns;
        self
    }

    /// Whether its values take the place of those of the readable column
    /// `name`.
    pub(crate) fn stands_for(&self, name: &str) -> bool {
        self.replaces.is_some_and(|readable| readable.name == name)
    }

    /// The table it is in, with its schema.
    pub const fn table(&self) -> &'static str {
        self.table
    }

    /// Which column it is, for an error.
    pub(crate) const fn full_name(&self) -> ColumnName {
        ColumnName {
            table: self.table,
            name: self.name,
        }
    }
}

impl fmt::Display for EncryptedColumn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.full_name().fmt(f)
    }
}

/// Which column an error is about, as `customers.customers.phone`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ColumnName {
    table: &'static str,
    name: &'static str,
}

impl fmt::Display for ColumnName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.table, self.name)
    }
}

/// What a module's key protects: the lists of its Postgres code.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Protected {
    /// The columns that it encrypts.
    pub encrypted: &'static [EncryptedColumn],
    /// The tables whose rows it signs.
    pub signed: &'static [SignedTable],
}

impl Protected {
    /// Whether there is nothing on either list, and no key to have.
    pub fn is_empty(&self) -> bool {
        self.encrypted.is_empty() && self.signed.is_empty()
    }

    /// What the list of encrypted columns says that cannot work.
    pub(crate) fn mistake(&self) -> Option<KeysError> {
        self.encrypted.iter().find_map(|column| {
            let of_its_table = || {
                let columns = self.encrypted.iter();
                columns.filter(|other| other.table == column.table)
            };
            // The value would no longer open once the other is written anew,
            // unless the tie is to what that one says, which opens by itself.
            // What finds a row by a fingerprint reads no other value.
            let tie = column.ties.iter().find(|tie| {
                let mut others =
                    of_its_table().filter(|other| rewritten(other).any(|name| name == **tie));
                **tie == "key_version"
                    || others.any(|other| {
                        !other.stands_for(tie)
                            || !other.ties.is_empty()
                            || column.fingerprint.is_some()
                    })
            });
            let unique = |column: &EncryptedColumn| column.fingerprint.filter(|it| it.unique);
            let name = column.full_name();
            if let Some(tie) = tie {
                Some(KeysError::WronglyTied { column: name, tie })
            } else if column.fingerprint.is_some() && column.replaces.is_none() {
                Some(KeysError::NothingReadable { column: name })
            } else if unique(column).is_some_and(|it| it.same == Same::AnyCase) {
                Some(KeysError::UniqueInAnyCase { column: name })
            } else if of_its_table().filter_map(unique).count() > 1 {
                let table = column.table;
                Some(KeysError::TwoUnique { table })
            } else {
                None
            }
        })
    }

    /// Whether `module` signs `table`: what changes its key goes over that
    /// list, and would miss it otherwise.
    fn signs(&self, module: &'static str, table: &SignedTable) -> Result<(), KeysError> {
        if self.signed.contains(table) {
            return Ok(());
        }
        let table = table.name();
        Err(KeysError::TableNotListed { module, table })
    }

    /// The tables whose rows have a `key_version`.
    pub(crate) fn tables(&self) -> BTreeSet<&'static str> {
        let encrypted = self.encrypted.iter().map(|column| column.table);
        encrypted
            .chain(self.signed.iter().map(|table| table.name))
            .collect()
    }
}

/// Whether a row says by what it holds in `column` that it is no tenant's, but
/// the deployment's own (ADR 0220): all zeros, or nothing. What a key covers
/// leaves that out, so that it reads as what was written before there were
/// tenants.
pub(crate) fn names_no_tenant(column: &str, held: Option<&[u8]>) -> bool {
    column == "tenant_id" && held.is_none_or(|held| held == Uuid::nil().as_bytes())
}

/// The columns that hold something else once the value of `column` is
/// written anew.
fn rewritten(column: &EncryptedColumn) -> impl Iterator<Item = &'static str> {
    let readable = column.replaces.map(|readable| readable.name);
    let mark = column.mark.map(|mark| mark.column);
    let fingerprint = column.fingerprint.map(|fingerprint| fingerprint.name);
    let all = [Some(column.name), readable, mark, fingerprint];
    all.into_iter().flatten()
}

impl From<&'static [EncryptedColumn]> for Protected {
    fn from(encrypted: &'static [EncryptedColumn]) -> Self {
        Self {
            encrypted,
            ..Self::default()
        }
    }
}

impl From<&'static [SignedTable]> for Protected {
    fn from(signed: &'static [SignedTable]) -> Self {
        Self {
            signed,
            ..Self::default()
        }
    }
}

/// How the modules keep the values that their lists name: `APP_ENCRYPTION`,
/// and the root keys. Cloning is cheap.
#[derive(Clone)]
pub struct Encryption {
    mode: EncryptionMode,
    /// `None` only while the mode is [`EncryptionMode::Off`].
    root: Option<Arc<RootKeys>>,
}

/// Written by hand so that no key reaches the logs.
impl fmt::Debug for Encryption {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Encryption")
            .field("mode", &self.mode)
            .field("root", &self.root.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

impl Encryption {
    /// The fewest bytes that a root key may have: 256 bits, as the keys that
    /// it locks.
    pub const MIN_KEY_BYTES: usize = 32;

    /// What `config` sets, or why its root keys will not do.
    pub fn new(config: &EncryptionConfig) -> Result<Self, RootKeyError> {
        for (index, previous) in config.previous_keys.iter().enumerate() {
            if previous.len() < Self::MIN_KEY_BYTES {
                return Err(RootKeyError::PreviousTooShort { number: index + 1 });
            }
        }
        let root = match &config.key {
            None if config.mode == EncryptionMode::Off => None,
            None => return Err(RootKeyError::Missing),
            Some(key) if key.len() < Self::MIN_KEY_BYTES => return Err(RootKeyError::TooShort),
            // It could not be one of the previous keys once it is replaced.
            Some(key) if key.contains(',') || key.trim() != key => {
                return Err(RootKeyError::NotForAList);
            }
            Some(key) => {
                let previous = config.previous_keys.iter().map(String::as_str);
                Some(Arc::new(RootKeys::new(key, previous)))
            }
        };
        Ok(Self {
            mode: config.mode,
            root,
        })
    }

    /// For tests and demos: encryption is on, under a root key that this
    /// process made and nobody can write down. Whatever it locks is lost
    /// with the process.
    pub fn for_tests() -> Self {
        static ROOT: LazyLock<Arc<RootKeys>> = LazyLock::new(|| Arc::new(RootKeys::random()));
        Self {
            mode: EncryptionMode::On,
            root: Some(Arc::clone(&ROOT)),
        }
    }

    /// The same root keys, in another mode.
    pub fn with_mode(self, mode: EncryptionMode) -> Self {
        Self { mode, ..self }
    }

    pub fn mode(&self) -> EncryptionMode {
        self.mode
    }

    /// How many root keys `APP_ENCRYPTION_PREVIOUS_KEYS` lists.
    pub fn previous_keys(&self) -> usize {
        self.root.as_ref().map_or(0, |root| root.previous())
    }
}

/// Why the settings give no root key to lock the modules' keys with. It
/// shows no value.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RootKeyError {
    #[error(
        "missing required environment variable APP_ENCRYPTION_KEY: it locks the keys that \
         encrypt sensitive values in the database, and every command but `migrate`, \
         `migrations` and `routes` needs it. Make one with `openssl rand -base64 48`, and keep a \
         copy of it, apart from the database's backups: without it, what it protects is lost. \
         If this database was used by a release before 0.5.0, set APP_ENCRYPTION=both with it, \
         until no process of that release runs any more"
    )]
    Missing,
    #[error(
        "APP_ENCRYPTION_KEY must be at least {} bytes long: make one with \
         `openssl rand -base64 48`",
        Encryption::MIN_KEY_BYTES
    )]
    TooShort,
    #[error(
        "APP_ENCRYPTION_KEY has a comma in it, or a blank at one end: once it is replaced, it \
         has to fit into the list APP_ENCRYPTION_PREVIOUS_KEYS. Make one with \
         `openssl rand -base64 48`"
    )]
    NotForAList,
    #[error(
        "number {number} of APP_ENCRYPTION_PREVIOUS_KEYS must be at least {} bytes long, as each \
         key that APP_ENCRYPTION_KEY ever was",
        Encryption::MIN_KEY_BYTES
    )]
    PreviousTooShort { number: usize },
}

/// A value that does not count, since nothing shows that this module wrote
/// it there. It says where the value is, and holds nothing of it.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{table}.{column} of the row {row} {why}")]
pub struct Unopened {
    table: &'static str,
    column: &'static str,
    row: Uuid,
    why: Why,
}

impl Unopened {
    /// Whether the value is gone for good: it was changed or moved, or put
    /// back after its key was retired. Otherwise it may count again, once
    /// `APP_ENCRYPTION` is `both`, or its key is back in `data_keys`, or the
    /// root key in the settings: keep it.
    pub fn is_for_good(&self) -> bool {
        match self.why {
            Why::Readable
            | Why::NoVersion
            | Why::NoSuchVersion(_)
            | Why::LockedVersion(_)
            | Why::GivenUpVersion(_)
            | Why::NotTied(_)
            | Why::Differs
            | Why::NoFingerprint
            | Why::OtherFingerprint => false,
            Why::RetiredVersion(_) | Why::Changed(_) | Why::NoText => true,
        }
    }

    /// Whether it only takes a root key that this process was not given. That
    /// says nothing against the value: with it, the value may count as it is.
    ///
    /// Not where `data_keys` calls the version retired, while
    /// `APP_ENCRYPTION` is `on`: a retired one counts for nothing then,
    /// whatever opens it. An operator marks one like that which nothing opens
    /// any more (docs/product/runbook.md), so that what needs it can be
    /// replaced.
    pub fn lacks_a_root_key(&self) -> bool {
        matches!(self.why, Why::LockedVersion(_))
    }
}

/// The row is broken, which is no caller's mistake.
impl From<Unopened> for AppError {
    fn from(unopened: Unopened) -> Self {
        Self::internal(unopened)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
enum Why {
    #[error("is stored readable, which does not count while APP_ENCRYPTION is on")]
    Readable,
    #[error(
        "is encrypted, and its row names no version of the module's key, so that nothing opens \
         it: somebody has changed the row's key_version"
    )]
    NoVersion,
    #[error("needs version {0} of the module's key, which is not in its data_keys")]
    NoSuchVersion(i32),
    #[error("needs version {0} of the module's key, which no root key in the settings opens")]
    LockedVersion(i32),
    #[error(
        "needs version {0} of the module's key, which no root key in the settings opens, and \
         which its data_keys calls retired"
    )]
    GivenUpVersion(i32),
    #[error("needs version {0} of the module's key, which was retired")]
    RetiredVersion(i32),
    #[error(
        "does not open with version {0} of the module's key: it was changed, or belongs to \
         another place"
    )]
    Changed(i32),
    #[error("is tied to {0}, which the code that reads it does not give")]
    NotTied(&'static str),
    #[error("is no text")]
    NoText,
    #[error(
        "is not the text that the readable column holds whose place it takes: no instance leaves \
         the two like that, so somebody else has changed one of them"
    )]
    Differs,
    #[error("has no fingerprint, so nothing finds the row by it: `keys rotate` makes one")]
    NoFingerprint,
    #[error(
        "has a fingerprint that is not its own, so nothing finds the row by it, and it may be in \
         the way of the row whose it is: `keys rotate` puts it right"
    )]
    OtherFingerprint,
}

impl Why {
    /// For the metric. `None` where the code that reads the value is wrong,
    /// and not the row.
    fn name(&self) -> Option<&'static str> {
        match self {
            Self::Readable => Some("readable"),
            Self::NoVersion | Self::NoSuchVersion(_) => Some("unknown_key"),
            Self::LockedVersion(_) | Self::GivenUpVersion(_) => Some("locked_key"),
            Self::RetiredVersion(_) => Some("retired_key"),
            Self::Changed(_) | Self::Differs => Some("changed"),
            Self::NotTied(_) | Self::NoText | Self::NoFingerprint | Self::OtherFingerprint => None,
        }
    }
}
