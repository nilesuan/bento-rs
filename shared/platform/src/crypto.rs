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
//! - **What does not count**: `keys check` names each such row
//!   ([`ModuleKeys::check_rows`]).

mod cipher;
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
    pub(crate) replaces: Option<&'static str>,
    pub(crate) mark: Option<&'static Mark>,
    pub(crate) ties: &'static [&'static str],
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
    /// `off`, it is filled as before, and what it holds counts.
    ///
    /// The rows that a table has when this is set are encrypted by
    /// `keys rotate --all`, while `APP_ENCRYPTION` is `both` (ADR 0181). A
    /// start with `on` stops until they are.
    pub const fn in_place_of(mut self, readable: &'static str) -> Self {
        self.replaces = Some(readable);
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

    /// The value counts only beside what `columns` of its row held when it
    /// was written: a link, say, only beside the address that it goes to.
    /// They stay readable, but whoever changes one with SQL takes the value
    /// away with it. Code that changes one writes the value again.
    ///
    /// Each is a `UUID`, a `TEXT` or a `VARCHAR` without a length. The code
    /// gives the [bytes that Postgres sends](Tie) for it, and of another type,
    /// such as a time, it would easily give others: then the value opens
    /// until the module's key is changed, and never again.
    pub const fn tied_to(mut self, columns: &'static [&'static str]) -> Self {
        self.ties = columns;
        self
    }

    /// The table it is in, with its schema.
    pub const fn table(&self) -> &'static str {
        self.table
    }
}

impl fmt::Display for EncryptedColumn {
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
            | Why::NoSuchVersion(_)
            | Why::LockedVersion(_)
            | Why::NotTied(_)
            | Why::Differs => false,
            Why::RetiredVersion(_) | Why::Changed(_) | Why::NoText => true,
        }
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
    #[error("needs version {0} of the module's key, which is not in its data_keys")]
    NoSuchVersion(i32),
    #[error("needs version {0} of the module's key, which no root key in the settings opens")]
    LockedVersion(i32),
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
        "is not the text that the readable column holds whose place it takes: an instance that \
         knows of no encryption may have changed that one"
    )]
    Differs,
}

impl Why {
    /// For the metric. `None` where the code that reads the value is wrong,
    /// and not the row.
    fn name(&self) -> Option<&'static str> {
        match self {
            Self::Readable => Some("readable"),
            Self::NoSuchVersion(_) => Some("unknown_key"),
            Self::LockedVersion(_) => Some("locked_key"),
            Self::RetiredVersion(_) => Some("retired_key"),
            Self::Changed(_) => Some("changed"),
            Self::NotTied(_) | Self::NoText | Self::Differs => None,
        }
    }
}
