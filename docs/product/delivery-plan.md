# Delivery plan

| Field | Value |
|---|---|
| Document ID | DOC-08 |
| Product or service | Bento, the Rust API framework: its first release (0.1.0), 0.2.0, 0.3.0, 0.4.0 and 0.5.0 |
| Owner | Maintainer |
| Reviewers | Maintainer, in pull request review |
| Status | Draft |
| Version | 0.1 |
| Last reviewed | 2026-12-30 |
| Review trigger | When a pull request is added to, merged from or dropped from the release, or a gate changes |
| Related work | [PRD](prd.md), [roadmap](roadmap.md), [risks](risks.md), [status](status.md), [test report](test-report.md), [open pull requests](https://github.com/nilesuan/bento-rs/pulls) |

## Goal and boundaries

- **Intended outcome and release scope:** release 0.1.0, with every capability in the [PRD](prd.md), on `main`. Then 0.2.0, as the maintainer decided on 2026-12-15: the fixes for the five vulnerabilities of 0.1.0 ([KI-27](known-issues.md#ki-27-five-vulnerabilities-of-010)), with every change merged into `main` since 0.1.0, and on 2026-12-16 that it waits for the fixes of KI-08, KI-17, KI-26 and KI-28's weaknesses still open then. Then 0.3.0, as the maintainer decided on 2026-12-24: every change merged into `main` since 0.2.0, with the fixes of KI-29 and KI-31 to KI-44 ([known issues](known-issues.md#known-issues)). Then 0.4.0, as the maintainer proposed on 2026-12-26: every change merged into `main` since 0.3.0, with the fixes of KI-06 and KI-45 to KI-62. Then 0.5.0, as the maintainer asked on 2026-12-29: every change merged into `main` since 0.4.0, the first release that a project can take as packages, with the fixes of KI-07, KI-74 and KI-85.
- **Invariants that must remain true at every merge:**
  - every CI check passes;
  - no module depends on another, and no inner layer on a framework;
  - a merged migration is never edited;
  - no secret appears in Debug output or logs;
  - the docs describe the code as it is.
- **Exclusions:** those of the [PRD](prd.md#scope-and-non-goals).
- **Accountable delivery owner and decision owner:** Maintainer.
- **Planning assumptions and confidence:** one maintainer decides and releases, and a coding agent implements each request as a pull request, which since 2026-12-23 it also reviews and merges ([below](#planned-agent-contribution)). Confidence in the order is high, since the stack is built. How long the reviews take is unknown.

## Ordered work

Each pull request of the stack is based on the one before it, so each holds every change below it. Unrelated fixes went into pull requests of their own (#7 and #9), as the maintainer asked. Since the stack merged, each pull request is based on `main` and squash-merged into it, and its CI run on `main` is in the [test report](test-report.md#ci-runs-on-main-since-the-stack). Effort was not estimated or tracked.

| Step | Deliverable | Owner | Dependency | Estimate and confidence | Acceptance evidence |
|---|---|---|---|---|---|
| 0 | The first commit: modules, layers, REST and GraphQL, users and orders, AGENTS.md (`main`, `0b2231d`) | Maintainer | None | Done | On `main` |
| 1 | #1 identity, access and notifications | Maintainer | Step 0 | Merged, 2026-12-05 | CI on the pull request |
| 2 | #2 files, local or S3 | Maintainer | #1 | Merged, 2026-12-05 | CI on the pull request |
| 3 | #3 a database and cache per module, when needed | Maintainer | #2 | Merged, 2026-12-05 | CI on the pull request |
| 4 | #4 feature flags, off by default | Maintainer | #3 | Merged, 2026-12-05 | CI on the pull request |
| 5 | #5 modules that never depend on each other | Maintainer | #4 | Merged, 2026-12-05 | CI on the pull request |
| 6 | #6 identity providers over OIDC | Maintainer | #5 | Merged, 2026-12-05 | CI on the pull request |
| 7 | #7 fix: email bodies kept out of Debug output | Maintainer | #6 | Merged, 2026-12-05 | CI on the pull request |
| 8 | #8 email through providers' APIs | Maintainer | #7 | Merged, 2026-12-05 | CI on the pull request |
| 9 | #9 fix: the Docker build cache | Maintainer | #8 | Merged, 2026-12-05 | CI on the pull request |
| 10 | #10 observability: OpenTelemetry and Sentry | Maintainer | #9 | Merged, 2026-12-05 | CI on the pull request |
| 11 | #11 pagination by cursor | Maintainer | #10 | Merged, 2026-12-05 | CI on the pull request |
| 12 | #12 background jobs, in Postgres | Maintainer | #11 | Merged, 2026-12-05 | CI on the pull request |
| 13 | #13 jobs in SQS | Maintainer | #12 | Merged, 2026-12-05 | CI on the pull request |
| 14 | #14 jobs in RabbitMQ | Maintainer | #13 | Merged, 2026-12-05 | CI on the pull request |
| 15 | #16 this documentation set | Maintainer | #14 | Merged, 2026-12-05 | CI on the pull request |
| 16 | #17 CI that checks only what a change can affect | Maintainer | #16 | Merged, 2026-12-05 | CI on the pull request |
| 17 | #18 fix: the image on Debian 13 (KI-01) | Maintainer | #17 | Merged, 2026-12-05 | CI on the pull request |
| 18 | #19 fix: the example `AUTH_JWT_SECRET` refused (KI-11) | Maintainer | #18 | Merged, 2026-12-05 | CI on the pull request |
| 19 | #20 fix: limits on `/graphql` (KI-10) | Maintainer | #19 | Merged, 2026-12-05 | CI on the pull request |
| 20 | #21 the minimum Rust is 1.94.1, and the AWS SDK crates are current (DEBT-02) | Maintainer | #20 | Merged, 2026-12-05 | CI on the pull request |
| 21 | #22 rules for changing the database schema, for people and agents, and `cargo xtask migrations` in CI | Maintainer | #21 | Merged, 2026-12-05 | CI on the pull request |
| 22 | #23 groups, and policies attached to groups and users | Maintainer | #22 | Merged, 2026-12-05 | CI on the pull request |
| 23 | #24 service accounts: OAuth's client credentials grant, client secrets that expire and that programs rotate, and roles, groups and policies for them | Maintainer | #23 | Merged, 2026-12-05 | CI on the pull request |
| 24 | #25 signing out stops access tokens at once: a list of revoked tokens in Redis, shared by every instance | Maintainer | #24 | Merged, 2026-12-05 | CI on the pull request |
| 25 | #26 every primary key is made of UUIDs, and a migration is merged once it is on `main`: the access, identity and features migrations rewritten | Maintainer | #25 | Merged, 2026-12-05 | CI on the pull request |
| 26 | #27 resources are named by URNs, `urn:bento::orders:order/<id>`, with an empty slot for a tenant, and policies match them with wildcards in any part | Maintainer | #26 | Merged, 2026-12-05 | CI on the pull request |
| 27 | #28 the image: pinned by digest and commit, scanned in CI, published signed with an SBOM and provenance from a version tag, and run read-only | Maintainer | #27 | Merged, 2026-12-05 | CI on the pull request; the release workflow at the first tag, `v0.1.0`, which passed in run [48886273034](https://github.com/nilesuan/bento-rs/actions/runs/48886273034) on 2026-12-11 |
| 28 | #29 instructions for agents by folder: an AGENTS.md in each folder with rules of its own, imported by a CLAUDE.md, and a check that keeps the files paired, linked, and within Codex's 32 KiB | Maintainer | #28 | Merged, 2026-12-05 | CI on the pull request |
| 29 | #30 the server stops at start when it cannot write in `FILES_LOCAL_DIR`, rather than fail each upload ([KI-21](known-issues.md)) | Maintainer | #29 | Merged, 2026-12-05 | CI on the pull request |
| 30 | #32 fixes from the review of #1: sent emails keep no link (KI-04) and the `log` transport logs no body (KI-12); refused control characters; an older build leaves a newer one's built-ins (ADR 0032, part of KI-14); sign-in, session lifetime, `migrate` without the JWT secret; the exceptions to rules 6 and 13 (ADRs 0033, 0034) | Maintainer | #30 | Merged, 2026-12-05 | CI on the pull request |
| 31 | #33 the image runs on distroless without OpenSSL, which bento never used, and CI and a release start its binary (ADR 0035) | Maintainer | #32 | Merged, 2026-12-05 | CI on the pull request |
| Merge | Merge the stack from the top down, with merge commits: each pull request into the one below it, then #1, which then holds the whole stack with the fixes for KI-01 (#18), KI-11 (#19), KI-10 (#20), KI-21 (#30), and KI-04 and KI-12 (#32), and the image's scan passing again (#33), into `main`. #26 rewrites migrations that #1 to #25 add, so they reach `main` together ([ADR 0027](../adr/0027-merged-means-on-the-default-branch.md)): merging #1 first would put the old migrations on `main`, and the check would then refuse #26 | Maintainer | Every review | Done on 2026-12-05, 22:01 UTC: `main` is `ce0be9a` | CI passes on each pull request as it is merged, and on `main` after #1 ([test report](test-report.md)) |
| 32 | #34 docs: the stack is on `main`, and `main` is protected | Maintainer | `main` | Merged, 2026-12-05 | CI on the pull request and on `main` |
| 33 | #46 fix: a warning at each start with `MAIL_TRANSPORT=log`, which sends no email (KI-12) | Maintainer | `main` | Merged, 2026-12-06 | CI on the pull request and on `main` |
| 34 | #41 CORS, off until a setting lists the allowed origins (KI-03) | Maintainer | `main` | Merged, 2026-12-06 | CI on the pull request and on `main` |
| 35 | #40 every error answers in problem details | Maintainer | `main` | Merged, 2026-12-06 | CI on the pull request and on `main` |
| 36 | #35 docs: version numbers, the API's promise to clients, and the decisions of 2026-12-05 (ADRs 0036, 0037) | Maintainer | `main` | Merged, 2026-12-06 | CI on the pull request and on `main` |
| 37 | #37 deleting what the modules keep once its retention period has passed (KI-05, ADR 0039) | Maintainer | `main` | Merged, 2026-12-06 | CI on the pull request and on `main` |
| 38 | #43 a record of who changed who may do what, and when (KI-15, ADR 0041) | Maintainer | `main` | Merged, 2026-12-06 | CI on the pull request and on `main` |
| 39 | #39 fix: GraphQL gets only the values its `Int` can hold; five fields nullable | Maintainer | `main` | Merged, 2026-12-06 | CI on the pull request and on `main` |
| 40 | #38 fix: a provider's address only if it says it confirmed it (KI-13, ADR 0043) | Maintainer | `main` | Merged, 2026-12-06 | CI on the pull request and on `main` |
| 41 | #45 fix: `bento work` starts while the identity provider is down, and the commands that repair access while it or RabbitMQ is | Maintainer | `main` | Merged, 2026-12-06 | CI on the pull request and on `main` |
| 42 | #42 limits on sign-in, sign-up, email and token attempts (KI-02, ADR 0038) | Maintainer | `main` | Merged, 2026-12-06 | CI on the pull request and on `main` |
| 43 | #44 drain before stopping, probes for `bento work`, and the build's commit (ADR 0044) | Maintainer | `main` | Merged, 2026-12-06 | CI on the pull request and on `main` |
| 44 | #36 fix: an older release leaves a newer one's jobs and built-ins (KI-14, ADR 0040) | Maintainer | `main` | Merged, 2026-12-06 | CI on the pull request and on `main` |
| 45 | #47 erasing a user and their data in every module (KI-16, ADR 0042) | Maintainer | `main` | Merged, 2026-12-06 | CI on the pull request and on `main` |
| 46 | #48 docs: the roadmap plans the OpenAPI document (KI-08) | Maintainer | `main` | Merged, 2026-12-06 | CI on `main` |
| Release | Release 0.1.0: the changelog's release section, a tag and a GitHub release | Maintainer | Merge, and steps 32 to 46 | Done, 2026-12-11 | The tag `v0.1.0` on `d4873ee`, and its [GitHub release](https://github.com/nilesuan/bento-rs/releases/tag/v0.1.0) ([status](status.md#boundary-decision-and-updates)) |
| Release 0.2.0 | Release 0.2.0: KI-27's fixes, and those of KI-08, KI-17, KI-26 and KI-28, with every change since 0.1.0; the changelog's release section, a tag and a GitHub release, then the five advisories marked as patched in it | Maintainer | #150, #175 and #182, merged by 2026-12-16; the fixes of KI-08, KI-17, KI-26 and KI-28, merged by 2026-12-22 at 23:20Z | Done, 2026-12-23 | The tag `v0.2.0` on `0bd03ef`, its image and its [GitHub release](https://github.com/nilesuan/bento-rs/releases/tag/v0.2.0), and the five advisories, which name 0.2.0 as patched ([status](status.md#boundary-decision-and-updates)) |
| Release 0.3.0 | Release 0.3.0: every change since 0.2.0, with the fixes of KI-29 and KI-31 to KI-44; the changelog's release section, a tag and a GitHub release, then the advisories of what it fixes, published with it as the patched version | Maintainer | Every change merged by 2026-12-24 at 18:39Z | Done, 2026-12-25 | The tag `v0.3.0` on `ddb6b1d`, its image, its [GitHub release](https://github.com/nilesuan/bento-rs/releases/tag/v0.3.0) and the ten advisories, which name 0.3.0 as patched ([status](status.md#boundary-decision-and-updates)) |
| Release 0.4.0 | Release 0.4.0: every change since 0.3.0, with the fixes of KI-06 and KI-45 to KI-62; the changelog's release section, a tag and a GitHub release, then the advisories of what it fixes, published with it as the patched version | Maintainer | Every change merged by 2026-12-27 at 00:26Z | Done, 2026-12-27 | The tag `v0.4.0` on `678fcd7`, its image, its [GitHub release](https://github.com/nilesuan/bento-rs/releases/tag/v0.4.0) and seventeen advisories, which name 0.4.0 as patched ([status](status.md#boundary-decision-and-updates)) |
| Release 0.5.0 | Release 0.5.0: every change since 0.4.0, with the fixes of KI-07, KI-74 and KI-85; the changelog's release section, a tag and a GitHub release, then the one advisory of what it fixes that the Maintainer chose on 2026-12-30, #464's, published with it as the patched version | Maintainer | Every change merged before the release's pull request | Done, 2026-12-31 | The tag `v0.5.0` on `609e53f`, its image, its [GitHub release](https://github.com/nilesuan/bento-rs/releases/tag/v0.5.0) and the advisory of #464, which names 0.5.0 as patched ([status](status.md#boundary-decision-and-updates)) |
| First project | The first project made from 0.1.0 | Maintainer | Release | Unknown | The project builds and passes CI after `cargo xtask rename` |

**#15 and #31 were not part of the stack.** #15 added the Claude Code GitHub workflows, and #31 made the review check a pull request's head and base before it queues. Both were squash-merged into `main` on 2026-12-05, before the stack. Since 2026-12-05 the review workflow is turned off, and only the maintainer starts Claude in GitHub, until the maintainer decides otherwise ([AI-assisted delivery](ai-assisted-delivery.md#enforcement-design)).

**How the stack merged.** On 2026-12-05 the maintainer merged it from the top down, with merge commits: #33 into #32, each pull request into the one below it, then #1 into `main`. Each branch already held the one below it, so every merge carried the code that #33's CI had tested; #1's CI passed on it with `main`'s own commits, #15 and #31. No pull request carries an approving review on GitHub: the maintainer merged after the review of #1 and its fixes (#32). The merged branches were then deleted.

## Milestones and decisions

| Milestone | Entry condition | Exit evidence | Target date or range | Decision owner |
|---|---|---|---|---|
| The stack is complete | Every requested capability has a pull request | #1 to #14, #16 and #17 open, each with CI passing | Reached on 2026-12-04. The fixes before 0.1.0 follow it | Maintainer |
| The fixes decided on 2026-12-05 are merged | The maintainer's decisions on the known issues and the PRD's questions | #35 to #47 merged, each passing CI on `main` ([test report](test-report.md#ci-runs-on-main-since-the-stack)) | Reached on 2026-12-06 | Maintainer |
| Release 0.1.0 | The stack is reviewed and merged in order; the release gates below pass on `main` | A `v0.1.0` tag, a GitHub release and a dated section in the [changelog](../../CHANGELOG.md) | Reached on 2026-12-11 | Maintainer |
| Release 0.2.0 | KI-27's fixes on `main`, #150, #175 and #182 merged, and the fixes of KI-08, KI-17, KI-26 and KI-28; the release gates below pass on the release commit | A `v0.2.0` tag, a GitHub release, a dated section in the [changelog](../../CHANGELOG.md#020---2026-12-23), and the five advisories marked as patched in 0.2.0 | Reached on 2026-12-23 | Maintainer |
| Release 0.3.0 | The release gates below pass on the release commit | A `v0.3.0` tag, a GitHub release, a dated section in the [changelog](../../CHANGELOG.md#030---2026-12-25), and the advisories of what it fixes, published | Reached on 2026-12-25 | Maintainer |
| Release 0.4.0 | The release gates below pass on the release commit | A `v0.4.0` tag, a GitHub release, a dated section in the [changelog](../../CHANGELOG.md#040---2026-12-27), and the advisories of what it fixes, published | Reached on 2026-12-27 | Maintainer |
| Release 0.5.0 | The release gates below pass on the release commit | A `v0.5.0` tag, a GitHub release, a dated section in the [changelog](../../CHANGELOG.md#050---2026-12-31), and the one advisory of what it fixes that the Maintainer chose on 2026-12-30, #464's, published | Reached on 2026-12-31 | Maintainer |
| The first project | 0.1.0 released | A project built on Bento that compiles and passes CI | Not set | Maintainer |

## Capacity and budget

One maintainer decides and releases. A coding agent writes the pull requests, and since 2026-12-23 reviews and merges them ([below](#planned-agent-contribution)). There is no budget: GitHub hosts the repository, and its Actions run CI, which is free for public repositories. The cost of agent use is not tracked here. The contingency, if reviews take long, is to merge the reviewed bottom of the stack first; later pull requests keep working on top of it.

## Risks and coordination

The [risk and dependency register](risks.md) holds the risks. The critical one for this plan was RISK-02: a change asked for in an early pull request had to be carried up through every later one. It closed when the stack merged, on 2026-12-05. Coordination happens in the pull requests themselves: each description states what changed, why, how it was tested, and what it is based on.

## Ready and done

- **Ready to implement:** the maintainer has asked for the change. Its scope fits one pull request, or unrelated parts are split. Questions that would change the design are answered first, and it is based on the right branch.
- **Done for a work item:** the [definition of done](../../AGENTS.md#definition-of-done):
  - `cargo fmt`, clippy with `-D warnings`, and the tests pass, the ignored suites included when the change touches what they test;
  - new behaviour has tests at the lowest level that shows it;
  - the docs and an ADR are updated;
  - the commit follows Conventional Commits;
  - the pull request description records the evidence.
- **Done for a release:**
  - every pull request is merged, the fixes for KI-01, KI-10 and KI-11 included (#18, #20 and #19), and the release commit holds all three;
  - the stack's security review is done ([register](register.md));
  - the release gates pass on `main`;
  - the [known issue gate](known-issues.md#known-issues) is met: KI-06 to KI-09 and KI-17 to KI-20 have recorded decisions, the other open issues are closed, and closure evidence covers every fix required for 0.1.0;
  - each break that [`server/openapi-breaking.md`](../../server/openapi-breaking.md) or [`server/graphql-breaking.md`](../../server/graphql-breaking.md) declares is in the release's section of the changelog, and neither file holds a declaration any more (ADRs [0090](../adr/0090-fail-a-change-that-breaks-a-rest-client-unless-it-says-so.md) and [0238](../adr/0238-fail-a-change-that-breaks-a-graphql-client-unless-it-says-so.md));
  - the [changelog](../../CHANGELOG.md) has the release's section, and its number follows [ADR 0036](../adr/0036-version-numbers-say-what-porting-costs.md): a patch only fixes, a minor adds, and a major, or a minor before 1.0.0, changes what a project's modules are built on;
  - [status](status.md) records the release.

  For 0.1.0, the maintainer decided on 2026-12-11 to release without the security review and the reviews that FR-19, FR-20, NFR-08, NFR-11 and NFR-17 rest on, each accepted as NOT RUN, with an issue to follow it up ([status](status.md#boundary-decision-and-updates)).

  For 0.2.0, the maintainer decided on 2026-12-15 to release KI-27's fixes, once #150, #175 and #182 had merged, which they had by 2026-12-16, and on 2026-12-16 that it waits for the fixes of KI-08, KI-17, KI-26 and KI-28's weaknesses still open then, which had all merged by 2026-12-22 at 23:20Z ([status](status.md#boundary-decision-and-updates)). The changelog has its section, and status records the decisions. They record no check of the [known issue gate](known-issues.md#known-issues), whose wording is 0.1.0's, nor a security review of the code merged since 0.1.0's; the review that FR-19 and FR-20 rest on, #133, has not run, and NFR-17's, #136, ran on 2026-12-23 on 0.1.0's pull requests alone.

  For 0.3.0, the maintainer decided on 2026-12-24 to release every change merged since 0.2.0 ([status](status.md#boundary-decision-and-updates)). The changelog has its section, and status records the decision. It records no check of the [known issue gate](known-issues.md#known-issues), nor a security review of the code merged since 0.1.0's; #133 has not run, and NFR-17's review has not run on the pull requests of 0.2.0 or 0.3.0.

  For 0.4.0, the maintainer proposed on 2026-12-26 to release every change merged since 0.3.0, and released it on 2026-12-27 ([status](status.md#boundary-decision-and-updates)). The changelog has its section, and status records the proposal and the release. It records no check of the [known issue gate](known-issues.md#known-issues), nor a security review of the code merged since 0.1.0's; #133 has not run, and NFR-17's review has not run on the pull requests of 0.2.0, 0.3.0 or 0.4.0.

  For 0.5.0, the maintainer asked on 2026-12-29 for every change merged since 0.4.0, and the group planned for it, to be released, and it was released on 2026-12-31 ([status](status.md#boundary-decision-and-updates)). The changelog has its section, and status records the request and the release. It records no security review of the code merged since 0.1.0's, and NFR-17's review has not run on the pull requests of 0.2.0 to 0.5.0. T-08's review, which 0.1.0 to 0.4.0 were released without, ran on 2026-12-30, and passed, with #557 open ([test report](test-report.md)).

**Release gates.** The CI checks on the release commit, from a run that checks everything, as each push to `main` does ([ADR 0045](../adr/0045-test-in-tiers.md)):
- the checks of each push: What changed, Format and lint, Tests without services, Proofs (since [ADR 0091](../adr/0091-prove-what-tests-cannot-cover-with-verus.md)), Migrations, Unused dependencies, Dependencies (since #115), Workflow lint, Workflow security (since #155), Secrets (since #157), Code patterns (since #162) and Doc warnings;
- the checks of each pull request: What the pull request changes, Integration tests, Minimum Rust version, Docker image, Fuzzing (since #159), New project (since #509), API journeys (since #574), REST compatibility (since #67) and GraphQL compatibility (since #580).

Since #155, `release.yml` holds those of them that the `main` ruleset requires when the release runs: it refuses a commit whose push run of `ci.yml` did not pass each one ([ADR 0059](../adr/0059-check-the-workflows-security-with-zizmor.md)). Since 2026-12-13, the ruleset requires Workflow security, Secrets, Fuzzing and Code patterns too, since 2026-12-23 Proofs and REST compatibility, since 2026-12-30 New project, and since 2027-01-02 API journeys and GraphQL compatibility. A tag runs the `release.yml` of the commit it names, so a commit from before #155 is held to its run's result alone, and one from between #155 and #623 is refused, since its run has no GraphQL compatibility: release a later one.

Branch protection on `main` must require the same jobs, as a branch and a pull request run them, both What changed jobs included, since a skipped check counts as passed ([risks](risks.md), RISK-09). From 2026-12-05 to 2026-12-07, it required the six jobs of the one workflow, then the eleven of the tiers, from 2026-12-09 the twelve, with Dependencies ([ADR 0056](../adr/0056-check-every-crates-advisories-and-licences.md)), since 2026-12-13 sixteen, with Workflow security, Secrets, Fuzzing and Code patterns, since 2026-12-23 eighteen, with Proofs and REST compatibility, since 2026-12-30 nineteen, with New project, and since 2027-01-02 twenty-one, with API journeys and GraphQL compatibility, each once it had passed on `main`. It asks for no approving review, since one maintainer cannot approve their own pull request. Since 2026-12-08, a ruleset named `main` holds it, in place of the classic protection. It also requires a linear history, and refuses force pushes and the branch's deletion. A commit lands only once the checks have passed on it, so in practice through a pull request, squash-merged, the repository's only merge method; an admin could pass the ruleset only through a pull request, never by a push, and since 2026-12-25 nobody can: it lists no one who may bypass it. It requires no pull request as such: with that rule, a review that requests changes, such as CodeRabbit's, blocks the merge until its author approves. The ruleset does not require signed commits. If that rule is enabled, GitHub checks the commits introduced by the pull request as well as signing the final squash commit. An unsigned commit can block the merge; rewrite and sign the unsigned commits on the pull request branch. A second ruleset, `release tags`, lets only an admin create, move or delete a `v*` tag, since such a tag publishes a release, and since 2026-12-26 the Write role too, which is [one other person's](../../GOVERNANCE.md#if-the-maintainer-is-away). Since 2026-12-09, the `main` ruleset also requires CodeQL's results: a pull request cannot merge while CodeQL reports on it an alert of high or critical security severity, or one of error severity, or while CodeQL is still running on it. The rule holds Dependabot's pull requests too since #408, when a workflow took over from code scanning's default setup ([ADR 0211](../adr/0211-run-codeql-from-a-workflow.md)).

## Verification and change handling

[testing.md](../testing.md) holds the test approach, and the [test report](test-report.md) the evidence for this release. A change in scope arrives as a request from the maintainer, and becomes a pull request of its own, based on `main`, and squash-merged into it once its CI passes. Until the stack merged, on 2026-12-05, a change became a new pull request at the top of the stack, and a fix to something earlier in it went in the pull request where the defect was introduced, and was carried up. Commitments are revisited at each milestone.

## Planned agent contribution

A coding agent implements every pull request, with the maintainer as the accountable owner, under [AGENTS.md](../../AGENTS.md).
- **Records:** the request is the task record; the pull request description is the output and its run record.
- **Review:** since 2026-12-23, as the maintainer decided while CodeRabbit is paused, a coding agent has each pull request reviewed by a separate reviewer that has not seen its reasoning, and merges it once every required check passes ([status](status.md#boundary-decision-and-updates)). A release waits for the maintainer, who tags and publishes it, or asks an agent for that step.
- **Evaluation:** CI and that review. Experiments against real brokers are recorded in the descriptions, such as #14's.
- **Limits:** no limits on retries, time or spend are set.
- **Throughput:** no evidence is recorded beyond the pull requests themselves.

[AI-assisted delivery](ai-assisted-delivery.md) holds the authority and controls.

## Completion check

- [x] Work is ordered by dependencies and has owners and acceptance evidence.
- [ ] Budget, capacity, risks, and estimate uncertainty are visible. Estimates were not made; the uncertainty is stated.
- [x] Ready, done, and release decision criteria are defined.
