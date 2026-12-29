# 0164. Sweep the contents that no file record names, once a day, a page at a time, behind a feature

- Status: accepted
- Date: 2026-12-29
- Amends [0011](0011-file-storage.md), [0039](0039-delete-rows-past-their-retention-period.md) and [0042](0042-erase-a-user-in-every-module.md): the blob store lists what it holds, and a daily sweep removes, once an admin turns it on, the contents that no file record names, a day after they were stored
- Amended by [0170](0170-turn-apis-and-modules-on-with-switches.md): while the files module is off, no pass is queued, and one that was queued before only counts
- Amended by [0171](0171-keep-the-flag-of-an-optional-part.md): the feature `files:SweepUnusedContent` takes no rollout but to everyone, and a page that cannot tell whether it is on is tried again, where it went on and removed nothing
- Amended by [0190](0190-count-the-whole-store-before-the-sweep-removes-anything.md): a pass counts the whole store first, and a second pass removes, no more than the count found, only where the files database names at least as many of the store's contents as it does not, where this record removed as it went once a pass had found a record, and stopped at 1,000 unused contents with no record. The feature stays once it is on for everyone

## Context

A file is a record in `files.files` and a content in the blob store, under the record's key ([ADR 0011](0011-file-storage.md)). Content is left in the store with no record that names it in five ways ([#58](https://github.com/nilesuan/bento-rs/issues/58)):

1. **A removal job that dies.** `files:DeleteContent` is tried 10 times, over 2 hours at most, so a store that stays down longer kills every removal that waits on it. The dead job keeps the key in its payload until it is deleted with the other dead jobs, after `JOBS_DEAD_RETENTION_DAYS` ([ADR 0039](0039-delete-rows-past-their-retention-period.md), [ADR 0042](0042-erase-a-user-in-every-module.md)), and nothing names the key after that.
2. **An upload whose record is not saved**: its content stays when removing it fails and so does queuing its removal, and on purpose when the insert's outcome is unknown ([ADR 0011](0011-file-storage.md)). Each logs its key.
3. **A removal that cannot be queued** when a file is deleted ([KI-07](../product/known-issues.md)). It logs its key.
4. **A temporary file of the directory store**, `.{key}.{uuid}.tmp`, when the process stops while it writes one.
5. **An upload stopped by the request timeout, or by its client going away,** after the store took its content and before its record was saved. Neither of the upload's clean-ups runs, and nothing is logged.

Today an admin finds a key in a warning, where one was logged, and removes it by hand. What a fix must hold to:

- **Never remove a content that a record names**, nor anything outside the store's prefix. An upload stores its content first and saves its record next, so a content with no record may be one whose record is on its way.
- **Many instances** run the server, and each runs the retention sweeper every hour.
- **A store may hold millions of contents.** S3 lists 1,000 keys a request, in the order of their bytes in a general purpose bucket.
- **The store's time for a content** is no later than when it could first be read. S3 dates an object that went up in parts by when its upload began.

Not taken:

- **Doing nothing**, as KI-07 does. The store grows with each failure, and the keys of dead removals are lost.
- **Dead removals that wait for an admin** (`never_swept()`). It covers the first way alone, and reverses what ADR 0039 and ADR 0042 chose.
- **A row for each upload, saved before its content** and deleted with its record, so that a sweep needs no listing. Each upload costs a write more and a migration, and the contents of earlier releases, or of a way not foreseen, are never found.
- **S3 Inventory.** It is S3's alone, set up on the bucket, gives its first report up to 48 hours later and then a daily one, and leaves out what changed meanwhile.
- **A `files:DeleteContent` job for each content to remove**, as #58 proposed. Once queued, those remove their contents even after an admin has turned the sweep off, and a pass over a database that does not match its store could queue a removal for every content before anyone could stop it.
- **A row in the files schema that claims each day's pass**, as #58 proposed for many instances. A job unique by the day's date ([ADR 0086](0086-let-a-job-be-unique-by-a-key.md)) does the same with no migration.
- **A pass in each instance**: as many listings of the store as instances.
- **Settings for the grace period and how often a pass runs**, as #58 proposed. A grace period shorter than an upload can take removes the content of an upload under way, so it follows the setting that bounds an upload instead; and once a day is how the retention sweeper works.
- **The key's time.** A key is its file's id, a UUIDv7 today, but [#463](https://github.com/nilesuan/bento-rs/issues/463) plans random ones. The store's own time serves for every key.
- **A listing of the directory store that removes its temporary files.** It would remove with the feature off, and they are not contents.

## Decision

- **The blob store lists what it holds:** `BlobStore::list(after, limit)` gives up to `limit` contents whose keys come after `after`, in the order of their bytes, each with the store's time for it (`StoredBlob`). The next page starts after the last key of this one, and an empty page is the end. Names that are not keys are left out: a temporary file of a directory, an object deeper under S3's prefix, a name with a capital. In memory, a sorted map, with the time of its clock. In a directory, each page reads the directory and keeps the first keys, with each file's time of last write: a write renames its file into place once it has written it. On S3, `list_with_offset` under the prefix, ListObjectsV2's `start-after`, with each object's `Last-Modified`: a page reads as far as its last key, or, where the keys come out of order, as in a directory bucket of S3 Express One Zone, the prefix to its end, to keep the first keys after the cursor. `BlobKey` sorts by its bytes.
- **The records say which keys they name:** `FileRepository::existing_keys(keys)`, for 1,000 keys at most, in one query read from the writer (`blob_key = ANY($1)`, by its unique index), since a replica may not have the record of an upload that has just ended.
- **A pass goes through the store a page at a time, each page a job** of the files module, `files:SweepUnusedContent`, which only the system runs ([ADR 0033](0033-who-authorizes.md)). A page lists 1,000 contents and asks which have records. One whose key is not a file's id, as an upload makes it, a UUID, is left alone. One with a record is used. One without, stored less than the grace period ago, is young. The rest are unused. The job then queues the next page, with the last key it looked at, and what the pass has counted so far. A page that fails is tried again, as any job; one that dies ends that day's pass, and the next day's starts over.
- **The grace period is a day plus `APP_REQUEST_TIMEOUT_SECS`**, from the store's time for each content. An upload runs within its request, which that timeout ends: its record is saved, or never will be, within that time of the store's. That covers an upload that went to S3 in parts, which S3 dates by when it began. The day covers the rest: a clock that is off, an insert that the database finishes after its request was stopped.
- **The unused contents are removed by the page's own job**, through `BlobStore::delete`, 100 at most per job. A page with more ends at its 100th, and the next job lists from there.
- **Removing is behind a feature, `files:SweepUnusedContent`**, off by default and asked at each page for the system, which only a rollout to everyone includes ([rule 15](../../AGENTS.md#rules)). While it is off, a pass only counts what it would remove. Turned off while a pass runs, it stops the removals at the next page: 100 at most go after that.
- **A pass removes nothing until it has found a record for a content that it listed.** A database that does not match its store, such as a new `FILES_DATABASE_URL`, or another deployment's, names none of its contents, and every content would look unused. Once a pass has counted 1,000 unused contents and found no record, it stops, and warns. A pass that ends with unused contents and no record warns too.
- **A pass runs once a day, at 00:00 UTC.** The retention sweeper of each instance, every hour, queues the pass of the next 00:00, unique by that date: the first queues it, and the others queue nothing while it waits or runs. The next page is unique by the date and its cursor.
- **The pass logs one line once it ends**, with its counts: contents listed, not a file's, used, young, unused and removed. No key or file name.
- **The directory store's temporary files are not swept.** A write that fails removes its own; one that its process's end cut short is left, and the runbook says how to remove those by hand.

## Consequences

- Once an admin turns the feature on, the contents left in four of the five ways go at the first pass a day after they were stored, those of earlier releases included. So does the content that ADR 0011 keeps when an insert's outcome is unknown, and that of a dead `files:DeleteContent` job, which ADR 0039 and ADR 0042 left for good. Until then, the log counts them each day.
- **Costs of a pass:** a job and a query on the writer for each 1,000 contents, and a removal for each unused one. On S3, a LIST request for each 1,000 contents of a general purpose bucket, each day, whether or not the feature is on. A directory is read whole for each page, so a pass takes time that grows with the square of what it holds: a debug build read a page of a directory of 200,000 files in 0.24 seconds on 2026-12-29, so a pass over them takes about 50 seconds; over a million, about 20 minutes, some 1.2 seconds in each job (estimated, not measured).
- **S3's directory buckets**, of S3 Express One Zone, keep no order and take no key to start after: each page reads the whole prefix, a LIST request for each 1,000 contents, so a pass grows with the square of what the bucket holds, as a directory's does. So does any service like S3 whose listing comes out of order.
- **An object that object_store cannot name** fails each listing that reaches it: one under the prefix with an empty segment (`uploads//x`), a `.` or `..` segment, or a control character, which no key has and only another tool can write. Each day's pass then stops there, and its error names the object, until someone renames or removes it.
- **The safeguard catches a database that names none of the store's contents.** It does not catch a store that two deployments share: each would remove what only the other names. With `FILES_S3_PREFIX` empty, the store is the whole bucket, and an object named like a file's id is taken for a content. Each deployment needs a bucket or a prefix of its own, which holds nothing else.
- **A database restored from a backup** names none of the files uploaded since, so their contents look unused, and go a day after they were stored. Turn the feature off before such a restore.
- **What the sweep removes is gone**, unless the store keeps versions, as an S3 bucket with versioning does.
- **Content stored another way than by an upload** must have its record saved within a day of the store's time, or the sweep removes it. A project whose keys are not files' ids changes the test of which keys the sweep may remove.
- **A project's own `BlobStore` or `FileRepository`** implements `list` or `existing_keys`, and passes the contract's new checks (rule 12).
- A dispatch may still queue a second pass on the same day, in the rare cases that ADR 0086 lists: it lists the store again, and finds nothing more to remove.
- Records without content, which a download reports as an internal error, and the parts of S3 uploads that were never completed, which a lifecycle rule of the bucket removes, are not this sweep's.
