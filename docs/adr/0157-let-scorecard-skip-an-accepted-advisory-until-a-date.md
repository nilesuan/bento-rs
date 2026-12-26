# 0157. Let Scorecard skip an advisory that the maintainer accepts, until a date

- Status: accepted
- Date: 2026-12-26
- Amends [0060](0060-score-the-supply-chain-with-openssf-scorecard.md): an advisory that the Vulnerabilities check counts, with no fix to take, may be skipped until a date, where an alert was fixed or dismissed

## Context

Scorecard's Vulnerabilities check runs osv-scanner over the repository's lockfiles, here `Cargo.lock` alone, and takes a point off its 10 for each advisory found, of whatever kind. On `ee413a0` it scored 9, for one: RUSTSEC-2026-0543, chrono is unmaintained. That advisory names no flaw, and has no fix to take. chrono comes in only through object_store, whose newest release, 0.14.3, still needs it. Bento's own crates moved to time ([ADR 0058](0058-hold-times-in-the-kernels-own-types.md)), and `cargo deny` lets the advisory pass, since no workspace crate depends on chrono itself ([ADR 0056](0056-check-every-crates-advisories-and-licences.md)).

[ADR 0060](0060-score-the-supply-chain-with-openssf-scorecard.md) fixes an alert, or dismisses it. Dismissing this one would hide it with no end, and leave the score as it is: Scorecard counts the advisory again at each run.

osv-scanner reads `osv-scanner.toml` from each lockfile's folder, and leaves out each advisory that its `[[IgnoredVulns]]` names, with the advisory's aliases, until that entry's `effectiveUntil`. Scorecard 5.7.0, which scorecard-action 2.6.0 runs, runs osv-scanner 2.7.1 with no settings of its own, and counts what is left; its [documentation](https://github.com/ossf/scorecard/blob/v5.7.0/docs/checks.md#vulnerabilities) says to ignore an advisory that way. osv-scanner ignores the whole file if it holds a key that it does not know, or a value that it cannot read, such as a quoted date, and Scorecard shows none of osv-scanner's messages. An entry without `effectiveUntil` never ends. A bare date ends at midnight where osv-scanner runs.

## Decision

- **An advisory that the Vulnerabilities check counts is fixed where it can be: update the crate, or replace it. One with no fix to take may be skipped in [`osv-scanner.toml`](../../osv-scanner.toml), beside `Cargo.lock`**, with the maintainer's agreement, its reason, and the date it ends, `effectiveUntil`, as an ignore of `cargo deny` or of the image scan has. From that date, the advisory counts again.
- **Each ignore holds `id`, `reason` and `effectiveUntil`, and the file no other key**, so that osv-scanner 2.7.1 never ignores it whole, and no ignore lasts for ever. `effectiveUntil` is a time in UTC, unquoted, such as `2027-03-26T00:00:00Z`.
- **The first is RUSTSEC-2026-0543, until 2027-03-26, 00:00Z**, as the maintainer agreed on 2026-12-26: three months, as `cargo deny`'s ignore of it had. It goes sooner, once object_store drops chrono.

## Consequences

- The check scores 10 from the next run on `main`, while no other advisory comes.
- No other check reads the file: `cargo deny` and the image scan keep their own settings, and still report what they did.
- The [maintenance plan](../product/maintenance-plan.md) lists the ignore, to look at before it ends.
- A project built on Bento has the file too, while Bento's maintainer agreed for Bento alone. The project keeps the ignore with its own maintainer's agreement, while `cargo tree -i chrono` shows object_store alone, since the ignore names the advisory wherever chrono comes from; or it deletes the file ([new project](../guides/new-project.md#5-make-it-yours)).
