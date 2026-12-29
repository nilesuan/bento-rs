# Encrypt sensitive data

Some values have to be read back, but should be readable by nobody who gets hold of the database, or of a backup of it. Bento keeps those encrypted ([ADR 0180](../adr/0180-encrypt-what-must-not-be-readable-with-a-key-for-each-module.md)). Today these are the emails that wait to be sent, whose text may hold a link that signs someone in, and what your own modules list.

Each module encrypts with a key of its own, which it makes by itself and keeps in its table `data_keys`, locked. One key opens those: the root key, `APP_ENCRYPTION_KEY`, which is in the settings and never in the database.

| Who has | Can read what is encrypted | Can change it |
| --- | --- | --- |
| A copy of the database | No. They see which rows have a value, and about how long it is | |
| The database itself, to write in | No | They can delete a value, or put back an older one of the same row. One that they made up, or took from another row, does not count, nor does an email whose address or subject they changed |
| The settings too, or the running server | Yes | Yes |

## 1. Set the root key

`openssl rand -base64 48` makes one. Set it as `APP_ENCRYPTION_KEY`: at least 32 bytes, the same for every instance and every command, and another one in each environment. All but `migrate`, `migrations` and `routes` need it, and stop without it before they change anything. The [quick start](../../README.md#quick-start) puts one in `.env`.

- **Keep it in your secret store, and keep a copy of it, apart from the backups of the database.** Whoever has both reads everything. Whoever has lost it has lost what is encrypted, for good.
- **A database belongs to its root key.** With another one, no command starts, and the error names `APP_ENCRYPTION_KEY`. So a backup of production, restored for a test, needs production's root key, or has to do without what is encrypted, as in the next point.
- **When the root key is lost**, the server can only start anew. Users ask again for the emails that were waiting. Stop every instance, take out the emails that were encrypted and the key that is locked for good, and start with a new root key:

  ```sh
  psql "$DATABASE_URL" --single-transaction \
    -c "DELETE FROM notifications.notifications WHERE key_version > 0" \
    -c "DELETE FROM notifications.data_keys"
  ```

  The same goes for the tables of each module of yours that encrypts something. Where a module has a database of its own, such as `NOTIFICATIONS_DATABASE_URL`'s, its tables are there.

`APP_ENCRYPTION=off` stores everything readable. It needs no root key while nothing is encrypted yet, and each start warns of it. Use it only where whoever can read the database, or a backup of it, may read all of this too.

## 2. Bring a database that was used without encryption

A new database needs nothing of this. One that has run a release before 0.5.0, or with `APP_ENCRYPTION=off`, comes to encryption in two steps, and loses no email:

1. Set `APP_ENCRYPTION_KEY`, and `APP_ENCRYPTION=both`, then deploy. What is written from now on is encrypted, and is also stored readable as before. So instances of the release before, which still run during the rollout, send it too, and you can go back to that release. Each start warns that it is so.
2. Once no process of the release before runs any more, `bento work` included, and you will not go back, unset `APP_ENCRYPTION`, and restart every instance. From now on, only encrypted values count.

**Make sure of the first half of step 2.** No start can see a process of a release before 0.5.0 that still runs, such as a worker with a deployment of its own. Beside instances with `on`, emails come late, or wait:

- That release leaves alone an email that was written with `on`, in whose row it would find no text: the row is on the channel `encrypted_email`, which it does not know. Where it took the job of that email, this release queues another after some 10 minutes, and only a worker of this release sends it, whatever `APP_ENCRYPTION` is by then.
- The emails that it writes itself do not count while `on` is set, so only its own workers send them, or this release's once you set `both` again.
- When one of its workers erases a deleted person, it does not find an email to them that still waits on that channel, and this release sends it later. So delete nobody meanwhile. Where somebody was, stop such an email with `DELETE FROM notifications.notifications WHERE account_id = '<their id>'`.

The rest can be done too early without harm: while an email waits whose text is not encrypted, a start stops, names the column, and changes nothing. Such emails go by themselves, most within minutes, as they are sent. To see how many are left: `SELECT count(*) FROM notifications.notifications WHERE body <> '' AND (key_version IS NULL OR key_version = 0);` If a start stops for this on a database that has had `on` all along, something other than the server put the email there. Do not set `both`, which would send it: look at the row, and delete it.

What [a module of your own](#3-encrypt-a-column-of-your-module) stored while `off` was set does not go by itself, and nothing in Bento writes it again yet: that comes next (#211). Until then, such a module gets to `on` once its own code has written each of those values anew, with `both`.

A worker of the release before empties only the readable text of what it sends. What it left encrypted goes with the email, `MAIL_RETENTION_DAYS` later, or, once step 2 is done, with `UPDATE notifications.notifications SET encrypted_body = NULL, key_version = NULL WHERE status <> 'pending' AND key_version > 0;`

**To go back** to `off`, or to a release before 0.5.0, set `APP_ENCRYPTION=both` first, and restart every instance: one that still has `on` does not send an email that another stored readable, and leaves it for one with `both`. Then wait until this says 0 before you deploy a release before 0.5.0, which leaves such emails alone until this release is back, also when it erases the person whom one is for: `SELECT count(*) FROM notifications.notifications WHERE status = 'pending' AND body = '' AND key_version > 0;`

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

- **A row has one version for all its columns.** An `UPDATE` that writes one encrypted column writes them all, and `key_version`.
- **A value is tied to its row's `id`, and to its table and column.** Renaming one, giving a row another id, or copying it in SQL leaves a value that does not open.
- **The row's other columns can still be changed** by whoever can write to the database. Tie a value to each one beside which it must not count when that has changed: who may read it, as above, or where it goes, as an email's body is tied to its address. Where such a column is null, its tie is `None`. Code that changes one of them writes the encrypted value again.
- **Within a transaction**, read with `to_read_on(&mut tx, versions)`, which takes no second connection from the pool, and ask for `to_write()` before the transaction begins.
- **A value that does not open is an error.** The caller gets an internal error, and the log says which column of which row it was, and why, and nothing of the value. Do not delete such a row before you have asked `Unopened::is_for_good`: a readable value counts again with `APP_ENCRYPTION=both`, one whose key is missing once `data_keys` is restored, and one whose key is locked with a root key that this process lacks once it has that.
- **Only the table is encrypted.** Keep the value out of what else a module writes: logs, records of changes, the payloads of jobs, and [caches](cache-what-a-module-reads.md).

**In a table that a release has made already**, add the two columns, `BYTEA` and `INTEGER` without `NOT NULL`, in a migration of their own, and make the index in another, with `CREATE INDEX CONCURRENTLY` ([guide](change-the-database-schema.md)). `key_version` is then an `Option<i32>` in the row, and rows from before have none.

**A column that holds readable values already** cannot be encrypted in place yet: nothing goes over a table's rows to encrypt what they hold. That comes with [#461](https://github.com/nilesuan/bento-rs/issues/461), which needs it for Bento's own modules. Until then, encrypt new columns, or have your own job read each row and write it to a new one. (`EncryptedColumn::in_place_of`, which the notifications module uses for an email's body, is for a value that goes by itself within a short time.)
