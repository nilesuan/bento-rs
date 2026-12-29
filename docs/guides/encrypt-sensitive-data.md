# Encrypt sensitive data

Some values have to be read back, but should be readable by nobody who gets hold of the database, or of a backup of it. Bento keeps those encrypted ([ADR 0180](../adr/0180-encrypt-what-must-not-be-readable-with-a-key-for-each-module.md)). Today these are the emails that wait to be sent, whose text may hold a link that signs someone in, and what your own modules list.

Each module encrypts with a key of its own, which it makes by itself and keeps in its table `data_keys`, locked. One key opens those: the root key, `APP_ENCRYPTION_KEY`, which is in the settings and never in the database. Both can be [changed](#4-change-the-keys) while the server runs.

| Who has | Can read what is encrypted | Can change it |
| --- | --- | --- |
| A copy of the database | No. They see which rows have a value, and about how long it is | |
| The database itself, to write in | No | They can delete a value, or put back an older one of the same row. One that they made up, or took from another row, does not count, nor does an email whose address or subject they changed |
| The settings too, or the running server | Yes | Yes |

## 1. Set the root key

`openssl rand -base64 48` makes one. Set it as `APP_ENCRYPTION_KEY`: at least 32 bytes, the same for every instance and every command, and another one in each environment. All but `migrate`, `migrations` and `routes` need it, and stop without it before they change anything. The [quick start](../../README.md#quick-start) puts one in `.env`.

- **Keep it in your secret store, and keep a copy of it, apart from the backups of the database.** Whoever has both reads everything. Whoever has lost it has lost what is encrypted, for good.
- **A database belongs to its root key.** With another one, no command starts, and the error names `APP_ENCRYPTION_KEY`. So a backup of production, restored for a test, needs the root key that production had when it was made, or has to do without what is encrypted, as in the next point. And it gets [keys of its own](#4-change-the-keys) before anybody uses it.
- **When the root key is lost**, the server can only start anew. Users ask again for the emails that were waiting. Stop every instance, take out the emails that were encrypted and the key that is locked for good, and start with a new root key:

  ```sh
  psql "$DATABASE_URL" --single-transaction \
    -c "DELETE FROM notifications.notifications WHERE key_version > 0" \
    -c "DELETE FROM notifications.data_keys"
  ```

  The same goes for the tables of each module of yours that encrypts something. Where a module has a database of its own, such as `NOTIFICATIONS_DATABASE_URL`'s, its tables are there.

`APP_ENCRYPTION=off` stores everything readable. It needs no root key while nothing is encrypted yet, and each start warns of it. Use it only where whoever can read the database, or a backup of it, may read all of this too.

## 2. Bring a database that was used without encryption

A new database needs nothing of this. One that has run a release before 0.5.0, or with `APP_ENCRYPTION=off`, comes to encryption in three steps, and loses no email:

1. Set `APP_ENCRYPTION_KEY`, and `APP_ENCRYPTION=both`, then deploy. What is written from now on is encrypted, and is also stored readable as before. So instances of the release before, which still run during the rollout, send it too, and you can go back to that release. Each start warns that it is so. Where this release runs already, with `off` and no root key, give every instance the key first, still with `off`: one without it cannot read what the others then store encrypted alone, such as a column of your own module's, and does not start again.
2. Once no process of the release before runs any more, `bento work` included, and you will not go back, take out what its workers left encrypted of the emails that they sent: `UPDATE notifications.notifications SET encrypted_body = NULL, key_version = NULL WHERE status <> 'pending' AND key_version > 0;` Then run `bento keys rotate --all`, with the settings that the instances have now. It encrypts every value that is there, whoever wrote it. So first look for what you do not expect, such as an email to somebody that you do not know.
3. Unset `APP_ENCRYPTION`, and restart every instance. From now on, only encrypted values count. Within minutes, the workers empty the columns that held them readable, and `bento keys rotate --all` does so at once.

**Make sure of the first half of step 2.** No start can see a process of a release before 0.5.0 that still runs, such as a worker with a deployment of its own. Beside instances with `on`, emails come late, or wait:

- That release leaves alone an email that was written with `on`, in whose row it would find no text: the row is on the channel `encrypted_email`, which it does not know. Where it took the job of that email, this release queues another after some 10 minutes, and only a worker of this release sends it, whatever `APP_ENCRYPTION` is by then.
- The emails that it writes itself do not count while `on` is set, so only its own workers send them, or this release's once you set `both` again.
- When one of its workers erases a deleted person, it does not find an email to them that still waits on that channel, and this release sends it later. So delete nobody meanwhile. Where somebody was, stop such an email with `DELETE FROM notifications.notifications WHERE account_id = '<their id>'`.

Step 3 can be done too early without harm: while a value is left that is not encrypted, a start stops, names the column, and changes nothing. `bento keys list` counts them, on the version `none`. If a start stops for this on a database that has had `on` all along, something other than the server put the value there. Do not set `both`, which would use it: look at the row, and delete it.

A value of a module of yours that the release before changed, where an encrypted one already stood beside it, stops no start: `on` goes by the encrypted one, which is the older. The workers leave both where they are, and log an error that names the row, as `bento keys rotate` does. With `both` the readable one counts, and `bento keys rotate --all` encrypts it.

**To go back** to `off`, or to a release before 0.5.0, set `APP_ENCRYPTION=both` first, and restart every instance: one that still has `on` does not send an email that another stored readable, and leaves it for one with `both`. Then run `bento keys rotate --all`, which stores every value readable as well, and only then:

- deploy the release before 0.5.0. It leaves alone an email that is still encrypted alone, which the command has named, also when it erases the person whom the email is for;
- or set `APP_ENCRYPTION=off`, restart every instance, and run `bento keys rotate --all` once more. Now every value is readable, nothing is encrypted, and nothing needs the root key any more. **Keep it all the same**: the modules' keys are still locked with it, and a start with `on` or `both` needs it again. To begin anew with another one, see with `bento keys list` that no row is on a version, and empty each module's table `data_keys` first.

## 3. Encrypt a column of your module

The example is the `billing` module of [add a module](add-a-module.md), as `cargo xtask new-module billing --entity invoice` writes it. Nobody should read in the database what an invoice is called.

**Encrypt what has to be read back**, such as a phone number, a tax number, a note about someone's health, or another service's token. For a password, or a token that you only have to recognize, store a hash instead: nobody can turn that back, whatever keys they have. Postgres cannot search, sort, sum or compare what is encrypted, nor keep it unique, so leave out what your queries need.

**The tables.** The migration makes the table of the module's key, and gives the table that holds the value a `key_version`, which says what encrypted each row, with an index on it:

```sql
CREATE TABLE billing.invoices (
    id          UUID PRIMARY KEY,
    owner_id    UUID NOT NULL,
    -- Encrypted: ENCRYPTED, in src/postgres.rs.
    name        BYTEA NOT NULL,
    -- Which version of the module's key encrypted the row's values.
    key_version INTEGER NOT NULL,
    created_at  TIMESTAMPTZ NOT NULL
);

CREATE INDEX invoices_key_version_idx ON billing.invoices (key_version);

-- The versions of the key that encrypts the module's values (ADR 0180).
CREATE TABLE billing.data_keys (
    id           UUID PRIMARY KEY,
    version      INTEGER NOT NULL UNIQUE CHECK (version > 0),
    locked_key   BYTEA NOT NULL,
    created_at   TIMESTAMPTZ NOT NULL,
    unused_since TIMESTAMPTZ,
    retired_at   TIMESTAMPTZ
);
```

The database can no longer check the value itself, so what a `CHECK` did there, the domain has to do.

Each version of the key is a change that admins read, so the module needs its table of changes, `billing.changes`, too. [Make it](add-a-module.md#7-record-who-changes-what) if it has none: only the first point there, since the framework puts these records in the admins' one list by itself, for a module that offers none of its own.

**The list and the repository**, in `modules/billing/infrastructure/src/postgres.rs`. The list names each encrypted column once, and the repository gets the module's keys beside its database:

```rust
/// What an invoice is called. Tied to its owner, who may read it.
const NAME: EncryptedColumn =
    EncryptedColumn::new("billing.invoices", "name").tied_to(&["owner_id"]);

/// The columns that the module encrypts.
pub const ENCRYPTED: &[EncryptedColumn] = &[NAME];

pub struct PgInvoiceRepository {
    db: Database,
    keys: ModuleKeys,
}
```

**Tie a value to what decides who sees it**, here the invoice's owner. Else whoever can write to the database makes themselves the owner of somebody else's invoice, and has the server show them its name. Tied, it opens only beside the `owner_id` that it was written with.

To write a row, ask for the key first, then store each value sealed, and `key_version` with it:

```rust
let key = self.keys.to_write().await?;
let owner = invoice.owner_id().as_uuid();
let ties = [("owner_id", Some(owner.as_bytes().as_slice()))];
let row = key.row(invoice.id().as_uuid()).tied_to(&ties);
sqlx::query(
    "INSERT INTO billing.invoices (id, owner_id, name, key_version, created_at) \
     VALUES ($1, $2, $3, $4, $5)",
)
.bind(invoice.id().as_uuid())
.bind(owner)
.bind(row.seal(&NAME, invoice.name().as_bytes())?)
.bind(row.version())
```

To read rows, select `key_version` too (`name` is a `Vec<u8>` in `InvoiceRow`, and `key_version` an `i32`), and ask for the keys of all of them at once:

```rust
let versions = rows.iter().map(|row| row.key_version);
let keys = self.keys.to_read(versions).await?;
let invoices: Result<_, _> = rows.into_iter().map(|row| row.into_invoice(&keys)).collect();
```

```rust
impl InvoiceRow {
    fn into_invoice(self, keys: &Opener) -> Result<Invoice, AppError> {
        let ties = [("owner_id", Some(self.owner_id.as_bytes().as_slice()))];
        let row = keys.row(self.id, self.key_version).tied_to(&ties);
        Ok(Invoice::restore(
            InvoiceId::from_uuid(self.id),
            OwnerId::from_uuid(self.owner_id),
            row.open_text(&NAME, &self.name)?,
            self.created_at,
        ))
    }
}
```

**In the program**, `server/src/billing.rs`, the manifest names the list, and `build` hands the keys on:

```rust
Manifest::new("billing")
    .access(billing_domain::authorization::MODULE_ACCESS)
    .migrations(&billing_infrastructure::MIGRATOR)
    .encrypted(billing_infrastructure::ENCRYPTED)
```

```rust
let invoices: Arc<dyn InvoiceRepository> = match &host.database {
    Some(database) => Arc::new(PgInvoiceRepository::new(database.clone(), host.keys()?)),
    None => Arc::new(InMemoryInvoiceRepository::default()),
};
```

**The tests**, in `infrastructure/tests/contract.rs`. The adapter for Postgres gets keys that only the tests can open, and one more test says that the value is readable nowhere in the table:

```rust
    postgres(pool: PgPool) => {
        let keys = module_keys(&pool, "billing", ENCRYPTED, EncryptionMode::On).await;
        PgInvoiceRepository::new(with_read_only_reader(pool), keys)
    };
}

#[sqlx::test(migrator = "billing_infrastructure::MIGRATOR")]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn an_invoices_name_is_not_readable_in_the_database(pool: PgPool) {
    encrypted_columns_are_there(&pool, "billing", ENCRYPTED).await;
    let keys = module_keys(&pool, "billing", ENCRYPTED, EncryptionMode::On).await;
    let invoices = PgInvoiceRepository::new(pool.clone(), keys);

    let invoice = invoice_at(owner(), SystemClock.now());
    invoices.insert(&invoice).await.expect("insert");

    assert!(!is_readable_in(&pool, "billing.invoices", invoice.name()).await);
}
```

`module_keys`, `encrypted_columns_are_there` and `is_readable_in` come from `platform::testing`, and `EncryptionMode` from `platform::config`. The second checks what the migration made.

What to watch for:

- **Ask for the key just before you write.** What `to_write()` gives stops working after half an hour, since the key may have changed: work that takes longer, such as an import, asks again for each batch. It commits each batch too: rows that wait in an open transaction for more than an hour may have been written with a version that is retired by then, and do not count.
- **A row has one version for all its columns.** An `UPDATE` that writes one encrypted column writes them all, and `key_version`.
- **A value is tied to its row's `id`, and to its table and column.** Renaming one, giving a row another id, or copying it in SQL leaves a value that does not open.
- **The row's other columns can still be changed** by whoever can write to the database. Tie a value to each one beside which it must not count when that has changed: who may read it, as above, or where it goes, as an email's body is tied to its address. It has to be a `UUID` or a `TEXT`. Where it is null, its tie is `None`. Code that changes one of them writes the encrypted value again.
- **Within a transaction**, read with `to_read_on(&mut tx, versions)`, which takes no second connection from the pool, and ask for `to_write()` before the transaction begins.
- **A value that does not open is an error.** The caller gets an internal error, and the log says which column of which row it was, and why, and nothing of the value. Do not delete such a row before you have asked `Unopened::is_for_good`: a readable value counts again with `APP_ENCRYPTION=both`, one whose key is missing once `data_keys` is restored, and one whose key is locked with a root key that this process lacks once it has that.
- **Only the table is encrypted.** Keep the value out of what else a module writes: logs, records of changes, the payloads of jobs, and [caches](cache-what-a-module-reads.md).

**In a table that a release has made already**, add the two columns, `BYTEA` and `INTEGER` without `NOT NULL`, in a migration of their own, and make the index in another, with `CREATE INDEX CONCURRENTLY` ([guide](change-the-database-schema.md)). `key_version` is then an `Option<i32>` in the row, and rows from before have none.

**Put a column on the list in the release whose migration adds it**, even where nothing fills it yet. A process of the release before that still runs tells by that migration that there is more than it knows of, and leaves a change of the key to the new one.

**A column that holds readable values already** gets an encrypted one beside it, as the text of an email has:

- The readable one has to be a `TEXT NOT NULL` that may be empty, since it is empty from then on. The new ones are as above, with one index more, for the rows that still hold a readable value: `CREATE INDEX CONCURRENTLY invoices_readable_idx ON billing.invoices (id) WHERE name <> '';`
- The list says which one the new column takes the place of: `EncryptedColumn::new("billing.invoices", "encrypted_name").in_place_of("name")`.
- To write a row, `let name = row.seal_in_place(&NAME, invoice.name())?;` gives what goes in the encrypted column, `name.sealed`, and in the readable one, `name.readable`: whether that one is filled depends on `APP_ENCRYPTION`. To read it, `open_in_place(&NAME, sealed, readable)?` takes both.
- Deploy it as in [step 2](#2-bring-a-database-that-was-used-without-encryption): with `both`, then `bento keys rotate --all`, then `on`. The setting is one for all modules, so for that time the others' values are stored readable as well.

## 4. Change the keys

Change them when somebody has read them, or may have, and otherwise as often as your rules ask for. No instance stops for it, and nobody notices. Three commands do it, each run with the settings that the instances have:

| Command | What it does |
| --- | --- |
| `bento keys list` | Shows each version of each module's key: how it stands, how many rows are on it, when it was made, and which root key locks it. The line `none` counts the rows that hold something which no key encrypted or signed |
| `bento keys rotate <module>`, or `--all` | Makes a new version of the module's key, and writes every row anew with it |
| `bento keys relock` | Locks every version of every module's key with the current root key |

**A module's key**: `bento keys rotate notifications` makes a new version. From then on it encrypts and signs, and the command goes over the rows that the older ones did. The server goes on meanwhile.

- **Every process has to run the same release.** During a rollout, a process of the release before does not know a column that the new one encrypts: writing such a row with the new key, it would lose that column's value. So `rotate` stops where a newer release has already changed the module's tables, and so do the workers. What an older process that still runs writes, no command can see: end the rollout first.
- **If the command is cut off, the workers go on with it**, and `bento keys list` shows how many rows are left on each version. A second run would make another version, and go over every row again. Start it again only while `APP_ENCRYPTION` is `both` or `off`, where the workers leave some of it, or all.
- **Each instance writes with the old version for up to a minute more**, until it has heard of the new one. The workers write those rows anew within the next minutes.
- **An hour after the last row has left it, the old version is retired.** `bento keys list` says so. From then on nothing that uses it counts, since somebody must have put it back. One instance has to run for that whole hour to see it. The version stays in the table, and nothing has to be deleted.
- **A row that does not open, or was not signed, is left as it is.** The command names it, says why, and ends with exit code 1. The workers log it. Something other than the server has written or changed it, or it was put back from a copy of the database. Look at the row, then delete it, or have the person enter the value again.
- **Nor does a row stop the others that Postgres does not write**, such as one that breaks a check which your module's table has had since, or that a trigger holds back. The command names it, with Postgres's code and the constraint. Correct the row, the check or the trigger. Until then it stays on its version. Where Postgres writes no row at all, for want of a right, say, the command ends with that error.
- **After the first change of the key of a very large table**, run `ANALYZE` on it, so that Postgres finds the few rows that are left on an old version by the index.
- **Admins see each new version** in the one list of changes, as `notifications:MakeKey`.

**The root key** takes four steps, and writes no row of data:

1. Make a new one, add it to `APP_ENCRYPTION_PREVIOUS_KEYS`, and restart every instance. Each can now open what another one locks with it.
2. Make the new one `APP_ENCRYPTION_KEY`, put the old one in `APP_ENCRYPTION_PREVIOUS_KEYS` in its place, and restart every instance. Each start warns that the old one is still needed.
3. Once every instance has the settings of step 2, run `bento keys relock` with them.
4. Take the old one out of `APP_ENCRYPTION_PREVIOUS_KEYS`, and restart every instance. Until you do, each start says that it locks nothing any more.

An instance that was left out of step 1 or 2 writes nothing more once there is a version that it cannot open, and its log names that version. Give it the root key, and restart it.

Where all instances stop before the first one starts again, begin with step 2. **Keep a copy of the old root key** for as long as you keep backups from before step 3: nothing else opens what is encrypted there.

**After a leak**, what was leaked says what to do:

- **The root key**: the four steps, and `bento keys rotate --all` after the third. The new root key alone is not enough: whoever has the old one, and a copy of the database, has the modules' keys too, until those have changed. What they can read in that copy stays readable to them: whatever you do here changes only the database as it is from now on.
- **The database, to write in**: once nobody has that access any more, look at what counts now, and put it right. A row that was right once, and that somebody put back since, still opens, and gets the new key like any other. Then run `bento keys rotate --all`. When `bento keys list` shows that every older version is retired, change the root key too. From then on, rows and keys that somebody kept from before no longer count, even if they are put back.

**A copy of production**, such as a backup that is restored for a test, gets keys of its own before anybody uses it. It comes with production's, so what it encrypts or signs would count in production too. Whoever can write to production's database could carry over the row that makes them an admin in the copy, or the password that they set there. While no instance of the copy runs:

1. Make a root key for the copy. Set it as the copy's `APP_ENCRYPTION_KEY`, and production's as its `APP_ENCRYPTION_PREVIOUS_KEYS`: so no new key is ever locked with production's.
2. Run `bento keys rotate --all`, and then `bento keys relock`, with these settings. From then on, the copy encrypts and signs with keys that production does not know, and that its root key does not open.
3. Take production's root key out of the copy's settings.
4. The older versions are still production's, and the copy's root key opens them now. Once `bento keys list` shows no row on them, delete them, as with `DELETE FROM notifications.data_keys WHERE version < (SELECT max(version) FROM notifications.data_keys)`, in the schema of each module that has keys. Then start the copy.
