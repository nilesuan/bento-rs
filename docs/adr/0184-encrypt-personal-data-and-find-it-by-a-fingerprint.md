# 0184. Encrypt the personal data that modules keep, and find a row by a fingerprint of its value

- Status: accepted
- Date: 2026-12-29
- Amends [0180](0180-encrypt-what-must-not-be-readable-with-a-key-for-each-module.md): personal data is encrypted too, and a value that is encrypted can be looked for, and kept unique. With `both`, a readable value and an encrypted one in one row must be the same, and a trigger sees to it

## Context

The text of an email that waits is encrypted ([ADR 0180](0180-encrypt-what-must-not-be-readable-with-a-key-for-each-module.md)). Whoever copies the database, or a backup of it, still reads everyone's name and address, what was written to them about, and what their files are called. [#461](https://github.com/nilesuan/bento-rs/issues/461) asks to encrypt these as well, in a way that people who use the API do not notice.

People sign in with their address, and one address may have one account. Encrypted, it looks different each time, so Postgres can neither find it nor keep it unique. Both have to go on working while the module's key changes ([ADR 0181](0181-change-the-keys-while-the-server-runs.md)), as rows of the old version stand beside rows of the new one. This was tried outside Bento on 2026-12-26 (UTC): three instances signed up the same 3,000 addresses at the same moments, while the key changed some fifty times a second. With no more than a unique index on a code of the address, 4,308 second accounts were made, and 671 of 16,033 looks for a known address did not find it.

Not taken:

- **Encrypting an address the same way each time**, so that Postgres can compare it. That needs a second cipher, and has the same trouble with a new key. Ruby on Rails does it, and [cannot change the key](https://guides.rubyonrails.org/active_record_encryption.html) of such values.
- **A hash of the address, made without a key.** One core makes eight million a second. So whoever has a copy of the database checks a list of a billion addresses against it within minutes.
- **A key for these codes that never changes.** The two rules below would not be needed. But once it had leaked, every later copy of the database could be checked against such a list as well.
- **No sign-ups while the key changes.** The larger a table is, the longer it takes to go over every row.
- **Encrypted beside readable for one release, and encrypted alone from the next**, as #461 proposed. The setting `both` does the same within one release, as it does for emails, so nobody's address stays readable for longer than a deployment takes. The maintainer can still choose this other way until the first release with it is made.

## Decision

**These are encrypted, each with the key of its module:**

| Module | Encrypted | Stays readable |
| --- | --- | --- |
| `users` | A person's address and name | The id, and when the account was made |
| `notifications` | An email's recipient, subject and text, and what the mail server answered, which can quote the address | The account's id, status, tries and times |
| `files` | A file's name, and its description once it has one (#463) | The owner's id, type, size, name in storage and time |
| `jobs` | What a job carries, and why it failed, in Postgres, SQS and RabbitMQ | Its kind, tries and times |
| `identity` | Nothing for this. The hashes of passwords are, for another reason ([ADR 0182](0182-count-only-the-rows-that-bento-signed-where-they-give-access.md)) | A person's id at an identity provider, and the name of an app that they let in, which is the app's |
| `access`, `features`, `orders`, `audit` | Nothing | Ids, amounts, and names that admins chose |

A project's own modules list what they keep about people. What is inside a file is the bucket's to encrypt.

**A value is tied to what decides who gets it**, as ADR 0180 has it for an email's text: a file's name to its owner and its name in storage, and what a job carries to the job's kind. So a file that somebody gave to themselves in the database is not served, and no job turns into one that deletes a person. What is encrypted in the same row needs no tie: it opens in no other row, and only the module's key can make one. So an email's text is no longer tied to its recipient and its subject. A start refuses a list with such a tie, since the text would not open once a new key has written the others anew.

**`APP_ENCRYPTION` goes for all of these as it does for emails**, from the first release that has them:

- with `on`, the default, the readable columns are empty, and only what is encrypted counts;
- with `both`, for the rollout and for the way back to the release before, both are filled, and either counts. Where a row has both, they must be the same, or the row does not count;
- with `off`, everything is readable, as before.

A message in SQS or RabbitMQ has no columns. With `both` it holds what its job carries in both forms, since a release before this one passes over a field that it does not know. The readable columns stay in the tables until a later release takes them away: a migration runs while the release that needs them may still serve.

**A trigger empties the encrypted value where a release from before changes the readable one.** That release knows only the readable column. It writes a new address there, or empties the text of an email that it has sent. What is encrypted beside it is then of the value before, which would be back once only encrypted ones count. So the migration that puts an encrypted column in the place of a readable one makes a trigger on the table: where an `UPDATE` changes the readable value and not the encrypted one, the encrypted one goes, its fingerprint with it, and `key_version` once nothing in the row needs it. What this release writes is encrypted anew each time, so the trigger lets it be. `platform::testing::encrypted_columns_are_there` tries this on a copy of the table, so a module without one fails its tests.

So Bento never leaves two values that differ, and neither counts where they do: whoever can write to the database could keep the trigger from running, and put an address of their own beside somebody's. Had the readable one counted first, as ADR 0180 had it, nothing would have shown.

**A fingerprint stands beside a value that rows are found by.** It is a code that only the module's key can make: HMAC-SHA256, with a key that HKDF makes for this one use, over the table, the column and the value. One value has one fingerprint in a column, for as long as the key stays the same. What counts as the same value is what did before: an address of `users` to the letter, since the domain brings it into lower case, and the recipient of an email in any letter case. With `off` there is no fingerprint.

**A fingerprint is an index, and proves nothing.** Whoever can write to the database could copy the one of their own address to an admin's row, and sign in as that admin. So a row is found only if its value opens and is the one that was looked for. One that is left out for this is named in the log, and counted.

**Two rules make it no matter that the key changes:**

1. Whoever writes a unique value first takes a lock on it, then looks whether another row has it, and then writes, all in one transaction. The lock is on a number from the fingerprint, under each version of the key whose rows count. Two that write the same value have at least one of those versions in common, whichever is the newest that each has heard of. So the second waits, and then sees the first one's row.
2. Whoever looks for a value reads in the same statement which version of the key is the newest. One who does not know that version loads it, and looks again.

A unique index on the fingerprint is the second guard. It sees nothing between two versions, so it does not take the place of either rule.

**No module writes any of this itself.** `ModuleKeys::find` gives the ids of the rows that hold a value. `ModuleKeys::claim` gives the only thing that a unique value can be written with. Both rules are in them. The trial above, made smaller, is a test of `platform` now, which fails without either.

**A change of the key makes the fingerprints anew with the values.** A wrong one is put right, and its row named in the log. A start stops while a row holds a value with no fingerprint to find it by. `bento keys check` ([ADR 0182](0182-count-only-the-rows-that-bento-signed-where-they-give-access.md)) names a row where one is missing, is that of another value, or stands beside no value at all.

**A person whose row does not open is nobody, until it is put right.** Something other than the server has written there. In `users`:

- By an address, as at sign-in, they are not found, whatever in the row does not open. So whoever puts an address of their own on an admin's account cannot ask for a new password by it. And an error would tell whoever asks for a new password that somebody has the address ([ADR 0146](0146-do-the-same-for-every-address-that-asks-for-a-password-reset.md)). The log names the row. Signing up with the address says that it is taken, as ever, but only until the module's key changes: from then on, nothing shows that an address which does not open is the one that somebody signs up with. So operators put such a row right before they change the key.
- By their id, the answer is an internal error, never that there is no such person, since others would go by that. So it is, by an address too, where the database gives the row of somebody else than the one it was asked for ([ADR 0182](0182-count-only-the-rows-that-bento-signed-where-they-give-access.md)).
- A list leaves them out, reads somebody else in their place, and names the row in the log. So one broken row does not keep admins from everyone else.
- An admin can delete them all the same. That only takes away, and otherwise a row that was never anybody's account would stay for good. The job that erases the rest goes by the id. For what a module keeps under the address alone, it carries that too, or, where it does not open, one that nobody has.

**Two commands take the place of SQL.** `bento users find` prints whose account has an address, or the address and the name of an account. `bento users correct` gives an account another address or name, checked as at sign-up. Both read the address and the name from standard input, since arguments stay in the shell's history, and every user of the machine can list them. A correction is recorded as `users:CorrectUser`, which says neither what was there before nor what is there now. No API offers it.

- **What goes by the person's id stays**: their password, their roles, their sessions, whether their address is confirmed, and the links in emails that they were sent. `identity` keeps nothing by address. So after a correction the person asks for a new password at the new address. That ends every session, and the links to set a password that the old address got. The runbook says so, and the command prints it.
- **It puts a broken row right too**: the address first, and then the name. The two are written together, so a name cannot be corrected while the address beside it does not open. An address can be corrected whatever has become of the name, also where somebody changed the row's `key_version`. The command then says if the name does not open either, since the person cannot sign in until it does.
- **Neither an id nor a broken row says whose the account is.** Whoever can read the database knows every id. Whoever can write there can break an admin's row, put an address of their own in it, and have an operator put it right for them. No command can tell. So the [runbook](../product/runbook.md#rb-12-find-someone-or-correct-their-address-or-name) has the operator take the address from a backup, where only the server can have written what opens for that id, or else from a person whom they know, and never from the row.
- **It takes the fingerprint of the address off a row that does not hold it.** Such a row is nobody's, but the unique index refuses the address to its owner while it is there: where somebody has swapped the rows of two people, or copied one. The operator has made sure whose the address is. Somebody who signs up has not, so they go on hearing that it is taken.
- **It refuses the id of a service account.** What somebody may do goes by their id alone, and Bento gives no person the id of a program. So whoever added an account under one is after what the program may do. `users` asks `identity`, through a port of its own, what there is of a service account with the id. One that counts, only the server makes: that is refused for good. A row that does not count, or a record that one was made, may be what is left of a program. But whoever can write to the database can as well add either about a person, to have an operator take them for a program, and delete them. So this is refused until the operator says `--is-a-person`. The runbook has them say so only once the id is left nothing that a program may do, or what counts shows whose it is. Nothing else that an attacked database holds shows that, and neither does the word of whoever asks.
- **A user is not deleted where that would take from a program what it may do**, since the erasure goes by the id: while any row of a service account has the id, counting or not, and, where the user's address does not open, while a record says that one was made. Whoever added the user can change or delete the program's row. An operator takes the user's row out alone, where only what the server wrote has counted all along. Otherwise they leave the id nothing, keep the user, who may be a person, and make the program's account anew. The other way round, `identity` deletes a service account that somebody added under the id of a user without what that user holds ([ADR 0182](0182-count-only-the-rows-that-bento-signed-where-they-give-access.md)), and asks only whether the user's row is there. So of two broken rows under one id, neither keeps the other from being deleted.
- **A row that has a readable value and no encrypted one stops it**, as it stops every start with `on`, since such a row is what a release before leaves. So where somebody has put one there, an operator takes it out with SQL first, and then corrects the row. The runbook has the statement. It leaves alone a readable value that has an encrypted one beside it, which the trigger would take away too.

## Consequences

- Whoever has a copy of the database learns nobody's name or address, no subject and no file's name. They see how long each of them is, and which emails went to the same address. They cannot check a guess. Somebody who can read the database while it runs, and uses the API at the same time, can: an email that they have sent to an address shows its fingerprint.
- Whoever can write to the database can still keep a person from being found, by taking the fingerprint off their row, as they can by deleting the row. `bento keys check` names the row, and the next change of the key puts the fingerprint back.
- **Searching for a part of a name or an address, and sorting by them, is no longer possible.** Nothing in Bento did. #227 plans to search the names of files, and can open those of one person in the server.
- **Reading and correcting these with SQL is no longer possible.** Commands take the place of the statements that operators were told to run.
- **Without the root key, nobody can sign in any more.** Until now, only the emails that waited were lost with it. [The guide](../guides/encrypt-sensitive-data.md#1-set-the-root-key) says what is left, and what to do. Where the setting was `on`, its steps keep the accounts by their ids alone. The modules that let people in, that say what each may do, and that do something for them later begin again, as in a new project. The server leaves nothing readable there, so somebody put it beside what is encrypted, where nothing showed of it, and it would be what counts once the rest is gone: an address of their own on an admin's account, or the hash of a password that they know. The same steps are for a database that somebody wrote in while the setting was `both` or `off`, and that has no backup from before: an operator who goes through the rows by hand, to tell theirs from the server's, is told what whoever wrote there chose. Tests run the statements, as they stand there, on such databases, and on one of `both` whose root key was lost, where what counted was readable, and stays.
- Whoever can run commands can give an account an address of their own, and so get into it, as they could with SQL. So can whoever talks an operator into it. Now there is a record of it.
- Where an admin deletes a person whose address does not open, what a module keeps under the address alone stays. In Bento's own, that is an email about no account, until the outbox deletes it by its age.
- A look by a value takes one more statement than before, since it gives ids. `users` runs the second one for an address that nobody has, too, and `identity` looks for a credential of nobody's: the same statements run whoever is asked for. A write of a unique value takes a transaction, with two more statements. A fingerprint takes 32 bytes, and an index.
- Each row of `users.users` has an address and a name, encrypted or readable: a check of the table takes the place of `NOT NULL`. So nobody empties a readable address with SQL, and has the trigger take the encrypted one with it.
- A table can have one unique column that is encrypted. A write of any encrypted column of its row claims the value, also where the value stays as it was, since all of them are written together.
- A readable value that somebody writes with SQL takes the encrypted one away, whatever `APP_ENCRYPTION` is. With `both` or `off` the new one counts, as in every release before, and frees the old one at once. With `on` the row counts no more, and stops the next start, until it is [put right](../product/runbook.md#rb-12-find-someone-or-correct-their-address-or-name).
- A value that rows are found by has to be short, since `both` and `off` have it in an index of Postgres's, which takes some 2,700 bytes. An address and a name are.
- A column that gets a fingerprint later than it was encrypted needs a pass over its rows, `bento keys rotate --all`, before a start goes on. So does going forward again after a way back to a release that encrypts it and knows of no fingerprint.
