# 0182. Count only the rows that Bento signed where they say who someone is or what they may do

- Status: accepted
- Date: 2026-12-29
- Amends [0180](0180-encrypt-what-must-not-be-readable-with-a-key-for-each-module.md): a module's key also signs rows
- Amended by [0181](0181-change-the-keys-while-the-server-runs.md): `bento keys rotate --all` is the command that signs the rows that were there before

## Context

Whoever could write to the database, and had nothing else, could make themselves an admin with one SQL statement. [#462](https://github.com/nilesuan/bento-rs/issues/462) lists 15 ways to do it, all tried on the real server on 2026-12-26 (UTC): a role given to oneself, a policy rewritten, a session moved to an admin's account, a link added that resets an admin's password. Nothing in Bento asked who had written a row.

Encryption ([ADR 0180](0180-encrypt-what-must-not-be-readable-with-a-key-for-each-module.md)) keeps such a person from reading. It does not keep them from writing what they like into a column that is not encrypted.

The maintainer decided on 2026-12-26 (UTC) that signing is the main way against this, that a list of admins in the settings is a strict extra, which takes a restart to change, and that taking an admin's rights away works at once, without one. What follows is how signing works. The list has a decision of its own.

Not taken:

- **Signatures on roles and passwords alone.** Ten of the first 13 ways would still work: through a policy, a session or a link.
- **A signature on each row of a link table**, such as the roles of a group. Nobody misses a row that is gone, and a row that says what somebody may not do is worth deleting.
- **Encrypting these rows.** Postgres looks rows up by what they hold, and joins them. An operator reads them too. They need proof and not secrecy.
- **A chain of signatures over the history of changes**, or a counter of them outside the database, which would also show that an old row was put back. Each write would have to wait for the one before it, or for a second store. A new key does the same when it is needed.
- **Signatures that run out by themselves**, renewed by the server. A server that was off for longer would come back with no admin.

## Decision

**A module lists the tables whose rows it signs** (`SignedTable`, in `platform::crypto`), with the columns that a signature covers, as it lists its encrypted columns. The manifest names the list, and the framework hands the module its keys. The lists are those of `identity` and of `access`.

**A signature is a code beside the row that only the module's key can make**: HMAC-SHA256, with a key that HKDF makes for this one use from the version of the module's key that `key_version` names. It covers the table, the row's id, and the name and the content of each column on the list, as Postgres sends them in binary. So on another row, or in another column, it is worth nothing. A null is left out, so that a later release can add a column, and the columns go in by their names, so that a release may list them in another order. Only a type of which Postgres sends back the bytes that it was given can be signed, and a test of each module refuses the others, such as a `JSONB` or a `TIMESTAMPTZ(3)`.

**What hangs on a row is signed with it, as a whole.** The signature of a role covers the ids of all its policies, and that of a person those of all their roles, groups and policies. So a row that somebody adds to a list, takes off it, or moves to another is noticed. People and service accounts had no row of their own in `access`: the table `access.principals` gives them one to sign. What is on a list whose row is not there was signed by nobody, so it does not count either, and whoever asks for such a row is told so.

**What is deleted is taken off every list first**, by the code, which signs the rows that had it. The text of `SignedList` has the order, in which nobody can get it meanwhile. A foreign key that takes it off by itself signs nothing, and everybody who had it would count no more. So a test of each module refuses such a key (`platform::testing::signed_tables_are_there`), unless the list says that the code comes first, as for the foreign keys that `access` had before its rows were signed.

**What does not check out is not used**, and an error in the log names the row, and holds nothing of it. The metric `crypto.refused` counts it, by table and reason. Such a row takes no other with it, whatever somebody wrote into it: the rest of what a query found is read.

- In `identity`, it counts as missing. The person signs in again, or asks for a new link.
- In `access`, the request is refused with an internal error, because what is missing may be a statement that denies something.

**Bento never signs what it has not checked.** A change locks the row, checks it with its lists, changes it, and signs what the code made of it, never what it reads back, all in one transaction. So an honest change does not sign what somebody else put there, and two people who change the same row at the same moment both succeed, one after the other. A change without a lock, in one statement, is made only while the row still has the signature that was read. New keys go by the same rule.

**A signature says that Bento wrote a row, and not that it is the one that a query looked for.** Someone who can do more than write rows can have a query give another one, as genuine as the right one: with an operator of their own, which finds any two names equal, and a `search_path` for the server's login that leads to it, or with a view in the table's place. So the code compares what it asked for with what the row holds and its signature covers: the id, the name, the hash of a token. `ModuleKeys::lock` does so by itself. That holds whatever a query went through. A `search_path` that the server sets for itself would not: it does nothing about a view, and behind a pooler Bento sets nothing that a session keeps ([ADR 0113](0113-size-each-database-pool-and-run-behind-a-pooler.md)).

**`APP_ENCRYPTION` says which rows count**, as it does for encrypted values:

| | Written | Counts when read |
| --- | --- | --- |
| `on`, the default | Signed | What a version in use signed, and nothing else |
| `both` | Signed, but for a row that did not check out before it was changed: that one stays without a signature | Every row |
| `off` | Without a signature | Every row, as before |

Whether a row without a signature counts is never read from the database. A start with `on` stops while a table on a list has a row that is not signed, or while somebody has something on a list and no row that signs it. What lies there from a release without signatures is signed once, by a command, after someone has looked at who is an admin.

**The passwords' hashes are encrypted instead**, each tied to its account. That does what a signature does, and makes a copy of the database useless for guessing passwords.

**A test in each of the two modules reads every column of its schema**, and fails for one that is neither signed nor encrypted, nor on a short list with the reason why nobody gains anything from changing it (`platform::testing::every_column_has_its_place`). So a new column is not forgotten. And a query for signed rows fails if it selects a column that nobody signed, unless the code names it as one (`OfSignedTable::UNSIGNED`): what it reads there may be from anybody.

## Consequences

- With `on`, whoever can only write to the database cannot give themselves, or anybody, a role, a policy, a session, a link or a password that counts. They can still delete, and break: a person whose list they change gets errors until it is repaired.
- **A signature does not say whether a row is still true.** One that was right once, and is put back later, is right again. So a former admin who kept the rows of that time gets in with them, as does someone who puts back the hash of an old password that they know, or takes themselves out of a group that denies them something by putting back the time before. A new key ends this, for all that was signed before: the module's key first, and then the root key. The list of admins in the settings ends it for admins.
- **What a copy of the database signs counts in the original**, since both have the same keys: a backup of production, say, that was restored for a test. Whoever can write to production's database, and is an admin in the copy, carries over the row that says so. The hash of a password that they set in the copy goes the same way. So such a copy gets keys of its own before anybody uses it: a root key, and then a new key for each module, with `bento keys rotate --all` and `bento keys relock`. The [guide](../guides/encrypt-sensitive-data.md#4-change-the-keys) has the steps.
- The role that everyone has without being given it is found by its name. Whoever deletes its row takes away what it denies, and what it allows. A `Deny` that must hold belongs in a role, group or policy that is given to somebody.
- **Nobody notices when all that somebody holds is deleted at once**, their row in `access.principals` with it: most people hold nothing, and have no such row. That takes away what the person may do, and also what a `Deny` forbade them. Whoever deletes can never add what someone may do. So where it matters, do not allow something, rather than allow it to all and deny it to some.
- A row grows by 36 bytes, and by an index on `key_version`. A request of an ordinary user checks about nine signatures over 3 KB, which takes some 15 millionths of a second.
- With `on`, each start reads the lists of `access.principals` once, to find what nobody signed. For a million entries that took a third of a second, measured on 2026-12-29 (UTC).
- **To add a column to a signed table takes two releases**: the first signs it and leaves it null, and the second fills it. The release before leaves out what it does not know, so its check of a row in which the column is filled fails. One that every row is to fill begins as one that may be null, without a `DEFAULT`. Once no process of the release before runs any more, the module's own code fills it, and signs each row: a migration signs nothing. One that is to go is first written null, then taken off the list, and dropped last. The text of `SignedTable` in `platform::crypto` has the steps.
- Correcting a role, a session or a link with SQL no longer works: the row then counts for nothing. The commands and the API do.
- Every other table is as open to whoever can write as it was. An order's amount says nothing about who someone is.
