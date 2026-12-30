# 0181. Change a module's key, and the root key, while the server runs

- Status: accepted
- Date: 2026-12-29
- Amends [0180](0180-encrypt-what-must-not-be-readable-with-a-key-for-each-module.md): a command and the workers go over the rows that a table has, so a key can be changed, and a column that holds readable values can be encrypted
- Amends [0182](0182-count-only-the-rows-that-bento-signed-where-they-give-access.md): the same command signs the rows that were there before
- Amends [0047](0047-one-list-of-every-modules-changes.md): the one list of changes also has the new versions of the modules' keys
- Amended by [0184](0184-encrypt-personal-data-and-find-it-by-a-fingerprint.md): with `both`, a row whose readable value and encrypted one are not the same does not count, so the command leaves it, and names it. A retired version still opens a message in SQS or RabbitMQ. A change of the key makes the fingerprints anew, and `bento keys check` names those that are missing or wrong
- Amended by [0185](0185-tell-a-rows-fault-from-its-tables-by-what-else-postgres-writes.md): what no row is to blame for ends the table that it is about, and not the run
- Amended by [0187](0187-leave-a-record-as-it-is-once-it-is-on-main.md): some of this text was added after this record was accepted, and 0187 names those parts

## Context

Each module has a key of its own, in numbered versions, and each row says which version encrypted or signed it ([ADR 0180](0180-encrypt-what-must-not-be-readable-with-a-key-for-each-module.md)). Nothing made a second version yet. A key that somebody has read has to be changed at once, and without stopping the server. So has the root key, which locks the others. [#211](https://github.com/nilesuan/bento-rs/issues/211) asks for both, on demand.

A new version alone changes little: the rows stay as the old one left them. Something has to go over them, while instances read and write the same rows, and while some of those have not heard of the new version yet.

Not taken:

- **A lock that lets one process at a time go over the rows.** Whoever holds it can hang, and everybody else waits for it.
- **A job in the queue.** A job has a minute, and a payload that says how far it has got. The rows say that themselves: an index finds those that are on an old version.
- **Retiring a version as soon as the command has found no row on it.** An instance that has not heard of the new one still writes with it.
- **Deleting a version that no row needs.** Rows that somebody puts back from an older copy would look like rows whose key was lost, and stop every start.
- **A new key for every module each month, by itself.** The maintainer asked for a change on demand. A scheduler can run the command.
- **Having the workers look for rows that do not count.** Every instance would read every table whole, again and again, and an error in a log still needs somebody who looks for it. A command runs when a project wants it, on one machine, and its exit code tells.

## Decision

**`bento keys rotate <module>`, or `--all`, makes a new version**, which encrypts and signs from then on, and goes over every row that an older one encrypted or signed. Each instance hears of it within a minute. Until then it writes with the version before, which stays in use, so nothing that anybody wrote stops counting.

**The rows are written anew in small steps.** One transaction takes up to 500 rows, or some 8 MiB, and passes over the rows that somebody else holds. Between two of them the database rests for as long as the last one took, a second at most. There is no lock on the whole, so two can go over the same table, and what one that was cut off has left, the workers do: each row says whether it is done. At the end the command waits, for some minutes at most, for the rows that it passed over, and names those that it did not get. Where Postgres does not write all of a batch, for a check, a trigger or want of time, each half of it gets a transaction of its own, and so on. Only a row that is not written alone either is left out, with Postgres's code and the constraint, and holds up no other. What no row is to blame for, such as a right that the login lacks, ends the run instead.

**Only what counts is written anew:**

| `APP_ENCRYPTION` | The command | The workers |
| --- | --- | --- |
| `on` | Encrypts what opens, and signs what checks out. It leaves the rest as it is, names each row and why, and ends with an error | The same, each minute, with an error in the log |
| `both` | Encrypts and signs every row as it is, whoever wrote it, since every row counts there. So somebody looks at the rows first | Only what a version of the key encrypted or signed |
| `off` | Makes every value readable, and takes the signatures away | Nothing |

So a row that somebody forged is never signed by a new key. A table that has rows already comes to `on` through `both`, and then the command. With `on`, both of them also empty the readable columns that `both` had filled, but for one that holds another text than the encrypted column beside it: a process of an earlier release has changed it since, so it is named and kept. An email moves to the channel of the form that it is in then ([ADR 0180](0180-encrypt-what-must-not-be-readable-with-a-key-for-each-module.md)), so that an earlier release sends those whose text it can read, and no other.

**The workers finish what the command cannot**: the rows that instances write with the old version once it has been there. When there is nothing to do, an index says so at once.

**The tables of a newer release are left to it.** A row has one version for all that is encrypted in it. A program that does not know one of the columns would give the row a new version, and leave that column's value to the old one: the value would be lost. So before the command makes a version, and in each transaction that writes rows anew or retires a version, the program looks for a migration in the module's history that it does not have itself. If there is one, the command stops and says so, and the workers rest. This rests on a rule: a column or a table comes onto a module's list in the release whose migration makes it. It does not cover an older process that still runs, and changes such a row itself. So a key is changed once every process runs the same release, which the guide says. Instances that connect as a role of their own ([ADR 0105](0105-keep-the-servers-login-from-turning-off-the-refusal-with-a-migration-role.md)) must be able to read the histories, though not to change them.

**A version is retired once no row has needed it for an hour.** From then on nothing that uses it counts with `on`, since somebody must have put it back. That is one hour by the database's clock, and one that the same instance has watched by its own, so neither a clock that jumps nor a date that somebody changed makes it shorter. It is long enough, because whoever writes with a version stops half an hour after it last read which one is the newest, and the next time that it reads, it finds the newer one. A process whose settings lack the root key that locks that one finds it too. It writes nothing from then on, rather than go on with the version before, and its error names the version. What it can open, it still reads. The version stays in the table, locked: with `both` or `off`, it still opens what it encrypted. The newest is never retired.

**`bento keys relock` locks every version with `APP_ENCRYPTION_KEY`**, those that are retired too, where a key of `APP_ENCRYPTION_PREVIOUS_KEYS` locked it before. It writes no row of data. A new root key takes four steps: tell every instance of it, make it the current one, lock the versions anew, and take the old one away. A start logs which of the previous keys are still needed.

**`bento keys list` shows each version**: how it stands, how many rows are on it, when it was made, and which root key locks it. It works where a start stops because of a row, or of a version that no key opens. A version opens only under the number that it was made with: where somebody has written another into the table, the command says as which it opens. None of the commands migrates, and none needs the job queue or the identity provider.

**`bento keys check`, for all modules or for one, names every row that does not count**, before a request finds it: by its table, its id and the reason, up to 1,000 a module, and the number of the others. It also names whoever has something on a list, but no row that signs it (ADR 0182). It ends with exit code 1 if there is one, so a scheduler can run it, and tell somebody when it fails.

- **It changes nothing, and holds up nobody.** It takes no lock, and reads up to 500 rows at a time, fewer where Postgres takes too long for so many, with a rest between two reads, as `rotate` does. A login that may only read is enough.
- **It looks twice before it names a row.** The row may have moved to a new version between two reads, and that is no finding.
- **With `both` or `off`, a row that nothing encrypted or signed is counted, and is no finding**, since it counts there. What was encrypted or signed, and is not as it was, is named all the same: something else has written it.
- **Where it could not tell, it fails, and names no row**: without the root key of a version in use, or once a newer release has changed the tables. Every row would look broken. It also fails where the database gives it a row that it did not ask for, which could stand in for one that does not count ([ADR 0182](0182-count-only-the-rows-that-bento-signed-where-they-give-access.md)). One module that fails holds up no other.

**Each new version is a change that admins read**, in the one list of changes: `<module>:MakeKey`, on `urn:bento::<module>:key/<version>`, by the system. It is saved in the transaction that makes the version, and holds nothing of the key. So each module that encrypts or signs needs a table `<module>.changes`, and a start stops where there is none. `notifications` has one now. For a module that offers no records of changes itself, the framework puts these in the list, and nothing else that its table holds: what a module does not offer, such as identity's records behind an identity provider, stays with the module.

## Consequences

- After a leak of a module's key, `rotate` makes it useless for the database as it is from then on. After a leak of the root key, `relock` and `rotate --all` do. A copy that somebody took before still opens with what they have.
- A row that was right once, and is put back later, stops counting when its version is retired, an hour or more after the key was changed. Whoever kept the version's own row in `data_keys` from before can put that back as well. A new root key, once the version is retired, ends this too. So a former admin who kept old rows is shut out by both (ADR 0182). One who put them back before the change is not: a row that checks out gets the new version, whatever it says. So look at what the rows say first.
- Each change writes every encrypted or signed row once. A table grows by as much, until Postgres has cleaned up.
- A row that is left out keeps its version in use for as long as one of its values opens. The command names it, and `keys list` counts it.
- What holds a key to write with for more than half an hour, such as a long import, gets an error, and has to ask for the key again. A transaction that wrote rows with it has to end within the hour: what it saves later may be on a version that was retired meanwhile, and then does not count.
- **Breaking for a module that encrypts or signs**: it needs the table of changes. No released version has such a module.
