# 0090. Fail a change that breaks a REST client, unless it says so

- Status: accepted
- Date: 2026-12-22
- Amends [0037](0037-what-the-api-promises-its-clients.md)
- Amended by [0141](0141-let-no-pull-request-choose-its-checks-or-get-a-token.md): `pull-request.yml`, and so this job, starts only on a pull request into `main`. One into another branch, such as a stacked one, gets the job once it is pointed at `main` and pushed again

## Context

[ADR 0078](0078-describe-the-rest-api-with-a-generated-openapi-document.md) describes the REST API in `server/openapi.json`, generated from the code, and decided that a second check, a CI job named "REST compatibility", would compare the base's document with the change's using oasdiff, pinned by its content, and pass a breaking change only when `server/openapi-breaking.md` lists it. Until then [ADR 0037](0037-what-the-api-promises-its-clients.md)'s promise to clients rested on review alone. #67 proposed the job in `ci.yml`, with `oasdiff breaking base.json server/openapi.json --fail-on ERR --err-ignore server/openapi-breaking.md`, and oasdiff's v1.42.0 binary checked by its SHA-256, or its image by digest; oasdiff-action builds its image from a tag and uploads the documents to oasdiff.com unless told not to. Since #67 was written, CI split into `commit.yml`, run on each push to a branch, and `pull-request.yml`, run on each pull request, which `ci.yml` calls on each push to `main` ([ADR 0045](0045-test-in-tiers.md)).

On 2026-12-22, oasdiff's newest release was v1.46.0, tagged at `b2472076c1c99085d3e84afe87a712ff448150f3` on 2026-12-16, under Apache-2.0. Its `checksums.txt` gives `oasdiff_1.46.0_linux_amd64.tar.gz` the SHA-256 `f426537c8798109d096d2b72e63b02bfcc1de03f3b732c215032b872f76b39c9`, which the file downloaded from the release matched; the binary's build information names that commit, unmodified. The release has no signature. Read in its source and tried with it:

- `--err-ignore` ignores a finding of the level it applies to when one line of the file holds the finding's method, a space and its path, and its text, ignoring case; the line's path is its first word that starts with `/`, so a backtick or a colon after the path makes the line match nothing (`checker/ignore.go`, `checker/internal/model/api_change.go`). A finding that names no operation, which oasdiff prints `in components/…` or `in security`, such as a security scheme's `scheme` changed, is ignored by a line that holds its text and the word `components` or `security` (`component_change.go`, `security_change.go`).
- oasdiff reads its options from a `.oasdiff.*` or `oasdiff.*` file in the folder it runs in, unless `--config` or `OASDIFF_CONFIG` names one (`internal/viper.go`). With `unmatch-path: ".*"` in such a file, removing a route passed. Such a file cannot set `--open`, the one option that uploads the comparison, to oasdiff.com: a key that is not one of its settings stops oasdiff with an error (`docs/CONFIG-FILES.md`).
- It follows a document's external `$ref`s, to a file or an address, unless `--allow-external-refs=false`.
- Its levels are its own. Removing a route is ERR (`api-removed-without-deprecation`), and so is making a request property required or not nullable; removing an optional property of a response, such as `OrderDto`'s `cancelledAt`, is INFO (`response-optional-property-removed`), which `breaking` does not report, though ADR 0037 calls removing a field of a wire type breaking. Removing a request's parameter (`request-parameter-removed`), or a property of a request body that does not refuse unknown properties (`request-property-removed`), is WARN, which `--fail-on ERR` passes, though the orders list answers 422 `request.invalid_query` to a query parameter it does not know; the property's removal is ERR only where the body says `additionalProperties: false`, and either is INFO when what was removed had been marked deprecated. A `--severity-levels` file can raise a level.

## Decision

- **The job is `pull-request.yml`'s "REST compatibility"**, a name without a version, and so runs on each pull request and, through `ci.yml`, on each push to `main`. It compares:
  - a pull request with the base it merges into, the first parent of its merge commit;
  - a push to `main` with the commit before the push;
  - started by hand, a branch with where it left the default branch; on the default branch or a tag there is nothing to compare;
  - never a branch with its own previous commit, which would let a break made in an earlier commit of the branch pass. So `commit.yml`, which runs on each push to a branch, does not run it.
- **It passes when there is nothing to compare**: when the base has no `server/openapi.json`, or the push created the branch. A base that the clone does not hold, after a rewrite, fails.
- **It needs no other job**: it builds nothing, so it does not wait for What the pull request changes, and runs whatever the change holds, in seconds.
- **oasdiff 1.46.0 runs as its release's binary**, downloaded from GitHub and checked against the SHA-256 above, as Code patterns installs ast-grep; not oasdiff-action, and not the image, which a job would run through Docker for no gain. Dependabot does not read a `run:` step: the version and its hash are moved by hand, together.
- **It runs `oasdiff breaking base.json "$GITHUB_WORKSPACE/server/openapi.json" --fail-on ERR --severity-levels "$GITHUB_WORKSPACE/server/openapi-levels.txt" --err-ignore "$GITHUB_WORKSPACE/server/openapi-breaking.md" --allow-external-refs=false` from `$RUNNER_TEMP`**, a folder that the change does not hold, so that no settings file in the change can hide a path from it, and no document can make it read a file or an address.
- **oasdiff's level ERR decides what fails, with three levels raised.** `server/openapi-levels.txt`, which holds only lines of a check's id and its level, as oasdiff reads that file, makes these ERR, since ADR 0037 calls removing a field of a wire type, or an argument, breaking:
  - `response-optional-property-removed`: the document marks optional every field that may be null, such as `OrderDto`'s `cancelledAt`, which a client may read;
  - `request-parameter-removed` and `request-property-removed`: a client may still send what was taken out, and where it is refused, as by the orders list, the request fails. Taken out once it was marked deprecated, either stays INFO and passes, as a deprecated route does.

  A warning is printed and passes; what oasdiff rates INFO is not reported. Review still reads every change in the diff of `server/openapi.json`, as ADR 0078 says, against ADR 0037.
- **A pull request that breaks clients on purpose declares each finding in `server/openapi-breaking.md`**: one line each, with the date, the method and path, oasdiff's text, and what replaces it, which the changelog lists too ([ADR 0037](0037-what-the-api-promises-its-clients.md)). The file's header says the form oasdiff matches. It is emptied at each release, once the changelog's section for the release lists what it held, so that an old line cannot pass a new break that oasdiff words the same.
- **The job reads only**: the workflow's `contents: read`, a checkout that keeps no token, and nothing uploaded. It starts with Harden-Runner in audit mode, as every job that picks no other check does ([ADR 0068](0068-record-what-each-ci-job-connects-to-with-harden-runner.md)), whose agent reports the job's connections to StepSecurity; the checkout and the download of oasdiff reach GitHub alone.
- **The maintainer makes it a required check** of the `main` ruleset, once it has passed on `main`, as [`.github/AGENTS.md`](../../.github/AGENTS.md) asks of every new job of a workflow that `ci.yml` calls: until then, a pull request can merge while it fails.

## Consequences

- ADR 0037's "Nothing checks REST compatibility mechanically" no longer holds: what oasdiff rates ERR fails until the change declares it, and the declaration is reviewed in the diff, re-runs the check, and stays in the history.
- What oasdiff does not rate ERR, after `server/openapi-levels.txt`, still rests on review. A change to that file, like one to the job, is reviewed in its diff: one that lowers a level says why.
- A removal of an operation, a request parameter or a request property that was deprecated passes, as oasdiff allows it; ADR 0037's rule that what is deprecated stays for a release still rests on review.
- Each new oasdiff release may word its findings differently, so moving the version can make a declared line match nothing: the file is empty after each release, and a move is tried on the change that makes it.
- A project made from an earlier commit copies the job, `server/openapi-breaking.md`, `server/openapi-levels.txt` and the line of the release steps, and requires the job in its ruleset.
