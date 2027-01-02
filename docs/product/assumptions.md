# Assumptions log

| Field | Value |
|---|---|
| Document ID | DOC-04 |
| Product or service | Bento, the Rust API framework: its first release (0.1.0) |
| Owner | Maintainer |
| Reviewers | Maintainer, in pull request review |
| Status | Draft |
| Version | 0.1 |
| Last reviewed | 2026-12-26 |
| Review trigger | At each release decision, when a project is built on Bento, and when new evidence arrives |
| Related work | [Product brief](product-brief.md), [PRD](prd.md), [risks](risks.md), [ADR index](../adr/README.md) |

## Scope

These are the beliefs that Bento's shape depends on. They were chosen by the maintainer, and most have not been tested beyond building Bento itself. The decisions that depend on them are the architecture (one binary, independent modules, ports and adapters), the default adapters, the two API styles, and how Bento reaches a project: as packages, or as a copy.

## Assumptions

| ID | Assumption | Decision depending on it | Impact if false | Current evidence | Confidence | Owner | Status |
|---|---|---|---|---|---|---|---|
| ASM-01 | A modular monolith in one binary suits the projects that will be built on Bento | One `bento` binary with modules as crates ([architecture](../architecture.md#why-a-modular-monolith)) | Projects split into services early and work against the framework | The maintainer's choice; no project built on it yet | Medium | Maintainer | Unverified |
| ASM-02 | Modules can stay independent: bridges, in `server` and `framework`, serve the interactions that real projects need | No module depends on another ([architecture](../architecture.md#talking-to-another-module)) | Cross-module features become awkward and the bridges grow | The orders-to-users bridge works and is tested; two example modules only | Medium | Maintainer | Supported within stated limits |
| ASM-03 | Coding agents produce reviewable changes by following AGENTS.md | AGENTS.md holds the instructions, at the root and in each folder with rules of its own; checks explain their fixes | Reviews catch structural problems late, or agents need close supervision | One agent built the stack's pull requests under AGENTS.md, each passing CI; one maintainer reviewing | Medium | Maintainer | Supported within stated limits |
| ASM-04 | Postgres is an acceptable default for every module, the job queue included | Postgres adapters are the defaults; other adapters are opt-in | Projects start on other stores and carry Postgres they do not use | None beyond the design | Medium | Maintainer | Unverified |
| ASM-05 | Swapping an adapter needs no change in the modules | Ports with one contract suite per port | Changing a store or broker means changing modules | Contract suites pass for every adapter: blob stores, job queues, the cache ([testing](../testing.md)) | High | Maintainer | Supported within stated limits |
| ASM-06 | Projects need both REST and GraphQL | Both are served over the same use cases, GraphQL, since #439, once a project turns it on | The cost of keeping two surfaces in step with no need for one | The maintainer's request; no other user asked | Medium | Maintainer | Unverified |
| ASM-07 | Each project adds what Bento leaves out, and sets what it must, such as the limits on requests where no gateway in front limits them, `APP_CLIENT_IP_HEADER` behind its proxy and its web apps' origins for CORS, before it faces the internet | Since #42 Bento limits the account flows and the token endpoint ([ADR 0038](../adr/0038-limit-attempts.md)), since #213 every route once `APP_RATE_LIMIT_*` set a limit, off by default ([ADR 0084](../adr/0084-limit-requests-to-every-route.md)), and since #41 CORS is a setting, off by default | Without a limit set or a gateway, the rest of the API takes as many requests as reach it; behind a proxy without `APP_CLIENT_IP_HEADER`, every caller shares the proxy's attempt limits, and every anonymous caller its limit on requests; browsers on other origins are refused | Documented; nothing enforces it | Low | The project | Unverified |
| ASM-08 | A project rarely needs changes from Bento after it was created | Until 2026-12-23: a template, copied once, rather than a library or framework to upgrade. [Changed since](#decisions-and-follow-up) | Fixes, security fixes included, do not reach a project that holds a copy of Bento unless it ports each one. A project that takes Bento as packages has `cargo bento update`, since 0.5.0 | Against it: `main` took 24 fixes in the 12 days after 0.1.0, security fixes among them ([ADR 0117](../adr/0117-ship-bento-as-packages.md#what-was-measured)). No real project has been measured | Low | Maintainer | Contradicted within stated limits |
| ASM-09 | RabbitMQ 4.4 or later is available where a project wants RabbitMQ | The RabbitMQ adapter needs 4.4 or later ([ADR 0021](../adr/0021-jobs-on-rabbitmq.md)) | The adapter cannot be used on that broker; jobs wait in Postgres or SQS instead | 4.4 was released in October 2026; managed brokers may lag | Medium | The project | Unverified |

## Validation plan

| Assumption ID | Cheapest useful test | Pass or decision criterion | Needed participants or data | Due | Evidence result |
|---|---|---|---|---|---|
| ASM-08 | When a fix lands in Bento after a project was created, record what it took to port it (issue #70) | To be set by the maintainer before the first such fix | The first project built on Bento | The first fix in Bento after the first project | NOT RUN |
| ASM-07 | Check the first deployed project for limits on the rest of the API, `APP_RATE_LIMIT_*` or a gateway's, `APP_CLIENT_IP_HEADER` behind its proxy and its CORS origins before it is exposed | Each is in place before exposure, or not needed | The first project's production readiness review | Before the first project faces the internet | NOT RUN |
| ASM-01, ASM-02 | Build the first project on Bento; record where module boundaries or bridges got in the way | To be set by the maintainer | The first project's pull requests | Three months into the first project | NOT RUN |
| ASM-03 | Count review rounds and structural rework on agent pull requests | To be set by the maintainer | The pull requests of the next release | Next release | NOT RUN |
| ASM-04, ASM-06 | Record which adapters and which API style each new project keeps | No decision until two projects exist | Projects built on Bento | Second project | NOT RUN |
| ASM-09 | Check the RabbitMQ version that each planned host offers, when a project chooses RabbitMQ | 4.4 or later | The project's hosting choice | When a project chooses RabbitMQ | NOT RUN |

## Prioritization

ASM-08 and ASM-07 come first. If either is false, a security problem can reach a running service: an unpatched project, or one exposed with the rest of its API unlimited, or its attempt limits shared by every caller. ASM-07 has no evidence, and ASM-08's is against it. ASM-01 and ASM-02 come next, because a wrong architecture is expensive to change once projects build on it, but they can only be tested by a real project. ASM-05 is the best supported, since the contract suites test it on every change.

## Decisions and follow-up

Only ASM-08 has been tested since the log was opened. Record each finding here, with the decision it changed or kept.

| Assumption ID | Finding | Decision changed | Follow-up owner | Next review |
|---|---|---|---|---|
| ASM-08 | A copy does need later changes. In a trial on 2026-12-23, a project made from 0.1.0 for the purpose took 0.2.0 by a merge: 342 changed files to review, with conflicts in at least 5. What it costs a real project: NOT RUN | Bento becomes packages that a project upgrades ([ADR 0117](../adr/0117-ship-bento-as-packages.md)). Done in 0.5.0, but for putting them on crates.io: a project's modules plug into a framework ([ADR 0134](../adr/0134-plug-modules-in-through-one-trait.md)), `cargo bento new` makes a project on the packages ([ADR 0202](../adr/0202-start-a-project-from-a-recipe-that-each-release-holds.md)), and `cargo bento update` takes it to a later release ([ADR 0204](../adr/0204-update-a-project-by-a-three-way-merge.md)). So the trial's numbers are those of a copy, and say nothing of what an upgrade costs a project on packages | Maintainer | When a first project takes a release |

## Completion check

- [x] Each material assumption is testable and tied to a decision.
- [ ] High-consequence unknowns have owners and validation plans. Owners and tests are named; most pass criteria are still to be set.
- [x] Status changes cite evidence and its limits.
