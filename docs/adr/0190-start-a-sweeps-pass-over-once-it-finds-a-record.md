# 0190. Start a sweep's pass over once it finds a record, rather than stop it, and keep the sweep's feature

- Status: accepted
- Date: 2026-12-29
- Amends [0164](0164-sweep-the-contents-that-no-file-record-names.md): a pass that finds its first record after pages of unused contents starts over from the first key, where it stopped at 1,000 unused contents and no record; and the feature `files:SweepUnusedContent` stays once it is on for everyone

## Context

A pass of the daily sweep of the contents that no file record names removes nothing until it has found a record for a content that it listed ([ADR 0164](0164-sweep-the-contents-that-no-file-record-names.md)): a files database that is not the store's, such as a new one or another deployment's, names none of its contents, and every content would look unused. ADR 0164 also stops a pass once it has counted 1,000 unused contents and found no record, and warns.

That stop fails where the sweep is needed most. A file's key is its id, a UUIDv7, which sorts by when it was made, and a pass lists keys in the order of their bytes, so the oldest contents come first. Contents left by files that are long gone, as when the store was down while a project deleted its oldest files, come before every record. A thousand of them stop each day's pass before it reaches a record, so the sweep never removes anything, though the database is the store's.

And rule 15 has a feature deleted with its checks once it is on for everyone, unless it stays to stop a part of the server at once ([AGENTS.md](../../AGENTS.md#rules)). ADR 0164 has an admin turn this one off before the files database is restored from a backup, which needs the flag to be there.

Not taken:

- **A larger count before the stop.** Enough old leftovers pass any count.
- **Removing the unused contents of the pages before the first record without listing them again**, by carrying their keys in the next page's payload: a payload as large as the leftovers, which a job's payload is not for.
- **Asking the database first whether it has any record.** Another deployment's database has records, but names none of this store's contents, which the safeguard as it stands catches.

## Decision

- **A pass removes nothing until it has found a record**, as ADR 0164 decided: until then its pages only count. It no longer stops at 1,000 unused contents.
- **The page that finds the first record starts the pass over from the first key**, with its counts set to nothing, if the pages before it counted unused contents and the feature is on, so that the pass removes those too. Where they counted none, the pass goes on from that page.
- **The next page is unique by the date, whether the pass has found a record, and its cursor** ([ADR 0086](0086-let-a-job-be-unique-by-a-key.md)), where ADR 0164 had the date and the cursor: a pass that starts over goes through the same cursors again, with jobs of its own.
- **A pass that ends with unused contents and no record found warns**, as ADR 0164 decided.
- **The feature `files:SweepUnusedContent` stays once it is on for everyone**, and says so where it is declared: it is how an admin stops the removals at once, as before a restore, and lets them go on, without a restart.

## Consequences

- Contents that sort before every record no longer keep a pass from removing anything.
- **A pass that starts over lists the pages before its first record twice**, and asks the database about them twice: a day's pass costs one listing of the store more, at most.
- **A store whose files have all been deleted keeps what their removals left.** No record is left for a pass to find, so each day's pass removes nothing and warns, until a file is uploaded, or someone removes those contents by hand. The runbook says so.
- A pass over a database that names none of the store's contents still removes nothing, and warns each day.
