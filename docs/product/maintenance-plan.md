# Maintenance plan

| Field | Value |
|---|---|
| Document ID | DOC-20 |
| Product or service | Bento, the Rust API framework: the repository, its dependencies and its build |
| Owner | Maintainer |
| Reviewers | Maintainer, in pull request review |
| Status | Draft |
| Version | 0.1 |
| Last reviewed | 2026-12-25, for how a vulnerability is handled; 2026-12-04, in full |
| Review trigger | At each release, when a supported version reaches its end of life, and when a vulnerability is reported |
| Related work | [Risks](risks.md), [known issues](known-issues.md), [technical debt](tech-debt.md), [SECURITY.md](../../SECURITY.md), [changelog](../../CHANGELOG.md), [AI-assisted delivery](ai-assisted-delivery.md) |

## Scope and priorities

- **In scope:**
  - the workspace's crates and `Cargo.lock`;
  - the Rust toolchain: the minimum, 1.95.0, and CI's stable;
  - the CI workflows, [`commit.yml`](../../.github/workflows/commit.yml), [`secrets.yml`](../../.github/workflows/secrets.yml), [`pull-request.yml`](../../.github/workflows/pull-request.yml), [`fork.yml`](../../.github/workflows/fork.yml), [`codeql.yml`](../../.github/workflows/codeql.yml) and [`ci.yml`](../../.github/workflows/ci.yml), and the actions and tools they use: CodeQL, whose version comes with its action's commit, cargo-machete, actionlint, zizmor and ast-grep, whose versions are written in `commit.yml`, Betterleaks, in `secrets.yml`, and oasdiff, in `pull-request.yml`, ast-grep's and oasdiff's with a SHA-256; the versions of the last four are in the commands of [testing](../testing.md#checks-with-other-tools) too, and Betterleaks' in the hook of [CONTRIBUTING.md](../../CONTRIBUTING.md#keep-secrets-out-of-commits); and Verus, whose version, with its Rust and its SHA-256s, is written in the root [`Cargo.toml`](../../Cargo.toml), and moved with `vstd` ([how](../guides/prove-a-function.md#move-to-a-new-verus-release));
  - the [Scorecard workflow](../../.github/workflows/scorecard.yml), and the actions it uses;
  - the [Mutants workflow](../../.github/workflows/mutants.yml), and the actions and the tool it uses: cargo-mutants, whose version is written there and in the commands of [testing](../testing.md#commands);
  - the [DAST workflow](../../.github/workflows/dast.yml), the actions it uses, and the images of Schemathesis, graphql-cop, ZAP and Nuclei, the release of ZAP's passive rules in beta, moved with its image, and the commit of nuclei-templates written in it, which Dependabot does not update ([ADR 0065](../adr/0065-test-the-running-server-from-outside.md));
  - the [Dockerfile](../../Dockerfile)'s base images, and the BuildKit and SBOM generator images that the workflows pin ([ADR 0072](../adr/0072-pin-buildkit-and-the-sbom-generator-and-give-the-releases-scan-its-own-settings.md));
  - the service images in [docker-compose.yml](../../docker-compose.yml) and CI;
  - the documentation;
  - the repository's settings on GitHub.
- **Out of scope:** running services, since Bento runs none. Each project built on Bento keeps a maintenance plan of its own, and may start from this one.
- **Priorities, in order:**
  1. security fixes, in the code, the dependencies or the base images;
  2. CI that passes;
  3. dependencies kept within the minimum Rust version;
  4. documentation that matches the code.
- **Support coverage:** one maintainer, as time allows. There is no on-call and no response time. Since 2026-12-26, someone else can take over if the maintainer can't go on ([GOVERNANCE.md](../../GOVERNANCE.md#if-the-maintainer-is-away)). Until then they have no part in the schedule below.

## Maintenance schedule

The frequencies below are proposals. The maintainer has not agreed to them yet.

| Activity | Asset or scope | Frequency or trigger | Owner and backup | Procedure | Evidence of completion | Escalation |
|---|---|---|---|---|---|---|
| Dependency and vulnerability review | `Cargo.lock`; the base and service images; BuildKit and the SBOM generator | Monthly and before each release; at once when an advisory names a crate in use, or a run of `rescan.yml` fails | Maintainer; no backup | Read Dependabot's alerts and pull requests, which cover `main`. `cargo update`, which stays within the minimum Rust version. Since #115, CI's Dependencies job checks every crate against the [RustSec advisories](https://rustsec.org/), and its licence, on each push that can affect a package and each push to `main` ([ADR 0056](../adr/0056-check-every-crates-advisories-and-licences.md)). For each monthly and pre-release review, run `cargo deny --locked check` against the current `Cargo.lock` to catch advisories published since the last CI run. Every Monday, `rescan.yml` checks `main`'s crates for advisories and scans the newest release's image again: read its failed runs, and its alerts in code scanning (`released-image`). A fix for the image ships in a patch release ([ADR 0066](../adr/0066-rescan-the-released-image-and-mains-crates-every-week.md)). Read the warnings, such as crates in more than one version, and before an ignore in `deny.toml` ends, replace the crate or decide again ([risks](risks.md), RISK-05). Review and merge Dependabot's weekly pull requests for the base images' digests and the actions' commits ([ADR 0030](../adr/0030-pin-scan-and-sign-the-image.md)), and update by hand what Dependabot does not read: the Dockerfile frontend's digest, and the version and digest of BuildKit, in `release.yml` and `pull-request.yml` together, and of the SBOM generator, in `release.yml`, each moved to its newest release, with the digest of its index that `docker buildx imagetools inspect <image>:<version>` prints ([ADR 0072](../adr/0072-pin-buildkit-and-the-sbom-generator-and-give-the-releases-scan-its-own-settings.md)). Read the images' release notes. Since #166, for every workflow run on `main` or in a pull request since the previous review, read the Harden-Runner reports linked in the job summaries for connections StepSecurity flags outside the job's baseline. Include both nightly `fuzz.yml` runs (batch fuzzing and corpus pruning), and pull request runs of `claude-code-review.yml` and `mutants.yml`. With StepSecurity Enterprise, the Detections page's Anomalous Network Calls tab can be used to review flagged calls across runs. A job with no report was not recorded ([ADR 0068](../adr/0068-record-what-each-ci-job-connects-to-with-harden-runner.md)) | A pull request of updates, with CI passing | [SECURITY.md](../../SECURITY.md) |
| Patching and upgrades | The minimum Rust version; the actions; the service images | The minimum: every six months, or when a fix needs a newer Rust. The rest: before each release | Maintainer; no backup | Raising the minimum takes an ADR, and changes `rust-version` in `Cargo.toml`, which CI's job reads ([ADR 0079](../adr/0079-minimum-rust-1-95-0.md)) | A pull request, with CI passing | None |
| Backup and recovery exercise | N/A: Bento itself keeps no data, and GitHub holds the repository | None | None | None | None | None |
| Access, key and certificate review | Who may push to and administer the repository, and who may pass the rulesets on `main` and the `v*` tags (`gh api repos/nilesuan/bento-rs/rulesets`); the GitHub credentials that agents use; the one repository secret, `CLAUDE_CODE_OAUTH_TOKEN`, which the Claude workflows of #15 use (`ci.yml` uses none) | Before each release | Maintainer; no backup | Review the repository's collaborators and the rulesets' bypass lists; revoke unused tokens | A line in [status](status.md) | None |
| Capacity, cost and data retention review | N/A: no running service; CI is free for public repositories | None | None | None | None | None |
| Runbook and contact validation | The reporting route in SECURITY.md; the [runbook](runbook.md) | Before each release | Maintainer; no backup | Check that private vulnerability reporting is on: `gh api repos/nilesuan/bento-rs/private-vulnerability-reporting` | A line in [status](status.md). Last: on, 2026-12-24 ([status](status.md#boundary-decision-and-updates)) | None |
| Review of the answers behind the OpenSSF Best Practices badge | The repository's [entry on bestpractices.dev](https://www.bestpractices.dev/projects/18695) | Before each release, and before a vulnerability of medium severity or higher has been public for 60 days with no release that fixes it. Next: before the next release. 0.4.0, released on 2026-12-27, fixes [KI-06](known-issues.md#known-issues), whose 60 days ended on 2027-02-02; this review did not run before it | Maintainer; no backup | Read the answers against the repository, and correct them in the entry: each is a public claim. While a required criterion is not met, the badge no longer says that the repository passes | The entry's date of last update. Last: passing, 2026-12-25 | None |

## Change handling

- **A normal change:**
  - a pull request with its CI checks passing and the definition of done met ([AGENTS.md](../../AGENTS.md#definition-of-done));
  - reviewed before it merges;
  - an entry in the [changelog](../../CHANGELOG.md)'s unreleased section.
- **An urgent change, such as a vulnerability,** in the order that the Maintainer decided on 2026-12-23, while nobody is known to run bento-rs:
  1. fix it on `main` at once, in an ordinary, public pull request, where the required checks run. They do not run in an advisory's private fork;
  2. record it in the [known issues](known-issues.md), and in the changelog, with what each project must change;
  3. release it. The answers behind the OpenSSF Best Practices badge promise that a vulnerability of medium severity or more is not public for over 60 days without a release that fixes it ([schedule](#maintenance-schedule));
  4. publish the advisory, with the affected releases, the one that fixes it, what each project must change, and who found it, unless they would rather not be named. Add it to the [register](#vulnerability-and-security-operations-loop).
- **Projects are not updated by a release.** Each holds a copy of Bento, until Bento ships as packages ([ADR 0117](../adr/0117-ship-bento-as-packages.md)), so every fix's changelog entry says what a project must port: the files and the change ([ASM-08](assumptions.md)).
- **Rollback:** revert the commit. A release is a tag, so a bad release is followed by a fixed one rather than deleted.

## Supportability and end of life

| Item | In use | Support | Source | Action and owner |
|---|---|---|---|---|
| Runtime base image | `gcr.io/distroless/base-nossl-debian13:nonroot` since #33 (`cc-debian13` since #18), pinned by digest since #28. libgcc comes from the build image | Updated: distroless publishes only Debian 13 images | [Distroless README](https://github.com/GoogleContainerTools/distroless/blob/main/README.md) | Move with the build base when distroless moves to the next Debian. Maintainer |
| Build base image | `rust:1-slim-trixie` (Debian 13), since #18, pinned by digest since #28 | Regular support until 9 August 2028, then LTS until 30 June 2030 | [Debian trixie](https://www.debian.org/releases/trixie/index.en.html) | Keep both stages on the same Debian release, since the binary needs the glibc it was linked against. Maintainer |
| BuildKit | `moby/buildkit` v0.35.2, pinned by digest since #150, the same in CI and a release | Fixes arrive only in newer releases. buildx's default tag, `buildx-stable-1`, named v0.35.2 on 2026-12-15 | [ADR 0072](../adr/0072-pin-buildkit-and-the-sbom-generator-and-give-the-releases-scan-its-own-settings.md) | Move to the newest release at each dependency review, in `release.yml` and `pull-request.yml` together. Maintainer |
| SBOM generator | `docker/buildkit-syft-scanner` 1.13.0, pinned by digest in `release.yml` since #150 | Fixes arrive only in newer releases. The Dockerfile frontend's default tag, `stable-1`, named 1.13.0 on 2026-12-15 | [ADR 0072](../adr/0072-pin-buildkit-and-the-sbom-generator-and-give-the-releases-scan-its-own-settings.md) | Move to the newest release at each dependency review. Maintainer |
| Postgres | 18, the version tested | Until 14 November 2030; Postgres 19 was released on 19 November 2026 and is not tested yet | [PostgreSQL versioning](https://www.postgresql.org/support/versioning/) | Test 19 when a project needs it. Maintainer |
| RabbitMQ | 4.4.1, the version tested; the adapter needs 4.4 or later | Not checked | None | Check the supported series before each release. Maintainer |
| Minimum Rust version | 1.95.0, since #176 | The Rust project supports only the latest stable; the minimum is Bento's own promise | [ADR 0079](../adr/0079-minimum-rust-1-95-0.md) | Review every six months. Maintainer |
| AWS SDK crates | The newest releases: since #21, `aws-config` 1.13.4 and `aws-sdk-sqs` 1.123.0; since #72 ([ADR 0048](../adr/0048-amazon-ses-api.md)), `aws-sdk-sesv2` 1.150.0 | Fixes arrive only in newer releases | [ADR 0023](../adr/0023-minimum-rust-1-94-1.md) | Update with the other crates, the three together, since they share their runtime crates; raise the minimum when a release needs it ([risks](risks.md), RISK-04). Maintainer |
| Pinned service images | ElasticMQ 1.7.1, RabbitMQ 4.4.1, Grafana LGTM 0.42.0 | Not checked | None | Update them before each release. Maintainer |

The repository's one credential is `CLAUDE_CODE_OAUTH_TOKEN`, added on 2026-12-04 for the Claude workflows of #15; its expiry is not recorded. Rotate it if it leaks, and remove it if those workflows go. No certificate or licence of Bento expires.

## Backlog and review

The open maintenance work:
- the actions in the [risk register](risks.md#actions);
- the [known issues](known-issues.md);
- the [technical debt register](tech-debt.md);
- the "Next" items on the [roadmap](roadmap.md);
- each ignore in [`deny.toml`](../../deny.toml), before it ends: none since #114 replaced chrono, and removed the ignore of its advisory, RUSTSEC-2026-0543;
- each ignore in [`osv-scanner.toml`](../../osv-scanner.toml), which Scorecard reads, before it ends: RUSTSEC-2026-0543, chrono is unmaintained, until 2027-03-26, for object_store still needs chrono ([ADR 0157](../adr/0157-let-scorecard-skip-an-accepted-advisory-until-a-date.md)).

No schedule has been agreed, so nothing is overdue yet. Review this plan before each release.

## Maintaining delivery agents and controls

Agents write most of the changes ([AI-assisted delivery](ai-assisted-delivery.md)).
- **Context:** the AGENTS.md files are the agents' context: [the root's](../../AGENTS.md), and those of the folders it lists. Each changes in the same pull request as any command, rule or layout that it describes. The root's commands were last run on `c615b15`, on 2026-12-04 ([test report](test-report.md)).
- **Versions:** the agent's model and tool versions are not pinned. When they are known, the pull request records them. That is a limitation of the evidence.
- **Access:** the agent acts with the GitHub credentials of the machine it runs on. Review them before each release, and revoke what is unused.
- **Stopping:** the maintainer stops the session. Revoking the GitHub token stops whatever else is still running.

## AI evaluation maintenance

N/A: Bento has no AI features.

## Telemetry and AI control maintenance

- **Telemetry:** OpenTelemetry's crates are released together. Upgrade them together, and check the semantic conventions when they change. Keep metric attributes to few values ([modules/AGENTS.md](../../modules/AGENTS.md#record-what-happens)). Each project reviews its own telemetry's use, cost and retention ([observability plan](observability-plan.md)).
- **AI controls:** N/A: there are no AI features.

## Vulnerability and security operations loop

This section is also the internal record behind [SECURITY.md](../../SECURITY.md), the public disclosure policy.

- **Intake:**
  - GitHub's private vulnerability reporting, which is on (checked 2026-12-04);
  - an issue that asks for a contact, without details, for those who cannot use it.
- **Owner:** Maintainer, with no backup.
- **Applicability:** a report is assessed against Bento's code and dependencies. A report about a project built on Bento belongs to that project, and a report about a dependency to its maintainers.
- **Deadlines:** one is public. The answers behind the OpenSSF Best Practices badge say that no vulnerability of medium severity or more stays public for over 60 days with no release that fixes it ([schedule](#maintenance-schedule)). No response time is promised. Internal targets are pending the maintainer's decision.
- **Fixing:** in public, on `main`, as [Change handling](#change-handling) says. GitHub turns a report that is accepted into the draft of its advisory, whose text everyone can read once it is published: write that text anew first, without the reporter's contact details or anything else that they want left out ([SECURITY.md](../../SECURITY.md#disclosure-and-credit)). The advisory and the changelog then name the affected releases and what projects must change.
- **Exceptions:** recorded in [known issues](known-issues.md).
- **Dependencies:** Dependabot's alerts and security updates are on for `main`, and there were no alerts on 2026-12-04. Since #115, CI's Dependencies job checks crates against RustSec's advisories on each push to a branch whose changes since it left `main` can affect a package, and on each push to `main` ([risks](risks.md), RISK-05). Every Monday, [`rescan.yml`](../../.github/workflows/rescan.yml) checks `main`'s crates against RustSec's advisories, and scans the newest release's image with Grype, as its release did. GitHub notifies the maintainer of a failed run, and each vulnerability with a fix in the image is an alert in code scanning, under the category `released-image` ([ADR 0066](../adr/0066-rescan-the-released-image-and-mains-crates-every-week.md)).
- **Secrets:** GitHub's secret scanning and push protection are on, for the patterns that GitHub knows. Since #157, CI's Secrets job scans every commit of each push with Betterleaks, whose rules also find private keys, passwords in URLs and credentials beside a name, and [CONTRIBUTING.md](../../CONTRIBUTING.md#keep-secrets-out-of-commits) installs the same scan as a pre-commit hook ([ADR 0061](../adr/0061-scan-every-commit-for-secrets-with-betterleaks.md)).
- **Publication record:**
  - SECURITY.md was prepared in #16.
  - It is published once #16 is merged onto `main`, where GitHub shows it in the repository's Security tab.
  - The intake route has not been exercised with a test report: NOT RUN.
- **security.txt:** N/A, since Bento has no website.
- **Vulnerability register:** the table below, started with five advisories against 0.1.0 ([KI-27](known-issues.md)).

| Advisory | What it allowed | Severity | Found | Fixed on `main` | Published | Release |
|---|---|---|---|---|---|---|
| [GHSA-r57r-8c2p-xv38](https://github.com/nilesuan/bento-rs/security/advisories/GHSA-r57r-8c2p-xv38) | One small GraphQL request, from anyone, could abort the server, or hold a core or the memory for minutes, before async-graphql's depth and complexity limits applied | High | By the security review (#132); filed on 2026-12-12 | #183, `facf2f3`, 2026-12-15 | 2026-12-15 | 0.2.0, 2026-12-23 |
| [GHSA-r598-5v6v-7f8r](https://github.com/nilesuan/bento-rs/security/advisories/GHSA-r598-5v6v-7f8r) | One GraphQL request, with aliases across a batch, could run about 20,000 database queries and take every connection in the pool | High | By the security review (#132); filed on 2026-12-12 | #183, `facf2f3`, 2026-12-15 | 2026-12-15 | 0.2.0, 2026-12-23 |
| [GHSA-q2hr-6j4q-g892](https://github.com/nilesuan/bento-rs/security/advisories/GHSA-q2hr-6j4q-g892) | Password hashes, 19 MiB each, ran with no bound on how many at once: a burst of sign-ins, or one reset link sent in many requests at once, could get a server limited to 1 GiB killed | High | By the security review (#132); filed on 2026-12-12 | #184, `e28cce6`, 2026-12-15 | 2026-12-15 | 0.2.0, 2026-12-23 |
| [GHSA-x5pw-28xf-8h9f](https://github.com/nilesuan/bento-rs/security/advisories/GHSA-x5pw-28xf-8h9f) | A JSON or GraphQL body of up to 2 MB took up to 110 times its size in memory to parse: three requests at once could get a server limited to 512 MiB killed | High | By the security review (#132); filed on 2026-12-12 | #185, `1e9cc7e`, 2026-12-15 | 2026-12-15 | 0.2.0, 2026-12-23 |
| [GHSA-xvcc-xjrq-j87w](https://github.com/nilesuan/bento-rs/security/advisories/GHSA-xvcc-xjrq-j87w) | File names accepted U+061C ARABIC LETTER MARK, a direction control, and user names and email subjects U+2028 and U+2029, line and paragraph separators | Low | On 2026-12-13, and filed that day | #187, `b34ebf9`, 2026-12-15 | 2026-12-15 | 0.2.0, 2026-12-23 |
| [GHSA-3pwc-g5qg-chcr](https://github.com/nilesuan/bento-rs/security/advisories/GHSA-3pwc-g5qg-chcr) | A client that dropped its connection once a password-reset hash had begun freed the per-instance guard while the hash ran on, so one reset link could start Argon2id hashes without bound, defeating the limit #184 set | Medium (CVSS 4.3) | By a follow-up code review of `main`; filed as a draft advisory on 2026-12-16 | #291, `1d8f4bb`, 2026-12-23 ([KI-29](known-issues.md#known-issues)) | 2026-12-25 | 0.3.0, 2026-12-25 |
| [GHSA-cwx3-gmf8-v3hc](https://github.com/nilesuan/bento-rs/security/advisories/GHSA-cwx3-gmf8-v3hc) | An anonymous or service-account caller of `POST /api/v1/files` had its whole request body read, up to `FILES_MAX_BYTES`, before being refused, so it could make an instance read a body it would never store and hold the read open by sending it slowly | High (CVSS 7.5) | By a follow-up code review of `main`; filed as a draft advisory on 2026-12-16 | #292, `2e40641`, 2026-12-23 ([KI-33](known-issues.md#known-issues)) | 2026-12-25 | 0.3.0, 2026-12-25 |
| [GHSA-xqv5-5mvh-x7qw](https://github.com/nilesuan/bento-rs/security/advisories/GHSA-xqv5-5mvh-x7qw) | `axum::serve` gave hyper no timer, so a connection that sent its request headers slowly, or not at all, was held open with no bound, and no cap limited how many connections were served at once | Medium (CVSS 5.9) | By a follow-up code review of `main`; filed as a draft advisory on 2026-12-16 | #294 and #327, `18ddcec`, 2026-12-23 ([KI-34](known-issues.md#known-issues)) | 2026-12-25 | 0.3.0, 2026-12-25 |
| [GHSA-5jj8-683x-9c37](https://github.com/nilesuan/bento-rs/security/advisories/GHSA-5jj8-683x-9c37) | A revoked access token worked again, until it expired, once the cache server that keeps the list of them had restarted from an older snapshot, failed over to a replica that lagged or been restored from a backup | High (CVSS 7.4) | By a follow-up code review of `main`; filed as a draft advisory on 2026-12-16 | #304, 2026-12-23 ([KI-32](known-issues.md#known-issues)) | 2026-12-25 | 0.3.0, 2026-12-25 |
| [GHSA-95h5-w62p-6qjw](https://github.com/nilesuan/bento-rs/security/advisories/GHSA-95h5-w62p-6qjw) | `bento grant-role <email> <role>` gave the role, `admin` included, to whichever user had the address, who may have signed up with someone else's ([KI-31](known-issues.md)) | High (CVSS 7.5) | By a code-level review of `main` at `5e05e83`, on 2026-12-15; filed on 2026-12-16 | #296, 2026-12-23 | 2026-12-25 | 0.3.0, 2026-12-25 |
| [GHSA-6r43-v9h5-9r5j](https://github.com/nilesuan/bento-rs/security/advisories/GHSA-6r43-v9h5-9r5j) | A `baggage` header that cannot be read was logged whole, once for each such part, while telemetry was exported over OTLP, so anyone could write about 64 times what they sent to the log | Medium (CVSS 5.3) | While #61's changes were reviewed, on 2026-12-23 | #354, 2026-12-23 ([KI-39](known-issues.md#known-issues)) | 2026-12-25 | 0.3.0, 2026-12-25 |
| [GHSA-5v3j-p2r5-7fq3](https://github.com/nilesuan/bento-rs/security/advisories/GHSA-5v3j-p2r5-7fq3) ([KI-37](known-issues.md#known-issues)) | Behind a connection pooler that lends its connections for one transaction at a time, requests could run each other's statements, and so delete another user's orders or emailed links, with `statement-cache-capacity=0` in the database URL, or a pooler that does not keep its clients' prepared statements apart | Medium (CVSS 5.3) | By the work on #86, on 2026-12-23 | #337, 2026-12-24 | 2026-12-25 | 0.3.0, 2026-12-25 |
| [GHSA-589q-6c8j-vr6q](https://github.com/nilesuan/bento-rs/security/advisories/GHSA-589q-6c8j-vr6q) | Sign-up, and the first call of an identity provider's user, took an email address with a character that does not show, such as a zero-width space, and a name with one that turns the text after it around, so anyone could make an account whose address looked like someone else's in an admin's list of users | Low | While #296 was reviewed, on 2026-12-23 | [ADR 0127](../adr/0127-refuse-invisible-characters-in-email-addresses.md), 2026-12-24 ([KI-40](known-issues.md#known-issues)) | 2026-12-25 | 0.3.0, 2026-12-25 |
| [GHSA-w72j-7424-g6fx](https://github.com/nilesuan/bento-rs/security/advisories/GHSA-w72j-7424-g6fx) ([KI-42](known-issues.md#known-issues)) | Where Postgres runs transactions at `repeatable read` or `serializable` by default, a session refreshed at the same moment could outlive its sign-out, a password reset or its user's erasure | Medium, only where someone set that level | In the review of #350, on 2026-12-23 | #358, 2026-12-24 | 2026-12-25 | 0.3.0, 2026-12-25 |
| [GHSA-7f33-55pf-xxvh](https://github.com/nilesuan/bento-rs/security/advisories/GHSA-7f33-55pf-xxvh) ([KI-44](known-issues.md#known-issues)) | A flood that kept the server's threads busy, from one address, without signing in, could fail every request with an access token for as long as it lasted, where the list of revoked tokens is on a cache server; so could a caller with an access token, by thousands of requests at once, or by hanging up before the answer | Medium (CVSS 6.5) | By the work on #213, on 2026-12-23 | #314, 2026-12-23, and #370 ([ADR 0132](../adr/0132-check-tokens-over-a-connection-and-a-thread-of-their-own.md)), 2026-12-24 | 2026-12-25 | 0.3.0, 2026-12-25 |
| [GHSA-qq5x-q4vm-3fww](https://github.com/nilesuan/bento-rs/security/advisories/GHSA-qq5x-q4vm-3fww) | A request body sent a byte at a time took thousands of times its size in memory, from a caller who had not signed in | High | While #57 was measured, on 2026-12-26 | #427, `25dcd5a`, 2026-12-26 ([KI-58](known-issues.md#known-issues)) | 2026-12-27 | 0.4.0, 2026-12-27 |
| [GHSA-pm7g-qj3p-g4cp](https://github.com/nilesuan/bento-rs/security/advisories/GHSA-pm7g-qj3p-g4cp) | Clients that read none of their answers kept their connections for ever, and shut everyone else out | High | While #57 was measured, on 2026-12-26 | #432, `ed9c6a0`, 2026-12-26 ([KI-59](known-issues.md#known-issues)) | 2026-12-27 | 0.4.0, 2026-12-27 |
| [GHSA-2f3x-p8q3-ppqw](https://github.com/nilesuan/bento-rs/security/advisories/GHSA-2f3x-p8q3-ppqw) | Connections that closed before their client took its answers filled the memory, from a caller who had not signed in | High | In a review of #57's third step, on 2026-12-26 | #476, `810bdc9`, 2026-12-26 ([KI-60](known-issues.md#known-issues)) | 2026-12-27 | 0.4.0, 2026-12-27 |
| [GHSA-pfxw-rvfp-73r8](https://github.com/nilesuan/bento-rs/security/advisories/GHSA-pfxw-rvfp-73r8) | A client that sent a lot and then took none of its answers filled the memory with its requests | High | As KI-60's fix was tried, on 2026-12-26 | #482, `d06ec85`, 2026-12-26 ([KI-61](known-issues.md#known-issues)) | 2026-12-27 | 0.4.0, 2026-12-27 |
| [GHSA-hp77-74x5-3qx5](https://github.com/nilesuan/bento-rs/security/advisories/GHSA-hp77-74x5-3qx5) | One GraphQL request from any user filled the memory with its answer | High | As KI-61's fix was tried, on 2026-12-26 | #486, `2792066`, 2026-12-26 ([KI-62](known-issues.md#known-issues)) | 2026-12-27 | 0.4.0, 2026-12-27 |
| [GHSA-2qwh-mqhg-rqf3](https://github.com/nilesuan/bento-rs/security/advisories/GHSA-2qwh-mqhg-rqf3) | Whoever could sign in could use up the server's memory with uploads and downloads, each held in memory whole | Medium | A known issue since 2026-12-11, to fix later (#57) | #469 and #470, `ee413a0` and `a6ecd1d`, 2026-12-26 ([KI-06](known-issues.md#known-issues)) | 2026-12-27 | 0.4.0, 2026-12-27 |
| [GHSA-qcw9-x8pg-p8ww](https://github.com/nilesuan/bento-rs/security/advisories/GHSA-qcw9-x8pg-p8ww) | One address could fill the log with attempts refused past their limits | Medium | While KI-44's fix was measured, on 2026-12-24 | #410, `9b7903c`, 2026-12-25 ([KI-45](known-issues.md#known-issues)) | 2026-12-27 | 0.4.0, 2026-12-27 |
| [GHSA-q3x8-fv7h-vwwh](https://github.com/nilesuan/bento-rs/security/advisories/GHSA-q3x8-fv7h-vwwh) | A Postgres server on another machine got the password without proving who it was | Medium | On 2026-12-25 (#402) | #404, `e664541`, 2026-12-25 ([KI-47](known-issues.md#known-issues)) | 2026-12-27 | 0.4.0, 2026-12-27 |
| [GHSA-p6x2-mj6c-xgx3](https://github.com/nilesuan/bento-rs/security/advisories/GHSA-p6x2-mj6c-xgx3) | With `FILES_STORAGE=local`, other users of the machine could read what people uploaded | Medium | By Aikido's scan of the code, on 2026-12-25 | #415, `5289f60`, 2026-12-25 ([KI-49](known-issues.md#known-issues)) | 2026-12-27 | 0.4.0, 2026-12-27 |
| [GHSA-r847-25gr-rx4h](https://github.com/nilesuan/bento-rs/security/advisories/GHSA-r847-25gr-rx4h) | The token of an emailed link reached the web app's server, in the query string | Medium | By Aikido's scan of the code, on 2026-12-25 | #416, `4d3a93e`, 2026-12-25 ([KI-50](known-issues.md#known-issues)) | 2026-12-27 | 0.4.0, 2026-12-27 |
| [GHSA-749f-xpp9-8g9x](https://github.com/nilesuan/bento-rs/security/advisories/GHSA-749f-xpp9-8g9x) | A policy's `Deny` with a variable did not stop callers who were not signed in | Medium | In a review of #419, on 2026-12-25 | #420, `cdc400c`, 2026-12-25 ([KI-51](known-issues.md#known-issues)) | 2026-12-27 | 0.4.0, 2026-12-27 |
| [GHSA-69f7-cwh9-w5pr](https://github.com/nilesuan/bento-rs/security/advisories/GHSA-69f7-cwh9-w5pr) | A key that an identity provider withdrew went on working while the provider published no other key that the server could read | Low | On 2026-12-25 (#399) | #421, `f178320`, 2026-12-26 ([KI-48](known-issues.md#known-issues)) | 2026-12-27 | 0.4.0, 2026-12-27 |
| [GHSA-w92r-8gfm-p8v4](https://github.com/nilesuan/bento-rs/security/advisories/GHSA-w92r-8gfm-p8v4) | An access token of a deleted user or service account could work after the account had gone | Low | By Aikido's scan of the code, on 2026-12-25 | #443, `517e390`, 2026-12-26 ([KI-53 and KI-54](known-issues.md#known-issues)) | 2026-12-27 | 0.4.0, 2026-12-27 |
| [GHSA-8wm2-xrqw-6xgj](https://github.com/nilesuan/bento-rs/security/advisories/GHSA-8wm2-xrqw-6xgj) | How long a request for a password reset took told whether the address had an account | Low | By Aikido's scan of the code, on 2026-12-25 | #445, `7063f24`, 2026-12-26 ([KI-55](known-issues.md#known-issues)) | 2026-12-27 | 0.4.0, 2026-12-27 |
| [GHSA-5rm9-93mh-p6hc](https://github.com/nilesuan/bento-rs/security/advisories/GHSA-5rm9-93mh-p6hc) | A pull request could choose which of its checks ran, and the code that its fuzzing ran got a token | Low | By Aikido's scan of the code, on 2026-12-25 | #454, `04a2e6d`, 2026-12-26 ([KI-56](known-issues.md#known-issues)) | 2026-12-27 | 0.4.0, 2026-12-27 |
| [GHSA-6hr3-w797-gm85](https://github.com/nilesuan/bento-rs/security/advisories/GHSA-6hr3-w797-gm85) | A token could be forged, or make the server panic, through an identity provider's Ed25519 key of small order or of the wrong length | Low | On 2026-12-26 (#433) | #479, `3ed0f72`, 2026-12-26 | 2026-12-27 | 0.4.0, 2026-12-27 |
| [GHSA-8g4r-m66m-c44v](https://github.com/nilesuan/bento-rs/security/advisories/GHSA-8g4r-m66m-c44v) | Tokens signed with an identity provider's RSA key shorter than 2048 bits were accepted | Low | While the OpenSSF Best Practices self-assessment was answered (#178), on 2026-12-25 | #398, `8144686`, 2026-12-25 | 2026-12-27 | 0.4.0, 2026-12-27 |

The first five advisories (KI-27) each name 0.1.0 as affected (`<= 0.1.0`) and, since 2026-12-23, 0.2.0 as patched, and say that the fix is on `main`, at its commit, and released in 0.2.0; each fix's entry in [0.2.0's section of the changelog](../../CHANGELOG.md#020---2026-12-23) says what a project made from 0.1.0 must change. The five below them — GHSA-3pwc-g5qg-chcr, GHSA-cwx3-gmf8-v3hc, GHSA-xqv5-5mvh-x7qw, GHSA-5jj8-683x-9c37 and GHSA-95h5-w62p-6qjw — were found by a follow-up review, and all affect 0.2.0: the last four affect 0.1.0 too, in code that 0.2.0 did not change, while GHSA-3pwc-g5qg-chcr defeats the limit that 0.2.0 added. Each fix reached `main` through a public pull request before a release held it, as the Maintainer decided on 2026-12-23, and is in 0.3.0 ([KI-29](known-issues.md#known-issues), KI-33, KI-34, KI-32 and KI-31, in the same order). Each was published on 2026-12-25, with 0.3.0 as patched; each fix's entry in [0.3.0's section of the changelog](../../CHANGELOG.md#030---2026-12-25) says what a project must change to get it. KI-37, KI-39, KI-42 and KI-44, bugs that 0.1.0 and 0.2.0 have too, and KI-40, a weakness of both, were fixed on `main` the same way, as the Maintainer decided that day, and have the next five advisories, published on 2026-12-25. The last seventeen were published on 2026-12-27, with every release up to 0.3.0 as affected (`<= 0.3.0`) and 0.4.0 as patched: the twelve that the proposal to release it called for, KI-06's, KI-45's, KI-47's to KI-51's and KI-58's to KI-62's, and five of low severity that it left to the maintainer, who decided that day to publish them too: one for KI-53 and KI-54, one each for KI-55 and KI-56, and those of #398 and #433. Each fix reached `main` through a public pull request before a release held it, and each entry in [0.4.0's section of the changelog](../../CHANGELOG.md#040---2026-12-27) says what a project must change to get it. No CVE was requested.

The first five did not follow the order that [Change handling](#change-handling) and [SECURITY.md](../../SECURITY.md) gave then: fixed in private, released, then published.
- **Fixing:** GitHub runs no checks in an advisory's temporary private fork, so each fix written there was landed on `main` through a public pull request instead, where the required checks ran before it merged. All four fixes reached `main` that way, so each, with its changelog entry, was public before the advisories.
- **Publishing:** on 2026-12-15, the maintainer asked for every advisory to be fixed on `main` and its temporary private fork deleted. Publishing an advisory deletes its fork, so the five were published once the four fixes were on `main`, before any release held them.
- **Releasing:** on 2026-12-15, the maintainer decided to release the fixes as 0.2.0, once #150, #175 and #182 had merged, and on 2026-12-16 that it waits for the fixes of KI-08, KI-17, KI-26 and KI-28's weaknesses still open then ([status](status.md#boundary-decision-and-updates)). It is a minor, not a patch of 0.1.0, which is how [ADR 0036](../adr/0036-version-numbers-say-what-porting-costs.md) ships a vulnerability's fix: releases are tagged on `main`, which also holds changes since 0.1.0 that make a project rework its code. It was released on 2026-12-23. The vulnerabilities found in 0.2.0 are fixed in 0.3.0, a minor for the same reason, which the maintainer decided on 2026-12-24 to release, and which was released on 2026-12-25. What a flood can still do, [KI-45 and KI-46](known-issues.md#known-issues), is not; #380 and #381 fix them, and so are the vulnerabilities found in 0.3.0, in 0.4.0, a minor for the same reason, which the maintainer proposed on 2026-12-26 to release, and which was released on 2026-12-27.
- **The order since:** on 2026-12-23, the Maintainer decided that, while nobody is known to run bento-rs, every problem is fixed at once and in public. The fixes in 0.3.0 were, and this plan and SECURITY.md say so since 2026-12-25.

## Operational review cycles

Bento runs no service, so it has no access reviews of production, no test-data refresh, no responder exercises and no continuity checks. The cycles it does have are in the schedule above. Each project runs its own ([runbook](runbook.md)).

## Upgrade execution and population reconciliation

Bento's upgrades change one repository. The population that matters is the projects built on it, and Bento can neither list nor reach them ([ASM-08](assumptions.md)). The changelog is the only route: each fix says what a project must port, and each project reconciles itself.

## Completion check

- [x] Recurring and event-triggered work has owners, procedures, and evidence locations.
- [x] Urgent changes and end-of-life risks are covered.
- [ ] Overdue work and maintenance outcomes are reviewed. No schedule is agreed yet, so there is nothing to review.
