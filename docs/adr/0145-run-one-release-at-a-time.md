# 0145. Run one release at a time

- Status: accepted
- Date: 2026-12-26
- Amends [0030](0030-pin-scan-and-sign-the-image.md)

## Context

A release moves its line's tag, such as `0.3`, only if it is the newest patch of that line. The Tag step of [`release.yml`](../../.github/workflows/release.yml) reads that from the repository's tags, just before it moves the tag, so that a patch to an older line published late does not take it back ([ADR 0030](0030-pin-scan-and-sign-the-image.md)).

Two runs for one tag never ran at once, and two for different tags did. So 0.3.1's run could read that 0.3.1 is the newest, and then stand still, as while the registry does not answer. If 0.3.2 was tagged and released meanwhile, 0.3.1's run, once it went on, moved `0.3` back to its own image. Whoever pulls `0.3` then got the older one, without the newer one's fixes, until the line's next release.

Aikido's scan of the code found it, on 2026-12-25. It has not happened: each of Bento's lines has had one release so far, and 0.3.1's run would have to stand still for as long as the whole of 0.3.2's takes, 8 to 11 minutes so far.

Alternatives:

- **Read the tags again after the move,** and move `0.3` again if a newer patch has come. That leaves the same race, only shorter.
- **Keep apart only the releases of one line.** GitHub's expressions cannot take `0.3` out of `v0.3.1`, so a job would have to work out the group for the next one. It saves a wait of minutes, in the rare case that two lines release at once.

## Decision

The workflow's concurrency group is its name alone, so one release runs at a time, whatever its tag.

The others wait, with `queue: max`: up to 100 of them, and GitHub turns away any more. Without it, GitHub keeps one run waiting, and cancels that one when another comes, so that of three releases tagged close together the second would never run.

## Consequences

- Between a run's reading of the tags and its moving of the line's tag, no other release moves it. GitHub does not promise the order of the runs that wait, and none is needed: each reads the tags as it tags, so the line's tag ends at its newest patch, once that patch has published.
- A release waits for the one before it to end. One that hangs holds the others up until its jobs' time limits end it, about two hours after they begin, or until someone cancels it. Those limits count no time that a job waits for a runner, or for a reviewer where a project's `release` environment asks for one: GitHub gives up on a reviewer after 30 days, and ends any run after 35.
- A release that waits needs no second start. That would be another run of its tag, which builds and signs another image, and moves the tags to it.
- **A release of a commit from before this change** runs that commit's own `release.yml`: it waits for no other release, and no other waits for it. So does one that is run again, or started on its tag with Run workflow. Run one only while no other release runs, and start no other until it has ended.
- The group does not hold back whoever moves a tag by hand. The [procedure](../product/build-and-deployment.md#deployment-procedure) says to do so only while no release of the line waits or runs.
- `queue` is newer than actionlint 1.7.12, its newest release, so [`actionlint.yaml`](../../.github/actionlint.yaml) ignores its error, as it does for `claude-code-review.yml`.
