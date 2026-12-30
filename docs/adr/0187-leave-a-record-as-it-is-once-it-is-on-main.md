# 0187. Leave a decision record as it is once it is on `main`, released or not

- Status: accepted
- Date: 2026-12-30
- Amends [0180](0180-encrypt-what-must-not-be-readable-with-a-key-for-each-module.md), [0181](0181-change-the-keys-while-the-server-runs.md), [0182](0182-count-only-the-rows-that-bento-signed-where-they-give-access.md) and [0184](0184-encrypt-personal-data-and-find-it-by-a-fingerprint.md): names the parts of their texts that were added after they were accepted

## Context

Nobody rewrites an accepted decision record. What is decided later gets a record of its own, so that whoever reads the two sees what held first, what changed, and why ([docs/AGENTS.md](../AGENTS.md)). A record is accepted once it is merged ([how](README.md#how)).

Encryption and signing came to `main` in six pull requests within a day, from #495 on 2026-12-29 at 16:30Z to #555 on 2026-12-30 at 14:19Z. No release had any of it. The later ones were written while the ones before were still open, on top of them. What they decided went into the records that were there, which may be done until such a record is on `main`. But then the earlier pull requests merged first, and what the later ones brought was a change of an accepted record. The review of #133 (T-08) found that on 2026-12-30.

What was written into the records was right. But they do not show which part is from when. For two hours, for example, 0184 said on `main` that an email's text is not tied to its recipient. Since #555 it says that it is.

Not taken:

- **Putting the texts back to what was accepted, and moving what came later to records of its own.** The rule asks for that before a pull request merges. Now it would rewrite each of them once more, and wherever the code and the documents name one, somebody would have to look which record that is now. The comments in migrations, which nobody may change, would go on naming the old one. The maintainer can still have it done: the table below names the commits.
- **Letting a record change until a release holds it.** People and agents go by the records on `main` between two releases too, and would find that one says something else than it did the day before.

## Decision

**A record is accepted once it is on `main`, released or not.** From then on, nobody rewrites it or adds to it. Only its status lines and its links change. A pull request that decides more brings a record of its own.

**Until then, a record may change**, in the pull request that brings it or in one stacked on that, as a migration may ([ADR 0027](0027-merged-means-on-the-default-branch.md)). Once the lower one is on `main`, what the upper one wrote into its record moves to a record of its own, before the upper one merges.

**What was written into these four stays there:**

| Record | Added by | What it added or changed |
| --- | --- | --- |
| [0180](0180-encrypt-what-must-not-be-readable-with-a-key-for-each-module.md), accepted with #495 (`87af252`) | #514 | With `both`, a readable value and an encrypted one in one row must be the same. Before, the readable one counted first, as it still does with `off`. An encrypted column that takes the place of a readable one needs a trigger |
| | #555 | With `both` or `off`, whoever can change the database can have Bento send a text of theirs, or one email's text to another address. The record had said that they cannot. And the sentence in brackets, on what an email's text is tied to |
| [0181](0181-change-the-keys-while-the-server-runs.md), accepted with #507 (`dcd8fdb`) | #513 | `bento keys check`, and why no worker looks for the rows that it names |
| | #555 | `bento keys list` shows under which number a version of a key opens, where somebody has changed that number in the table |
| [0182](0182-count-only-the-rows-that-bento-signed-where-they-give-access.md), accepted with #507 (`dcd8fdb`) | #512 | What `identity` and `access` compare with what they asked for. What `identity` does with a row that does not count in a list, or with such a service account. What a change in `access` does with something that does not count, or is gone by then. A start goes on where a role or a policy does not count, and the records of changes tell it whether a built-in is new. `bento attach-policy` makes a built-in role that is gone again. With `on`, a caller is refused while the role that everyone has is gone. The record had said that deleting it takes away what it denies. In `identity`, the time at which something was used or revoked is signed. A trigger drops an encrypted hash where the release before changes the password. One of the 15 ways to become an admin is still open: an admin's address |
| | #513 | `bento clear-grants`. With `both`, nothing is signed that goes by a name, and `both` is never for one command on a database that has had `on`. What a row without a signature says once `on` has run |
| | #514 | How [0184](0184-encrypt-personal-data-and-find-it-by-a-fingerprint.md) closes that one way, and what begins again where the root key is lost |
| [0184](0184-encrypt-personal-data-and-find-it-by-a-fingerprint.md), accepted with #514 (`5c5c5ee`) | #555 | An email's text is tied to what its recipient and its subject say. The record had said that it needs no tie, and that a start refuses every tie to an encrypted value, where it now refuses two kinds. A trigger also minds the columns that a value is tied to. The parts on emails, on the names of files, on what jobs carry, on a row that was not asked for, and on how it is tested. The five consequences that are about jobs |

Three older records got a remark in their texts, which names the later record: [0040](0040-leave-a-newer-releases-jobs-and-built-ins.md) and [0122](0122-read-a-built-in-again-when-another-server-wrote-it-first.md) with #512, and [0146](0146-do-the-same-for-every-address-that-asks-for-a-password-reset.md) with #514. These stay, too.

## Consequences

- Each of the four holds what was decided up to #555, but for what another record changed, which its status lines name. To read one as it was accepted, take its commit from the table: `git show 5c5c5ee:docs/adr/0184-encrypt-personal-data-and-find-it-by-a-fingerprint.md`, for example.
- A series of pull requests brings more records, and shorter ones. [ADR 0186](0186-end-the-sessions-and-links-of-a-user-whose-address-is-corrected.md) is one: it changes what 0184 says of a correction, and 0184 got a status line, and no other word.
- Whoever has a stack of pull requests looks at its records again each time that a lower one merges. No check does.
