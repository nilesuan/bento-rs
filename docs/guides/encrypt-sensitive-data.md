# Encrypt sensitive data

Some values have to be read back, but should be readable by nobody who gets hold of the database, or of a backup of it. Bento keeps those encrypted ([ADR 0180](../adr/0180-encrypt-what-must-not-be-readable-with-a-key-for-each-module.md)). Today these are the emails that wait to be sent, whose text may hold a link that signs someone in; everyone's address and name ([ADR 0184](../adr/0184-encrypt-personal-data-and-find-it-by-a-fingerprint.md)); the hashes of passwords, which can be guessed at, and what your own modules list.

Other rows may be read there, but say who someone is or what they may do: sessions, emailed links, service accounts and their secrets, connected apps and the links to a provider's users; and policies, roles, groups, and which of them each person holds. Bento signs those, and only what it signed counts ([ADR 0182](../adr/0182-count-only-the-rows-that-bento-signed-where-they-give-access.md)). So nobody gives themselves a role or a session with a statement of SQL. [Decide who is an admin](decide-who-is-an-admin.md) says who should be able to write there at all.

Each module encrypts and signs with a key of its own, which it makes by itself and keeps in its table `data_keys`, locked. One key opens those: the root key, `APP_ENCRYPTION_KEY`, which is in the settings and never in the database. Both can be [changed](#4-change-the-keys) while the server runs.

| Who has | Can read what is encrypted | Can change it, or what is signed |
| --- | --- | --- |
| A copy of the database | No. They see which rows have a value, and about how long it is | |
| The database itself, to write in | No | They can delete a value or a row, or put back an older one of the same row. One that they made up, changed, or took from another row does not count, nor does an email whose address or subject they changed |
| The settings too, or the running server | Yes | Yes |

## 1. Set the root key

`openssl rand -base64 48` makes one. Set it as `APP_ENCRYPTION_KEY`: at least 32 bytes, the same for every instance and every command, and another one in each environment. All but `migrate`, `migrations` and `routes` need it, and stop without it before they change anything. The [quick start](../../README.md#quick-start) puts one in `.env`.

- **Keep it in your secret store, and keep a copy of it, apart from the backups of the database.** Whoever has both reads everything. Whoever has lost it has lost what is encrypted, for good, the passwords too, and has to sign the rest again.
- **A database belongs to its root key.** With another one, no command starts, and the error names `APP_ENCRYPTION_KEY`. So a backup of production, restored for a test, needs the root key that production had when it was made, or has to do without what is encrypted, as in the next point. And it gets [keys of its own](#4-change-the-keys) before anybody uses it.
- **When the root key is lost**, what it opened is gone for good, everyone's address and name too, and nothing shows any more which rows the server signed. No backup helps without the root key of its time. So look for a copy first: in the secret store's older versions, in the environment of a process that still runs, and with whoever set it. Without one, the accounts stay, with what they own and may do, once you have looked at it, and so do orders, files and what else is not encrypted. But the server starts anew without the addresses, the names, the passwords, your programs' client secrets, the sessions and the emails that waited. Nobody can sign in until their account has its address back, and they have set a new password, nor can a program until an admin gives it a new secret. Where `APP_ENCRYPTION` was `both` or `off` when the key was lost, the addresses and the names are readable without any key, and stay. It takes these steps:

  1. Stop every instance, and see what `APP_ENCRYPTION` was for them. Where it was not set, that is `on`. Steps 2 and 3 have different statements for each:

     - **Where it was `on`**, no readable value counted, and the server leaves none: its workers take away what `both` left within minutes. So whoever could write to the database put it there, such as an address of theirs on somebody's account, to get into it by these very steps. Keep none, however many there are.
     - **Where it was `both` or `off`**, the readable values are what counted, whoever wrote them, and nearly every row has them. Keep them.

  2. Take out the emails that nobody can read any more, and the key that is locked for good.

     Where `APP_ENCRYPTION` was `on`, take out every email:

     ```sh
     psql "$DATABASE_URL" --single-transaction \
       -c "DELETE FROM notifications.notifications" \
       -c "DELETE FROM notifications.data_keys"
     ```

     Where it was `both` or `off`, one that was never encrypted is sent if it waited, but a link in it, to confirm an address or to set a password, goes with step 4: whoever gets it asks for another.

     ```sh
     psql "$DATABASE_URL" --single-transaction \
       -c "DELETE FROM notifications.notifications WHERE key_version > 0 OR encrypted_body IS NOT NULL" \
       -c "DELETE FROM notifications.data_keys"
     ```

  3. Take out the addresses and the names that nobody can read any more. Such an account gets an address that nobody can have, so that it can still be listed, corrected and deleted. First count those that are readable:

     ```sh
     psql "$DATABASE_URL" \
       -c "SELECT count(*) AS accounts, count(email) AS readable_addresses, count(name) AS readable_names FROM users.users"
     ```

     Where `APP_ENCRYPTION` was `on`, keep none, however many there are:

     ```sh
     psql "$DATABASE_URL" --single-transaction \
       -c "UPDATE users.users SET email = gen_random_uuid() || '@lost.invalid', name = 'Lost', encrypted_email = NULL, encrypted_name = NULL, email_fingerprint = NULL, key_version = NULL" \
       -c "DELETE FROM users.data_keys"
     ```

     Where it was `both` or `off`, nearly every account has them. Keep them:

     ```sh
     psql "$DATABASE_URL" --single-transaction \
       -c "UPDATE users.users SET email = COALESCE(email, gen_random_uuid() || '@lost.invalid'), name = COALESCE(name, 'Lost'), encrypted_email = NULL, encrypted_name = NULL, email_fingerprint = NULL, key_version = NULL" \
       -c "DELETE FROM users.data_keys"
     ```

  4. Take out the passwords, a readable one too, the client secrets of your programs, the sessions, the emailed links and the apps that people let into their accounts: nobody can tell by looking at one whether the server made it. Somebody may have put the hash of a password of their own beside an admin's, or a secret of their own beside those of a program, with the same dates. It counted for nothing while only what the server had written did, and would count now. Of the rest, take out the signatures:

     ```sh
     psql "$DATABASE_URL" --single-transaction \
       -c "UPDATE identity.credentials SET password_hash = '', encrypted_password_hash = NULL, key_version = NULL" \
       -c "DELETE FROM identity.refresh_tokens" \
       -c "DELETE FROM identity.one_time_tokens" \
       -c "DELETE FROM identity.connected_apps" \
       -c "DELETE FROM identity.client_secrets" \
       -c "UPDATE identity.service_accounts SET key_version = NULL, signature = NULL" \
       -c "UPDATE identity.external_identities SET key_version = NULL, signature = NULL" \
       -c "DELETE FROM identity.data_keys"
     ```

  5. Take the signatures out of what says who may do what:

     ```sh
     psql "$DATABASE_URL" --single-transaction \
       -c "UPDATE access.policies SET key_version = NULL, signature = NULL" \
       -c "UPDATE access.roles SET key_version = NULL, signature = NULL" \
       -c "UPDATE access.groups SET key_version = NULL, signature = NULL" \
       -c "UPDATE access.principals SET key_version = NULL, signature = NULL" \
       -c "DELETE FROM access.data_keys"
     ```

  6. Look at what is there, since step 7 signs it as it is, whoever wrote it. What does not belong there, take out with SQL, which needs no signature yet:

     - **Who may do what.** `bento admins` lists who is an admin, with a new root key as `APP_ENCRYPTION_KEY`, and with `APP_ENCRYPTION=both` ([what it prints](decide-who-is-an-admin.md#2-see-who-is-an-admin)). These list what every user and every service account has been given, what each role and each group gives, and what the policies say:

       ```sh
       psql "$DATABASE_URL" \
         -c "SELECT principal_id, name AS role FROM access.role_assignments JOIN access.roles ON id = role_id ORDER BY 1, 2" \
         -c "SELECT principal_id, name AS member_of FROM access.group_members JOIN access.groups ON id = group_id ORDER BY 1, 2" \
         -c "SELECT principal_id, name AS policy FROM access.principal_policies JOIN access.policies ON id = policy_id ORDER BY 1, 2" \
         -c "SELECT roles.name AS role, policies.name AS policy FROM access.role_policies JOIN access.roles ON roles.id = role_id JOIN access.policies ON policies.id = policy_id ORDER BY 1, 2" \
         -c "SELECT groups.name AS members_of, roles.name AS role FROM access.group_roles JOIN access.groups ON groups.id = group_id JOIN access.roles ON roles.id = role_id ORDER BY 1, 2" \
         -c "SELECT groups.name AS members_of, policies.name AS policy FROM access.group_policies JOIN access.groups ON groups.id = group_id JOIN access.policies ON policies.id = policy_id ORDER BY 1, 2" \
         -c "SELECT name, document FROM access.policies ORDER BY 1"
       ```

     - **The address of each account that these list**, which `bento users find <id>` prints, with the same two settings. It must be the person's, or nobody's, since the link for a new password goes there. Where it is neither, make it nobody's, such as `<id>@lost.invalid`, with `bento users correct <id> --email`.
     - **Which service accounts there are**, in `identity.service_accounts`.
     - **Who signs in as whom** through an identity provider. Bento links an identity to the account whose id it makes of it, and to no other. This lists the links that it did not make. Each lets somebody in as its user. Take out those that are not on your own list of [the ones that you added](use-an-identity-provider.md#bring-existing-users-along), with the same user, by their `id`: `DELETE FROM identity.external_identities WHERE id = '<id>'`. Never copy the other values into SQL, since somebody else may have chosen them.

       ```sh
       psql "$DATABASE_URL" \
         -c "SELECT id, issuer, subject, user_id FROM identity.external_identities WHERE regexp_replace(replace(user_id::text, '-', ''), '^(.{12}).(...).', '\1\2') <> regexp_replace(left(encode(sha256('external-identity/v1'::bytea || '\x00'::bytea || int8send(octet_length(issuer)) || convert_to(issuer, 'UTF8') || convert_to(subject, 'UTF8')), 'hex'), 32), '^(.{12}).(...).', '\1\2')"
       ```

  7. Run `bento keys rotate --all` with the same two settings, which encrypts these addresses and names, and signs what is there. Then start every instance with the new root key, and without `APP_ENCRYPTION=both`.
  8. Where you know whose an id is, such as an admin's, give the account its address and its name back, with [`bento users correct <id>`](../product/runbook.md#rb-12-find-someone-or-correct-their-address-or-name). Where somebody says that an id is theirs, make sure first that you know who they are, and that what the account may do fits them: whoever has read the database knows every id, and with an address of their own on an admin's account they would be that admin. Then they ask for a password reset, and set a new password with the link that they are sent. Behind an identity provider, which keeps the passwords, nobody needs one. Everyone else signs up anew, as somebody new. An admin can delete the accounts that nobody comes back for.
  9. Give each of your programs a new client secret, as an admin who can sign in again: `POST /api/v1/service-accounts/<id>/secrets`, as for [its first one](call-the-api-from-another-service.md#3-create-its-first-client-secret).

  The tables of each module of yours that encrypts something go like those of notifications. Where a module has a database of its own, such as `NOTIFICATIONS_DATABASE_URL`'s, its tables are there.

`APP_ENCRYPTION=off` stores everything readable, and signs nothing. It needs no root key while nothing is encrypted or signed yet, and each start warns of it. Use it only where whoever can read the database, or a backup of it, may read all of this too, and whoever can write to it may do all that an admin may.

`APP_ENCRYPTION=both` is for the time of a change from one of the two to the other: every value and every row counts, whoever wrote it. **On a database that has had `on`, set it only where these documents say so, and never to get one command to start.** For as long as an instance or a command has it, whoever can write to the database can be an admin there, and what is signed then stays: a session that begins, or somebody whom such an admin gives a role. A command that stops with `on`, since a row or a value has no signature or is readable, starts again once you have [put that right](../product/runbook.md#cybersecurity-procedure-selection).

## 2. Bring a database that was used without encryption

A new database needs nothing of this. One that has run a release before 0.5.0, or with `APP_ENCRYPTION=off`, comes to encryption in three steps, and loses no email and no account:

1. Set `APP_ENCRYPTION_KEY`, and `APP_ENCRYPTION=both`, then deploy. What is written from now on is encrypted, and is also stored readable as before. So instances of the release before, which still run during the rollout, send these emails and check these passwords too, and let in whoever signs up here, and you can go back to that release. Until step 3, whatever is in the tables counts, whoever wrote it, as in that release. Each start warns that it is so. Where this release runs already, with `off` and no root key, give every instance the key first, still with `off`: one without it cannot read what the others then store encrypted alone, such as a column of your own module's, and does not start again.
2. Once no process of the release before runs any more, `bento work` included, and you will not go back, run `bento keys rotate --all`, with the settings that the instances have now. It encrypts every value and signs every row that is there, whoever wrote it. So first look for what you do not expect: who is an admin, which [`bento admins`](decide-who-is-an-admin.md#2-see-who-is-an-admin) lists, with the same settings, what the policies say, whether an email waits for somebody that you do not know, and whether an admin's account has an address that is not theirs.
3. Unset `APP_ENCRYPTION`, and restart every instance. From now on, only what is encrypted or signed counts. Within minutes, the workers empty the columns that held them readable, and `bento keys rotate --all` does so at once.

**Make sure of the first half of step 2.** No start can see a process of a release before 0.5.0 that still runs, such as a worker with a deployment of its own. Beside instances with `on`, emails come late, or wait:

- That release leaves alone an email that was written with `on`, in whose row it would find no text: the row is on the channel `encrypted_email`, which it does not know. Where it took the job of that email, this release queues another after some 10 minutes, and only a worker of this release sends it, whatever `APP_ENCRYPTION` is by then.
- The emails that it writes itself do not count while `on` is set, so only its own workers send them, or this release's once you set `both` again.
- An account that it makes does not count either while `on` is set: whoever signs up there cannot sign in here, and could sign up here again, with the same address. An account that is made here is not found there. The next start stops for the account that was made there, and for its password and its email. **Only if you are sure that nothing but that release wrote there**, run `bento keys rotate --all` with `APP_ENCRYPTION=both` for that command alone, and then once more without it, which empties the readable columns: the first signs an address, too, which somebody else wrote into another person's account. If you are not sure, leave `on` as it is, and have [`bento keys check`](#5-find-what-does-not-count) name each row that does not count. [RB-12](../product/runbook.md#rb-12-find-someone-or-correct-their-address-or-name) says what to do about an account, from step 4 on, and the [runbook](../product/runbook.md#cybersecurity-procedure-selection) about the rest. Where two accounts have one address, `bento keys rotate` names the one that was made here, for `users_email_key`. **Leave that one as it is**: it counts, and its owner signs in to it. The other one is in the way. `bento users find <id>`, with the id that was named, prints the address, and `SELECT id FROM users.users WHERE email = '<address>'` the id of the other. [Give the other another address](../product/runbook.md#rb-12-find-someone-or-correct-their-address-or-name), or have an admin delete it, and run `bento keys rotate --all` again.
- When one of its workers erases a deleted person, it does not find an email to them that still waits on that channel, and this release sends it later. So delete nobody meanwhile. Where somebody was, stop such an email with `DELETE FROM notifications.notifications WHERE account_id = '<their id>'`.
- A session, a link or a client secret that it makes does not count beside `on` either, and it finds no hash of a password that was set or changed with `on`: its answer to that sign-in is a 500.
- What it changes in `access` once `rotate --all` has signed it, such as the policies of a role, or the roles of somebody who already had one, is no longer what was signed. That stops no start. With `on`, the requests of everyone whom it concerns are refused, and the log names the row. So once that release is gone, run `bento keys rotate --all` again before step 3. After it, the [runbook](../product/runbook.md#cybersecurity-procedure-selection) says how to put the row right.

Once no process of that release runs, step 3 can be done too early without harm: while something is left that is not encrypted or signed, a start stops, names the column or the table, and changes nothing. `bento keys list` counts these rows, on the version `none`. If a start stops for this on a database that has had `on` all along, something other than the server wrote there. Do not set `both`, with which it would count. The [runbook](../product/runbook.md#cybersecurity-procedure-selection) has the SQL that lets the server start again though such a row is there, and says what to do about it, as [RB-12](../product/runbook.md#rb-12-find-someone-or-correct-their-address-or-name) does for someone's address. [`bento keys check`](#5-find-what-does-not-count) names each, and needs no start. Accounts that you bring in with SQL yourself, such as from another system, are readable too, and take the three steps, with `both` set before you bring them in.

What that release changes or takes away beside an encrypted value counts as it left it. A trigger on the table takes the encrypted one out, and `bento keys rotate --all` encrypts what is there now. So does a readable value that you write with SQL, whatever `APP_ENCRYPTION` is: with `on` the row does not count then, so correct a person's with [`bento users correct`](../product/runbook.md#rb-12-find-someone-or-correct-their-address-or-name). [A module of yours](#encrypt-a-column-that-holds-readable-values-already) needs such a trigger too. Where a row still has two values, and they are not the same, somebody has kept the trigger from it. With `both` neither counts, with `on` the encrypted one does, and with `off` the readable one. `bento keys rotate` leaves such a row as it is, and names it, as `bento keys check` does.

**To go back** to `off`, or to a release before 0.5.0, first run [`bento keys check`](#5-find-what-does-not-count), still with `on`, and put right what it names: after the next step, a row counts whoever wrote it. Then set `APP_ENCRYPTION=both`, and restart every instance: one that still has `on` does not send an email that another stored readable, and leaves it for one with `both`. Then run `bento keys rotate --all`, which stores every value readable as well, and only then:

- deploy the release before 0.5.0. It signs nothing, so to come forward again, take the three steps once more. And it leaves alone an email that is still encrypted alone, which the command has named, also when it erases the person whom the email is for;
- or set `APP_ENCRYPTION=off`, restart every instance, and run `bento keys rotate --all` once more. Now every value is readable, nothing is encrypted or signed, and nothing needs the root key any more. **Keep it all the same**: the modules' keys are still locked with it, and a start with `on` or `both` needs it again. To begin anew with another one, see with `bento keys list` that no row is on a version, and empty each module's table `data_keys` first.

## 3. Encrypt a column of your module

The example is the `billing` module of [add a module](add-a-module.md), as `cargo xtask new-module billing --entity invoice` writes it. Nobody should read in the database what an invoice is called.

**Encrypt what has to be read back**, such as a phone number, a tax number, a note about someone's health, or another service's token. For a password, or a token that you only have to recognize, store a hash instead: nobody can turn that back, whatever keys they have. Postgres cannot search, sort, sum or compare what is encrypted, so leave out what your queries need. Only a whole value can still [be looked for, and kept unique](#find-a-row-by-an-encrypted-value).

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
- **The row's other columns can still be changed** by whoever can write to the database. Tie a value to each one beside which it must not count when that has changed: who may read it, as above, or where it goes, as an email's body is tied to its address. It has to be a `UUID` or a `TEXT`. Where it is null, its tie is `None`. Code that changes one of them writes the encrypted value again. What is encrypted in the same row needs no tie, and a start refuses one: such a value opens in no other row, and nobody else can make one.
- **Within a transaction**, read with `to_read_on(&mut tx, versions)`, which takes no second connection from the pool, and ask for `to_write()` before the transaction begins.
- **A value that does not open is an error.** The caller gets an internal error, and the log says which column of which row it was, and why, and nothing of the value. Do not delete such a row before you have asked `Unopened::is_for_good`: a readable value counts again with `APP_ENCRYPTION=both`, one whose key is missing once `data_keys` is restored, and one whose key is locked with a root key that this process lacks once it has that.
- **Only the table is encrypted.** Keep the value out of what else a module writes: logs, records of changes, the payloads of jobs, and [caches](cache-what-a-module-reads.md).

**In a table that a release has made already**, add the two columns, `BYTEA` and `INTEGER` without `NOT NULL`, in a migration of their own, and make the index in another, with `CREATE INDEX CONCURRENTLY` ([guide](change-the-database-schema.md)). `key_version` is then an `Option<i32>` in the row, and rows from before have none.

**Put a column on the list in the release whose migration adds it**, even where nothing fills it yet. A process of the release before that still runs tells by that migration that there is more than it knows of, and leaves a change of the key to the new one.

### Encrypt a column that holds readable values already

It gets an encrypted one beside it, as the text of an email has:

- The readable one has to be a `TEXT` that may be null, since it is null from then on: `ALTER COLUMN name DROP NOT NULL`. The new ones are as above, with one index more, for the rows that still hold a readable value: `CREATE INDEX CONCURRENTLY invoices_readable_idx ON billing.invoices (id) WHERE name IS NOT NULL;`
- The list says which one the new column takes the place of: `EncryptedColumn::new("billing.invoices", "encrypted_name").in_place_of_nullable("name")`.
- One that has to stay `NOT NULL` is an empty text from then on, which a release that knows of no encryption may take for the value: `in_place_of("name")`, with the index on `WHERE name <> ''`.
- The migration that adds the encrypted column makes a trigger too. While `APP_ENCRYPTION` is `both`, the release before changes the readable value alone. What is encrypted beside it would be back with `on`, though it is of the value before:

  ```sql
  CREATE FUNCTION billing.drop_the_value_before() RETURNS trigger
      LANGUAGE plpgsql
  AS $$
  BEGIN
      IF NEW.encrypted_name = OLD.encrypted_name THEN
          NEW.encrypted_name := NULL;
          NEW.key_version := NULL;
      END IF;
      RETURN NEW;
  END;
  $$;

  CREATE TRIGGER invoices_drop_the_value_before
      BEFORE UPDATE OF name ON billing.invoices
      FOR EACH ROW
      WHEN (OLD.name IS DISTINCT FROM NEW.name)
      EXECUTE FUNCTION billing.drop_the_value_before();
  ```

  A fingerprint goes with its value. Where a table has several encrypted columns, each goes by itself, and `key_version` only with the last of them, as in [the users module's](../../modules/users/infrastructure/migrations/20261229164816_encrypt_addresses_and_names.sql). `encrypted_columns_are_there` tries the trigger on a copy of the table, and says what it leaves or takes too much.
- To write a row, `let name = row.seal_in_place(&NAME, invoice.name())?;` gives what goes in the encrypted column, `name.sealed`, and in the readable one, `name.readable`: whether that one is filled depends on `APP_ENCRYPTION`. To read it, `open_in_place(&NAME, sealed, readable)?` takes both. A text with a NUL in it is refused, since the readable column could not hold it: clean what comes from elsewhere first, such as another server's answer.
- Deploy it as in [step 2](#2-bring-a-database-that-was-used-without-encryption): with `both`, then `bento keys rotate --all`, then `on`. The setting is one for all modules, so for that time the others' values are stored readable as well.

### Find a row by an encrypted value

A value looks different each time that it is encrypted, so nothing finds it in the database. Where your module looks for a whole value, such as somebody's address, give it a **fingerprint** in a column beside it: a code that only the module's key can make, the same each time ([ADR 0184](../adr/0184-encrypt-personal-data-and-find-it-by-a-fingerprint.md)). The example is a module `customers`, in which one address may have one row.

**The table.** The column takes the place of a readable one, in which rows are looked for with `both` and `off`. The two need an index each, unique ones here, and one more finds the rows that still hold a readable value:

```sql
CREATE TABLE customers.customers (
    id                UUID PRIMARY KEY,
    -- Readable only while APP_ENCRYPTION is not `on`.
    email             TEXT UNIQUE,
    encrypted_email   BYTEA,
    email_fingerprint BYTEA UNIQUE,
    -- Null where a readable value counts alone.
    key_version       INTEGER
);

CREATE INDEX customers_key_version_idx ON customers.customers (key_version);
CREATE INDEX customers_readable_idx ON customers.customers (id) WHERE email IS NOT NULL;

-- A readable value that is written alone, such as with SQL while
-- APP_ENCRYPTION is `both`, takes away what is encrypted beside it.
CREATE FUNCTION customers.drop_the_value_before() RETURNS trigger
    LANGUAGE plpgsql
AS $$
BEGIN
    IF NEW.encrypted_email = OLD.encrypted_email THEN
        NEW.encrypted_email := NULL;
        NEW.email_fingerprint := NULL;
        NEW.key_version := NULL;
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER customers_drop_the_value_before
    BEFORE UPDATE OF email ON customers.customers
    FOR EACH ROW
    WHEN (OLD.email IS DISTINCT FROM NEW.email)
    EXECUTE FUNCTION customers.drop_the_value_before();
```

**The list** says when two values are the same one: `Same::Exact` to the letter, for what the domain has brought into one form already, or `Same::AnyCase`, whose index on the readable column is one on `lower(email)`. A unique value needs `Same::Exact`, and a start refuses `Same::AnyCase` for one: Rust and Postgres do not agree on the lower case of every letter, so two rows could have a value with `both` or `off` which one alone may have with `on`. Bring it into one form in the domain:

```rust
const EMAIL: EncryptedColumn = EncryptedColumn::new("customers.customers", "encrypted_email")
    .in_place_of_nullable("email")
    .unique_by("email_fingerprint", Same::Exact);
```

**To write a unique value, claim it first**, in the transaction that writes it. Whoever else claims the same one waits until that ends:

```rust
let id = customer.id().as_uuid();
let mut tx = self.db.writer().begin().await.map_err(AppError::internal)?;
let claimed = self.keys.claim(&mut tx, &EMAIL, id, customer.email().as_str());
let Some(claimed) = claimed.await? else {
    return Err(CustomerError::EmailTaken.into());
};
let row = claimed.row();
let email = row.seal_in_place(&EMAIL, customer.email().as_str())?;
sqlx::query(
    "INSERT INTO customers.customers \
         (id, email, encrypted_email, email_fingerprint, key_version) \
     VALUES ($1, $2, $3, $4, $5)",
)
.bind(id)
.bind(email.readable)
.bind(email.sealed)
.bind(email.fingerprint)
.bind(row.version())
.execute(&mut *tx)
.await
.map_err(|err| {
    match err.as_database_error().and_then(|err| err.constraint()) {
        // The second guard, such as beside a release that claims nothing.
        Some("customers_email_key" | "customers_email_fingerprint_key") => {
            CustomerError::EmailTaken.into()
        }
        _ => AppError::internal(err),
    }
})?;
tx.commit().await.map_err(AppError::internal)?;
```

**To look for one**, ask for the ids of its rows, then read, change or delete them by those:

```rust
let ids = self.keys.find(&EMAIL, email.as_str()).await?;
```

- **Never look for a fingerprint yourself.** Whoever can write to the database can copy one to another row, and while the key changes, a value has two. `find` and `claim` see to both.
- **Compare the id of each row that you then read** with those that `find` gave, as with any row that you ask for by its id: whoever can create an operator in the database chooses which rows a query finds. `platform::crypto::KeysError::AnotherRow` is the error for it.
- **Where nobody may learn whether a value is known**, such as whether somebody has an account, read the rows also where `find` gave no id, with `WHERE id = ANY($1)`. Else a known one takes a statement more, and the time tells. `platform::testing::statements_of` gives a test the statements that each of the two runs.
- **Whoever writes any encrypted column of the row claims the value**, also where it stays as it was, since all of them are written together. Claim it before you lock the row, and keep the transaction short.
- **Where somebody answers for whose the value is**, such as an operator who corrects one, call `claimed.free_the_value(&mut tx).await?` before the write. A row that somebody copied the fingerprint to is nobody's, but the unique index refuses the value to its owner until this takes it off there. Leave it out where anybody may ask, as at sign-up: whoever broke a row would get its value.
- **Claim at most 1,000 values in one transaction**, such as in an import, and commit after each 1,000. Each claim holds a lock of Postgres's until the transaction ends, one for each version of the key whose rows count, and Postgres has room for some 6,400 in all, of every connection, by default.
- **Keep the value short.** With `both` and `off`, the readable column holds it in an index, which takes some 2,700 bytes. A longer one can be written with `on`, and then has no way back. Have the domain set a limit.
- **Where many rows may have the same value**, say `found_by` in place of `unique_by`. Then the indexes are not unique, and a write needs no claim: `self.keys.to_write()` will do.
- **A column that was encrypted without a fingerprint** gets one from `bento keys rotate --all`, once no process runs any more of the release that writes none. A start stops until then. Run it again where you went back to that release for a while: what it wrote meanwhile has none.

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
- **A row that does not open, or was not signed, is left as it is.** The command names it, says why, and ends with exit code 1. The workers log it. Something other than the server has written or changed it, or it was put back from a copy of the database. Look at the row, then delete it, or have the person enter the value again. A role, a group, a policy or what a person holds is [put right](../product/runbook.md#cybersecurity-procedure-selection) instead. Put a person's address right [as the runbook says](../product/runbook.md#rb-12-find-someone-or-correct-their-address-or-name), and before you change the key of `users`, since somebody else can sign up with it from then on. `bento keys check users` names each that does not open.
- **Nor does a row stop the others that Postgres does not write**, such as one that breaks a check which your module's table has had since, or that a trigger holds back, or changes so that its value would not open, or its signature not fit. The command names it, with Postgres's code and the constraint, if there is one. Correct the row, the check or the trigger. Until then it stays on its version. One with the code 57014 may be as it should be: Postgres took longer than the five seconds that it has for it, as while somebody has locked the row or the table. The workers take it with their next pass.
- **Nor does a table stop the others** that cannot be gone over at all, as where the database login lacks a right, where somebody has locked it, or where Postgres takes too long for four rows one after the other. The command goes on with the next table, and ends with an error that names each such table and what Postgres says. The workers try again each minute, or each 10 minutes where they had to leave every row that they found, and log the same.
- **No row policy may bind the database login**, since the command and the workers would leave behind what it hides. Policies bind neither a role with `BYPASSRLS` nor the owner of a table, unless it has `FORCE ROW LEVEL SECURITY`. With any other login, Postgres refuses to go over a table that has them, or to count its rows (42501), and the error names it. Nor may one bind the login on a table that a trigger of yours writes to, or reads, as a row of the module's changes, such as one that keeps an audit: Postgres then refuses each row that the command and the workers write anew, with the same code, though the server's own changes go through.
- **After the first change of the key of a very large table**, run `ANALYZE` on it, so that Postgres finds the few rows that are left on an old version by the index.
- **Admins see each new version** in the one list of changes, as `notifications:MakeKey`.

**The root key** takes four steps, and writes no row of data:

1. Make a new one, add it to `APP_ENCRYPTION_PREVIOUS_KEYS`, and restart every instance. Each can now open what another one locks with it.
2. Make the new one `APP_ENCRYPTION_KEY`, put the old one in `APP_ENCRYPTION_PREVIOUS_KEYS` in its place, and restart every instance. Each start warns that the old one is still needed.
3. Once every instance has the settings of step 2, run `bento keys relock` with them.
4. Take the old one out of `APP_ENCRYPTION_PREVIOUS_KEYS`, and restart every instance. Until you do, each start says that it locks nothing any more.

An instance that was left out of step 1 or 2 writes nothing more once there is a version that it cannot open, and its log names that version. Give it the root key, and restart it. If that has to wait, lock the versions with the old root key again: run `bento keys relock` with the old one as `APP_ENCRYPTION_KEY` and the new one in `APP_ENCRYPTION_PREVIOUS_KEYS`. Within a minute, the instance writes again. Then start over with step 1.

Where all instances stop before the first one starts again, begin with step 2. **Keep a copy of the old root key** for as long as you keep backups from before step 3: nothing else opens what is encrypted there.

**After a leak**, what was leaked says what to do:

- **The root key**: the four steps, and `bento keys rotate --all` after the third. The new root key alone is not enough: whoever has the old one, and a copy of the database, has the modules' keys too, until those have changed. What they can read in that copy stays readable to them: whatever you do here changes only the database as it is from now on.
- **The database, to write in**: once nobody has that access any more, look at what counts now, [who is an admin](decide-who-is-an-admin.md#2-see-who-is-an-admin) first, and put it right. A row that was right once, and that somebody put back since, still opens, and gets the new key like any other. Then run `bento keys rotate --all`. When `bento keys list` shows that every older version is retired, change the root key too. From then on, rows and keys that somebody kept from before no longer count, even if they are put back.

## 5. Find what does not count

What somebody else wrote in a row that a module signs, or encrypts something in, gives nobody anything. But whoever it is about may have their requests refused, and nobody knows of it until then. `bento keys check` looks at every row that a module encrypts something in or signs, and names each that does not count, by its table, its id and the reason: up to 1,000 in each module, and how many more there are. `bento keys check access` looks at that module alone. It says, for example:

```text
notifications: rows looked at: 118, and that do not count: 0
users: rows looked at: 96, and that do not count: 0
access: does not count: the row 0192f0c1-2d3e-7a4b-8c5d-6e7f80910a1b of access.principals is not what was signed with version 2 of the module's key: it was changed, or is from another row, or something was put on one of its lists or taken off
access: rows looked at: 1204, and that do not count: 1
identity: rows looked at: 5310, and that do not count: 0
```

It ends with exit code 1 if a row does not count, or if it could not look at them all, and with 0 otherwise. It names a row also where nothing finds it any more by [a value of its own](#find-a-row-by-an-encrypted-value), such as an account by its address: the value's fingerprint is missing, or is that of another value, and `bento keys rotate` puts it right. The check changes nothing, and holds up nobody: it takes no lock, and rests between two reads. So run it at any time, also while a key changes.

**While `APP_ENCRYPTION` is `both` or `off`, a signed row counts, whatever was done to it.** So the check says of one that is not as it was signed that it counts now, and will not once that is `on`. The release before 0.5.0 leaves such rows while a rollout goes on: it gives somebody a role, and signs nothing. `bento clear-grants` takes nothing away then. Look at what each gives, take away over the API what should not be there, and have [`bento keys rotate --all`](#2-bring-a-database-that-was-used-without-encryption) sign the rest as it is, before you set `on`.

**What to do about such a row** is in the runbook: for one of [`access`, or of `identity`](../product/runbook.md#cybersecurity-procedure-selection), and for [an email](../product/runbook.md#rb-06-email-that-is-not-delivered). For one of `users`, make sure whose the account is, and give it [its address and its name again](../product/runbook.md#rb-12-find-someone-or-correct-their-address-or-name). If it is of a module of yours, look at the row, then delete it, or have the person enter the value again.

**Run it on a schedule**, such as each night, once `APP_ENCRYPTION` is `on`, with the settings that the instances have. An exit code other than 0 is the alert: have somebody told of it, and also of a check that did not run.

- With cron, on a machine that has Docker, this line in a file in `/etc/cron.d` sends an email when the check fails, and none when all is well:

  ```text
  MAILTO=ops@example.com
  15 3 * * * root out=$(docker run --rm --read-only --cap-drop ALL --security-opt no-new-privileges:true --env-file /etc/bento/keys-check.env <image>@sha256:<digest> keys check 2>&1) || echo "$out"
  ```

- In Kubernetes, a CronJob does it. Its Job fails when the check does, so alert on that:

  ```yaml
  apiVersion: batch/v1
  kind: CronJob
  metadata:
    name: bento-keys-check
  spec:
    schedule: "15 3 * * *"
    timeZone: Etc/UTC
    concurrencyPolicy: Forbid
    jobTemplate:
      spec:
        # What does not count is still there at a second try.
        backoffLimit: 0
        template:
          spec:
            restartPolicy: Never
            automountServiceAccountToken: false
            securityContext:
              runAsNonRoot: true
              runAsUser: 65532
              runAsGroup: 65532
              seccompProfile: { type: RuntimeDefault }
            containers:
              - name: keys-check
                image: ghcr.io/<owner>/<repo>@sha256:<digest>
                args: ["keys", "check"]
                envFrom:
                  - secretRef: { name: bento }
                securityContext:
                  allowPrivilegeEscalation: false
                  readOnlyRootFilesystem: true
                  capabilities: { drop: ["ALL"] }
  ```

**It can have a login of its own, which only reads.** An administrator makes it with psql, and runs the two grants in the database of each module. Add the schema of each module of yours that encrypts or signs something:

```sql
CREATE ROLE app_check LOGIN;
\password app_check
GRANT USAGE ON SCHEMA access, identity, notifications, users TO app_check;
GRANT SELECT ON ALL TABLES IN SCHEMA access, identity, notifications, users TO app_check;
```

Name it in `DATABASE_URL`, and in each `<MODULE>_DATABASE_URL`, of the check's settings. The second grant covers the tables that are there, so run it again after a release that adds one: until then, the check fails with "permission denied for table". The check needs the root key as well, so whoever has its settings can read all that is encrypted: keep them as you keep those of the instances.

**What it says besides:**

- **While `APP_ENCRYPTION` is `both` or `off`**, it counts the rows that nothing has encrypted or signed on a line of their own, and does not fail for them, since they count there. It still names what was encrypted or signed, and was changed since. During a rollout, that is also a row that the release before changed.
- **While it is `on`**, a line may count the rows that still have a readable copy beside the encrypted value, as `both` left them. The workers take these away within minutes.
- **Where it cannot tell what counts**, it says why, and names no row of that module: without the right root key, or once a newer release has changed the module's tables. The other modules are checked all the same.

**What it does not find:** a row that was right once and was put back, until [the key has changed](#4-change-the-keys); that somebody's row was deleted with all that they held ([KI-72](../product/known-issues.md#ki-72-all-that-somebody-holds-deleted-at-once)); and what is neither encrypted nor signed, such as when an account was made.

**A copy of production**, such as a backup that is restored for a test, gets keys of its own before anybody uses it. It comes with production's, so what it encrypts or signs would count in production too. Whoever can write to production's database could carry over the row that makes them an admin in the copy, or the password that they set there. While no instance of the copy runs:

1. Make a root key for the copy. Set it as the copy's `APP_ENCRYPTION_KEY`, and production's as its `APP_ENCRYPTION_PREVIOUS_KEYS`: so no new key is ever locked with production's.
2. Run `bento keys rotate --all`, and then `bento keys relock`, with these settings. From then on, the copy encrypts and signs with keys that production does not know, and that its root key does not open.
3. Take production's root key out of the copy's settings.
4. The older versions are still production's, and the copy's root key opens them now. Once `bento keys list` shows no row on them, delete them, as with `DELETE FROM notifications.data_keys WHERE version < (SELECT max(version) FROM notifications.data_keys)`, in the schema of each module that has keys. Then start the copy.
