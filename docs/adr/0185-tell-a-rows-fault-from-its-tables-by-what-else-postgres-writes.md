# 0185. Tell a row's fault from its table's by what else Postgres writes

- Status: accepted
- Date: 2026-12-29
- Amends [0181](0181-change-the-keys-while-the-server-runs.md): what no row is to blame for ends the table that it is about, and not the run
- Amended by [0220](0220-keep-each-tenants-rows-apart.md): once tenants are on, keys are changed by a login that Bento's own row policies bind, for every tenant at once, and the start refuses any other policy that could hide rows from it

## Context

`bento keys rotate`, and the workers each minute, write a module's rows anew after a change of its key. A row that Postgres does not write is to be left out and named, so that it holds up no other, and what no row is to blame for, such as a right that the login lacks, is not to name each row in turn ([ADR 0181](0181-change-the-keys-while-the-server-runs.md)). Which of the two it was, the code went by Postgres's error code, and by whether each row that was tried got the same one. Neither says:

- **A trigger chooses its code.** One that raised `object_not_in_prerequisite_state` for one closed account looked like a server in trouble. Each run of the workers ended there: no table after that one was gone over, and no version was retired.
- **Rows that are refused each time are all that is left in the end**, and each gets the same code. A check with a cast to `regconfig` gives 42704, of the same class as a column that is not there.
- **Three rows that take too long**, where they are the first of a batch, look like a slow database.
- **The context of an error**, which was to tell a trigger's from the statement's, is there for every error once `log_parameter_max_length_on_error` is set.

Some rows get no code at all, and the run took them for done. A trigger that returns the old row leaves it on the old version, which was retired an hour later. One that changes another column has a value that is tied to it open no more, or the signature not fit. And a row policy hides rows from the login altogether.

## Decision

**What else can be written tells.** Where Postgres does not write a batch:

1. It gets the same statements for no row at all. If it refuses those, something is wrong with the table, whichever row it is: a right, a lock, a database that is read-only. The table is given up, with Postgres's own message, which has no row to quote. Only where a function failed, or a value did not fit its type, is the code told alone, since the message may quote what was read there: Postgres's own log has it.
2. Otherwise each half of the batch gets a transaction of its own, and so on. A row that is not written alone either is left out, whatever the code, and named with the code and the constraint. Postgres's message is told nowhere, since it may quote the row.
3. A row may also be refused for what every other row may meet: for want of time, with a code of the server's, as for a full disk, or for a right that the login lacks and that shows only once there is a row, as for a function that a check calls. After four such rows, with none written in between, the table is given up, since each try may take five seconds. A code that a function has raised by itself is no such thing. Each run tries the rows of a batch in another order, so that the same few do not come before all others each time.

**What was written is read again**, before its transaction ends, and once every trigger is done: none may wait for that end (`SET CONSTRAINTS ALL IMMEDIATE`). A row counts as written only if it is on the new version, holds the values or the signature that it was given, and still holds what these are tied to or cover. If not, it is undone, and left out like one that is refused. A `RETURNING` would not do: it does not see what a trigger does after the update.

**Where a row policy binds the login, Postgres refuses** (`row_security = off`), and the table is given up. Nobody could tell what the policy hides, so keys are changed by a login that none binds.

**What is wrong with a table ends that table alone.** The others are gone over, and versions that no row needs are retired, though not one that a table which cannot be read may still need. The error in the end names each table and what is wrong with it. Only a connection that broke, or something that is wrong with the module's key, ends the run at once.

**Who gets no row while `APP_ENCRYPTION` is `both`** is named in the same way, for a table whose rows hold only their lists: `on` would not start for them.

## Consequences

- A row that stays refused is tried again in each run, and costs that. It fails none, and holds up nothing but the version that it needs.
- Five rows or more that each take too long, and that are all that is left to write in their table, still look like a slow database. Each run ends with that error then, with four of them named. Everything else is done all the same. Where others are left among them, a run may end before their turn comes, and a later one writes them.
- Only where such rows fill a whole batch, of 500 or of some 8 MiB, and come first in their table, are those after them not tried until somebody has put that right.
- Where a row policy binds the login on a table that the key encrypts or signs, instances still run, and read and write with the key. Only a change of the key does not get over that table, and the workers say so in the log. So it is where one binds the login on a table that a trigger of that one writes to or reads, such as one that keeps an audit: the setting holds for the trigger too, and Postgres refuses each row that fires it.
- A row that is as it should be may be left out, where somebody has locked it, or its table, for longer than five seconds. The next run takes it.
- An operator who has a right to grant sees every table that needs it at once.

Not taken:

- **A longer list of codes.** Whoever writes a trigger chooses from all of them.
- **Remembering between two runs which rows were refused.** It would spare the tries, and a row that somebody has corrected would wait for it to be forgotten.
