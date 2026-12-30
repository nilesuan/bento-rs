# 0180. Encrypt what must not be readable, with a key for each module

- Status: accepted
- Date: 2026-12-29
- Amends [0010](0010-notifications-module.md): the outbox keeps an email's body encrypted until it is sent or given up on
- Amended by [0181](0181-change-the-keys-while-the-server-runs.md): a command and the workers go over the rows that a table has, so a key can be changed, and a column that holds readable values can be encrypted
- Amended by [0182](0182-count-only-the-rows-that-bento-signed-where-they-give-access.md): a module's key also signs the rows that say who someone is or what they may do
- Amended by [0184](0184-encrypt-personal-data-and-find-it-by-a-fingerprint.md): personal data is encrypted too, and a value that is encrypted can be looked for, and kept unique. With `both`, a readable value and an encrypted one in one row must be the same, and a trigger sees to it
- Amended by [0187](0187-leave-a-record-as-it-is-once-it-is-on-main.md): some of this text was added after this record was accepted, and 0187 names those parts

## Context

Some values have to be read back, so they cannot be stored as hashes. An email that waits to be sent is one: its body may hold a link that signs someone in, or sets their password. Until now that link stood readable in the database, and in each backup of it. More such values are coming: personal data ([#461](https://github.com/nilesuan/bento-rs/issues/461)), the hashes of passwords ([#462](https://github.com/nilesuan/bento-rs/issues/462)), and the secrets of features that are planned. [#211](https://github.com/nilesuan/bento-rs/issues/211) has the whole plan, and what the maintainer decided on 2026-12-26 (UTC): each module has a key of its own, on by default, which can be changed while Bento runs, and is kept in Postgres unless a project chooses S3.

A key beside the data that it protects is worth nothing, unless what opens the key is somewhere else.

Not taken:

- **One key from the settings for every value.** To change it, every value would have to be written again at once, or the old key kept for good. What one module leaks would open every other's.
- **Postgres's own `pgcrypto`.** The key would travel to the database with each statement, and be in its log as soon as somebody logs statements.
- **AES-256-GCM used directly.** With a random nonce, one key is good for 2^32 values. That is 16 months at 100 a second, and nothing would say when they are over.
- **A key per value, wrapped and stored beside it.** Each value would grow by a second ciphertext, for what a derived key gives without one.
- **Encrypting emails one release after the one that can open them.** It would have left their links readable for a release more. The setting `both`, which the change needs anyway, does the same within one.

## Decision

**What is encrypted is decided in code.** A module's Postgres code lists its encrypted columns (`EncryptedColumn`, in `platform::crypto`), and reads and writes them through its keys (`ModuleKeys`). The module's manifest names the list, and the framework hands the module its keys with its database (`Host::keys`). Nothing else knows: use cases and APIs see plain values. The first list is that of `notifications`: an email's body.

**Two kinds of key.** A module's key encrypts that module's values. It has numbered versions, each a random secret of 32 bytes in the module's own table, `<module>.data_keys`, and each row says in `key_version` which one encrypted it. The root key, `APP_ENCRYPTION_KEY`, locks those secrets, and nothing else. It is in the settings, and never in the database. Bento makes a module's first version by itself.

**How a value is stored.** As 24 random bytes, the encrypted value, and 16 bytes that prove it: [XAES-256-GCM](https://c2sp.org/XAES-256-GCM), which is AES-256-GCM with a key for each value, made from the module's and half of the random bytes. One key is good for 2^80 values. A secret is locked in the same way with the root key. Each key is used for one thing only: HKDF-SHA256 makes one for each use from the secret, and from the root key. The arithmetic is that of `aws-lc-rs`, which Bento's TLS uses already.

**Each value is tied to its place**: its table, column and row. Put anywhere else, it does not open. A list can tie a column to others of its row too. An email's body is tied to its recipient and its subject, so whoever changes the address in the database does not get somebody else's link. (Since [ADR 0184](0184-encrypt-personal-data-and-find-it-by-a-fingerprint.md) those are encrypted themselves, and the body is tied to what they say.) A module's secret is tied to its module, its version, and whether that version is still in use, so changing the table does not change any of them.

**`APP_ENCRYPTION` says how values are stored, and which ones count:**

| | Written | Counts when read |
| --- | --- | --- |
| `on`, the default | Encrypted | What a version in use encrypted, and nothing else |
| `both` | Encrypted, and readable as well in the column of the release before | Either. Where a row has both, they must be the same, which a trigger sees to when an instance of the release before changes the readable one ([ADR 0184](0184-encrypt-personal-data-and-find-it-by-a-fingerprint.md)) |
| `off` | Readable, under version 0 | The readable one, or the encrypted one where there is no other |

`both` is for the time between the other two, and between a release without encryption and this one. Each start with `both` or `off` logs a warning. Nothing goes over the rows that a table has already, so until something does (#461), a column can take the place of a readable one only for values that go by themselves, as an email's body does.

**A start stops where it would lose something**, with an error that names the setting and no value. That goes for each command that wires the modules, so for all but `migrate`, `migrations` and `routes`:

- without a root key, or with one of less than 32 bytes, or that has a comma in it, since it could not be listed in `APP_ENCRYPTION_PREVIOUS_KEYS` later;
- with a root key that does not open a version that is in use;
- with `on`, while a column on a list holds a value that is not encrypted. So a start that goes from `both` to `on` too early says so, and loses nothing. It cannot see a process of a release without encryption that still runs: the guide has the operator make sure that none does;
- while rows need a version that `data_keys` does not hold. Going on would hide that a key is lost, and a new version could take its number.

The settings alone show most of this, so a command that lacks the root key stops before it migrates. The release before may still serve from that database.

**Instances agree on the keys through the table.** Those that start at once each try to save version 1. One of them does, and all read it back. Each reads the versions again every minute, and at once when it meets one that it does not know. While it cannot read them, it goes on with those it has, until they are ten minutes old. A read within a transaction cannot: the failed statement has ended it.

**A value that does not open is an error, never an empty value.** The log says where the value was, and holds nothing of it. An email whose body, address or subject was changed is given up on, and its body is deleted. One that only does not count as things are is left as it is, and tried again: a readable one, which counts with `both`; and one whose version is missing, or locked with a root key that this instance lacks, as after a mistake in a change of the settings.

**An email whose text is encrypted alone is on a channel of its own**, `encrypted_email`. A release without encryption would find no text in its row, and send it without one, as it did in a trial where an upgrade went straight to `on`. But each release sends only what is on the channel `email`, and leaves the others to one that knows them. So such an upgrade, or a rollback, has an email wait instead. Once it is sent or given up on, the row is back on `email`, where the earlier release looks for what it has to erase. While it waits, that release does not find it: a worker of it that erases a deleted person leaves such an email of theirs, and this release sends it later. The guide has nobody deleted meanwhile.

## Consequences

- Someone who gets the database, or a backup of it, reads no waiting email's body. They still read its recipient and its subject. Whoever has the settings too, or the running server, reads it all.
- Someone who can change the database cannot have Bento send a text of theirs, nor one email's text to another address, unless `APP_ENCRYPTION` is `both` or `off`. They can still delete emails, or make themselves an admin (#462).
- **Breaking: every deployment needs a root key**, or `APP_ENCRYPTION=off`. One that upgrades goes through `both`: the [guide](../guides/encrypt-sensitive-data.md) has the steps. To go back to 0.4.0, `both` has to be set first, for as long as emails may wait: 0.4.0 does not send one that was written with `on`.
- **Whoever loses the root key loses what is encrypted**, for good. Today that is the emails that wait. A copy of it belongs apart from the backups of the database.
- Each value takes 40 bytes more. Nothing can search or sort by it.
- An encrypted column needs a table with an `id UUID PRIMARY KEY` and a `key_version`, which has an index, so that a start finds what it looks for without reading the table. One that takes a readable column's place needs an index of the rows whose readable column holds something, too, and a trigger that empties it where a release from before changes the readable one alone ([ADR 0184](0184-encrypt-personal-data-and-find-it-by-a-fingerprint.md)). Its module needs a `data_keys`. `platform::testing::encrypted_columns_are_there` checks all this in the module's Postgres tests.
- Changing a module's key, and the root key, while Bento runs is the next step of #211. The table and the rows are ready for it: a new version works beside the old one.
