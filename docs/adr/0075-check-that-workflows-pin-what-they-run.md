# 0075. Check in `cargo test` that the workflows pin what they run

- Status: accepted
- Date: 2026-12-16
- Amends [0030](0030-pin-scan-and-sign-the-image.md) and [0059](0059-check-the-workflows-security-with-zizmor.md)
- Amended in place on 2026-12-22, after merge, by #253: a step's local action, `uses: ./…`, passes, as the repository has none, until the issue that adds the first composite or local action decides whether the check refuses one ([amendment](#amendment-after-merge-a-local-step-action-passes))

## Context

[ADR 0030](0030-pin-scan-and-sign-the-image.md) has the workflows name what they run by its content: an action by commit, an image by digest. A tag or a branch is a pointer that whoever can push to its repository can move, and a job runs what it points at, with the job's token. In `release.yml`'s image job, that token may push packages and ask for the OIDC token that signs the image. The security review that #132 asked for found that no required check held the workflows to the rule (its S-3), and #145 asked for one.

What checked the workflows on `main` at `433930d`, on 2026-12-16:

- **zizmor**, in Workflow security, a required check since #155 ([ADR 0059](0059-check-the-workflows-security-with-zizmor.md)). Its `"*": hash-pin` policy holds every action and every reusable workflow of another repository to a full commit, `dtolnay/rust-toolchain` included since #177 ([ADR 0073](0073-pin-dtolnay-rust-toolchain-by-commit-in-every-job.md)). The policy leaves images out. zizmor fails a `docker://` image with neither a tag nor a digest, or `latest` and no digest, but passes one named by any other tag, such as a version, without its digest: it reports that one only in its pedantic persona, which CI does not use.
- **actionlint**, in Workflow lint, checks the form of a reference, not that it is pinned.
- **CodeQL's extended suite** ([ADR 0064](0064-run-codeqls-extended-query-suite.md)) reports an action named by a tag as an `actions/unpinned-tag` alert, of medium security severity, which holds no merge.
- **GitHub's `sha_pinning_required` setting** is off. Its docs say that it holds actions to a full commit, and that "reusable workflows can still be referenced by tag"; whether it accepts an image by its digest was not verified. A repository made from a template copies none of the template's settings ([new project](../guides/new-project.md)).

So an image named by a version tag without its digest passed every check, and only review held it. The 104 `uses:` of the 12 workflows at `433930d` follow the rule: 3 are paths in this repository, 92 full commits, 13 of them `dtolnay/rust-toolchain`'s, and 9 images by digest.

#145 weighed three options: none, leaving the rule to review and Dependabot; a check in xtask; or GitHub's setting, once `dtolnay/rust-toolchain` was pinned by commit. It proposed the check in xtask, and an ADR for it, and planned for the check to allow `dtolnay/rust-toolchain@stable` in jobs whose token can write nothing, the one exception that the rule had then. ADR 0073 ended that exception before the check was written.

## Decision

- **`cargo xtask architecture` checks each workflow's `uses:`**, in [`xtask/src/workflows.rs`](../../xtask/src/workflows.rs), beside its check of the AGENTS.md files. `xtask/tests/architecture.rs` runs it, so `cargo test` does too. It reads each `.yml` and `.yaml` file of `.github/workflows/`, where GitHub reads them, and passes a job's or a step's `uses:` only when it names:
  - a path in this repository, `./…` or `$/…`;
  - an action or a reusable workflow of another repository by a full commit, `owner/repo@<commit>` or `owner/repo/path@<commit>`, in 40 lowercase hexadecimal characters;
  - an image by its digest, `docker://<image>@sha256:<digest>`, in 64.

  It allows no exception, `dtolnay/rust-toolchain@stable` included, since none is left.
- **Each refusal says how to fix it.** It names the file, the line and the reference; says what the reference names the code by, and who can move it; and gives the pinned form, with the command that prints the commit or the digest.
- **It reads the workflows line by line, and adds no dependency.** xtask has no YAML library, and its test of `docker-compose.yml` reads lines too. The check reads only what may hold a `uses:`: the `jobs:` mapping, each job, its `steps:` and each step, in block style, one key a line. It skips the value of every other key, so the text of a block scalar, such as a `run: |` script, and a key called `uses` in a step's `with:`, never count.
- **Where a job or a step may be, it refuses what it does not read, rather than guess**, such as flow style, as in `- {uses: …}`, a merge key, `<<`, a tag, or a key in quotes with an escape, and a `uses:` whose value goes on over the lines below, or carries an anchor, an alias or a tag. Its message says to write that part out in full, in block style.
- **A job, a list of steps or a step written as an alias, `*name`, passes only when it reuses a node that the check read, and that holds no `uses:`**: the node that the last `&name` before it marks. Otherwise it is refused, and written out in full, so that the check reads each `uses:` where it is written. `claude-code-review.yml` reuses one step, which holds none.
- **Not GitHub's setting.** It would leave reusable workflows named by a tag to review, and reach no project made from the template. It can still be turned on, for this repository alone.

## Consequences

- A change that names an action or a reusable workflow by a tag, a branch or a short commit, or an image without its digest, fails `cargo test`: on the machine that runs it before a push, and in Tests without services after it, since a change to `.github/workflows/` affects every package. A project made from the template gets the check with its tests, whether or not it keeps Workflow security.
- zizmor and the check both hold actions and reusable workflows to a full commit. An image named by a version tag without its digest, which zizmor's job passes, no longer rests on review, as [ADR 0059](0059-check-the-workflows-security-with-zizmor.md) said it did.
- Like zizmor, the check runs beside the jobs of the push that adds a reference, so it cannot stop that run from running what the reference names. The run fails, and the change cannot merge. Only GitHub's setting would refuse to start such a job.
- The check reads the workflows, and its own code, as the branch writes them, so a pull request can weaken it in the change that it checks. It holds as far as the review of that diff does, as every check of CI.
- A line reader can refuse YAML that GitHub reads. Such a refusal stops the change, names the line, and says how to write it so that the check reads it. At `433930d` the check passes every workflow. With each of the 104 references changed, the actions and the reusable workflows to a tag, `dtolnay/rust-toolchain` to its `stable` branch, and the images to no digest, it named exactly those 104 lines, at `c1094ac`, on 2026-12-16.
- Dependabot's updates keep the commit and the digest forms, so they pass.
- Not checked: that a version comment names the commit beside it, or that the commit belongs to the repository it names, which zizmor's online audits ask GitHub; an image that a job's `container:` or `services:`, or a `run:` script, starts; composite actions, of which the repository has none; and what ADR 0030 leaves unpinned.
- A project made from an earlier commit copies `xtask/src/workflows.rs`, declares it in `xtask/src/lib.rs`, calls it from `architecture::check`, and pins what the check then names.

## Amendment, after merge: a local step action passes

The text above stands as it was accepted; this section adds to it, on 2026-12-22.

#253 found that the check passes a step's local action, `uses: ./path` in a step, as it passes a job's local reusable workflow, though the two run code from different places. A reusable workflow named by a path runs as the caller's commit holds it. A step's action named by a path runs as the job's workspace holds it when the step starts, and a job that checks out another commit, or another repository, into the root of its workspace has changed that. On `main` at `a561df3`, on 2026-12-22, no workflow names a local step action: the three `uses: ./…` are `ci.yml`'s calls of reusable workflows, and the repository holds no action of its own, composite or other.

The options were to refuse a local step action in a job that checks out anything but the workflow's own commit into the root of its workspace, which needs the check to read the inputs of each `actions/checkout` step, or to pass it, and say so here. The second was taken, as #253 proposed, since the maintainer had asked for each such choice to take the proposed option.

- **A step's local action passes**, as any path in this repository does. What it runs is left to review, with the checkouts before it in its job.
- **The issue that adds the repository's first composite or local action decides whether the check refuses one**, and how. Until then, such an action is not checked, and neither is what a composite action's own steps name.

#253 also made the check do what the decision above says in two places where it did not, which decides nothing new. It opens only files, following links, and reports, without opening it, any other entry of `.github/workflows/` with a workflow's name but a folder, such as a named pipe, which made it wait for ever. And on a line that it reads as a key and its value, it takes for an anchor only what YAML reads as one there, so that text in a script, such as `run: echo &lint`, is no longer the last `&lint` before an alias. Elsewhere, and where the line may hold more than a key and a scalar, as flow style may, it still takes any `&name` for an anchor, and refuses an alias that may reuse what it does not read.
