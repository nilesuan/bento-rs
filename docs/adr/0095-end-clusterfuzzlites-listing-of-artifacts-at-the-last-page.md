# 0095. End ClusterFuzzLite's listing of artifacts at the last page

- Status: accepted
- Date: 2026-12-23
- Amends [0062](0062-fuzz-the-parsers-of-untrusted-text.md)
- Amended by [0141](0141-let-no-pull-request-choose-its-checks-or-get-a-token.md): the Fuzzing job asks GitHub for nothing, so `fuzz.yml` alone holds the script, and the check also keeps a token from a step that may fuzz a pull request's code

## Context

ClusterFuzzLite finds an artifact by its name, such as a target's corpus, a coverage report or the build of an earlier commit, by listing every artifact of the repository, 100 a page, with the job's token, and taking the first that matches. Its loop, `_get_items` in `infra/cifuzz/filestore/github_actions/github_api.py` of both images that ADR 0062 pins, stops only once it has seen as many artifacts as its first page counted. When the pages hold fewer, as when the list changes while it reads, it asks for empty pages, about five a second, until GitHub refuses. A workflow's token shares one allowance of API requests an hour with every run of the repository, so by then every other request fails until the hour ends: the release's "Check the commit", Workflow security's advisory lookups, CodeQL's upload, Scorecard. [#284](https://github.com/nilesuan/bento-rs/issues/284) lists nine Fuzzing jobs that did so on 2026-12-22 and 2026-12-23, asking for up to page 5112 of a list of 10, and the v0.2.0 release run that failed after them. The loop was the same in google/oss-fuzz's `master` on 2026-12-23.

Each of them was the build step of a pull request's Fuzzing job, in code-change mode, looking for the coverage report `cifuzz-coverage-latest`, which would tell it the targets that the change can reach. No run here makes one, and without it ClusterFuzzLite keeps every target, so the lookup only ever cost a full listing. The other lookups that list every artifact when none matches are rarer: the corpus of a target that has none yet, and, after a crash, the builds of the last three commits, which no run here uploads.

The alternatives were:

- no filestore (`NO_CLUSTERFUZZ_DEPLOYMENT`): no listing at all, but pull requests would no longer start from the nightly corpus, and the nightly runs would keep nothing, which ADR 0062 relies on;
- ClusterFuzzLite's git filestore: the corpus in a repository of its own, written with a token that can push to it, which the maintainer would have to create and keep as a secret;
- waiting for upstream to end the loop: until a fix ships, each burst costs an hour of failed checks, and none had been proposed.

## Decision

- **The Fuzzing job's build step keeps every target** (`KEEP_UNAFFECTED_FUZZ_TARGETS: 'true'`), so it never looks for the coverage report. What is fuzzed does not change.
- **Each step that runs one of ClusterFuzzLite's images runs `STOP_AT_THE_LAST_PAGE` first**: a short Python script that the workflow's or the job's `env:` holds, since these jobs check nothing out. The step gives `entrypoint: python3`, and `args` that run the script and then the image's own entrypoint, as the image's config names it. The script inserts, before the loop's `for item in response_json[items_key]:`, a check that ends the loop on a page with no items, then replaces itself with the image's entrypoint, in the same environment and folder. It fails the step when that line is not in the file exactly once, so that a new digest whose code changed is looked at, and the script updated, or dropped once upstream ends the loop itself.
- **`cargo xtask architecture` checks it** (`xtask/src/fuzzing.rs`): each step whose `uses:` names an image under `docker://gcr.io/oss-fuzz-base/clusterfuzzlite-` runs the script, with its image's entrypoint, which `ENTRYPOINTS` lists; the step's, its job's or its workflow's `env:` holds the script; and every workflow holds the same one, `fuzz.yml` and `pull-request.yml` today.

## Consequences

- A Fuzzing job makes a few dozen requests, as it did whenever the count held, and no longer runs 15 to 20 minutes longer when the listing ran away.
- The images run the code that their digests name, but for the two lines that the script adds, which each step's log reports. Moving the digests now includes checking that the script still applies, which the steps do themselves, by failing.
- A new image of ClusterFuzzLite, such as its coverage one, needs its entrypoint in `ENTRYPOINTS` before a step may run it.
- Once upstream ends the loop, a pull request drops the script and the check, and records why.
