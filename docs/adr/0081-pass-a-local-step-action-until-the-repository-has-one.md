# 0081. Pass a step's local action in the workflow pin check, until the repository has one

- Status: accepted
- Date: 2026-12-22
- Amends [0075](0075-check-that-workflows-pin-what-they-run.md)

## Context

[ADR 0075](0075-check-that-workflows-pin-what-they-run.md) checks in `cargo test` that each job's and step's `uses:` names its action, reusable workflow or `docker://` image by a commit or a digest, and passes a path in this repository. #253 found that this passes a step's local action, `uses: ./path` in a step, as it passes a job's local reusable workflow, though the two run code from different places. A reusable workflow named by a path runs as the caller's commit holds it. A step's action named by a path runs as the job's workspace holds it when the step starts, and a job that checks out another commit, or another repository, into the root of its workspace has changed that. On `main` at `a561df3`, on 2026-12-22, no workflow names a local step action: the three `uses: ./…` are `ci.yml`'s calls of reusable workflows, and the repository holds no action of its own, composite or other.

The options were to refuse a local step action in a job that checks out anything but the workflow's own commit into the root of its workspace, which needs the check to read the inputs of each `actions/checkout` step, or to pass it, and say so here.

## Decision

- **A step's local action passes**, as any path in this repository does. What it runs is left to review, with the checkouts before it in its job.
- **The issue that adds the repository's first composite or local action decides whether the check refuses one**, and how. Until then, such an action is not checked, and neither is what a composite action's own steps name.

#253 proposed the second option, and the maintainer had asked for each such choice to take the proposed option.

## Consequences

- The check's descriptions, in the README, `docs/testing.md`, `xtask/AGENTS.md` and `cargo xtask --help`, say what it reads, each job's and step's `uses:`, and what it passes there, a commit, a digest or a path in the repository, and no more: the images that `container:`, `services:` or a script starts, and what a step's local action runs, are left to review.
- #253 also made the check do what ADR 0075 says in places where it did not, which decides nothing new. It opens only files, following links, and reports, without opening it, any other entry of `.github/workflows/` with a workflow's name but a folder, such as a named pipe, which made it wait for ever. On a line that it reads as a key and its value, it takes for an anchor only what YAML reads as one there, so that text in a script, such as `run: echo &lint`, is no longer the last `&lint` before an alias. Elsewhere, and where the line may hold more than a key and a scalar, as flow style may, it still takes any `&name` for an anchor, and refuses an alias that may reuse what it does not read. And its reader follows YAML's rules for line breaks, flow style and anchors where it did not. It refuses a file that holds a line break other than a line feed, which may follow a carriage return. It follows a value in flow style, `[…]` or `{…}`, or in quotes, over its lines, which some YAML readers, libyaml's family among them, read at any indentation, and refuses a line that goes on such a value and is not indented further than its key, and a line where YAML readers differ on what the value holds. And it takes for an anchor an `&name` right after a colon, as in `{"a":&name …}`, and any that a YAML reader reads in a value in flow style.
- A job that checks out another commit or repository into its workspace's root, and then runs a step's local action, runs what that checkout holds, unchecked: review must catch it until the issue above decides.
