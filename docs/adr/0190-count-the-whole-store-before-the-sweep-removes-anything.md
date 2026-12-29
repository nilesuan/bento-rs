# 0190. Count the whole store before the sweep removes anything, and remove only where the files database names at least as many of its contents as it does not

- Status: accepted
- Date: 2026-12-29
- Amends [0164](0164-sweep-the-contents-that-no-file-record-names.md): each day's pass counts the whole store first, and a second pass removes, no more than the count found, only where the files database names at least as many of the store's contents as it does not. ADR 0164 removed as it went, once the pass had found a record, and stopped at 1,000 unused contents with no record. The feature `files:SweepUnusedContent` stays once it is on for everyone
- Amended by [0171](0171-keep-the-flag-of-an-optional-part.md): the feature `files:SweepUnusedContent` takes no rollout but to everyone, and a page that cannot tell whether it is on is tried again, where it went on and removed nothing

## Context

The daily sweep of the contents that no file record names must not remove what a files database that is not the store's fails to name, such as a new database, or another deployment's ([ADR 0164](0164-sweep-the-contents-that-no-file-record-names.md)). ADR 0164's safeguard removes nothing until a pass has found a record for a content that it listed, and stops a pass that has counted 1,000 unused contents and found no record.

A pass lists keys in the order of their bytes, and a file's key is its id, a UUIDv7, which sorts by when it was made: the oldest contents come first. So that safeguard fails both ways:

- **It removes nothing where it should.** Contents left by files long gone, as when the store was down while a project deleted its oldest files, come before every record. A thousand of them stop each day's pass before it reaches one.
- **It removes everything where it should not.** Through a new database, one upload makes a record, which comes after all of the store's older contents. Without the stop, that record lets the pass remove them all. With it, only a store with 1,000 older contents is safe.

What tells a database that is the store's from one that is not is how many of the store's contents it names. One that is the store's names most of them, with a few left behind by failures. One that is new, or another deployment's, names few or none. Telling the two apart takes a count of the whole store.

Rule 15 has a feature deleted with its checks once it is on for everyone, unless it stays to stop a part of the server at once ([AGENTS.md](../../AGENTS.md#rules)). ADR 0164 has an admin turn this one off before the files database is restored from a backup, which needs the flag to be there.

Not taken:

- **Starting the pass over once it finds its first record**, which this decision's first draft chose: one upload through a database that is not the store's let the pass remove every older content.
- **A larger count before the stop.** Enough old leftovers pass any count, and a new database passes once its first upload follows fewer contents than the count.
- **Counting a record only once its content is older than the grace period**: it delays the removal of every older content by a day.
- **Carrying the keys to remove from the count to the removal**, to list the store once: a payload as large as what it removes.
- **A setting for the share** of unused contents to allow: ADR 0164 has no settings for the sweep, and a deployment whose leftovers outnumber its files is rare.

## Decision

- **A pass counts the whole store first, and removes nothing while it counts.** Its pages count each content as ADR 0164 says: not a file's, used, young or unused. It logs its count once it has gone through the store.
- **It removes only where the files database names at least as many of the store's contents as it does not**: where the count found no more unused contents than used ones. Where it found more, it warns, and nothing is removed that day.
- **Where the count found unused contents, and the feature is on for the system, a second pass goes through the store from its first key, and removes the unused ones.** It removes 100 at most for each page, as ADR 0164 says, and no more in all than the count found. It asks for the feature at each page, and logs what it removed once it has gone through the store.
- **The next page of either pass is unique by the date, the pass, and the page's cursor**, where ADR 0164 had the date and the cursor ([ADR 0086](0086-let-a-job-be-unique-by-a-key.md)).
- **The feature `files:SweepUnusedContent` stays once it is on for everyone**, and says so where it is declared: it is how an admin stops the removals at once, as before a restore, and lets them go on, without a restart.

## Consequences

- Old leftovers that sort before every record no longer keep a pass from removing anything, and one upload through a database that is not the store's no longer lets it remove everything.
- **A deployment that runs on a database that is not its store's** removes nothing, and warns each day, while that database names fewer of the store's contents than it does not. If it runs that way until its uploads outnumber the contents that the database does not name, the sweep removes those. By then, each day's warning will have said so, and every file that the database does not name will have been missing from the API all along. The runbook has the feature turned off before a change of the database or the store.
- **A deployment whose leftovers outnumber its files**, as where most of its files went while its store failed, removes nothing either, and warns each day. The runbook says how to remove them by hand. So does a store whose files have all been deleted.
- **Costs:** on a day whose count finds unused contents, and with the feature on, the store is listed twice, and the database asked twice about each of its contents.
- **The removal asks the database again about each content, and removes no more than the count found.** So a database that changed between the two passes, as by a deploy that changes `FILES_DATABASE_URL`, removes no more than that. A page that removes some contents and then fails is tried again without counting them, so each such try may remove up to 99 more than the count found.
