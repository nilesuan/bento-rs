# Maintenance plan

| Field | Value |
|---|---|
| Document ID | DOC-20 |
| Product or service | bento-rs, the Rust API template: the repository, its dependencies and its build |
| Owner | Maintainer |
| Reviewers | Maintainer, in pull request review |
| Status | Draft |
| Version | 0.1 |
| Last reviewed | 2026-12-04 |
| Review trigger | At each release, when a supported version reaches its end of life, and when a vulnerability is reported |
| Related work | [Risks](risks.md), [known issues](known-issues.md), [technical debt](tech-debt.md), [SECURITY.md](../../SECURITY.md), [changelog](../../CHANGELOG.md), [AI-assisted delivery](ai-assisted-delivery.md) |

## Scope and priorities

- **In scope:**
  - the workspace's crates and `Cargo.lock`;
  - the Rust toolchain: the minimum, 1.94.1, and CI's stable;
  - the CI workflows, [`commit.yml`](../../.github/workflows/commit.yml), [`secrets.yml`](../../.github/workflows/secrets.yml), [`pull-request.yml`](../../.github/workflows/pull-request.yml) and [`ci.yml`](../../.github/workflows/ci.yml), and the actions and tools they use: cargo-machete, actionlint, zizmor and ast-grep, whose versions are written in `commit.yml`, ast-grep's, with its SHA-256, also in the command of [`.github/AGENTS.md`](../../.github/AGENTS.md#commands), and Betterleaks, whose version is written in `secrets.yml` and in the hook of [CONTRIBUTING.md](../../CONTRIBUTING.md#keep-secrets-out-of-commits);
  - the [Scorecard workflow](../../.github/workflows/scorecard.yml), and the actions it uses;
  - the [Mutants workflow](../../.github/workflows/mutants.yml), and the actions and the tool it uses: cargo-mutants, whose version is written there and in the commands of [testing](../testing.md#commands);
  - the [DAST workflow](../../.github/workflows/dast.yml), the actions it uses, and the images of Schemathesis, graphql-cop, ZAP and Nuclei and the commit of nuclei-templates written in it, which Dependabot does not update ([ADR 0065](../adr/0065-test-the-running-server-from-outside.md));
  - the [Dockerfile](../../Dockerfile)'s base images;
  - the service images in [docker-compose.yml](../../docker-compose.yml) and CI;
  - the documentation;
  - the repository's settings on GitHub.
- **Out of scope:** running services, since the template runs none. Each project made from the template keeps a maintenance plan of its own, and may start from this one.
- **Priorities, in order:**
  1. security fixes, in the code, the dependencies or the base images;
  2. CI that passes;
  3. dependencies kept within the minimum Rust version;
  4. documentation that matches the code.
- **Support coverage:** one maintainer, as time allows. There is no on-call and no response time.

## Maintenance schedule

The frequencies below are proposals. The maintainer has not agreed to them yet.

<!-- coderabbit-ai-generated:v1 -->

<!-- coderabbit-ai-generated-section:v1:525bbc1acd3cdff4d25b53a529772650ea24480551293a3168d7dcd6920a8958 -->

| Activity | Asset or scope | Frequency or trigger | Owner and backup | Procedure | Evidence of completion | Escalation |
|---|---|---|---|---|---|---|
| Dependency and vulnerability review | `Cargo.lock`; the base and service images | Monthly and before each release; at once when an advisory names a crate in use, or a run of `rescan.yml` fails | Maintainer; no backup | Read Dependabot's alerts and pull requests, which cover `main`. `cargo update`, which stays within the minimum Rust version. Since #115, CI's Dependencies job checks every crate against the [RustSec advisories](https://rustsec.org/), and its licence, on each push that can affect a package and each push to `main` ([ADR 0056](../adr/0056-check-every-crates-advisories-and-licences.md)). For each monthly and pre-release review, run `cargo deny --locked check` against the current `Cargo.lock` to catch advisories published since the last CI run. Every Monday, `rescan.yml` checks `main`'s crates for advisories and scans the newest release's image again: read its failed runs, and its alerts in code scanning (`released-image`). A fix for the image ships in a patch release ([ADR 0066](../adr/0066-rescan-the-released-image-and-mains-crates-every-week.md)). Read the warnings, such as crates in more than one version, and before an ignore in `deny.toml` ends, replace the crate or decide again ([risks](risks.md), RISK-05). Review and merge Dependabot's weekly pull requests for the base images' digests and the actions' commits ([ADR 0030](../adr/0030-pin-scan-and-sign-the-image.md)), and update the Dockerfile frontend's digest by hand, which Dependabot does not read. Read the images' release notes. Since #166, for every workflow run on `main` or in a pull request since the previous review, read the Harden-Runner reports linked in the job summaries for connections StepSecurity flags outside the job's baseline. Include both nightly `fuzz.yml` runs (batch fuzzing and corpus pruning), and pull request runs of `claude-code-review.yml` and `mutants.yml`. With StepSecurity Enterprise, the Detections page's Anomalous Network Calls tab can be used to review flagged calls across runs. A job with no report was not recorded ([ADR 0068](../adr/0068-record-what-each-ci-job-connects-to-with-harden-runner.md)) | A pull request of updates, with CI passing | [SECURITY.md](../../SECURITY.md) |
| Patching and upgrades | The minimum Rust version; the actions; the service images | The minimum: every six months, or when a fix needs a newer Rust. The rest: before each release | Maintainer; no backup | Raising the minimum takes an ADR, and changes `rust-version` in `Cargo.toml`, which CI's job reads ([ADR 0023](../adr/0023-minimum-rust-1-94-1.md)) | A pull request, with CI passing | None |
| Backup and recovery exercise | N/A: the template keeps no data, and GitHub holds the repository | None | None | None | None | None |
| Access, key and certificate review | Who may push to and administer the repository, and who may pass the rulesets on `main` and the `v*` tags (`gh api repos/nilesuan/bento-rs/rulesets`); the GitHub credentials that agents use; the one repository secret, `CLAUDE_CODE_OAUTH_TOKEN`, which the Claude workflows of #15 use (`ci.yml` uses none) | Before each release | Maintainer; no backup | Review the repository's collaborators and the rulesets' bypass lists; revoke unused tokens | A line in [status](status.md) | None |
| Capacity, cost and data retention review | N/A: no running service; CI is free for public repositories | None | None | None | None | None |
| Runbook and contact validation | The reporting route in SECURITY.md; the [runbook](runbook.md) | Before each release | Maintainer; no backup | Check that private vulnerability reporting is on: `gh api repos/nilesuan/bento-rs/private-vulnerability-reporting` | A line in [status](status.md). Last: on, 2026-12-11 ([status](status.md#boundary-decision-and-updates)) | None |

<!-- /coderabbit-ai-generated:v1 -->

## Change handling

- **A normal change:**
  - a pull request with its CI checks passing and the definition of done met ([AGENTS.md](../../AGENTS.md#definition-of-done));
  - reviewed before it merges;
  - an entry in the [changelog](../../CHANGELOG.md)'s unreleased section.
- **An urgent change, such as a vulnerability:**
  1. fix it in a private fork, opened from the GitHub security advisory;
  2. release it;
  3. publish the advisory, with the affected releases and what each project must change.
- **Projects are not updated by a release.** They copy the template, so every fix's changelog entry says what a project must port: the files and the change ([ASM-08](assumptions.md)).
- **Rollback:** revert the commit. A release is a tag, so a bad release is followed by a fixed one rather than deleted.

## Supportability and end of life

| Item | In use | Support | Source | Action and owner |
|---|---|---|---|---|
| Runtime base image | `gcr.io/distroless/base-nossl-debian13:nonroot` since #33 (`cc-debian13` since #18), pinned by digest since #28. libgcc comes from the build image | Updated: distroless publishes only Debian 13 images | [Distroless README](https://github.com/GoogleContainerTools/distroless/blob/main/README.md) | Move with the build base when distroless moves to the next Debian. Maintainer |
| Build base image | `rust:1-slim-trixie` (Debian 13), since #18, pinned by digest since #28 | Regular support until 9 August 2028, then LTS until 30 June 2030 | [Debian trixie](https://www.debian.org/releases/trixie/index.en.html) | Keep both stages on the same Debian release, since the binary needs the glibc it was linked against. Maintainer |
| Postgres | 18, the version tested | Until 14 November 2030; Postgres 19 was released on 19 November 2026 and is not tested yet | [PostgreSQL versioning](https://www.postgresql.org/support/versioning/) | Test 19 when a project needs it. Maintainer |
| RabbitMQ | 4.4.1, the version tested; the adapter needs 4.4 or later | Not checked | None | Check the supported series before each release. Maintainer |
| Minimum Rust version | 1.94.1, since #21 | The Rust project supports only the latest stable; the minimum is the template's own promise | [ADR 0023](../adr/0023-minimum-rust-1-94-1.md) | Review every six months. Maintainer |
| AWS SDK crates | The newest releases: since #21, `aws-config` 1.13.4 and `aws-sdk-sqs` 1.123.0; since #72 ([ADR 0048](../adr/0048-amazon-ses-api.md)), `aws-sdk-sesv2` 1.150.0 | Fixes arrive only in newer releases | [ADR 0023](../adr/0023-minimum-rust-1-94-1.md) | Update with the other crates, the three together, since they share their runtime crates; raise the minimum when a release needs it ([risks](risks.md), RISK-04). Maintainer |
| Pinned service images | ElasticMQ 1.7.1, RabbitMQ 4.4.1, Grafana LGTM 0.42.0 | Not checked | None | Update them before each release. Maintainer |

The repository's one credential is `CLAUDE_CODE_OAUTH_TOKEN`, added on 2026-12-04 for the Claude workflows of #15; its expiry is not recorded. Rotate it if it leaks, and remove it if those workflows go. No certificate or licence of the template expires.

## Backlog and review

The open maintenance work:
- the actions in the [risk register](risks.md#actions);
- the [known issues](known-issues.md);
- the [technical debt register](tech-debt.md);
- the "Next" items on the [roadmap](roadmap.md);
- each ignore in [`deny.toml`](../../deny.toml), before it ends: none since #114 replaced chrono, and removed the ignore of its advisory, RUSTSEC-2026-0543.

No schedule has been agreed, so nothing is overdue yet. Review this plan before each release.

## Maintaining delivery agents and controls

Agents write most of the changes ([AI-assisted delivery](ai-assisted-delivery.md)).
- **Context:** the AGENTS.md files are the agents' context: [the root's](../../AGENTS.md), and those of the folders it lists. Each changes in the same pull request as any command, rule or layout that it describes. The root's commands were last run on `c615b15`, on 2026-12-04 ([test report](test-report.md)).
- **Versions:** the agent's model and tool versions are not pinned. When they are known, the pull request records them. That is a limitation of the evidence.
- **Access:** the agent acts with the GitHub credentials of the machine it runs on. Review them before each release, and revoke what is unused.
- **Stopping:** the maintainer stops the session. Revoking the GitHub token stops whatever else is still running.

## AI evaluation maintenance

N/A: the template has no AI features.

## Telemetry and AI control maintenance

- **Telemetry:** OpenTelemetry's crates are released together. Upgrade them together, and check the semantic conventions when they change. Keep metric attributes to few values ([modules/AGENTS.md](../../modules/AGENTS.md#record-what-happens)). Each project reviews its own telemetry's use, cost and retention ([observability plan](observability-plan.md)).
- **AI controls:** N/A: there are no AI features.

## Vulnerability and security operations loop

This section is also the internal record behind [SECURITY.md](../../SECURITY.md), the public disclosure policy.

- **Intake:**
  - GitHub's private vulnerability reporting, which is on (checked 2026-12-04);
  - an issue that asks for a contact, without details, for those who cannot use it.
- **Owner:** Maintainer, with no backup.
- **Applicability:** a report is assessed against the template's code and dependencies. A report about a project made from the template belongs to that project, and a report about a dependency to its maintainers.
- **Deadlines:** none are promised in public. Internal targets are pending the maintainer's decision.
- **Fixing:** in a private fork from the advisory. The advisory and the changelog then name the affected releases and what projects must change.
- **Exceptions:** recorded in [known issues](known-issues.md).
<!-- coderabbit-ai-generated:v1 -->

<!-- coderabbit-ai-generated-section:v1:60aec829c3893cc26514c7b0553ca419f31091e8a7c161c919c30c7ed81fcf7c -->

- **Dependencies:** Dependabot's alerts and security updates are on for `main`, and there were no alerts on 2026-12-04. Since #115, CI's Dependencies job checks crates against RustSec's advisories on each push to a branch whose changes since it left `main` can affect a package, and on each push to `main` ([risks](risks.md), RISK-05). Every Monday, [`rescan.yml`](../../.github/workflows/rescan.yml) checks `main`'s crates against RustSec's advisories, and scans the newest release's image with Grype, as its release did. GitHub notifies the maintainer of a failed run, and each vulnerability with a fix in the image is an alert in code scanning, under the category `released-image` ([ADR 0066](../adr/0066-rescan-the-released-image-and-mains-crates-every-week.md)).

<!-- /coderabbit-ai-generated:v1 -->
- **Secrets:** GitHub's secret scanning and push protection are on, for the patterns that GitHub knows. Since #157, CI's Secrets job scans every commit of each push with Betterleaks, whose rules also find private keys, passwords in URLs and credentials beside a name, and [CONTRIBUTING.md](../../CONTRIBUTING.md#keep-secrets-out-of-commits) installs the same scan as a pre-commit hook ([ADR 0061](../adr/0061-scan-every-commit-for-secrets-with-betterleaks.md)).
- **Publication record:**
  - SECURITY.md was prepared in #16.
  - It is published once #16 is merged onto `main`, where GitHub shows it in the repository's Security tab.
  - The intake route has not been exercised with a test report: NOT RUN.
- **security.txt:** N/A, since the template has no website.
- **Vulnerability register:** none yet, since no vulnerability has been reported. The first report starts one.

## Operational review cycles

The template runs no service, so it has no access reviews of production, no test-data refresh, no responder exercises and no continuity checks. The cycles it does have are in the schedule above. Each project runs its own ([runbook](runbook.md)).

## Upgrade execution and population reconciliation

The template's upgrades change one repository. The population that matters is the projects made from it, and the template can neither list nor reach them ([ASM-08](assumptions.md)). The changelog is the only route: each fix says what a project must port, and each project reconciles itself.

## Completion check

- [x] Recurring and event-triggered work has owners, procedures, and evidence locations.
- [x] Urgent changes and end-of-life risks are covered.
- [ ] Overdue work and maintenance outcomes are reviewed. No schedule is agreed yet, so there is nothing to review.
