# 0141. Let no pull request choose its checks, or get a token

- Status: accepted
- Date: 2026-12-26
- Amends [0022](0022-check-what-a-change-affects.md), [0045](0045-test-in-tiers.md), [0059](0059-check-the-workflows-security-with-zizmor.md), [0062](0062-fuzz-the-parsers-of-untrusted-text.md), [0065](0065-test-the-running-server-from-outside.md) and [0095](0095-end-clusterfuzzlites-listing-of-artifacts-at-the-last-page.md)

## Context

Aikido's scan of the code, on 2026-12-25, found that CI gave a pull request more than it needs, in three places.

**It could choose its own checks.** `cargo xtask affected` says what a change can affect, and so which jobs run ([ADR 0022](0022-check-what-a-change-affects.md), [ADR 0045](0045-test-in-tiers.md)). CI built it from the change itself. A change to xtask's code could have it answer that nothing is affected: the jobs that wait for the answer are then skipped, and the `main` ruleset takes a skipped check for one that passed. [ADR 0062](0062-fuzz-the-parsers-of-untrusted-text.md) says so for the Fuzzing job, and leaves it to review. But a reviewer had to find it in a few thousand lines of Rust, and might not find it at all: the jobs that ask xtask restored the cache that an earlier push of the branch had saved, and what such a cache holds, xtask's own dependencies for one, shows in no diff.

**The code that the Fuzzing job runs got the job's token.** That job builds an image from the pull request's Dockerfile, and runs the pull request's fuzz targets. ClusterFuzzLite was given the token to clone the repository, and to find the nightly corpus among its artifacts, and a target reads the environment of the step that runs it. The token could only read the code and the artifacts. In a public repository, that tells nothing new, but it lets its holder spend the API requests that every run of the repository shares for the hour, after which other runs' checks fail, a release's too ([ADR 0095](0095-end-clusterfuzzlites-listing-of-artifacts-at-the-last-page.md)). In a private one, it reads the artifacts and the code.

**Claude's checkout left its job's token on disk**, the one exception of [ADR 0059](0059-check-the-workflows-security-with-zizmor.md). The token can only read.

The alternatives were:

- **To build the selector from the base**, in a second checkout, and have it judge the change. A change to the selector would then be judged by the old one, so its pull request would not show what the new one does; and three jobs would check out, and compile, twice.
- **To check everything, always.** Each push would wait for every test, whatever it changes, which ADR 0022 declined.
- **`pull_request_target`**, which runs the workflow that the base has. It also gives the run the repository's secrets, and the pull request's code would run there.
- For the fuzzing: **a job of its own that fetches the corpus** with the token, and hands it to the Fuzzing job as an artifact. It is one more job, which lists the repository's artifacts for each pull request; **or no corpus**, so that every run starts from the seeds.

## Decision

**A workflow asks xtask only while the change leaves all that xtask is built from as the base has it.** That is `.cargo`, `.gitattributes`, `Cargo.lock`, `Cargo.toml`, `rust-toolchain`, `rust-toolchain.toml` and `xtask/`: xtask depends on no other package of the workspace, which `cargo xtask architecture` checks. For any other change, and where git cannot compare the two, the workflow itself says that everything is checked, and runs none of the change's code to find out. This holds for the three jobs that ask: What changed, What the pull request changes and DAST scope. `mutants.yml` still asks each time: it only reports ([ADR 0069](0069-report-the-mutants-no-test-catches.md)).

**Those three jobs restore no cache.**

**The Fuzzing job gives ClusterFuzzLite's steps no token.** They run on the platform `standalone`, ClusterFuzzLite's for a CI system that it does not know, where it reads a folder and asks GitHub for nothing:

- The job checks the code out, with `persist-credentials: false`, and ClusterFuzzLite reads that checkout in place of a clone.
- The corpus comes from a cache. The nightly run that prunes the corpus ([`fuzz.yml`](../../.github/workflows/fuzz.yml)) saves it there, on the default branch, which every pull request can read and none can write.
- The input of a crash becomes the artifact `crashes`, which the workflow uploads.

`fuzz.yml` keeps its token, and so the script that ADR 0095 has it run first: it fuzzes the default branch, or a branch that someone who may push chose by hand.

**`cargo xtask architecture` keeps the token out** (`xtask/src/fuzzing.rs`): in a workflow that starts on more than its schedule and Run workflow, a step that runs one of ClusterFuzzLite's images is given nothing that names a secret or a token, in its own `with:` and `env:`, its job's `env:` or the workflow's.

**Claude's checkout keeps no token either.** The action signs in to git with a token of its own before Claude starts. It fetches the branch that Claude works on before that, which needs no token in a public repository. A private one sets `persist-credentials: true` there.

## Consequences

- **A change to xtask, or to what it is built with, is checked by everything**, every integration, the image and the fuzzing included. Of the last 32 commits of `main` before this one, 7 ran everything already, and one more would have. On a developer's machine, `cargo xtask affected` still names what such a change can affect, which is xtask alone.
- **What still rests on review is the workflows themselves.** GitHub runs a pull request's own workflow files, so one that changes them can still skip a check. That is a few lines of YAML in the diff, where before it could be any line of xtask. GitHub can require a workflow of another repository, which no pull request here could change, but only an organization's rulesets can, and Bento's repository belongs to a user.
- **`main` checks everything again after the merge**, with its own xtask. The other jobs of a pull request restore the caches of its earlier pushes, which can hold what those pushes compiled: `main` cannot read them.
- **[`xtask/tests/selector.rs`](../../xtask/tests/selector.rs) runs the script of each workflow that asks xtask**, in a repository made for the test: one that asks after a change to xtask, one that runs less than everything then, one that restores a cache, and a new workflow that asks without this rule each fail `cargo test`. When xtask gains an output, or an integration, the test says what the workflows are to print for everything.
- **Code of a pull request can still reach what its job holds**, in the Fuzzing job as in every job that compiles it: it runs on the same machine as GitHub's runner, which gives each step that runs an image a token for the run's own artifacts and caches, and the fuzz build has the runner's Docker socket. So what counts is what the job's token may do: read the code, and nothing else.
- **A pull request's corpus is as old as the last prune**, at most a day while the nightly runs pass. GitHub deletes a cache that no run has read for 7 days, and the ones read least recently once a repository's caches pass 10 GB. Without one, as before the first prune, each target starts from its seeds, and ClusterFuzzLite logs an error for each and goes on.
- **A pull request's run leaves nothing that a later one starts from**, but for the input of a crash. That closes the point that ADR 0062 left open on where the corpus comes from.
- A project made from Bento takes the workflows, `xtask/` and the test together: the [changelog](../../CHANGELOG.md#unreleased) lists them. A private one keeps the token of Claude's checkout, as above.
