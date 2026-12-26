# 0062. Fuzz the parsers of untrusted text

- Status: accepted
- Date: 2026-12-13
- Amended by [0095](0095-end-clusterfuzzlites-listing-of-artifacts-at-the-last-page.md): a pull request's Fuzzing job keeps every target without looking for a coverage report, and each step that runs ClusterFuzzLite's images ends its listing of artifacts at the last page
- Amended by [0141](0141-let-no-pull-request-choose-its-checks-or-get-a-token.md): the Fuzzing job gives ClusterFuzzLite no token, so it reads the job's checkout, and the corpus that the nightly prune leaves in a cache; a change to `xtask` cannot skip the job

## Context

The domain parses text that anyone can send: a page's cursor and a time in a query string, an upload's file name and content type, an email address and a name at sign-up, an email's subject, and the policy documents that admins write, with their patterns, variables and conditions. Each value is parsed again when an adapter reads it back from Postgres. Unit tests check the cases their authors thought of. A parser that panics on another input drops the request's connection, and one that accepts what it should refuse stores a value that a later read may refuse. No test fed these parsers input that nobody chose ([test report](../product/test-report.md), GAP-05).

The alternatives were:
- OSS-Fuzz, which fuzzes open-source projects for free on Google's machines. It admits projects that many others depend on, which a template is not yet, and reports crashes in its own tracker, outside [SECURITY.md](../../SECURITY.md)'s process;
- property tests, with proptest, in `cargo test`: they run on stable, with every test, but draw inputs from the generators someone wrote, and no coverage guides them to the branches those miss;
- cargo-fuzz in a workflow job of our own, which would have to keep its corpus, split its time between the targets, and keep its crashes, as ClusterFuzzLite already does.

## Decision

- **A cargo-fuzz project beside each crate it fuzzes:** `shared/kernel/fuzz/`, and `fuzz/` in the `domain` of `access`, `files`, `notifications` and `users`. Each is a workspace of its own, which no member of the root workspace builds, and depends on its crate alone (access's also on `kernel`, for its types, and on serde_json), so a module's targets go with the module ([rule 3](../../AGENTS.md#rules)). Its targets are named after their crate, `users_email`, so that they can share one directory.
- **The targets check what each type promises**, not only that nothing panics:
  - `Cursor::parse` and `Timestamp`'s parsing, `FileName`, `ContentType` and `BlobKey`, notifications' `EmailAddress` and `Subject`, users' `Email` and `UserName`: each value that parses keeps its type's invariants, such as its length and the characters it refuses, and parses back as itself, as the Postgres adapters read it. A cursor that `Cursor::encode` gives back is read back, with its payload;
  - access's `Document::parse`: a document that parses, written back as it is stored, parses as itself, and the catalog's validation never panics on it. The built-in policies are its first inputs;
  - access's patterns and evaluation: a policy matches a resource or an action as a simple reference matcher does, variables included, and its verdicts follow the rules of every IAM policy: a deny wins, and nothing that no statement allows is allowed.
- **[ClusterFuzzLite](https://google.github.io/clusterfuzzlite/) builds and runs them**, from [`.clusterfuzzlite/`](../../.clusterfuzzlite/), with AddressSanitizer:
  - in OSS-Fuzz's builder for Rust, pinned by digest ([ADR 0030](0030-pin-scan-and-sign-the-image.md)), which Dependabot moves weekly. cargo-fuzz needs a nightly, and the image's is older than the workspace's `rust-version`, so the Dockerfile installs one, named by its date, which is moved by hand;
  - `build.sh` builds each project with the root's `Cargo.lock`, so that the code under test has the dependencies it ships with, optimized and with debug assertions and overflow checks on;
  - its images are pinned by digest. Its actions would run them by their `v1` tag, which can move, so the steps run the images themselves, with the environment that the actions give them. ClusterFuzzLite clones the repository itself, with the job's token, which may read the code and the repository's artifacts, and nothing more.
- **Each pull request that can affect a package fuzzes for five minutes**, shared by the targets: the Fuzzing job of [`pull-request.yml`](../../.github/workflows/pull-request.yml), in code-change mode, which stops at the first crash. It runs when `cargo xtask affected` says `fuzz=true`: a package is affected, by more than agents' instructions, or `.clusterfuzzlite/` changed. A change to fuzz targets affects their package's tests alone. Each push to `main` runs it, through `ci.yml`.
- **Each night, [`fuzz.yml`](../../.github/workflows/fuzz.yml) fuzzes for an hour, then prunes the corpus**, in batch mode at 03:17Z, then in prune mode at 06:17Z, or from Run workflow. Each mode is a run of its own: both keep the corpus under the same artifact names, and an artifact's name must be unique in its run. The corpus is kept as those runs' artifacts, where the pull requests' runs find it. A storage repository would need a personal access token.
- **A crash is treated as a vulnerability until shown otherwise.** Its input is an artifact of the run, and its stack trace is in the log, which anyone can read in a public repository: download the input and keep it privately, delete the run (`gh run delete`), and report and fix it as [SECURITY.md](../../SECURITY.md) says.

## Consequences

- A parser that panics, overflows, or breaks its type's promise on an input that the targets reach fails the pull request that brings it, before it merges, and the nightly run searches for longer than a pull request can.
- A pull request that can affect a package runs one more job, which builds an image and the targets before its five minutes of fuzzing. A change to the docs, or to agents' instructions, alone does not run it.
- The job is named "Fuzzing", which no other workflow's job is. It becomes a required check of the `main` ruleset once it has passed on `main`, and from then on a release needs it too ([ADR 0059](0059-check-the-workflows-security-with-zizmor.md)).
- A project made from the template keeps the targets of the modules it keeps, and adds its own beside its crates: `build.sh` builds every `fuzz/` directory it finds.
- Still not covered:
  - the HTTP and GraphQL layers, and the parsers of the crates beneath them, such as serde_json's and the JWT library's; the names of roles, groups and policies; identity's tokens;
  - new releases of ClusterFuzzLite's images: Dependabot skips a `docker://` step, so their digests, and the environment that the actions give them, are moved by hand;
  - the fuzz projects' own dependencies, `libfuzzer-sys` and `arbitrary`, which are pinned exactly and moved by hand: cargo-deny and Dependabot read the root workspace alone, and so do the format and lint jobs. Unused dependencies reads them, and is told that `arbitrary` is a pin in the projects whose targets do not name it;
  - where the corpus comes from: ClusterFuzzLite takes the newest artifact of a target's name from any run of the repository, so a pull request's run can leave inputs that later runs start from. They only feed the targets;
  - a pull request that keeps its own fuzzing from running: `cargo xtask affected` and `pull-request.yml`, as the pull request has them, decide whether the Fuzzing job runs, as they do for every check that a change selects ([ADR 0045](0045-test-in-tiers.md)), and a skipped check passes. A change to either can skip it, so review of the diff is the control. The push to `main` fuzzes every target, but after the merge, and with the selector that merged;
  - coverage reports, ClusterFuzzLite's coverage mode, which would let a pull request run only the targets its change reaches.
