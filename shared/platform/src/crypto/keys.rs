//! A module's key: its versions, in the module's table `data_keys`, and
//! what encrypts and opens a row's values with them.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    sync::{Arc, PoisonError, RwLock},
    time::Duration,
};

use kernel::AppError;
use sqlx::{PgConnection, Postgres, QueryBuilder};
use tokio::{sync::Mutex, time::Instant};
use uuid::Uuid;

use super::{
    EncryptedColumn, Encryption, Unopened, Why,
    cipher::{DataKey, DataSecret, Place, Standing},
};
use crate::{config::EncryptionMode, database::Database};

/// How long an instance goes by the versions that it has read. So it writes
/// with a new version, and counts out a retired one, within this time.
const RECENT: Duration = Duration::from_secs(60);

/// How long it goes on by them when it cannot read them again, as while the
/// database is away. No version is retired sooner than an hour after the
/// last row used it, so nothing is encrypted with a retired one.
const USABLE: Duration = Duration::from_secs(10 * 60);

/// Begins a read of the versions. Postgres ends it by itself once it has
/// waited 2 seconds, as for a lock: whoever waits for it can mostly go on
/// with the versions read before.
const BEGIN_READ: &str = "BEGIN READ ONLY; \
     SET LOCAL statement_timeout = '2s'; \
     SET LOCAL idle_in_transaction_session_timeout = '2s'";

/// How long that read may take from here, the wait for a connection
/// included: a little longer than the 5 seconds that the pool waits for one
/// and the 2 of [`BEGIN_READ`], whose own errors say what is wrong. So a
/// connection that a failover left silent does not keep the next reads
/// waiting behind it.
const READ_WITHIN: Duration = Duration::from_millis(7_500);

/// The key of one module, which encrypts the values of the columns on the
/// module's list, and opens them.
///
/// It has numbered versions, each a row of the module's table `data_keys`,
/// locked with the root key. The newest encrypts, and each row says which
/// one encrypted it, so that an old and a new version work side by side.
///
/// Cloning is cheap: clones share the versions that they have read.
#[derive(Clone)]
pub struct ModuleKeys(Arc<Inner>);

struct Inner {
    module: &'static str,
    database: Database,
    columns: &'static [EncryptedColumn],
    encryption: Encryption,
    at_hand: RwLock<Arc<Versions>>,
    /// Held while a task reads the versions through the pool, so that one
    /// does it for all. Holds how the last read failed, and when.
    reading: Mutex<Option<(Instant, KeysError)>>,
}

/// Shows no key.
impl fmt::Debug for ModuleKeys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ModuleKeys")
            .field("module", &self.0.module)
            .field("encryption", &self.0.encryption)
            .finish_non_exhaustive()
    }
}

/// The versions of a module's key, as `data_keys` held them.
struct Versions {
    /// When the read began.
    read_at: Instant,
    found: BTreeMap<i32, Version>,
}

enum Version {
    Open(Standing, Arc<DataKey>),
    /// No root key in the settings opens it.
    Locked {
        /// Whether the table says that it was retired. Only what is locked
        /// in proves it, but nobody misses a version that is not in use.
        retired: bool,
    },
}

impl Versions {
    /// The newest that still counts: the one to encrypt with.
    fn newest(&self) -> Option<(i32, &Arc<DataKey>)> {
        self.found
            .iter()
            .rev()
            .find_map(|(number, version)| match version {
                Version::Open(Standing::Live, key) => Some((*number, key)),
                _ => None,
            })
    }
}

/// Why a module's keys cannot be used. It shows no value.
#[derive(Debug, Clone, thiserror::Error)]
pub enum KeysError {
    #[error(
        "the {module} module has no table {module}.data_keys, which holds the keys that encrypt \
         its values: apply the migrations first, with the `migrate` command"
    )]
    NoTable { module: &'static str },
    #[error(
        "APP_ENCRYPTION_KEY is not the key that locked version {version} of the {module} \
         module's key, nor is any of APP_ENCRYPTION_PREVIOUS_KEYS. Set the one that this \
         database was used with: what that version encrypted opens with no other"
    )]
    WrongRootKey { module: &'static str, version: i32 },
    #[error(
        "APP_ENCRYPTION_KEY is not set, and version {version} of the {module} module's key is \
         locked with it. With APP_ENCRYPTION=off, values are stored readable from now on, but \
         those that are encrypted already still need it"
    )]
    NoRootKey { module: &'static str, version: i32 },
    #[error(
        "{column} has values that are not encrypted, which do not count while APP_ENCRYPTION is \
         on. If an earlier release or another APP_ENCRYPTION wrote them, set it to `both` until \
         none is left: it encrypts what is written, and still reads the others. If neither did, \
         something else put them into the database, and `both` would count them: look at them \
         first"
    )]
    ReadableValues { column: EncryptedColumn },
    #[error(
        "{table} has rows that were encrypted with a key which {module}.data_keys does not hold. \
         Restore that table, from the same backup as the rows"
    )]
    LostKey {
        module: &'static str,
        table: &'static str,
    },
    #[error(
        "{module}.data_keys holds no version of the {module} module's key that is in use: \
         nothing can be encrypted until it is restored"
    )]
    NoVersion { module: &'static str },
    #[error("{column} is not on the list of columns that the {module} module encrypts")]
    NotListed {
        module: &'static str,
        column: EncryptedColumn,
    },
    #[error("{column} takes the place of a readable column: write both, with `seal_in_place`")]
    InPlace { column: EncryptedColumn },
    #[error("{column} takes no other column's place: write it with `seal`")]
    NotInPlace { column: EncryptedColumn },
    #[error("{column} is tied to {tie}, which the code that writes it does not give")]
    NotTied {
        column: EncryptedColumn,
        tie: &'static str,
    },
    #[error("the {module} module's keys could not be read or saved")]
    Database {
        module: &'static str,
        source: Arc<sqlx::Error>,
    },
    #[error(
        "the {module} module's database did not say within {READ_WITHIN:?} which versions its \
         key has"
    )]
    NoAnswer { module: &'static str },
}

impl From<KeysError> for AppError {
    fn from(error: KeysError) -> Self {
        Self::internal(error)
    }
}

impl ModuleKeys {
    /// The key of `module`, which encrypts `columns`, in `database`, the
    /// module's own. Makes its first version if it has none, and fails where
    /// going on would lose something: without the root key that locked a
    /// version in use, or while there are rows that would not count.
    ///
    /// Instances that start at the same moment end up with the same key: the
    /// first to save it wins, and the others read it.
    pub async fn start(
        module: &'static str,
        database: Database,
        columns: &'static [EncryptedColumn],
        encryption: &Encryption,
    ) -> Result<Self, KeysError> {
        let keys = Self::unread(module, database, columns, encryption);
        let mut versions = keys.read_since(Instant::now(), None).await?;
        keys.check(&versions)?;
        if keys.lost(&versions).await?.is_some() {
            // Another instance may have made a version since, and written a
            // row with it.
            versions = keys.read_since(Instant::now(), None).await?;
            keys.check(&versions)?;
            if let Some(table) = keys.lost(&versions).await? {
                return Err(KeysError::LostKey { module, table });
            }
        }
        if encryption.mode() == EncryptionMode::On {
            keys.check_readable_values().await?;
        }
        if versions.newest().is_none() && encryption.mode() != EncryptionMode::Off {
            let next = versions.found.keys().next_back().map_or(1, |last| last + 1);
            keys.make(next).await?;
            versions = keys.read_since(Instant::now(), None).await?;
            // Another instance may have made it, under another root key.
            keys.check(&versions)?;
        }
        Ok(keys)
    }

    /// As [`start`](Self::start), before it has asked the database.
    pub(crate) fn unread(
        module: &'static str,
        database: Database,
        columns: &'static [EncryptedColumn],
        encryption: &Encryption,
    ) -> Self {
        Self(Arc::new(Inner {
            module,
            database,
            columns,
            encryption: encryption.clone(),
            at_hand: RwLock::new(Arc::new(Versions {
                read_at: Instant::now(),
                found: BTreeMap::new(),
            })),
            reading: Mutex::new(None),
        }))
    }

    /// Whether every version in use opens.
    fn check(&self, versions: &Versions) -> Result<(), KeysError> {
        let locked = versions.found.iter().find_map(|(version, found)| {
            matches!(found, Version::Locked { retired: false }).then_some(*version)
        });
        locked.map_or(Ok(()), |version| Err(self.locked(version)))
    }

    /// Why this version, which `data_keys` holds, does not open.
    fn locked(&self, version: i32) -> KeysError {
        let module = self.0.module;
        match self.0.encryption.root {
            Some(_) => KeysError::WrongRootKey { module, version },
            None => KeysError::NoRootKey { module, version },
        }
    }

    /// Whether `condition` is true of a row of `table`: both are from code.
    async fn finds(
        &self,
        table: &str,
        condition: &str,
        numbers: &[i32],
    ) -> Result<bool, KeysError> {
        // ast-grep-ignore: no-formatted-sql (names and conditions from code)
        let mut query = QueryBuilder::<Postgres>::new(format!(
            "SELECT EXISTS (SELECT 1 FROM {table} WHERE {condition})"
        ));
        let mut query = query.build_query_scalar();
        for number in numbers {
            query = query.bind(number);
        }
        query
            .fetch_one(self.0.database.writer())
            .await
            .map_err(|error| self.failed(error))
    }

    /// Looks for values that are not encrypted, which do not count while
    /// `APP_ENCRYPTION` is `on`: those that were written while it was `off`,
    /// or, where an encrypted column took the place of a readable one, by a
    /// release that knew of no other. An index finds them, so this takes no
    /// longer in a large table.
    async fn check_readable_values(&self) -> Result<(), KeysError> {
        for column in self.0.columns {
            let EncryptedColumn { table, name, .. } = column;
            let condition = match column.replaces {
                Some(readable) => format!(
                    "{readable} <> '' \
                     AND ({name} IS NULL OR key_version IS NULL OR key_version = 0)"
                ),
                None => format!("key_version = 0 AND {name} IS NOT NULL"),
            };
            if self.finds(table, &condition, &[]).await? {
                return Err(KeysError::ReadableValues { column: *column });
            }
        }
        Ok(())
    }

    /// A table with rows that need a version which is not in `versions`: its
    /// `data_keys` was lost, or restored from another backup than the rows.
    async fn lost(&self, versions: &Versions) -> Result<Option<&'static str>, KeysError> {
        // The numbers that no version has: between two, and after the last.
        let mut gaps = Vec::new();
        let mut after = 0;
        for version in versions.found.keys() {
            if *version > after + 1 {
                gaps.push((after, *version));
            }
            after = *version;
        }
        let tables: BTreeSet<_> = self.0.columns.iter().map(|column| column.table).collect();
        for table in tables {
            let mut lost = self.finds(table, "key_version > $1", &[after]).await?;
            for (low, high) in &gaps {
                let between = "key_version > $1 AND key_version < $2";
                lost = lost || self.finds(table, between, &[*low, *high]).await?;
            }
            if lost {
                return Ok(Some(table));
            }
        }
        Ok(None)
    }

    /// Makes a version with this number, unless there is one.
    async fn make(&self, version: i32) -> Result<(), KeysError> {
        let module = self.0.module;
        let Some(root) = &self.0.encryption.root else {
            return Err(KeysError::NoRootKey { module, version });
        };
        let locked = root.lock(module, version, Standing::Live, &DataSecret::random());
        // ast-grep-ignore: no-formatted-sql (`module` is a name from code)
        let mut insert = QueryBuilder::<Postgres>::new(format!(
            "INSERT INTO {module}.data_keys (id, version, locked_key, created_at) \
             VALUES ($1, $2, $3, now()) \
             ON CONFLICT (version) DO NOTHING"
        ));
        let made = insert
            .build()
            .bind(Uuid::now_v7())
            .bind(version)
            .bind(locked)
            .execute(self.0.database.writer())
            .await
            .map_err(|error| self.failed(error))?;
        if made.rows_affected() == 1 {
            tracing::info!(module, version, "made a new version of the module's key");
        }
        Ok(())
    }

    /// What encrypts the values of a row that is about to be written. Ask
    /// for it before the transaction that writes the row begins: it may take
    /// a connection of its own from the pool.
    pub async fn to_write(&self) -> Result<Sealer, AppError> {
        let key = if self.0.encryption.mode() == EncryptionMode::Off {
            None
        } else {
            let versions = self.recent(None).await?;
            let (version, key) = versions.newest().ok_or(KeysError::NoVersion {
                module: self.0.module,
            })?;
            Some((version, Arc::clone(key)))
        };
        Ok(Sealer {
            keys: self.clone(),
            key,
        })
    }

    /// What opens the values of rows that were read, whose `key_version` is
    /// one of `versions`. While only encrypted values count, it fails when
    /// the settings lack the root key that one of them is locked with, which
    /// says nothing of the values.
    pub async fn to_read(
        &self,
        versions: impl IntoIterator<Item: Into<Option<i32>>>,
    ) -> Result<Opener, AppError> {
        self.opener(versions, None).await
    }

    /// As [`to_read`](Self::to_read), within the transaction of `conn`: it
    /// takes no other connection, which every transaction that holds one
    /// could be waiting for.
    pub async fn to_read_on(
        &self,
        conn: &mut PgConnection,
        versions: impl IntoIterator<Item: Into<Option<i32>>>,
    ) -> Result<Opener, AppError> {
        self.opener(versions, Some(conn)).await
    }

    async fn opener(
        &self,
        versions: impl IntoIterator<Item: Into<Option<i32>>>,
        mut on: Option<&mut PgConnection>,
    ) -> Result<Opener, AppError> {
        // Without a version, or with 0, a row's values are not encrypted.
        let needed: BTreeSet<i32> = versions
            .into_iter()
            .filter_map(Into::into)
            .filter(|version| *version > 0)
            .collect();
        let mut at_hand = self.at_hand();
        if !needed.is_empty() {
            at_hand = self.recent(on.as_deref_mut()).await?;
            // Another instance has just made it, or somebody made it up.
            if needed
                .iter()
                .any(|version| !at_hand.found.contains_key(version))
            {
                at_hand = self.read_since(Instant::now(), on).await?;
            }
            // Then the value may well be right, and an instance with the
            // right settings opens it. In the other modes, the row may hold
            // the value readable too, which needs no key.
            if self.0.encryption.mode() == EncryptionMode::On {
                for version in needed {
                    if let Some(Version::Locked { .. }) = at_hand.found.get(&version) {
                        return Err(self.locked(version).into());
                    }
                }
            }
        }
        Ok(Opener {
            mode: self.0.encryption.mode(),
            versions: at_hand,
        })
    }

    fn at_hand(&self) -> Arc<Versions> {
        let at_hand = self
            .0
            .at_hand
            .read()
            .unwrap_or_else(PoisonError::into_inner);
        Arc::clone(&at_hand)
    }

    /// The versions as they were at most a minute ago; or, when they cannot
    /// be read, at most ten.
    async fn recent(&self, on: Option<&mut PgConnection>) -> Result<Arc<Versions>, KeysError> {
        let at_hand = self.at_hand();
        let age = at_hand.read_at.elapsed();
        if age < RECENT {
            return Ok(at_hand);
        }
        // Another task reads them for all, and nobody has to wait for it.
        if age < USABLE && self.0.reading.try_lock().is_err() {
            return Ok(at_hand);
        }
        let in_a_transaction = on.is_some();
        match self.read_since(at_hand.read_at, on).await {
            // A failed statement has ended the caller's transaction.
            Err(error) if !in_a_transaction && at_hand.read_at.elapsed() < USABLE => {
                tracing::warn!(
                    module = self.0.module,
                    error = %error_chain(&error),
                    "could not read the versions of the module's key again; going on with those \
                     at hand"
                );
                Ok(at_hand)
            }
            read => read,
        }
    }

    /// The versions, by a read that began after `moment`: another task's,
    /// if one has made it meanwhile.
    async fn read_since(
        &self,
        moment: Instant,
        on: Option<&mut PgConnection>,
    ) -> Result<Arc<Versions>, KeysError> {
        let read = match on {
            // Without waiting for another task, whose read may wait for the
            // connection that this one holds.
            Some(conn) => self.read(conn).await?,
            None => {
                let asked = Instant::now();
                let mut reading = self.0.reading.lock().await;
                let at_hand = self.at_hand();
                if at_hand.read_at > moment {
                    return Ok(at_hand);
                }
                // The database has just failed the task that this one waited
                // for. Else each of those in line would wait for it in turn.
                if let Some((_, error)) = reading.as_ref().filter(|(at, _)| *at > asked) {
                    return Err(error.clone());
                }
                let module = self.0.module;
                let read = tokio::time::timeout(READ_WITHIN, self.read_through_the_pool())
                    .await
                    .unwrap_or(Err(KeysError::NoAnswer { module }));
                *reading = read
                    .as_ref()
                    .err()
                    .map(|error| (Instant::now(), error.clone()));
                read?
            }
        };
        let read = Arc::new(read);
        let mut at_hand = self
            .0
            .at_hand
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        if at_hand.read_at <= read.read_at {
            *at_hand = Arc::clone(&read);
        }
        Ok(read)
    }

    async fn read_through_the_pool(&self) -> Result<Versions, KeysError> {
        let writer = self.0.database.writer();
        let mut tx = writer
            .begin_with(BEGIN_READ)
            .await
            .map_err(|error| self.failed(error))?;
        let read = self.read(&mut tx).await?;
        tx.commit().await.map_err(|error| self.failed(error))?;
        Ok(read)
    }

    /// The versions that `data_keys` holds now.
    async fn read(&self, conn: &mut PgConnection) -> Result<Versions, KeysError> {
        let module = self.0.module;
        let read_at = Instant::now();
        // ast-grep-ignore: no-formatted-sql (`module` is a name from code)
        let mut query = QueryBuilder::<Postgres>::new(format!(
            "SELECT version, locked_key, retired_at IS NOT NULL FROM {module}.data_keys"
        ));
        let rows: Vec<(i32, Vec<u8>, bool)> = query
            .build_query_as()
            .fetch_all(conn)
            .await
            .map_err(|error| self.failed(error))?;
        let root = self.0.encryption.root.as_deref();
        let found = rows
            .into_iter()
            .map(|(number, locked, retired)| {
                let opened = root.and_then(|root| root.unlock(module, number, &locked));
                let version = match opened {
                    Some((standing, key)) => Version::Open(standing, key),
                    None => Version::Locked { retired },
                };
                (number, version)
            })
            .collect();
        Ok(Versions { read_at, found })
    }

    fn failed(&self, source: sqlx::Error) -> KeysError {
        let module = self.0.module;
        let code = source.as_database_error().and_then(|error| error.code());
        // undefined_table, or invalid_schema_name.
        if matches!(code.as_deref(), Some("42P01" | "3F000")) {
            KeysError::NoTable { module }
        } else {
            let source = Arc::new(source);
            KeysError::Database { module, source }
        }
    }
}

/// An error and what caused it, on one line.
fn error_chain(error: &dyn std::error::Error) -> String {
    let mut chain = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        chain.push_str(": ");
        chain.push_str(&cause.to_string());
        source = cause.source();
    }
    chain
}

/// What another column of a value's row holds, by its name: `None` for a
/// null. The bytes are those that Postgres sends for it: a text's, or the 16
/// of a UUID.
pub type Tie<'v> = (&'static str, Option<&'v [u8]>);

/// The place of a value of `column` in the row `row`, whose `ties` hold what
/// the column is tied to. Fails with the name of one that is not among them.
fn place(column: &EncryptedColumn, row: Uuid, ties: &[Tie<'_>]) -> Result<Place, &'static str> {
    let mut parts = vec![
        b"value".as_slice(),
        column.table.as_bytes(),
        column.name.as_bytes(),
        row.as_bytes(),
    ];
    for tie in column.ties {
        let (_, value) = ties.iter().find(|(name, _)| name == tie).ok_or(*tie)?;
        parts.push(tie.as_bytes());
        // So that a null is no empty text.
        parts.push(if value.is_some() { b"value" } else { b"null" });
        parts.push(value.unwrap_or_default());
    }
    Ok(Place::new(&parts))
}

/// Encrypts the values of the rows that are about to be written, with the
/// newest version of the module's key.
#[derive(Clone)]
pub struct Sealer {
    keys: ModuleKeys,
    /// `None` while `APP_ENCRYPTION` is `off`.
    key: Option<(i32, Arc<DataKey>)>,
}

impl Sealer {
    /// For the values of the row with this id.
    pub fn row(&self, id: Uuid) -> RowSealer<'_> {
        RowSealer {
            sealer: self,
            id,
            ties: &[],
        }
    }
}

/// Encrypts the values of one row. Write all of them together, with
/// [`version`](Self::version): a row has one version for all its columns.
#[derive(Clone, Copy)]
pub struct RowSealer<'s> {
    sealer: &'s Sealer,
    id: Uuid,
    ties: &'s [Tie<'s>],
}

/// What a readable column and the encrypted one that takes its place
/// ([`EncryptedColumn::in_place_of`]) hold for one value.
#[derive(Clone, PartialEq, Eq)]
pub struct InPlace<'v> {
    /// Nothing while `APP_ENCRYPTION` is `on`, and the value otherwise.
    pub readable: &'v str,
    /// The value encrypted. `None` while `APP_ENCRYPTION` is `off`.
    pub sealed: Option<Vec<u8>>,
}

/// Shows no value.
impl fmt::Debug for InPlace<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InPlace").finish_non_exhaustive()
    }
}

impl<'s> RowSealer<'s> {
    /// With what the row's other columns hold that a value is tied to
    /// ([`EncryptedColumn::tied_to`]).
    pub fn tied_to(self, ties: &'s [Tie<'s>]) -> Self {
        Self { ties, ..self }
    }

    /// What the row's `key_version` takes: 0 says that its values are
    /// readable.
    pub fn version(&self) -> i32 {
        self.sealer.key.as_ref().map_or(0, |(version, _)| *version)
    }

    /// What `column` takes for `value`: the value encrypted, or, while
    /// `APP_ENCRYPTION` is `off`, as it is.
    pub fn seal(&self, column: &EncryptedColumn, value: &[u8]) -> Result<Vec<u8>, AppError> {
        if column.replaces.is_some() {
            return Err(KeysError::InPlace { column: *column }.into());
        }
        let sealed = self.encrypt(column, value)?;
        Ok(sealed.unwrap_or_else(|| value.to_vec()))
    }

    /// What `column` and the readable one that it takes the place of
    /// ([`EncryptedColumn::in_place_of`]) hold for `value`.
    pub fn seal_in_place<'v>(
        &self,
        column: &EncryptedColumn,
        value: &'v str,
    ) -> Result<InPlace<'v>, AppError> {
        if column.replaces.is_none() {
            return Err(KeysError::NotInPlace { column: *column }.into());
        }
        let sealed = self.encrypt(column, value.as_bytes())?;
        let readable = match self.sealer.keys.0.encryption.mode() {
            EncryptionMode::On => "",
            EncryptionMode::Both | EncryptionMode::Off => value,
        };
        Ok(InPlace { readable, sealed })
    }

    /// `value` encrypted. `None` while `APP_ENCRYPTION` is `off`.
    fn encrypt(
        &self,
        column: &EncryptedColumn,
        value: &[u8],
    ) -> Result<Option<Vec<u8>>, KeysError> {
        let Inner {
            module, columns, ..
        } = &*self.sealer.keys.0;
        let column = *column;
        if !columns.contains(&column) {
            // What changes the key goes over the list, and would miss it.
            return Err(KeysError::NotListed { module, column });
        }
        let place =
            place(&column, self.id, self.ties).map_err(|tie| KeysError::NotTied { column, tie })?;
        let key = self.sealer.key.as_ref();
        Ok(key.map(|(_, key)| key.values.seal(&place, value)))
    }
}

/// Opens the values of rows that were read.
#[derive(Clone)]
pub struct Opener {
    mode: EncryptionMode,
    versions: Arc<Versions>,
}

impl Opener {
    /// For the values of the row with this id, whose `key_version` is
    /// `version`.
    pub fn row(&self, id: Uuid, version: impl Into<Option<i32>>) -> RowOpener<'_> {
        RowOpener {
            opener: self,
            id,
            version: version.into().filter(|version| *version > 0),
            ties: &[],
        }
    }
}

/// Opens the values of one row.
#[derive(Clone, Copy)]
pub struct RowOpener<'o> {
    opener: &'o Opener,
    id: Uuid,
    /// Which version encrypted the row's values. `None` where they are
    /// readable.
    version: Option<i32>,
    ties: &'o [Tie<'o>],
}

impl<'o> RowOpener<'o> {
    /// With what the row's other columns hold that a value is tied to
    /// ([`EncryptedColumn::tied_to`]).
    pub fn tied_to(self, ties: &'o [Tie<'o>]) -> Self {
        Self { ties, ..self }
    }

    /// The value of `column`, which holds `sealed`.
    pub fn open(&self, column: &EncryptedColumn, sealed: &[u8]) -> Result<Vec<u8>, Unopened> {
        let Some(version) = self.version else {
            return if self.only_encrypted_values_count() {
                Err(self.unopened(column, Why::Readable))
            } else {
                Ok(sealed.to_vec())
            };
        };
        let key = match self.opener.versions.found.get(&version) {
            Some(Version::Open(Standing::Retired, _)) if self.only_encrypted_values_count() => {
                return Err(self.unopened(column, Why::RetiredVersion(version)));
            }
            Some(Version::Open(_, key)) => key,
            Some(Version::Locked { .. }) => {
                return Err(self.unopened(column, Why::LockedVersion(version)));
            }
            None => return Err(self.unopened(column, Why::NoSuchVersion(version))),
        };
        let place = place(column, self.id, self.ties)
            .map_err(|tie| self.unopened(column, Why::NotTied(tie)))?;
        key.values
            .open(&place, sealed)
            .ok_or_else(|| self.unopened(column, Why::Changed(version)))
    }

    /// As [`open`](Self::open), for a text.
    pub fn open_text(&self, column: &EncryptedColumn, sealed: &[u8]) -> Result<String, Unopened> {
        String::from_utf8(self.open(column, sealed)?)
            .map_err(|_| self.unopened(column, Why::NoText))
    }

    /// The text of `column`, which took the place of a readable one
    /// ([`EncryptedColumn::in_place_of`]) that holds `readable`. `None`
    /// where neither holds any. While `APP_ENCRYPTION` is `both` or `off`,
    /// what the readable one holds comes first: an instance that knows of
    /// no other may have changed it.
    pub fn open_in_place(
        &self,
        column: &EncryptedColumn,
        sealed: Option<&[u8]>,
        readable: &str,
    ) -> Result<Option<String>, Unopened> {
        if !self.only_encrypted_values_count() {
            // Empty, it is what is left there while encryption is on. In a
            // row that nothing encrypted, it is the text.
            if self.version.is_none() || !readable.is_empty() {
                return Ok(Some(readable.to_owned()));
            }
        }
        match sealed {
            Some(sealed) => self.open_text(column, sealed).map(Some),
            None if readable.is_empty() => Ok(None),
            None => Err(self.unopened(column, Why::Readable)),
        }
    }

    fn only_encrypted_values_count(&self) -> bool {
        self.opener.mode == EncryptionMode::On
    }

    fn unopened(&self, column: &EncryptedColumn, why: Why) -> Unopened {
        Unopened {
            column: *column,
            row: self.id,
            why,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{crypto::cipher::RootKeys, testing::unread_module_keys};

    const NAME: EncryptedColumn = EncryptedColumn::new("things.things", "name");
    const NOTE: EncryptedColumn =
        EncryptedColumn::new("things.things", "encrypted_note").in_place_of("note");
    const LINK: EncryptedColumn =
        EncryptedColumn::new("things.things", "link").tied_to(&["address", "owner_id"]);
    const LISTED: &[EncryptedColumn] = &[NAME, NOTE, LINK];

    const MODES: [EncryptionMode; 3] = [
        EncryptionMode::On,
        EncryptionMode::Both,
        EncryptionMode::Off,
    ];

    fn opener(mode: EncryptionMode, found: impl IntoIterator<Item = (i32, Version)>) -> Opener {
        Opener {
            mode,
            versions: Arc::new(Versions {
                read_at: Instant::now(),
                found: found.into_iter().collect(),
            }),
        }
    }

    /// A version that `root` locked and opened again.
    fn version(root: &RootKeys, number: i32, standing: Standing) -> Version {
        let locked = root.lock("things", number, standing, &DataSecret::random());
        let (found, key) = root.unlock("things", number, &locked).expect("it opens");
        Version::Open(found, key)
    }

    fn sealed(version: &Version, column: &EncryptedColumn, row: Uuid, value: &str) -> Vec<u8> {
        let Version::Open(_, key) = version else {
            panic!("it is open");
        };
        let place = place(column, row, &[]).expect("tied to nothing");
        key.values.seal(&place, value.as_bytes())
    }

    fn why<T>(opened: Result<T, Unopened>) -> Option<Why> {
        opened.err().map(|unopened| unopened.why)
    }

    #[test]
    fn only_what_a_live_version_encrypted_counts_while_encryption_is_on() {
        let root = RootKeys::random();
        let row = Uuid::now_v7();
        let live = version(&root, 2, Standing::Live);
        let retired = version(&root, 1, Standing::Retired);
        let (new, old) = (
            sealed(&live, &NOTE, row, "new"),
            sealed(&retired, &NOTE, row, "old"),
        );
        let keys = opener(EncryptionMode::On, [(1, retired), (2, live)]);
        let open = |version: Option<i32>, sealed: Option<&[u8]>, readable| {
            let row = keys.row(row, version);
            let found = row.open_in_place(&NOTE, sealed, readable);
            if let Some(sealed) = sealed {
                let alone = row.open_text(&NOTE, sealed).map(Some);
                assert_eq!(found, alone, "whatever the readable column holds");
            }
            found
        };

        assert_eq!(open(Some(2), Some(&new), ""), Ok(Some("new".to_owned())));
        assert_eq!(
            open(Some(2), Some(&new), "mine"),
            Ok(Some("new".to_owned()))
        );
        for version in [None, Some(0), Some(1), Some(2)] {
            assert_eq!(open(version, None, ""), Ok(None), "there is no value");
        }
        for (version, sealed, found) in [
            (None, None, Why::Readable),
            (None, Some(new.as_slice()), Why::Readable),
            (Some(0), None, Why::Readable),
            // As where another column of the row was encrypted first.
            (Some(2), None, Why::Readable),
            (Some(0), Some(b"mine".as_slice()), Why::Readable),
            (Some(-1), Some(&new), Why::Readable),
            (Some(1), Some(&old), Why::RetiredVersion(1)),
            (Some(2), Some(&old), Why::Changed(2)),
            (Some(2), Some(b"mine"), Why::Changed(2)),
            (Some(3), Some(&new), Why::NoSuchVersion(3)),
        ] {
            assert_eq!(why(open(version, sealed, "mine")), Some(found));
        }
    }

    #[test]
    fn readable_and_retired_values_still_count_while_encryption_is_both_or_off() {
        let root = RootKeys::random();
        let row = Uuid::now_v7();
        let retired = version(&root, 1, Standing::Retired);
        let old = sealed(&retired, &NOTE, row, "old");
        for mode in [EncryptionMode::Both, EncryptionMode::Off] {
            let keys = opener(mode, [(1, version(&root, 1, Standing::Live))]);
            assert_eq!(
                why(keys.row(row, 1).open_text(&NOTE, &old)),
                Some(Why::Changed(1)),
                "a changed value never counts"
            );
        }
        let keys = opener(EncryptionMode::Both, [(1, retired)]);
        let open = |version: Option<i32>, sealed: Option<&[u8]>, readable| {
            keys.row(row, version)
                .open_in_place(&NOTE, sealed, readable)
                .expect("it counts")
        };

        assert_eq!(open(Some(1), Some(&old), "").as_deref(), Some("old"));
        assert_eq!(
            open(Some(1), Some(&old), "newer").as_deref(),
            Some("newer"),
            "an instance that knows of no other column may have changed it"
        );
        assert_eq!(
            open(None, None, "from before").as_deref(),
            Some("from before")
        );
        for version in [None, Some(0)] {
            assert_eq!(open(version, None, "").as_deref(), Some(""), "a text too");
        }
        assert_eq!(open(Some(1), None, ""), None);
        for version in [None, Some(0)] {
            let alone = keys.row(row, version).open_text(&NOTE, b"plain");
            assert_eq!(alone.as_deref(), Ok("plain"));
        }
        assert_eq!(
            keys.row(row, 1).open_text(&NOTE, &old).as_deref(),
            Ok("old")
        );
    }

    #[test]
    fn a_value_opens_in_its_own_row_and_column_alone() {
        let root = RootKeys::random();
        let (row, other_row) = (Uuid::now_v7(), Uuid::now_v7());
        let live = version(&root, 1, Standing::Live);
        let note = sealed(&live, &NOTE, row, "hers");
        let keys = opener(EncryptionMode::On, [(1, live)]);

        let elsewhere = [(other_row, NOTE), (row, NAME)];

        for (id, column) in elsewhere {
            let opened = keys.row(id, 1).open_text(&column, &note);
            assert_eq!(why(opened), Some(Why::Changed(1)));
        }
        let opened = keys.row(row, 1).open_text(&NOTE, &note);
        assert_eq!(opened.as_deref(), Ok("hers"));
    }

    #[test]
    fn a_tied_value_opens_only_beside_what_its_row_held() {
        let root = RootKeys::random();
        let (row, owner, other) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
        let live = version(&root, 1, Standing::Live);
        let Version::Open(_, key) = &live else {
            panic!("it is open");
        };
        let key = Arc::clone(key);
        let keys = opener(EncryptionMode::On, [(1, live)]);
        let opened = |written: &[Tie<'_>], read: &[Tie<'_>]| {
            let place = place(&LINK, row, written).expect("both ties");
            let sealed = key.values.seal(&place, b"a link");
            why(keys.row(row, 1).tied_to(read).open(&LINK, &sealed))
        };
        let address = ("address", Some(b"ada@example.com".as_slice()));
        let hers = ("owner_id", Some(owner.as_bytes().as_slice()));
        let nobodys = ("owner_id", None);

        assert_eq!(opened(&[address, hers], &[address, hers]), None);
        assert_eq!(opened(&[address, nobodys], &[address, nobodys]), None);
        let in_another_order = [hers, ("name", None), address];
        assert_eq!(opened(&[address, hers], &in_another_order), None);
        for (written, read) in [
            (
                hers,
                [("address", Some(b"eve@example.com".as_slice())), hers],
            ),
            (hers, [address, ("owner_id", Some(other.as_bytes()))]),
            (hers, [address, nobodys]),
            (nobodys, [address, ("owner_id", Some(b""))]),
        ] {
            let found = opened(&[address, written], &read);
            assert_eq!(found, Some(Why::Changed(1)), "{written:?} {read:?}");
        }
        let forgotten = opened(&[address, hers], &[address]);
        assert_eq!(forgotten, Some(Why::NotTied("owner_id")));
    }

    #[test]
    fn a_value_that_may_count_again_is_not_gone_for_good() {
        let unopened = |why| Unopened {
            column: NOTE,
            row: Uuid::now_v7(),
            why,
        };

        for why in [Why::Changed(1), Why::RetiredVersion(1), Why::NoText] {
            assert!(unopened(why.clone()).is_for_good(), "{why:?}");
        }
        for why in [
            Why::Readable,
            Why::NoSuchVersion(1),
            Why::LockedVersion(1),
            Why::NotTied("owner_id"),
        ] {
            assert!(!unopened(why.clone()).is_for_good(), "{why:?}");
        }
    }

    #[test]
    fn what_does_not_open_says_where_it_is_and_nothing_of_what_it_holds() {
        let row = Uuid::now_v7();
        let keys = opener(EncryptionMode::On, []);

        let unopened = keys
            .row(row, None)
            .open_in_place(&NOTE, Some(b"a phone number"), "a phone number")
            .expect_err("it is readable");

        let text = format!("{unopened} {unopened:?}");
        assert!(text.contains("things.things.encrypted_note"));
        assert!(text.contains(&row.to_string()));
        assert!(!text.contains("phone number"));
    }

    /// Rows from before, and those written while encryption was off, open
    /// while no key can be read.
    #[tokio::test]
    async fn readable_rows_need_no_key() {
        let nowhere = sqlx::PgPool::connect_lazy("postgres://nobody@127.0.0.1:1/none");
        let keys = unread_module_keys(&nowhere.expect("a pool"), "things", LISTED);

        let opener = keys.to_read([None, Some(0)]).await;

        opener.expect("it asks the database for nothing");
    }

    mod postgres {
        use std::sync::atomic::{AtomicBool, Ordering};

        use sqlx::{
            PgPool,
            postgres::{PgPoolOptions, PgSslMode},
        };
        use tokio::{
            io::{AsyncReadExt, AsyncWriteExt},
            net::{TcpListener, TcpStream},
            sync::Notify,
            task::JoinHandle,
        };

        use super::*;
        use crate::{
            config::EncryptionConfig,
            testing::{encrypted_columns_are_there, is_readable_in, with_read_only_reader},
        };

        /// Makes the tables of a module called things.
        async fn migrate(pool: &PgPool) {
            for statement in [
                "CREATE SCHEMA things",
                "CREATE TABLE things.data_keys (id UUID PRIMARY KEY, \
                     version INTEGER NOT NULL UNIQUE CHECK (version > 0), \
                     locked_key BYTEA NOT NULL, created_at TIMESTAMPTZ NOT NULL, \
                     unused_since TIMESTAMPTZ, retired_at TIMESTAMPTZ)",
                "CREATE TABLE things.things (id UUID PRIMARY KEY, name BYTEA, \
                     note TEXT NOT NULL DEFAULT '', encrypted_note BYTEA, link BYTEA, \
                     address TEXT, owner_id UUID, key_version INTEGER)",
                "CREATE INDEX things_key_version_idx ON things.things (key_version)",
                "CREATE INDEX things_note_idx ON things.things (id) WHERE note <> ''",
            ] {
                run(pool, statement).await;
            }
        }

        async fn run(pool: &PgPool, statement: &'static str) {
            sqlx::query(statement).execute(pool).await.expect(statement);
        }

        async fn start(pool: &PgPool, encryption: &Encryption) -> Result<ModuleKeys, KeysError> {
            let database = with_read_only_reader(pool.clone());
            ModuleKeys::start("things", database, LISTED, encryption).await
        }

        fn encryption(mode: EncryptionMode, key: Option<&str>, previous: &[&str]) -> Encryption {
            Encryption::new(&EncryptionConfig {
                mode,
                key: key.map(str::to_owned),
                previous_keys: previous.iter().map(|&key| key.to_owned()).collect(),
            })
            .expect("root keys that will do")
        }

        fn a_root_key() -> String {
            format!("{}{}", Uuid::new_v4(), Uuid::new_v4())
        }

        async fn versions(pool: &PgPool) -> Vec<i32> {
            sqlx::query_scalar("SELECT version FROM things.data_keys ORDER BY version")
                .fetch_all(pool)
                .await
                .expect("the versions")
        }

        /// Saves a row whose note `keys` encrypt.
        async fn save(pool: &PgPool, keys: &ModuleKeys, note: &str) -> Uuid {
            let id = Uuid::now_v7();
            let key = keys.to_write().await.expect("a key to write with");
            let row = key.row(id);
            let note = row.seal_in_place(&NOTE, note).expect("sealed");
            sqlx::query(
                "INSERT INTO things.things (id, note, encrypted_note, key_version) \
                 VALUES ($1, $2, $3, $4)",
            )
            .bind(id)
            .bind(note.readable)
            .bind(note.sealed)
            .bind(row.version())
            .execute(pool)
            .await
            .expect("insert");
            id
        }

        /// The note of the row `id`, as `keys` read it.
        async fn note(
            pool: &PgPool,
            keys: &ModuleKeys,
            id: Uuid,
        ) -> Result<Option<String>, Unopened> {
            let (note, sealed, version): (String, Option<Vec<u8>>, Option<i32>) = sqlx::query_as(
                "SELECT note, encrypted_note, key_version FROM things.things WHERE id = $1",
            )
            .bind(id)
            .fetch_one(pool)
            .await
            .expect("the row");
            let opener = keys.to_read([version]).await.expect("the keys");
            let row = opener.row(id, version);
            row.open_in_place(&NOTE, sealed.as_deref(), &note)
        }

        /// Lets `time` pass for the keys at hand, and for nothing else.
        async fn pass(time: Duration) {
            tokio::time::pause();
            tokio::time::advance(time).await;
            tokio::time::resume();
        }

        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn instances_that_start_at_once_share_one_key(pool: PgPool) {
            migrate(&pool).await;
            let encryption = Encryption::for_tests();

            let (a, b, c, d) = tokio::try_join!(
                start(&pool, &encryption),
                start(&pool, &encryption),
                start(&pool, &encryption),
                start(&pool, &encryption),
            )
            .expect("each starts");

            let instances = [a, b, c, d];
            assert_eq!(versions(&pool).await, [1]);
            for one in &instances {
                let id = save(&pool, one, "ours").await;
                for other in &instances {
                    assert_eq!(note(&pool, other, id).await, Ok(Some("ours".to_owned())));
                }
            }
        }

        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn does_not_start_without_the_root_key_that_locked_a_version(pool: PgPool) {
            migrate(&pool).await;
            let (first, second) = (a_root_key(), a_root_key());
            let on = |key, previous| encryption(EncryptionMode::On, Some(key), previous);
            start(&pool, &on(&first, &[])).await.expect("a first start");

            for mode in MODES {
                let other = encryption(mode, Some(&second), &[]);
                let error = start(&pool, &other).await.expect_err("another root key");
                assert!(matches!(error, KeysError::WrongRootKey { version: 1, .. }));
                let error = error.to_string();
                assert!(error.starts_with("APP_ENCRYPTION_KEY is not the key"));
                assert!(!error.contains(&first) && !error.contains(&second));
            }
            let none = encryption(EncryptionMode::Off, None, &[]);
            let error = start(&pool, &none).await.expect_err("no root key");
            assert!(matches!(error, KeysError::NoRootKey { version: 1, .. }));
            start(&pool, &on(&second, &[&first]))
                .await
                .expect("the one before still opens what it locked");
            assert_eq!(versions(&pool).await, [1]);
        }

        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn off_needs_no_root_key_until_something_is_encrypted(pool: PgPool) {
            migrate(&pool).await;
            let off = encryption(EncryptionMode::Off, None, &[]);

            let keys = start(&pool, &off).await.expect("it starts");

            assert!(versions(&pool).await.is_empty(), "and makes no key");
            let id = save(&pool, &keys, "readable").await;
            assert_eq!(
                note(&pool, &keys, id).await,
                Ok(Some("readable".to_owned()))
            );
            let stored: (String, Option<Vec<u8>>) =
                sqlx::query_as("SELECT note, encrypted_note FROM things.things")
                    .fetch_one(&pool)
                    .await
                    .expect("the row");
            assert_eq!(stored, ("readable".to_owned(), None), "it is there once");
        }

        /// What each mode writes, read in each: `off`'s rows stop counting
        /// once encryption is on, and nothing else does.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn a_change_of_the_setting_loses_only_readable_rows_and_only_to_on(pool: PgPool) {
            migrate(&pool).await;
            let mut instances = Vec::new();
            for mode in MODES {
                let encryption = Encryption::for_tests().with_mode(mode);
                instances.push((mode, start(&pool, &encryption).await.expect("it starts")));
            }

            for (written, writer) in &instances {
                let id = save(&pool, writer, "kept").await;
                for (read, reader) in &instances {
                    let found = note(&pool, reader, id).await;
                    if (*written, *read) == (EncryptionMode::Off, EncryptionMode::On) {
                        assert_eq!(why(found), Some(Why::Readable));
                    } else {
                        assert_eq!(found, Ok(Some("kept".to_owned())), "{written:?} {read:?}");
                    }
                }
            }
            let readable: Vec<(String, i32)> =
                sqlx::query_as("SELECT note, key_version FROM things.things ORDER BY id")
                    .fetch_all(&pool)
                    .await
                    .expect("the rows");
            let expected = [("", 1), ("kept", 1), ("kept", 0)];
            assert_eq!(
                readable,
                expected.map(|(note, version)| (note.to_owned(), version))
            );
        }

        /// As while the root key and `both` are rolled out: a worker that is
        /// deployed last has neither yet, and reads what the others write.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn an_instance_without_a_root_key_reads_what_is_readable_too(pool: PgPool) {
            migrate(&pool).await;
            let no_key = encryption(EncryptionMode::Off, None, &[]);
            let late = start(&pool, &no_key)
                .await
                .expect("nothing needs a key yet");
            let on = Encryption::for_tests();
            let both = start(&pool, &on.clone().with_mode(EncryptionMode::Both)).await;
            let on = start(&pool, &on).await.expect("it starts");
            let readable = save(&pool, &both.expect("it starts"), "kept").await;
            let encrypted = save(&pool, &on, "hidden").await;

            let found = note(&pool, &late, readable).await;
            assert_eq!(found, Ok(Some("kept".to_owned())));
            let found = note(&pool, &late, encrypted).await;
            assert_eq!(why(found), Some(Why::LockedVersion(1)));
        }

        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn on_does_not_begin_while_values_would_stop_counting(pool: PgPool) {
            migrate(&pool).await;
            run(
                &pool,
                "INSERT INTO things.things (id, note) VALUES (gen_random_uuid(), 'from before')",
            )
            .await;
            let on = Encryption::for_tests();
            let refused = async || {
                let error = start(&pool, &on).await.expect_err("a readable value");
                assert!(matches!(error, KeysError::ReadableValues { column } if column == NOTE));
                let error = error.to_string();
                assert!(error.contains("things.things.encrypted_note"));
                assert!(error.contains("set it to `both`"));
            };

            refused().await;
            assert!(versions(&pool).await.is_empty(), "and has made no key");

            let both = on.clone().with_mode(EncryptionMode::Both);
            let keys = start(&pool, &both).await.expect("both starts");
            save(&pool, &keys, "encrypted").await;
            refused().await;
            for change in [
                "UPDATE things.things SET key_version = 0 WHERE key_version IS NULL",
                // Another column of the row was encrypted, and not this one.
                "UPDATE things.things SET key_version = 1 WHERE key_version = 0",
            ] {
                run(&pool, change).await;
                refused().await;
            }
            run(
                &pool,
                "UPDATE things.things SET note = '', key_version = NULL \
                 WHERE encrypted_note IS NULL",
            )
            .await;
            start(&pool, &on)
                .await
                .expect("a row that holds no text loses none");
        }

        /// A column that replaces none was empty in the rows from before,
        /// so nothing in them stops counting.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn a_new_column_has_no_rows_from_before(pool: PgPool) {
            migrate(&pool).await;
            run(
                &pool,
                "INSERT INTO things.things (id) VALUES (gen_random_uuid())",
            )
            .await;
            let on = Encryption::for_tests();
            let start =
                async || ModuleKeys::start("things", pool.clone().into(), &[NAME], &on).await;

            start().await.expect("it starts");
            run(&pool, "UPDATE things.things SET key_version = 0").await;
            start().await.expect("the row has no name");
            run(&pool, "UPDATE things.things SET name = 'readable'").await;

            let error = start().await.expect_err("a name written while it was off");
            assert!(matches!(error, KeysError::ReadableValues { column } if column == NAME));
        }

        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn makes_no_new_key_where_the_one_that_rows_need_is_gone(pool: PgPool) {
            migrate(&pool).await;
            let on = Encryption::for_tests();
            let keys = start(&pool, &on).await.expect("it starts");
            save(&pool, &keys, "kept").await;
            run(&pool, "DELETE FROM things.data_keys").await;

            for mode in MODES {
                let error = start(&pool, &on.clone().with_mode(mode)).await;
                assert!(matches!(
                    error.expect_err("the key is gone"),
                    KeysError::LostKey {
                        module: "things",
                        table: "things.things"
                    }
                ));
            }
            // One that runs already goes on for a minute, and then stops
            // encrypting: a new key would hide the loss.
            keys.to_write().await.expect("the key at hand");
            pass(RECENT).await;
            assert!(keys.to_write().await.is_err());
            assert!(versions(&pool).await.is_empty());
        }

        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn a_start_notices_that_any_version_which_rows_need_is_gone(pool: PgPool) {
            migrate(&pool).await;
            let on = Encryption::for_tests();
            let keys = start(&pool, &on).await.expect("it starts");
            for version in [2, 3, 6] {
                keys.make(version).await.expect("a version");
            }
            run(&pool, "DELETE FROM things.data_keys WHERE version = 2").await;
            let id = save(&pool, &keys, "kept").await;

            for (version, is_there) in [
                (1, true),
                (2, false),
                (3, true),
                (4, false),
                (5, false),
                (6, true),
                (7, false),
                (i32::MAX, false),
            ] {
                sqlx::query("UPDATE things.things SET key_version = $1 WHERE id = $2")
                    .bind(version)
                    .bind(id)
                    .execute(&pool)
                    .await
                    .expect("update");
                let started = start(&pool, &on).await;
                assert_eq!(started.is_ok(), is_there, "version {version}");
                let lost = matches!(started, Err(KeysError::LostKey { .. }));
                assert_eq!(lost, !is_there, "version {version}");
            }
        }

        /// Else it would say that a key is lost which has just been made.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn a_start_reads_again_when_a_row_has_a_newer_version(pool: PgPool) {
            migrate(&pool).await;
            let on = Encryption::for_tests();
            let mut writing = pool.begin().await.expect("begin");
            sqlx::query("LOCK TABLE things.things")
                .execute(&mut *writing)
                .await
                .expect("lock");

            // It has read that there is no version, and waits for the rows.
            let starts = {
                let (pool, on) = (pool.clone(), on.clone());
                tokio::spawn(async move { start(&pool, &on).await })
            };
            let waits = "SELECT EXISTS (SELECT 1 FROM pg_locks \
                         WHERE relation = 'things.things'::regclass AND NOT granted)";
            while !sqlx::query_scalar::<_, bool>(waits)
                .fetch_one(&pool)
                .await
                .expect("the locks")
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            let another = ModuleKeys::unread("things", pool.clone().into(), LISTED, &on);
            another.make(1).await.expect("another instance's version");
            sqlx::query(
                "INSERT INTO things.things (id, encrypted_note, key_version) \
                 VALUES (gen_random_uuid(), 'encrypted', 1)",
            )
            .execute(&mut *writing)
            .await
            .expect("a row that it wrote");
            writing.commit().await.expect("commit");

            starts.await.expect("no panic").expect("it starts");
            assert_eq!(versions(&pool).await, [1]);
        }

        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn makes_the_next_version_where_each_one_was_retired(pool: PgPool) {
            migrate(&pool).await;
            let on = Encryption::for_tests();
            start(&pool, &on).await.expect("it starts");
            let root = on.root.as_ref().expect("a root key");
            sqlx::query(
                "UPDATE things.data_keys SET version = 4, locked_key = $1, retired_at = now()",
            )
            .bind(root.lock("things", 4, Standing::Retired, &DataSecret::random()))
            .execute(&pool)
            .await
            .expect("retire");

            let keys = start(&pool, &on).await.expect("it starts again");

            assert_eq!(versions(&pool).await, [4, 5]);
            let id = save(&pool, &keys, "kept").await;
            assert_eq!(note(&pool, &keys, id).await, Ok(Some("kept".to_owned())));
        }

        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn says_to_migrate_where_the_table_is_missing(pool: PgPool) {
            let error = start(&pool, &Encryption::for_tests())
                .await
                .expect_err("no schema");
            assert!(matches!(error, KeysError::NoTable { module: "things" }));

            run(&pool, "CREATE SCHEMA things").await;
            let error = start(&pool, &Encryption::for_tests())
                .await
                .expect_err("no table");
            assert!(matches!(error, KeysError::NoTable { module: "things" }));
        }

        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn a_new_version_is_read_at_once_and_written_with_within_a_minute(pool: PgPool) {
            migrate(&pool).await;
            let on = Encryption::for_tests();
            let (one, other) = tokio::try_join!(start(&pool, &on), start(&pool, &on)).unwrap();
            let old = save(&pool, &one, "old").await;

            one.make(2).await.expect("a new version");
            one.read_since(Instant::now(), None).await.expect("read");
            let new = save(&pool, &one, "new").await;

            let version = |keys: &ModuleKeys| {
                let keys = keys.clone();
                async move { keys.to_write().await.expect("a key").row(new).version() }
            };
            assert_eq!(version(&one).await, 2);
            assert_eq!(version(&other).await, 1, "it has not heard of it");
            assert_eq!(note(&pool, &other, new).await, Ok(Some("new".to_owned())));
            assert_eq!(version(&other).await, 2, "now it has");
            for keys in [&one, &other] {
                assert_eq!(note(&pool, keys, old).await, Ok(Some("old".to_owned())));
            }

            one.make(3).await.expect("another");
            pass(RECENT - Duration::from_secs(5)).await;
            assert_eq!(version(&other).await, 2, "not yet");
            pass(Duration::from_secs(5)).await;
            assert_eq!(
                version(&other).await,
                3,
                "after a minute, without a row to read"
            );
        }

        /// A row whose version nobody made is asked for once, and is no
        /// reason to stop.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn a_version_that_is_nowhere_does_not_open(pool: PgPool) {
            migrate(&pool).await;
            let keys = start(&pool, &Encryption::for_tests()).await.expect("start");
            let id = save(&pool, &keys, "kept").await;
            run(&pool, "UPDATE things.things SET key_version = 9").await;

            let found = note(&pool, &keys, id).await;

            assert_eq!(why(found), Some(Why::NoSuchVersion(9)));
        }

        /// Else the adapters' tests, which ask it, would pass whatever they
        /// store.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn what_is_stored_as_it_is_is_found_readable(pool: PgPool) {
            migrate(&pool).await;
            let note = "\"Ada\", née Byron\n";
            let keys = start(&pool, &Encryption::for_tests()).await.expect("start");
            save(&pool, &keys, note).await;
            assert!(!is_readable_in(&pool, "things.things", note).await);

            for column in [
                "UPDATE things.things SET note = 'Dear ' || $1",
                "UPDATE things.things SET note = '', name = 'Dear ' || convert_to($1, 'UTF8')",
            ] {
                sqlx::query(column)
                    .bind(note)
                    .execute(&pool)
                    .await
                    .expect(column);
                assert!(
                    is_readable_in(&pool, "things.things", note).await,
                    "{column}"
                );
            }
        }

        /// As when the root key was changed before every instance had the
        /// new one. The value is right, and must not be given up on.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn does_not_judge_a_value_without_the_root_key(pool: PgPool) {
            migrate(&pool).await;
            let keys = start(&pool, &Encryption::for_tests()).await.expect("start");
            let elsewhere = encryption(EncryptionMode::On, Some(&a_root_key()), &[]);
            let elsewhere = ModuleKeys::unread("things", pool.clone().into(), LISTED, &elsewhere);
            elsewhere
                .make(2)
                .await
                .expect("a version under another root key");

            assert!(keys.to_read([Some(2)]).await.is_err());
            keys.to_read([Some(1), None])
                .await
                .expect("what needs another version still opens");
        }

        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn goes_on_for_ten_minutes_while_the_versions_cannot_be_read(pool: PgPool) {
            migrate(&pool).await;
            let keys = start(&pool, &Encryption::for_tests()).await.expect("start");
            let mut locking = pool.begin().await.expect("begin");
            sqlx::query("LOCK TABLE things.data_keys")
                .execute(&mut *locking)
                .await
                .expect("lock");

            pass(RECENT).await;
            let asked = std::time::Instant::now();
            let (first, second) = tokio::join!(keys.to_write(), async {
                let second = keys.to_write().await;
                (second.is_ok(), asked.elapsed())
            });
            first.expect("it goes on with the version at hand");
            let (gone_on, waited) = second;
            assert!(gone_on);
            assert!(
                waited < Duration::from_secs(1),
                "without a wait: {waited:?}"
            );

            let shortly = Duration::from_secs(20);
            pass(USABLE - RECENT - shortly).await;
            keys.to_write()
                .await
                .expect("still, shortly before the end");
            pass(shortly).await;
            assert!(
                keys.to_write().await.is_err(),
                "it may have been retired since"
            );
            locking.rollback().await.expect("rollback");
            keys.to_write().await.expect("once they can be read again");
        }

        /// Else each would wait for the database in its turn, the last for
        /// the time of all of them.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn those_that_wait_for_a_read_fail_when_it_does(pool: PgPool) {
            migrate(&pool).await;
            let keys = start(&pool, &Encryption::for_tests()).await.expect("start");
            let mut locking = pool.begin().await.expect("begin");
            sqlx::query("LOCK TABLE things.data_keys")
                .execute(&mut *locking)
                .await
                .expect("lock");
            pass(USABLE).await;

            let asked = std::time::Instant::now();
            let writers = [(); 8].map(|()| {
                let keys = keys.clone();
                tokio::spawn(async move { keys.to_write().await.is_err() })
            });
            for writer in writers {
                assert!(
                    writer.await.expect("no panic"),
                    "there is no version to use"
                );
            }

            let waited = asked.elapsed();
            assert!(waited < Duration::from_secs(4), "for one read: {waited:?}");
            locking.rollback().await.expect("rollback");
            keys.to_write().await.expect("once they can be read again");
        }

        /// A pool of one connection to `pool`'s database, which goes silent
        /// when it begins to read the versions while `silent` is true, as
        /// after a failover that leaves nobody at its end. `asked` is told
        /// then.
        async fn through_a_relay(
            pool: &PgPool,
            silent: Arc<AtomicBool>,
            asked: Arc<Notify>,
        ) -> (PgPool, JoinHandle<()>) {
            let options = (*pool.connect_options()).clone();
            let address = (options.get_host().to_owned(), options.get_port());
            let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
            let port = listener.local_addr().expect("address").port();
            let relay = tokio::spawn(async move {
                let (mut client, _) = listener.accept().await.expect("accept");
                let mut database = TcpStream::connect(address).await.expect("connect");
                let (mut asks, mut answers) = (Vec::new(), Vec::new());
                loop {
                    tokio::select! {
                        read = client.read_buf(&mut asks) => {
                            if !matches!(read, Ok(1..)) {
                                return;
                            }
                            let reads = asks.windows(15).any(|words| words == b"BEGIN READ ONLY");
                            if reads && silent.load(Ordering::SeqCst) {
                                asked.notify_one();
                                std::future::pending::<()>().await;
                            }
                            database.write_all(&asks).await.expect("the database takes it");
                            asks.clear();
                        }
                        read = database.read_buf(&mut answers) => {
                            if !matches!(read, Ok(1..)) {
                                return;
                            }
                            client.write_all(&answers).await.expect("the pool takes it");
                            answers.clear();
                        }
                    }
                }
            });
            // In clear, so that the relay can read it.
            let options = options.ssl_mode(PgSslMode::Disable);
            let options = options.host("127.0.0.1").port(port);
            let through = PgPoolOptions::new().max_connections(1);
            (through.connect_lazy_with(options), relay)
        }

        /// Else that read would hold up all the next ones, for as long as
        /// the connection stays open.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn a_connection_that_went_silent_holds_nobody_up_for_long(pool: PgPool) {
            migrate(&pool).await;
            let (silent, asked) = (Arc::new(AtomicBool::new(false)), Arc::new(Notify::new()));
            let (through, relay) = through_a_relay(&pool, silent.clone(), asked.clone()).await;
            let on = Encryption::for_tests();
            let keys = ModuleKeys::start("things", through.into(), LISTED, &on);
            let keys = keys.await.expect("start");

            silent.store(true, Ordering::SeqCst);
            pass(RECENT).await;
            let silence = async {
                asked.notified().await;
                pass(READ_WITHIN).await;
            };
            let write = tokio::time::timeout(READ_WITHIN * 2, keys.to_write());
            let (key, ()) = tokio::join!(write, silence);

            key.expect("not for good")
                .expect("it goes on with the version at hand");
            relay.abort();
        }

        /// Else a module whose migrations forgot something would pass its
        /// tests.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn a_module_is_told_what_its_tables_lack(pool: PgPool) {
            migrate(&pool).await;
            encrypted_columns_are_there(&pool, "things", LISTED).await;

            for (change, lacks) in [
                (
                    "DROP INDEX things.things_key_version_idx",
                    "things.things has an index on key_version of every row",
                ),
                (
                    "DROP INDEX things.things_note_idx",
                    "things.things has an index on id of (note <> ''::text)",
                ),
                (
                    "ALTER TABLE things.things DROP COLUMN address",
                    "things.things has no column address",
                ),
                (
                    "ALTER TABLE things.things ALTER COLUMN key_version TYPE BIGINT",
                    "things.things.key_version is bigint",
                ),
                (
                    "ALTER TABLE things.things ALTER COLUMN id TYPE TEXT",
                    "things.things.id is text",
                ),
                (
                    "ALTER TABLE things.things DROP COLUMN name",
                    "things.things has no column name",
                ),
                (
                    "ALTER TABLE things.things ALTER COLUMN note DROP NOT NULL",
                    "things.things.note is text, not text not null",
                ),
                (
                    "ALTER TABLE things.data_keys DROP CONSTRAINT data_keys_version_check",
                    "a version is above 0",
                ),
                (
                    "ALTER TABLE things.data_keys ALTER COLUMN locked_key DROP NOT NULL",
                    "a version has a key",
                ),
                (
                    "ALTER TABLE things.data_keys ALTER COLUMN created_at DROP NOT NULL",
                    "a version says when it was made",
                ),
            ] {
                run(&pool, "DROP SCHEMA things CASCADE").await;
                migrate(&pool).await;
                run(&pool, change).await;

                let pool = pool.clone();
                let check = async move {
                    encrypted_columns_are_there(&pool, "things", LISTED).await;
                };
                let refused = tokio::spawn(check).await.expect_err(change).into_panic();

                let said = refused.downcast_ref::<String>().cloned();
                let said = said.or_else(|| refused.downcast_ref::<&str>().map(|&said| said.into()));
                let said = said.expect("a message");
                assert!(said.contains(lacks), "{change}: {said}");
            }
        }

        /// Else transactions that hold every connection would each wait for
        /// one more.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn reads_a_new_version_on_the_connection_of_the_transaction(pool: PgPool) {
            migrate(&pool).await;
            let on = Encryption::for_tests();
            let single = PgPoolOptions::new()
                .max_connections(1)
                .acquire_timeout(Duration::from_secs(2))
                .connect_lazy_with((*pool.connect_options()).clone());
            let database = Database::from(single.clone());
            let keys = ModuleKeys::start("things", database, LISTED, &on)
                .await
                .expect("start");
            keys.make(2).await.expect("a new version");

            let mut tx = single.begin().await.expect("begin");
            let opener = keys.to_read_on(&mut tx, [Some(2)]).await.expect("read");
            pass(RECENT).await;
            keys.to_read_on(&mut tx, [Some(2)])
                .await
                .expect("read again");
            tx.commit().await.expect("commit");

            assert!(opener.versions.found.contains_key(&2));
            single.close().await;
        }

        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn encrypts_no_column_that_is_not_on_the_list(pool: PgPool) {
            const OTHER: EncryptedColumn = EncryptedColumn::new("things.things", "other");
            const IN_PLACE: EncryptedColumn = OTHER.in_place_of("note");
            migrate(&pool).await;

            for mode in MODES {
                let encryption = Encryption::for_tests().with_mode(mode);
                let keys = start(&pool, &encryption).await.expect("start");
                let key = keys.to_write().await.expect("a key");
                let row = key.row(Uuid::now_v7());
                assert!(row.seal(&OTHER, b"value").is_err());
                assert!(row.seal_in_place(&IN_PLACE, "value").is_err());
                assert!(row.seal(&NAME, b"value").is_ok());
                assert!(row.seal_in_place(&NOTE, "value").is_ok());
            }
        }

        /// So that no code writes one of two columns, or forgets a tie, and
        /// finds out when the value is read.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn writes_a_value_only_as_its_column_says(pool: PgPool) {
            migrate(&pool).await;

            for mode in MODES {
                let encryption = Encryption::for_tests().with_mode(mode);
                let keys = start(&pool, &encryption).await.expect("start");
                let key = keys.to_write().await.expect("a key");
                let row = key.row(Uuid::now_v7());
                let refused = |column: &EncryptedColumn, why: &str| {
                    let error = row.seal(column, b"value").expect_err(why);
                    let source = std::error::Error::source(&error).expect("its reason");
                    assert!(source.to_string().contains(why), "{source}");
                };

                refused(&NOTE, "write both, with `seal_in_place`");
                refused(&LINK, "is tied to address");
                assert!(row.seal_in_place(&NAME, "value").is_err());
                let ties = [("address", None), ("owner_id", None)];
                let sealed = row.tied_to(&ties).seal(&LINK, b"value").expect("sealed");
                let opener = keys.to_read([row.version()]).await.expect("the key");
                let opened = opener.row(row.id, row.version()).tied_to(&ties);
                assert_eq!(opened.open(&LINK, &sealed), Ok(b"value".to_vec()));
            }
        }
    }
}
