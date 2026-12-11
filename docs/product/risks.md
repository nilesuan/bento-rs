# Risk and dependency register

| Field | Value |
|---|---|
| Document ID | DOC-09 |
| Product or service | bento-rs, the Rust API template: its first release (0.1.0) |
| Owner | Maintainer |
| Reviewers | Maintainer, in pull request review |
| Status | Draft |
| Version | 0.1 |
| Last reviewed | 2026-12-06 |
| Review trigger | At each release decision, when a dependency changes, and when a risk's warning indicator fires |
| Related work | [Delivery plan](delivery-plan.md), [assumptions](assumptions.md), [threat model](threat-model.md), [known issues](known-issues.md), [maintenance plan](maintenance-plan.md) |

## Assessment method

- **Likelihood:** Low (not expected within a year), Medium (could happen within a year), High (expected, or already happening).
- **Impact:** Low (an inconvenience), Medium (rework, or a project held up), High (a security or data problem in projects made from the template).
- **Priority:** the higher of the two, with ties broken by impact.

The template's risk appetite is the maintainer's. They may accept a residual risk for the template itself. A risk that lands in a deployed project is accepted by that project.

## Risks

<!-- coderabbit-ai-generated:v1 -->

<!-- coderabbit-ai-generated-section:v1:6445b4869ed1b0e3684b5702256a111a973f2e59593a3b378cb986ba5110de68 -->

| ID | Cause and possible event | Consequence | Likelihood and impact | Evidence | Mitigation or contingency | Owner | Review date | State |
|---|---|---|---|---|---|---|---|---|
| RISK-01 | A defect, or a security defect, ships in a release and is copied into projects | Projects made earlier keep it, since no update path reaches them | Medium, High | [ASM-08](assumptions.md) | Fixes are listed in the [changelog](../../CHANGELOG.md) with what to port. [SECURITY.md](../../SECURITY.md) takes private reports. An update path is on the [roadmap](roadmap.md) | Maintainer | 0.1.0 release | Open |
| RISK-02 | A long stack of pull requests is reviewed late, and an early one needs a change | The change has to be carried up through every later pull request, with conflicts | High, Medium | The stack's pull requests open at once ([delivery plan](delivery-plan.md#ordered-work)) | Review and merge from the bottom; rebase guidance in the [delivery plan](delivery-plan.md#ordered-work) | Maintainer | Weekly until merged | Closed on 2026-12-05: the stack merged into `main`, from the top down ([ADR 0027](../adr/0027-merged-means-on-the-default-branch.md)). Fixes since go to `main` one pull request at a time |
| RISK-03 | A project exposes the API with no rate limiting ([KI-02](known-issues.md)) | Passwords guessed at sign-in; sign-up and password reset used to send email in bulk | Medium, High | [Not included](../architecture.md#not-included-yet); [threat model](threat-model.md) | Since #20, `/graphql` limits its body and batch and runs one costly field per request ([KI-10](known-issues.md)), so a limit per request holds for GraphQL too. Decided on 2026-12-05: the template limits attempts, and offers CORS off by default, before 0.1.0, in pull requests of their own ([KI-02](known-issues.md#ki-02-no-rate-limiting)). #42 limits those attempts per address, and sign-in and the reset and verification links per email or user too, on by default ([ADR 0038](../adr/0038-limit-attempts.md)); #41 offers CORS. The rest of the API stays unlimited, for each project to limit at its proxy | Maintainer for the template; the project for its deployment | When those pull requests merge | Closed by #42 and #41, on 2026-12-06 ([closure evidence](known-issues.md#closure-evidence)): the rest of the API is each project's to limit |
| RISK-04 | Dependencies held at the releases that build on the minimum Rust version miss later fixes, as the AWS SDK crates did | A known vulnerability stays in the build | Low, Medium: since #21, none is held back | [ADR 0023](../adr/0023-minimum-rust-1-94-1.md) | Since #115, CI fails on a crate in `Cargo.lock` that an advisory names, held back or not ([ADR 0056](../adr/0056-check-every-crates-advisories-and-licences.md)); raise the minimum Rust version when a fix needs it ([maintenance plan](maintenance-plan.md)) | Maintainer | Each release | Open |
| RISK-05 | Dependabot's alerts and security updates are on, and watch `main` only, which holds the whole stack since 2026-12-05. Since #28, the image is scanned for high and critical vulnerabilities with a fix in the binary's crates and Debian's packages: on each push to `main`, and on a pull request that can change the image's crates or packages, which since #52 is one that changes a manifest, `Cargo.lock`, the toolchain, the Dockerfile or `.dockerignore`. Until #115, nothing checked the other crates, lower severities, or licences. Since then, the Dependencies job checks every crate that cargo resolves, on every platform, for any RustSec advisory, a yanked version, an unmaintained crate that a workspace crate depends on, a licence that `deny.toml` does not allow, and a source other than crates.io ([ADR 0056](../adr/0056-check-every-crates-advisories-and-licences.md)) | A vulnerable or incompatibly licensed crate is merged unnoticed | Medium, Medium | The repository's settings; no Dependabot alert on 2026-12-04; [commit.yml](../../.github/workflows/commit.yml) and [pull-request.yml](../../.github/workflows/pull-request.yml) have no such check. On 2026-12-07, a manual check found RUSTSEC-2026-0649 and RUSTSEC-2026-0650 affecting serde_json 1.0.154, which `Cargo.lock` held. No alert reported them, since GitHub's database had neither. The update to 1.0.157 fixed both (#73, `3c5ed3a`). On 2026-12-09, `cargo deny --locked check` passes on `9901fd5`, and fails on each case it is for: chrono's advisory without its ignore, or past its expiry; `7ce659f`'s `Cargo.lock`, with serde_json 1.0.154; a licence taken out of `allow`; and a crate from a git repository (#115). Its first run in CI, on 2026-12-09, failed on serde 1.0.229, which serde's maintainer had yanked the day before, with no advisory; #113 updated it. On `main`, the job passed on `805e734`, #115's merge, in run [48316321753](https://github.com/nilesuan/bento-rs/actions/runs/48316321753), 2026-12-09: `advisories ok, bans ok, licenses ok, sources ok`. From 13:52Z that day, `gh api repos/nilesuan/bento-rs/rules/branches/main` lists Dependencies among twelve required checks, bound to GitHub Actions. On 2026-12-10, the job failed on `main` at `bfd8afc`, #119's merge, in run [48446664158](https://github.com/nilesuan/bento-rs/actions/runs/48446664158): five advisories dated 2026-12-09 named lettre 0.11.25, and ecdsa 0.17.0 had been yanked that day, both after the job had passed on `b1a1d82` at 18:50Z. It then held #120, a change to two workflows, until #121 updated both | Done by #115: cargo-deny in CI ([ADR 0056](../adr/0056-check-every-crates-advisories-and-licences.md)). Since 2026-12-09, the `main` ruleset requires it, so it holds a merge. RUSTSEC-2026-0543, chrono unmaintained, was ignored, with the maintainer's agreement, until #114 replaced chrono and removed the ignore | Maintainer | 0.1.0 release | Closed on 2026-12-09: the `main` ruleset requires Dependencies. An advisory published after Dependencies passes but before the pull request merges may go undetected until the next push to `main`, so the pull request can still merge. An advisory published after a merge shows at the next push to `main`, or to a branch that can affect a package, since no schedule runs the check ([ADR 0056](../adr/0056-check-every-crates-advisories-and-licences.md)) |
| RISK-06 | One maintainer reviews and releases everything | Work stops when they are away; review is a bottleneck | Medium, Medium | The repository's history | Docs and checks written so that others, and agents, can contribute ([CONTRIBUTING.md](../../CONTRIBUTING.md)) | Maintainer | Each release | Open |
| RISK-07 | Agent-written code passes CI and review with a defect that neither shows | A subtle fault in the template, such as a miscounted retry | Medium, Medium | In #14, an experiment against a real broker found returns that went uncounted as tries, which the contract suite had not shown | Contract suites for every adapter; experiments against real services recorded in pull requests; review ([AI-assisted delivery](ai-assisted-delivery.md)) | Maintainer | Each release | Open |
| RISK-08 | RabbitMQ 4.4 is not available where a project runs | The RabbitMQ adapter cannot be used there | Medium, Low | [ASM-09](assumptions.md); 4.4 came out in October 2026 | Jobs wait in Postgres or SQS instead | The project | When a project chooses RabbitMQ | Open |
| RISK-09 | `main` has no branch protection | A change lands without passing the release gates | Low, Medium | Before: on 2026-12-05, GitHub reported `main` as not protected. Closed: on 2026-12-05, after `ce0be9a`, `gh api repos/nilesuan/bento-rs/branches/main/protection` lists the six required checks, bound to GitHub Actions; CI run [47574506679](https://github.com/nilesuan/bento-rs/actions/runs/47574506679) on `ce0be9a` passed all six. On 2026-12-07, it lists the eleven jobs of the tiers instead, bound to GitHub Actions, and GitHub reports each of them passed on #52's `681b257`, which it calls clean to merge. On 2026-12-08, the classic protection was removed, and `gh api repos/nilesuan/bento-rs/rules/branches/main` lists the same eleven, bound to GitHub Actions, from the `main` ruleset, with a linear history; the repository allows squash merges only. On 2026-12-09, it also lists a `code_scanning` rule for CodeQL, from the same ruleset, and, after #115, Dependencies: twelve required checks | Require the CI checks before merging, both What changed jobs included ([delivery plan](delivery-plan.md#ready-and-done)) | Maintainer | Before 0.1.0 | Closed on 2026-12-05: branch protection required the six checks. Since 2026-12-07, it requires the eleven jobs of the tiers instead ([ADR 0045](../adr/0045-test-in-tiers.md)). Since 2026-12-08, the `main` ruleset requires them, and since 2026-12-09 CodeQL's results and Dependencies too |
| RISK-10 | Service images that CI and docker-compose use by floating tags change under the same tag: `postgres:18-alpine`, `axllent/mailpit:v1`, `adobe/s3mock:5`, `valkey/valkey:9-alpine`, and for the image `rust:1-slim-bookworm` and `gcr.io/distroless/cc-debian12:nonroot` | CI breaks, or the image changes, with no change in the repository | Medium, Low | [docker-compose.yml](../../docker-compose.yml), which CI starts its services from since #52, [Dockerfile](../../Dockerfile) | Pin exact versions or digests when a break happens; ElasticMQ, RabbitMQ and Grafana LGTM are already pinned | Maintainer | When CI breaks | Open |
| RISK-12 | A project deploys with the example `AUTH_JWT_SECRET`, which the server accepts ([KI-11](known-issues.md)) | Anyone can act as any user, admins included | Medium, High | `.env.example`; the length-only check | Refuse the example secret at startup, and keep no secret in `.env.example` | Maintainer | Before 0.1.0 | Closed by #19 |
| RISK-13 | A deployment rolls back, or runs two versions at once ([KI-14](known-issues.md)) | Built-in roles and policies change under the newer version, which then refuses to start; jobs die | Medium, Medium | The startup and claim code | Roll forward; document it in the [runbook](runbook.md); make startup leave unknown built-ins alone (#32). Decided on 2026-12-05: fix the rest before 0.1.0, in a pull request of its own ([KI-14](known-issues.md)); done in #36 ([ADR 0040](../adr/0040-leave-a-newer-releases-jobs-and-built-ins.md)) | Maintainer | Before 0.1.0 | Closed by #36, on 2026-12-06, for releases that both have it: a release from before #36 still behaves as before, and a rollback no longer withdraws what a newer release's built-ins allow ([KI-14](known-issues.md)) |
| RISK-11 | The image's base gets no more updates: distroless no longer updates `cc-debian12`, and Debian 12 has left regular support | Images built from the template, and the projects that copy it, carry system libraries without security fixes | High, High | [Known issues](known-issues.md), KI-01 | Build on Debian 13 before 0.1.0, and check the base images' support at each release ([maintenance plan](maintenance-plan.md#supportability-and-end-of-life)) | Maintainer | Before 0.1.0 | Closed by #18 |
| RISK-14 | A project that signs its images with a key keeps it as a repository or organization secret, which a run on any branch can read, or a run on a branch publishes a signed image | Whoever can push a branch signs any image as a release would, annotated `ref=refs/tags/v0.1.0`, which the documented check accepts, or copies the key: a key signature proves only that someone with write access signed | Low, High, for a project that signs with a key | Inferred from GitHub's documentation of secrets and environments, not tried as an attack (issue #111). On 2026-12-11, a probe on a throwaway branch had GitHub refuse its two jobs that named the `release` environment, one with `deployment: false`, while a job that named none ran, and failed `key-scope`'s check once a dummy repository secret `COSIGN_PRIVATE_KEY` was set (#126) | Since #126 ([ADR 0057](../adr/0057-keep-the-signing-key-to-version-tags.md)): the `image` job runs in the `release` environment, which only `v*` tags may use, and a key lives in its secrets alone; `key-scope` stops the release while one is a repository or organization secret; `checked` stops a run on any ref but a version tag; the documented keyless check ends at the tag's name. A private repository on GitHub Free has no environment secrets, and accepts the risk with `COSIGN_KEY_IN_REPOSITORY` | Maintainer; the project | Each release | Closed by #126, for a repository whose key lives in the environment alone. Open for one that sets `COSIGN_KEY_IN_REPOSITORY` |

<!-- /coderabbit-ai-generated:v1 -->

## Dependencies

| ID | Needed deliverable or service | Providing owner | Required by | Confirmation evidence | Failure or delay impact | Alternative | State |
|---|---|---|---|---|---|---|---|
| DEP-01 | The maintainer's review of the stack | Maintainer | 0.1.0 | Met on 2026-12-05: the stack merged after the review of #1 and its fixes (#32) | No release | Release the reviewed bottom of the stack first | Confirmed |
| DEP-02 | GitHub: the repository, its template setting, Actions for CI, private vulnerability reporting, Dependabot, and secret scanning with push protection | GitHub | Now | In use; each is on, checked on 2026-12-04 | No CI, no "Use this template" | Another forge; CI elsewhere | Confirmed |
| DEP-03 | Crates from crates.io, locked in `Cargo.lock` | Their authors | Every build | `cargo build --locked` in CI | A yanked or broken crate stops builds | Hold the locked version; replace the crate | Confirmed |
| DEP-04 | Service images for tests and local development: Postgres, Mailpit, S3Mock, ElasticMQ, RabbitMQ, Valkey, Grafana LGTM | Their publishers, on Docker Hub | Every CI run | In use | The ignored suites cannot run | Other images of the same services | Confirmed |
| DEP-05 | The build and runtime images: `rust:1-slim-trixie`, `gcr.io/distroless/base-nossl-debian13:nonroot` | The Rust project, Google | Every image build | CI's "Docker image" job | No image | Another minimal base image | Confirmed |
| DEP-06 | What a deployed project connects to: Postgres, and as it chooses, a cache, S3, SQS, RabbitMQ 4.4 or later, a mail provider, an identity provider, a telemetry backend | The project | The project's first deployment | The project's own | The project cannot run as configured | Other adapters of the same port | Not applicable to the template |
| DEP-07 | Claude Code in GitHub Actions: the Claude GitHub App, and the token behind `CLAUDE_CODE_OAUTH_TOKEN` | Anthropic | When #15 merges | #15 open; the secret added on 2026-12-04 | Automatic reviews and `@claude` answers stop | Agents on a developer's machine | Pending |

## Triggers and escalation

These indicators reopen a risk:
- a CI check fails on `main` or on an open pull request;
- an advisory names a crate in `Cargo.lock`;
- a review asks for a change low in the stack;
- a dependency needs a newer Rust than the minimum, 1.94.1;
- a project reports a fix it could not port.

The maintainer decides each case. There are no external commitments, so no date or customer is affected. A security report follows [SECURITY.md](../../SECURITY.md).

## Acceptance and closure

No risk has been accepted. RISK-03 was treated rather than accepted, as decided on 2026-12-05, and closed when #42 and #41 merged on 2026-12-06; the other decisions below wait for the maintainer.

| Risk ID | Residual risk | Actual decision | Authorized owner | Date and expiry | Evidence |
|---|---|---|---|---|---|
| RISK-03 | Projects must add rate limiting and CORS themselves; since #42 and #41, only limits on the rest of the API | Treat, not accept: the template ships both before 0.1.0 | Maintainer | Decided on 2026-12-05; closed on 2026-12-06, when #42 and #41 merged | [Known issues](known-issues.md#ki-02-no-rate-limiting), [PRD](prd.md#open-questions-and-decision), [ADR 0038](../adr/0038-limit-attempts.md) |
| RISK-06 | One person reviews and releases | Pending | Maintainer | Before 0.1.0 | None |
| RISK-08 | The RabbitMQ adapter needs 4.4 or later | Pending | Maintainer | Before 0.1.0 | [ADR 0021](../adr/0021-jobs-on-rabbitmq.md) |
| RISK-10 | Floating image tags | Pending | Maintainer | Before 0.1.0 | None |

## Actions

<!-- coderabbit-ai-generated:v1 -->

<!-- coderabbit-ai-generated-section:v1:c76a91f063b7b99175de671a98773584a700cb28fa7127ebc174bd629f0b4d0d -->

| Action | Risk or dependency | Owner | Due | Closure evidence |
|---|---|---|---|---|
| Build the image on Debian 13, in a pull request of its own | RISK-11 | Maintainer | Before 0.1.0 | Done on 2026-12-05 in #18, with CI's image job passing |
| Require the six CI checks on `main` | RISK-09 | Maintainer | Before 0.1.0 | Done on 2026-12-05: branch protection set |
| Require the eleven jobs of the tiers on `main`, in place of the six | RISK-09 | Maintainer | When #52 merges | Set on 2026-12-07, before #52 merges, so that it can: branch protection requires the eleven and no other, with `strict: false`, and #52 reports each of them. Done when the next pull request does too. If the workflows are reverted, require the six again |
| Move `main`'s protection to a ruleset, and protect the release tags | RISK-09 | Maintainer | 2026-12-08 | Done on 2026-12-08. The `main` ruleset requires the eleven jobs and a linear history, and refuses a force push and a deletion; an admin passes it only through a pull request. The repository allows squash merges only. The `release tags` ruleset lets only an admin create, move or delete a `v*` tag, and since 2026-12-09 one under `v*/` too, since a ruleset's `*` does not match `/` |
| Hold a pull request on CodeQL's alerts | RISK-09 | Maintainer | 2026-12-09 | Done on 2026-12-09. The `main` ruleset requires CodeQL's results: an alert of high or critical security severity, or one of error severity, holds a pull request. The rule does not apply to Dependabot pull requests analyzed by default setup. Issue #106 recorded 23 open alerts on `main` at `e3d983c` on 2026-12-09, all in code compiled only for tests. The Rust analysis for that commit ran in [CodeQL run 48166306956](https://github.com/nilesuan/bento-rs/actions/runs/48166306956) on 2026-12-08. The alerts were dismissed on 2026-12-11 between 13:11:04Z and 13:11:39Z, as `used in tests`, each with a comment that names its test (#106). `gh api 'repos/nilesuan/bento-rs/code-scanning/alerts?state=open&tool_name=CodeQL' --jq length` then gave 0. CI verification of the dismissals: NOT RUN; the alert count was checked through the API |
| Decide whether a branch must be up to date with `main` before it merges | RISK-09 | Maintainer | When #52 merges | Pending. Each push checks the branch, not its merge ([ADR 0045](../adr/0045-test-in-tiers.md#consequences)) |
| Limit `/graphql`'s body and batch, and refuse the example secret at startup | RISK-03, RISK-12 | Maintainer | Before 0.1.0 | Done on 2026-12-05 in #20 and #19, with tests |
| Review and merge the stack from the bottom | RISK-02, DEP-01 | Maintainer | Before 0.1.0 | Done on 2026-12-05: the stack merged into `main` |
| Add an advisory and licence check to CI (issue #69) | RISK-05, RISK-04 | Maintainer | Next release | Done on 2026-12-09 in #115: the Dependencies job fails on an advisory, a licence not allowed, or a source other than crates.io ([ADR 0056](../adr/0056-check-every-crates-advisories-and-licences.md)) |
| Require Dependencies on `main` | RISK-05, RISK-09 | Maintainer | Once the job has passed on `main` | Done on 2026-12-09: the job passed on `main` in run [48316321753](https://github.com/nilesuan/bento-rs/actions/runs/48316321753), on `805e734`, and the `main` ruleset requires it from then on |
| Keep the signing key to version tags (issue #111) | RISK-14 | Maintainer | Before 0.1.0 | Done on 2026-12-11 in #126: `release.yml` stops on any ref but a version tag, and its `image` job runs in the `release` environment, created on 2026-12-09, whose one rule lets only `v*` tags use it ([ADR 0057](../adr/0057-keep-the-signing-key-to-version-tags.md)) |
| Decide whether the template ships rate limiting and CORS | RISK-03 | Maintainer | Before the first project faces the internet | Decided on 2026-12-05: it ships both. Done on 2026-12-06 in #42 ([ADR 0038](../adr/0038-limit-attempts.md)) and #41, with tests |

<!-- /coderabbit-ai-generated:v1 -->

## Cybersecurity risk and response dependencies

The [threat model](threat-model.md) holds the security risks of the code, and their treatments. Vulnerability handling for the template is in the [maintenance plan](maintenance-plan.md) and [SECURITY.md](../../SECURITY.md). No vulnerability has been reported, so no vulnerability register exists yet. A project made from the template runs its own security operations.

## Completion check

- [x] Material risks and dependencies have named owners and evidence.
- [x] Mitigation, contingency, and escalation triggers are actionable.
- [ ] Accepted risks have an actual authorized decision and review or expiry. No risk is accepted yet; the decisions are pending.
