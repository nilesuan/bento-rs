# 0212. Keep the dismissed alerts when another scan takes over

- Status: accepted
- Date: 2026-12-29
- Amends [0211](0211-run-codeql-from-a-workflow.md): the move from default setup leaves what default setup uploaded, where 0211's fifth step deleted it, and its steps are in the [guide](../guides/new-project.md#move-codeql-from-default-setup) from now on. The workflow's scans keep their names

## Context

The fifth step of [ADR 0211's move](0211-run-codeql-from-a-workflow.md#moving-from-default-setup) deletes the analyses that default setup left of `main`. On 2026-12-29, this repository took it, and with them went 18 of its 38 dismissed alerts of CodeQL, each with who had dismissed it, when and why.

GitHub keeps an alert only while it keeps an analysis that found it. The workflow's scan had not found these 18, so nothing was left that had. [Its API](https://docs.github.com/en/rest/code-scanning/code-scanning#delete-a-code-scanning-analysis-from-a-repository) refuses to delete the last analysis of a scan, since that "may result in the loss of historical alert data", until the request says `confirm_delete=true`. The step said so in every request.

The workflow finds no less than default setup did. [Default setup's last scan](https://github.com/nilesuan/bento-rs/actions/runs/52534933976) of `main`, at `c6c1ae0`, and [the workflow's first](https://github.com/nilesuan/bento-rs/actions/runs/52535656938), at the next commit, `146a99b`, had the same version of CodeQL, 2.27.7, the same 40 and 24 queries, and the same 514 Rust files. A scan of `146a99b` on another machine, with that version and those queries, found 21 alerts, all in the Rust code: the 20 that are left, and the line of alert 8, whose alert has had another number since 2026-12-26. The same scan of `a85a3cd`, `main` on 2026-12-25, still found 2, 7, 8 and 73. So the code had changed before the move:

| Alerts | What they were | What ended them | Where the reason still is |
| --- | --- | --- | --- |
| 24 to 31, 48, 51, 53 and 54 | The 12 steps that named `dtolnay/rust-toolchain@stable` | #201 named it by commit on 2026-12-16 | [#177](https://github.com/nilesuan/bento-rs/issues/177), [ADR 0064](0064-run-codeqls-extended-query-suite.md) |
| 2 and 7 | Made-up passwords in two tests of `identity` | #455 renamed the parameter that takes them, from `password`, on 2026-12-26. CodeQL's rule goes by that name | [#106](https://github.com/nilesuan/bento-rs/issues/106) |
| 3 | The made-up password that the tests of `password_reset.rs` set | #282 made it random on 2026-12-23 | #106 |
| 8 | The made-up password that the tests of `identity` share | #443 changed the lines after it on 2026-12-26, which gave its alert another number | #106 |
| 18, then 73 | A made-up key in a test of `attempts.rs` | #396 moved the file on 2026-12-25, which gave its alert another number, and #410 made the key random the same day | #106 |

The step had two reasons. The first was that a pull request waits for the results of each scan that `main` has had, until that scan's analyses are deleted. Those that were pushed to between default setup's end and the deletion, #494 and #502, did not seem to wait for its results. It had scanned earlier commits of both, but GitHub counts what was scanned of the last commit alone, as #504 showed, so one opened after the move should not wait either. GitHub does not document this. The second is that an alert of a scan that no longer runs [stays open](https://docs.github.com/en/code-security/reference/code-scanning/troubleshoot-analysis-errors/results-different-than-expected) once its code is fixed. But such an alert can be dismissed by hand, and a deleted one cannot be brought back.

## Decision

- **What default setup uploaded stays.** The move ends once each open pull request has the workflow's results.
- **If it has to go after all**, because a pull request waits for it or too many alerts stay open, an admin deletes it only once each of the workflow's scans of `main` is in, which keeps the alerts that CodeQL still finds, and saves the dismissed ones first: the number, rule and place of each, who dismissed it, when, and the reason and comment.
- **The workflow's scans keep the names that GitHub knows them by**: the file's, those of the jobs that upload, and the categories. Under a new name, no pull request could merge, starting with the one that renames it, until an admin had deleted the analyses under the old one. No other scan would have found those alerts on `main` yet, so each that was dismissed would go.
- **The steps are in the [guide](../guides/new-project.md#move-codeql-from-default-setup) from now on.** A decision record that was accepted is not rewritten, and these steps can turn out to be wrong once more.

## Consequences

- **A project that moves keeps its dismissed alerts**, and an alert that was open at the move may have to be dismissed by hand once its code is fixed.
- **The 18 are gone for good**, since GitHub documents no way to bring one back. What is left of them is what the issues say. Alerts that had been fixed will have gone in the same way, but nobody had listed those.
- **A dismissal does not outlast every change.** GitHub knows an alert by its file and the text from its line on, so an alert whose file moves, or whose next lines change, comes back under another number, and open. The check on the pull request that does it usually names the alert only if its own line changed too. Alerts 18 and 8 came back so: as 73, and as one that nobody had dismissed by the time of the move. So [testing](../testing.md#what-ci-runs) now says to look at the open alerts of `main` after such a merge.
