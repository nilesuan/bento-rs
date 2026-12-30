//! Looks at every row that a module encrypts something in or signs, and says
//! which do not count (ADR 0181): `keys check`. It goes over them as
//! `keys rotate` does, but changes none and locks none: so it may run at any
//! time, beside all that reads and writes them, and with a login that may
//! only read.

use super::*;
use crate::crypto::signed::StoredRow;

/// What looking at a module's rows found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Checked {
    /// How many rows it looked at.
    pub rows: u64,
    /// Those that do not count, up to a thousand of them, and those that
    /// [will not](LeftOut::counts_until_on) once `APP_ENCRYPTION` is `on`.
    pub broken: Vec<LeftOut>,
    /// How many more there are.
    pub more_broken: u64,
    /// How many count, and hold something that is not protected as it would
    /// be if it were written now, but for what `off` writes. While
    /// `APP_ENCRYPTION` is `on`, that is a readable copy of an encrypted
    /// value, which `both` left. While it is `both` or `off`, it is something
    /// that nothing has encrypted or signed.
    pub unprotected: u64,
}

impl Checked {
    /// How many rows do not count, or will not once `APP_ENCRYPTION` is `on`.
    pub fn do_not_count(&self) -> u64 {
        u64::try_from(self.broken.len()).unwrap_or(u64::MAX) + self.more_broken
    }

    fn add(&mut self, looked: Looked) {
        self.unprotected += looked.unprotected;
        for broken in looked.broken {
            if self.broken.len() < NAMED {
                self.broken.push(broken);
            } else {
                self.more_broken += 1;
            }
        }
    }
}

/// What one look at some rows found.
#[derive(Debug, Default)]
pub(super) struct Looked {
    pub(super) broken: Vec<LeftOut>,
    unprotected: u64,
}

impl Looked {
    fn add(&mut self, unprotected: bool) {
        self.unprotected += u64::from(unprotected);
    }

    fn append(&mut self, other: Self) {
        self.broken.extend(other.broken);
        self.unprotected += other.unprotected;
    }
}

/// Who asks: the command, which tries again what failed.
const BY: By = By::Operator;

/// Refuses what a query gave for the rows `asked` of `table` where one is
/// none of them, or is there twice: whoever chooses what it finds would have
/// a row that counts looked at in place of one that does not (ADR 0182). That
/// some are gone is no matter.
fn are_of(
    table: &'static str,
    asked: &[Uuid],
    mut found: impl Iterator<Item = Uuid>,
) -> Result<(), KeysError> {
    let mut left: BTreeSet<Uuid> = asked.iter().copied().collect();
    if found.all(|id| left.remove(&id)) {
        Ok(())
    } else {
        Err(KeysError::AnotherRow { table })
    }
}

impl EncryptedTable {
    /// Whether `stored` holds a value readable that counts, or an error for
    /// the first of its values that does not. With `opener`, only encrypted
    /// ones count; `mode` is `APP_ENCRYPTION`, which may let others.
    fn is_readable(
        &self,
        stored: &StoredValues,
        opener: &Opener,
        mode: EncryptionMode,
    ) -> Result<bool, Unopened> {
        let held = opener.row(stored.id, stored.version);
        // No command starts because of such a row, whatever it holds, and the
        // error of the start says that this names it.
        if let Some(column) = self.columns.first() {
            held.names_no_lost_version(column)?;
        }
        let is_on = mode == EncryptionMode::On;
        let ties = self.ties_of(stored, |column, stored| {
            let readable = column
                .replaces
                .and_then(|found| found.value(stored.readable.as_deref()));
            match (stored.sealed.as_deref(), readable) {
                (Some(sealed), readable) => {
                    let value = held.open(column, sealed)?;
                    if readable.is_some_and(|readable| readable.as_bytes() != value) {
                        return Err(held.unopened(column, Why::Differs));
                    }
                    Ok(Some(value))
                }
                (None, Some(_)) if is_on => Err(held.unopened(column, Why::Readable)),
                (None, readable) => Ok(readable.map(|readable| readable.as_bytes().to_vec())),
            }
        })?;
        let ties = borrowed(&ties);
        let held = held.tied_to(&ties);
        let is_encrypted = stored.version.is_some_and(|version| version > 0);
        let mut is_readable = false;
        for (column, stored) in self.columns.iter().zip(&stored.values) {
            let sealed = stored.sealed.as_deref();
            let readable = column
                .replaces
                .and_then(|found| found.value(stored.readable.as_deref()));
            if sealed.is_none() && stored.fingerprint.is_some() {
                return Err(held.unopened(column, Why::OtherFingerprint));
            }
            is_readable |= match sealed {
                None if readable.is_none() => false,
                None if is_on => return Err(held.unopened(column, Why::Readable)),
                None => true,
                Some(sealed) if column.replaces.is_none() => {
                    let is_readable = !is_on && !is_encrypted;
                    if !is_readable {
                        held.open(column, sealed)?;
                    }
                    is_readable
                }
                Some(sealed) => {
                    let text = held.open_text(column, sealed)?;
                    if readable.is_some_and(|readable| readable != text) {
                        return Err(held.unopened(column, Why::Differs));
                    }
                    let own = held.fingerprint(column, text.as_bytes());
                    let lacks_one = own.is_some() && stored.fingerprint.is_none();
                    if lacks_one && (is_on || readable.is_none()) {
                        return Err(held.unopened(column, Why::NoFingerprint));
                    }
                    if !lacks_one && own != stored.fingerprint {
                        return Err(held.unopened(column, Why::OtherFingerprint));
                    }
                    // `both` writes the value to each. The readable one also
                    // finds a row without a fingerprint, and does so alone.
                    readable.is_some() && (is_on || lacks_one)
                }
            };
        }
        Ok(is_readable)
    }

    /// Whether each value of `stored` that is encrypted has a readable copy,
    /// and counts as `opener` has it: whatever else is not as it was, the row
    /// is found by those copies until `APP_ENCRYPTION` is `on`.
    fn counts_by_its_copies(&self, stored: &StoredValues, opener: &Opener) -> bool {
        let held = opener.row(stored.id, stored.version);
        let ties = self.ties_of(stored, |column, stored| {
            let (sealed, readable) = (stored.sealed.as_deref(), stored.readable.as_deref());
            let value = held.open_in_place(column, sealed, readable)?;
            Ok(value.map(String::into_bytes))
        });
        let Ok(ties) = ties else {
            return false;
        };
        let ties = borrowed(&ties);
        let held = held.tied_to(&ties);
        let values = self.columns.iter().zip(&stored.values);
        values.into_iter().all(|(column, stored)| {
            let (sealed, readable) = (stored.sealed.as_deref(), stored.readable.as_deref());
            let copy = column.replaces.and_then(|found| found.value(readable));
            sealed.is_none()
                || (copy.is_some() && held.open_in_place(column, sealed, readable).is_ok())
        })
    }
}

impl ModuleKeys {
    /// Looks at every row that the module encrypts something in or signs, and
    /// at every list that a signature covers, and says in `checked` which do
    /// not count, also where it fails half way. It holds nobody up: it reads
    /// in batches, each a short transaction, and rests between two.
    ///
    /// - While `APP_ENCRYPTION` is `on`, a row does not count if something in
    ///   it is readable alone, does not open, or is not as it was signed.
    /// - While it is `both` or `off`, what nothing has encrypted or signed
    ///   counts, and is only counted. What was encrypted or signed and is
    ///   not as it was is named as before: something other than this release
    ///   has changed the row, as an instance of the release before does with a
    ///   signed one during a rollout. That one [counts until
    ///   then](LeftOut::counts_until_on) all the same, and so does a value with
    ///   a readable copy: with `off` whatever is encrypted beside that, and
    ///   with `both` if it is the same.
    ///
    /// It fails, and names nothing more, where it could not tell: without
    /// the root key that locks a version in use which a row names, and where
    /// a newer release has changed the module's tables
    /// ([`with_migrations`](Self::with_migrations)).
    pub async fn check_rows(&self, checked: &mut Checked) -> Result<(), AppError> {
        self.can_tell_what_counts().await?;
        for table in tables(&self.0.protected) {
            let (mut after, mut at_once) = (None, BATCH);
            loop {
                let began = Instant::now();
                let look = || self.look(&table, "TRUE", Rows::After(after, at_once));
                let (ids, more) = persist(BY, 0, look).await?;
                if ids.is_empty() {
                    break;
                }
                let (mut looked, in_time) = self.look_in_halves(&table, &ids).await?;
                // As a pass does: as many as it could look at, or twice as
                // many as now where that was all of them.
                at_once = if in_time < ids.len() {
                    in_time
                } else {
                    BATCH.min(at_once * 2)
                };
                checked.rows += ids.len() as u64;
                // Not at once: the row may have moved to a newer version of
                // the key between the look at it and that at the versions, or
                // a newer release may have changed the table meanwhile.
                let broken = std::mem::take(&mut looked.broken);
                checked.add(looked);
                if !broken.is_empty() {
                    checked.add(self.look_again(&table, &broken).await?);
                }
                after = ids.last().copied();
                if !more {
                    break;
                }
                rest(began).await;
            }
            if let Table::Signed(table) = &table {
                self.look_for_owners(table, checked).await?;
            }
        }
        Ok(())
    }

    /// Goes on only while this program, with its settings, can tell what
    /// counts: it knows all that the module encrypts and signs, and opens
    /// each version of the key in use that a row names. Without the root key
    /// of one, every row that it encrypted or signed would look broken.
    pub async fn can_tell_what_counts(&self) -> Result<(), KeysError> {
        self.check_tables().await?;
        let versions = self.read_since(Instant::now(), None).await?;
        self.check(&versions).await?;
        for (version, found) in &versions.found {
            // Nothing on one that was retired counts, whether or not it
            // opens. Of the others, one that no row names is no matter: it
            // is left from before `off`.
            if !matches!(found, Version::Locked { retired: false }) {
                continue;
            }
            for table in self.0.protected.tables() {
                if self.finds(table, "key_version = $1", &[*version]).await? {
                    return Err(self.locked(*version));
                }
            }
        }
        Ok(())
    }

    /// Why the row `id` of `table` does not count, as
    /// [`check_rows`](Self::check_rows) names it, for a command that puts it
    /// right: ask [`can_tell_what_counts`](Self::can_tell_what_counts) before
    /// the transaction of `conn`, which locks the row here until it ends.
    /// `None` if the row counts, as every one does while `APP_ENCRYPTION` is
    /// `both` or `off`, or is not there.
    ///
    /// It fails, as a start does, where the row names a version of the key
    /// that is not there. That may be lost, and the row be as it was signed:
    /// it counts once the version is back, and nothing is to be put right.
    pub async fn lock_broken(
        &self,
        conn: &mut PgConnection,
        table: &SignedTable,
        id: Uuid,
    ) -> Result<Option<LeftOut>, AppError> {
        self.lists(table)?;
        if self.mode() != EncryptionMode::On {
            return Ok(None);
        }
        // ast-grep-ignore: no-formatted-sql (the name is from code)
        let mut lock = QueryBuilder::<Postgres>::new(format!(
            "SELECT id, key_version FROM {} WHERE id = $1 FOR NO KEY UPDATE",
            table.name
        ));
        let lock = lock.build_query_as().bind(id);
        let locked: Vec<(Uuid, Option<i32>)> = lock
            .fetch_all(&mut *conn)
            .await
            .map_err(|error| self.failed(error))?;
        are_of(table.name, &[id], locked.iter().map(|(id, _)| *id))?;
        let named = needed(locked.iter().map(|(_, version)| *version));
        let versions = self.with(&named, Some(&mut *conn)).await?;
        if !named.iter().all(|named| versions.found.contains_key(named)) {
            let (module, table) = (self.0.module, table.name);
            return Err(KeysError::LostKey { module, table }.into());
        }
        // In a statement of its own, as `lock` does.
        let looked = self.look_on(conn, &Table::Signed(*table), &[id]).await?;
        Ok(looked.broken.into_iter().next())
    }

    /// Does as [`look_at`](Self::look_at). Where Postgres takes too long for
    /// all of `ids`, as with very long lists, it looks at each half of them,
    /// and so on. It gives the most that it looked at in one go, too.
    async fn look_in_halves(
        &self,
        table: &Table,
        ids: &[Uuid],
    ) -> Result<(Looked, usize), AppError> {
        let (mut all, mut in_time) = (Looked::default(), 0);
        // The next ones are at the end.
        let mut halves = vec![ids];
        while let Some(ids) = halves.pop() {
            let error = match persist(BY, ids.len(), || self.look_at(table, ids)).await {
                Ok(looked) => {
                    in_time = in_time.max(ids.len());
                    all.append(looked);
                    continue;
                }
                Err(error) => error,
            };
            let refusal = Refusal::of(&error).filter(Refusal::may_pass);
            match (ids, refusal) {
                (_, None) => return Err(error),
                ([id], Some(refusal)) => {
                    let why = format!("{}: the row {id}: {refusal}", table.name());
                    return Err(KeysError::TablesLeft { why }.into());
                }
                (ids, Some(_)) => {
                    let (first, second) = ids.split_at(ids.len() / 2);
                    halves.extend([second, first]);
                }
            }
        }
        Ok((all, in_time))
    }

    /// What those of the rows `ids` of `table` hold that are still there.
    pub(super) async fn look_at(&self, table: &Table, ids: &[Uuid]) -> Result<Looked, AppError> {
        let mut tx = self.begin(BEGIN_LOOK).await?;
        let looked = self.look_on(&mut tx, table, ids).await?;
        tx.commit().await.map_err(|error| self.failed(error))?;
        Ok(looked)
    }

    /// As [`look_at`](Self::look_at), within the transaction of `conn`, as
    /// one statement finds them, each with its lists.
    async fn look_on(
        &self,
        conn: &mut PgConnection,
        table: &Table,
        ids: &[Uuid],
    ) -> Result<Looked, AppError> {
        let mut query = match table {
            Table::Encrypted(table) => table.select("TRUE", ""),
            Table::Signed(table) => table.select(),
        };
        let rows = query.build().bind(ids).fetch_all(&mut *conn).await;
        let rows = rows.map_err(AppError::internal)?;
        let mode = self.mode();
        let mut looked = Looked::default();
        match table {
            Table::Encrypted(table) => {
                let rows = rows.iter().map(|row| table.read(row));
                let rows: Vec<StoredValues> = rows
                    .collect::<sqlx::Result<_>>()
                    .map_err(AppError::internal)?;
                are_of(table.name, ids, rows.iter().map(|row| row.id))?;
                let versions = rows.iter().map(|row| row.version);
                let opener = self.to_check_on(conn, versions).await?;
                for row in &rows {
                    match table.is_readable(row, &opener, mode) {
                        Ok(is_readable) => looked.add(is_readable),
                        Err(unopened) => looked.broken.push(LeftOut {
                            counts_until_on: mode != EncryptionMode::On
                                && table.counts_by_its_copies(row, &opener.in_mode(mode)),
                            ..LeftOut::new(table.name, row.id, unopened)
                        }),
                    }
                }
            }
            Table::Signed(table) => {
                let rows = rows.iter().map(|row| table.read(row));
                let rows: Vec<StoredRow> = rows
                    .collect::<sqlx::Result<_>>()
                    .map_err(AppError::internal)?;
                are_of(table.name, ids, rows.iter().map(StoredRow::id))?;
                let versions = rows.iter().map(StoredRow::version);
                let opener = self.to_check_on(conn, versions).await?;
                for row in rows {
                    let names_none = row.version().is_none_or(|version| version <= 0);
                    if names_none && mode != EncryptionMode::On {
                        looked.add(true);
                    } else if let Err(unsigned) = opener.to_sign_anew(row, false) {
                        looked.broken.push(LeftOut {
                            counts_until_on: mode != EncryptionMode::On,
                            ..LeftOut::new(table.name, unsigned.row, &unsigned)
                        });
                    }
                }
            }
        }
        Ok(looked)
    }

    /// As [`look_at`](Self::look_at), for the rows that seemed `broken` a
    /// moment ago, with the versions of the key as they are now.
    pub(super) async fn look_again(
        &self,
        table: &Table,
        broken: &[LeftOut],
    ) -> Result<Looked, AppError> {
        let can_tell = || async { Ok(self.can_tell_what_counts().await?) };
        persist(BY, 0, can_tell).await?;
        let ids: Vec<Uuid> = broken.iter().map(|broken| broken.row).collect();
        let (looked, _) = self.look_in_halves(table, &ids).await?;
        Ok(looked)
    }

    /// Looks for those who have something on a list of `table` that no row
    /// signs, since theirs is not there: no look at the rows misses it.
    async fn look_for_owners(
        &self,
        table: &SignedTable,
        checked: &mut Checked,
    ) -> Result<(), AppError> {
        for (number, list) in table.lists.iter().enumerate() {
            let mut after = None;
            loop {
                let began = Instant::now();
                let owners = persist(BY, 0, || self.owners_after(table, number, after)).await?;
                let mut looked = Looked::default();
                for (owner, is_seen) in &owners {
                    if *is_seen {
                        continue;
                    }
                    checked.rows += 1;
                    if self.mode() != EncryptionMode::On {
                        looked.add(true);
                        continue;
                    }
                    let why = format!(
                        "{owner} has something in {} and no row in {}, which would sign it",
                        list.table, table.name
                    );
                    looked.broken.push(LeftOut::new(table.name, *owner, why));
                }
                checked.add(looked);
                after = owners.last().map(|(owner, _)| *owner);
                if owners.len() < BATCH {
                    break;
                }
                rest(began).await;
            }
        }
        Ok(())
    }

    /// The next of those who have something on the list `number` of `table`,
    /// in the order of their ids, each with whether it is seen elsewhere: it
    /// has a row, or something on a list before this one.
    async fn owners_after(
        &self,
        table: &SignedTable,
        number: usize,
        after: Option<Uuid>,
    ) -> Result<Vec<(Uuid, bool)>, AppError> {
        let is_on = |SignedList { table, owner, .. }: &SignedList| {
            format!("EXISTS (SELECT 1 FROM {table} AS other WHERE other.{owner} = listed.id)")
        };
        let mut seen = vec![format!(
            "EXISTS (SELECT 1 FROM {} AS signed WHERE signed.id = listed.id)",
            table.name
        )];
        seen.extend(table.lists.iter().take(number).map(is_on));
        let seen = seen.join(" OR ");
        let mut owners = Vec::new();
        if let Some(SignedList {
            table: of, owner, ..
        }) = table.lists.get(number)
        {
            // ast-grep-ignore: no-formatted-sql (every name is from code)
            let mut query = QueryBuilder::<Postgres>::new(format!(
                "SELECT listed.id, {seen} \
                 FROM (SELECT DISTINCT list.{owner} AS id FROM {of} AS list \
                       WHERE $1::uuid IS NULL OR list.{owner} > $1 \
                       ORDER BY list.{owner} LIMIT {BATCH}) AS listed \
                 ORDER BY listed.id"
            ));
            let mut tx = self.begin(BEGIN_LOOK).await?;
            let found = query.build_query_as().bind(after).fetch_all(&mut *tx).await;
            owners = found.map_err(|error| self.failed(error))?;
            tx.commit().await.map_err(|error| self.failed(error))?;
        }
        Ok(owners)
    }
}
