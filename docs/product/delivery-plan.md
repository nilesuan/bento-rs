# Delivery plan

| Field | Value |
|---|---|
| Document ID | DOC-08 |
| Product or service | bento-rs, the Rust API template: its first release (0.1.0) |
| Owner | Maintainer |
| Reviewers | Maintainer, in pull request review |
| Status | Draft |
| Version | 0.1 |
| Last reviewed | 2026-12-05 |
| Review trigger | When a pull request is added to, merged from or dropped from the release, or a gate changes |
| Related work | [PRD](prd.md), [roadmap](roadmap.md), [risks](risks.md), [status](status.md), [test report](test-report.md), [open pull requests](https://github.com/nilesuan/bento-rs/pulls) |

## Goal and boundaries

- **Intended outcome and release scope:** release 0.1.0, the template with every capability in the [PRD](prd.md), on `main`.
- **Invariants that must remain true at every merge:**
  - every CI check passes;
  - no module depends on another, and no inner layer on a framework;
  - a merged migration is never edited;
  - no secret appears in Debug output or logs;
  - the docs describe the code as it is.
- **Exclusions:** those of the [PRD](prd.md#scope-and-non-goals).
- **Accountable delivery owner and decision owner:** Maintainer.
- **Planning assumptions and confidence:** one maintainer reviews and merges, and a coding agent implements each request as a pull request. Confidence in the order is high, since the stack is built. How long the reviews take is unknown.

## Ordered work

Each pull request is based on the one before it, so each holds every change below it. Unrelated fixes went into pull requests of their own (#7 and #9), as the maintainer asked. Effort was not estimated or tracked.

| Step | Deliverable | Owner | Dependency | Estimate and confidence | Acceptance evidence |
|---|---|---|---|---|---|
| 0 | Initial template: modules, layers, REST and GraphQL, users and orders, AGENTS.md (`main`, `0b2231d`) | Maintainer | None | Done | On `main` |
| 1 | #1 identity, access and notifications | Maintainer | Step 0 | Done; in review | CI on the pull request |
| 2 | #2 files, local or S3 | Maintainer | #1 | Done; in review | CI on the pull request |
| 3 | #3 a database and cache per module, when needed | Maintainer | #2 | Done; in review | CI on the pull request |
| 4 | #4 feature flags, off by default | Maintainer | #3 | Done; in review | CI on the pull request |
| 5 | #5 modules that never depend on each other | Maintainer | #4 | Done; in review | CI on the pull request |
| 6 | #6 identity providers over OIDC | Maintainer | #5 | Done; in review | CI on the pull request |
| 7 | #7 fix: email bodies kept out of Debug output | Maintainer | #6 | Done; in review | CI on the pull request |
| 8 | #8 email through providers' APIs | Maintainer | #7 | Done; in review | CI on the pull request |
| 9 | #9 fix: the Docker build cache | Maintainer | #8 | Done; in review | CI on the pull request |
| 10 | #10 observability: OpenTelemetry and Sentry | Maintainer | #9 | Done; in review | CI on the pull request |
| 11 | #11 pagination by cursor | Maintainer | #10 | Done; in review | CI on the pull request |
| 12 | #12 background jobs, in Postgres | Maintainer | #11 | Done; in review | CI on the pull request |
| 13 | #13 jobs in SQS | Maintainer | #12 | Done; in review | CI on the pull request |
| 14 | #14 jobs in RabbitMQ | Maintainer | #13 | Done; in review | CI on the pull request |
| 15 | #16 this documentation set | Maintainer | #14 | Done; in review | CI on the pull request |
| 16 | #17 CI that checks only what a change can affect | Maintainer | #16 | Done; in review | CI on the pull request |
| 17 | #18 fix: the image on Debian 13 (KI-01) | Maintainer | #17 | Done; in review | CI on the pull request |
| 18 | #19 fix: the example `AUTH_JWT_SECRET` refused (KI-11) | Maintainer | #18 | Done; in review | CI on the pull request |
| 19 | #20 fix: limits on `/graphql` (KI-10) | Maintainer | #19 | Done; in review | CI on the pull request |
| 20 | #21 the minimum Rust is 1.94.1, and the AWS SDK crates are current (DEBT-02) | Maintainer | #20 | Done; in review | CI on the pull request |
| 21 | #22 rules for changing the database schema, for people and agents, and `cargo xtask migrations` in CI | Maintainer | #21 | Done; in review | CI on the pull request |
| 22 | #23 groups, and policies attached to groups and users | Maintainer | #22 | Done; in review | CI on the pull request |
| 23 | #24 service accounts: OAuth's client credentials grant, client secrets that expire and that programs rotate, and roles, groups and policies for them | Maintainer | #23 | Done; in review | CI on the pull request |
| 24 | #25 signing out stops access tokens at once: a list of revoked tokens in Redis, shared by every instance | Maintainer | #24 | Done; in review | CI on the pull request |
| 25 | #26 every primary key is made of UUIDs, and a migration is merged once it is on `main`: the access, identity and features migrations rewritten | Maintainer | #25 | Done; in review | CI on the pull request |
| 26 | #27 resources are named by URNs, `urn:bento::orders:order/<id>`, with an empty slot for a tenant, and policies match them with wildcards in any part | Maintainer | #26 | Done; in review | CI on the pull request |
| 27 | #28 the image: pinned by digest and commit, scanned in CI, published signed with an SBOM and provenance from a version tag, and run read-only | Maintainer | #27 | Done; in review | CI on the pull request; the release workflow at the first tag |
| 28 | #29 instructions for agents by folder: an AGENTS.md in each folder with rules of its own, imported by a CLAUDE.md, and a check that keeps the files paired, linked, and within Codex's 32 KiB | Maintainer | #28 | Done; in review | CI on the pull request |
| 29 | #30 the server stops at start when it cannot write in `FILES_LOCAL_DIR`, rather than fail each upload ([KI-21](known-issues.md)) | Maintainer | #29 | Done; in review | CI on the pull request |
| 30 | #32 fixes from the review of #1: sent emails keep no link (KI-04) and the `log` transport logs no body (KI-12); refused control characters; an older build leaves a newer one's built-ins (ADR 0032, part of KI-14); sign-in, session lifetime, `migrate` without the JWT secret; the exceptions to rules 6 and 13 (ADRs 0033, 0034) | Maintainer | #30 | Done; in review | CI on the pull request |
| Merge | Merge the stack from the top down, with merge commits: each pull request into the one below it, then #1, which then holds the whole stack with the fixes for KI-01 (#18), KI-11 (#19), KI-10 (#20), KI-21 (#30), and KI-04 and KI-12 (#32), into `main`. #26 rewrites migrations that #1 to #25 add, so they reach `main` together ([ADR 0027](../adr/0027-merged-means-on-the-default-branch.md)): merging #1 first would put the old migrations on `main`, and the check would then refuse #26 | Maintainer | Every review | Unknown: depends on review | CI passes on each pull request as it is merged, and on `main` after #1 |
| Release | Release 0.1.0: the changelog's release section, a tag and a GitHub release | Maintainer | Merge | Unknown | The tag and the release on GitHub |
| First project | The first project made from 0.1.0 | Maintainer | Release | Unknown | The project builds and passes CI after `cargo xtask rename` |

**#15 is not part of the stack.** The maintainer opened it to add the Claude Code GitHub workflows: a review of each pull request, and `@claude` mentions answered in GitHub Actions. It is based on `main`, touches only `.github/workflows/`, and can merge before or after the stack.

**Merging the stack.** Merge from the bottom (#1) up.
- **With a merge commit,** `main` gains the pull request's own commits, so the next pull request needs only its base changed to `main`. GitHub does that when the merged branch is deleted. The repository does not delete merged branches by itself, so delete each one, or turn on "Automatically delete head branches".
- **With a squash or a rebase,** `main` gains new commits, and the next branch still holds the old ones. Before merging each pull request, record its branch's tip: `git rev-parse <merged branch>`. Then rebase the next branch onto `main` from that tip, so that only its own commits are replayed: `git rebase --onto main <recorded tip> <next branch>`, and push it with `git push --force-with-lease`.

## Milestones and decisions

| Milestone | Entry condition | Exit evidence | Target date or range | Decision owner |
|---|---|---|---|---|
| The stack is complete | Every requested capability has a pull request | #1 to #14, #16 and #17 open, each with CI passing | Reached on 2026-12-05. The fixes before 0.1.0 follow it | Maintainer |
| Release 0.1.0 | The stack is reviewed and merged in order; the release gates below pass on `main` | A `v0.1.0` tag, a GitHub release and a dated section in the [changelog](../../CHANGELOG.md) | Not set | Maintainer |
| The first project | 0.1.0 released | A repository created from the template that builds and passes CI | Not set | Maintainer |

## Capacity and budget

One maintainer reviews and releases. A coding agent writes the pull requests. There is no budget: GitHub hosts the repository, and its Actions run CI, which is free for public repositories. The cost of agent use is not tracked here. The contingency, if reviews take long, is to merge the reviewed bottom of the stack first; later pull requests keep working on top of it.

## Risks and coordination

The [risk and dependency register](risks.md) holds the risks. The critical one for this plan is RISK-02: a change asked for in an early pull request has to be carried up through every later one. Coordination happens in the pull requests themselves: each description states what changed, why, how it was tested, and what it is stacked on.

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
  - the other [known issues](known-issues.md) have a decision;
  - the [changelog](../../CHANGELOG.md) has the release's section;
  - [status](status.md) records the release.

**Release gates.** The CI checks on the release commit, from a run that checks everything, as each push to `main` does ([ADR 0022](../adr/0022-check-what-a-change-affects.md)):
- What changed;
- Format and lint;
- Migrations;
- Minimum Rust version;
- Test (with Postgres, S3, SQS, RabbitMQ and Redis);
- Docker image.

`main` has no branch protection, so nothing enforces them before a merge but review. Requiring them, What changed included, is an open action ([risks](risks.md), RISK-09): on a pull request, a skipped check counts as passed.

## Verification and change handling

[testing.md](../testing.md) holds the test approach, and the [test report](test-report.md) the evidence for this release. A change in scope arrives as a request from the maintainer, and becomes a new pull request at the top of the stack. A fix to something earlier in the stack goes in the pull request where the defect was introduced, and is carried up. A fix unrelated to the stack goes in a pull request of its own. Commitments are revisited at each milestone.

## Planned agent contribution

A coding agent implements every pull request, with the maintainer as the accountable owner, under [AGENTS.md](../../AGENTS.md).
- **Records:** the request is the task record; the pull request description is the output and its run record.
- **Review:** the maintainer reviews each pull request. Agents never merge.
- **Evaluation:** CI and that review. Experiments against real brokers are recorded in the descriptions, such as #14's.
- **Limits:** no limits on retries, time or spend are set.
- **Throughput:** no evidence is recorded beyond the pull requests themselves.

[AI-assisted delivery](ai-assisted-delivery.md) holds the authority and controls.

## Completion check

- [x] Work is ordered by dependencies and has owners and acceptance evidence.
- [ ] Budget, capacity, risks, and estimate uncertainty are visible. Estimates were not made; the uncertainty is stated.
- [x] Ready, done, and release decision criteria are defined.
