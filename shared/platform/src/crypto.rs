//! Encrypts what must not be readable in a module's database (ADR 0180).
//!
//! - **Which values**: a module's Postgres code lists its encrypted columns
//!   ([`EncryptedColumn`]), and reads and writes them through the module's
//!   keys. Nothing else sees that they are encrypted.
//! - **With which key**: each module has one of its own ([`ModuleKeys`]), in
//!   numbered versions, which it makes by itself and keeps, locked, in its
//!   table `data_keys`. Each row says which version encrypted it.
//! - **What locks those**: the root key, `APP_ENCRYPTION_KEY`, which is
//!   never in the database.
//! - **Whether to**: `APP_ENCRYPTION` ([`EncryptionMode`]), on by default.

mod cipher;
mod keys;

use std::{
    fmt,
    sync::{Arc, LazyLock},
};

use kernel::AppError;
use uuid::Uuid;

use crate::config::{EncryptionConfig, EncryptionMode};
use cipher::RootKeys;

pub use keys::{InPlace, KeysError, ModuleKeys, Opener, RowOpener, RowSealer, Sealer, Tie};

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
    pub(crate) name: &'static str,
    pub(crate) replaces: Option<&'static str>,
    pub(crate) ties: &'static [&'static str],
}

impl EncryptedColumn {
    /// `name` in `table`, which is written with its schema:
    /// `customers.customers`.
    pub const fn new(table: &'static str, name: &'static str) -> Self {
        Self {
            table,
            name,
            replaces: None,
            ties: &[],
        }
    }

    /// The column takes the place of `readable`, a `TEXT NOT NULL` that held
    /// the value before it was encrypted. That one stays empty while
    /// `APP_ENCRYPTION` is `on`, and does not count. While it is `both` or
    /// `off`, it is filled as before, and what it holds counts.
    ///
    /// Nothing goes over the rows yet that a table has when this is set. So
    /// it is for a value that goes by itself, as an email's body does once
    /// the email is sent. A start with `on` waits until those rows hold none.
    pub const fn in_place_of(mut self, readable: &'static str) -> Self {
        self.replaces = Some(readable);
        self
    }

    /// The value counts only beside what `columns` of its row held when it
    /// was written: a link, say, only beside the address that it goes to.
    /// They stay readable, but whoever changes one with SQL takes the value
    /// away with it. Code that changes one writes the value again.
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
#[error("{column} of the row {row} {why}")]
pub struct Unopened {
    column: EncryptedColumn,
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
            Why::Readable | Why::NoSuchVersion(_) | Why::LockedVersion(_) | Why::NotTied(_) => {
                false
            }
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
}
