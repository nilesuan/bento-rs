# Product brief

| Field | Value |
|---|---|
| Document ID | DOC-03 |
| Product or service | Bento, the Rust API framework |
| Owner | Maintainer |
| Reviewers | Maintainer, in pull request review |
| Status | Draft |
| Version | 0.1 |
| Last reviewed | 2026-12-26 |
| Review trigger | When the audience, the intended outcome or Bento's shape (one binary, modules, REST and GraphQL) changes |
| Related work | [PRD](prd.md), [assumptions](assumptions.md), [risks](risks.md), [status](status.md), [ADR index](../adr/README.md) |

## Problem and opportunity

Each new Rust API starts by building the same foundations again:
- a layout that keeps business rules apart from frameworks;
- sign-in, access control, email, file storage and background work;
- configuration, telemetry, tests and CI.

Built by hand for each project, they take days, and they come out different every time. What a team learns in one project then does not carry over to the next. Coding agents add to the problem when a repository's rules are unwritten: an agent copies the nearest pattern, right or wrong.

The evidence is the maintainer's own need: a starting point for "future projects" that agents can extend, asked for on 2026-12-04. No user research beyond that has been done ([assumptions](assumptions.md)).

## Users and value

| User group | Job or goal | Current approach | Difficulty | Proposed benefit | Evidence |
|---|---|---|---|---|---|
| The maintainer, starting a Rust API | Reach a first real endpoint with the foundations in place | Start from nothing, or copy an earlier project | Repeated work; projects drift apart | Start with `cargo bento new <name>`, and plug in modules, with one file for each ([new project](../guides/new-project.md)) | The maintainer's requests, 2026-12-04 |
| A team that adopts Bento | Write business modules without designing the plumbing | A web framework such as axum, or scaffolding of its own | A web framework leaves accounts, access, background work and the layout to the team; own scaffolding takes time | Working modules for these, a structure that a test keeps, and adapters chosen by configuration | Hypothesis: no other team has adopted it yet |
| Coding agents working in a project | Make a change that fits and passes review | Infer the rules from nearby code | Changes that do not fit; rules that are not written down | [AGENTS.md](../../AGENTS.md): rules, recipes and a definition of done, with checks that say how to fix what they catch | Supported within limits: one agent built the stack's pull requests under AGENTS.md |

## Product direction

- **Product and value.** A framework for Rust APIs, which a project plugs its own modules into ([ADR 0134](../adr/0134-plug-modules-in-through-one-trait.md)):
  - a modular monolith built as one binary, serving REST and GraphQL over the same use cases;
  - clean-architecture layers as crates, whose dependencies a test enforces;
  - ready modules for identity, access, notifications, files, feature flags, background jobs and an audit log;
  - each external system behind a port, with adapters chosen by configuration ([architecture](../architecture.md)).
- **How a project gets it.** From 0.5.0 on, as packages, which `cargo bento new` has it take from this repository, by the tag of a release, until they are on crates.io ([ADR 0202](../adr/0202-start-a-project-from-a-recipe-that-each-release-holds.md)), and `cargo bento update` takes it to a later release ([ADR 0204](../adr/0204-update-a-project-by-a-three-way-merge.md)). Or as a copy of the repository, the framework's source included, and a later release by porting what the [changelog](../../CHANGELOG.md) says.
- **Differentiation.** Unlike a web framework, Bento brings what an API needs around its requests: accounts, access, email, files, jobs and an audit log. Unlike a blank scaffold, its foundations work and are tested, and they stay apart from the project's own code, so that a later release is easier to take. Its rules are written for agents as well as people. This is a hypothesis: no comparison with named alternatives has been made.
- **Funding.** N/A: an open-source repository (MIT), maintained for the maintainer's own projects, with no revenue.
- **Benefits and cost.** Benefit: the time saved on each new project. It is not measured. Cost: upkeep of dependencies, the minimum Rust version and the docs ([maintenance plan](maintenance-plan.md)).
- **Sponsor and decision owner.** Maintainer.

## Goals and success measures

| Outcome | Metric definition | Current baseline | Proposed target | Measurement period | Owner |
|---|---|---|---|---|---|
| New projects are built on Bento | Projects built on it that reach their first deployment | 0 | Not set | Each year | Maintainer |
| A new project reaches working code quickly | Time from creating the repository to a new use case passing CI | Not measured | Not set | Each new project | Maintainer |
| Agents' changes fit the codebase | Agent pull requests merged without structural rework, as a share of agent pull requests | Not measured | Not set | Each release | Maintainer |
| Bento stays healthy | The CI checks on `main` pass | Passing on `main` at each push since the stack merged, the last on `d06d492`, 2026-12-06, in run [47622056768](https://github.com/nilesuan/bento-rs/actions/runs/47622056768) ([test report](test-report.md#ci-runs-on-main-since-the-stack)) | All checks pass | Continuous | Maintainer |

## Scope and constraints

- **Initial scope:** the first release, 0.1.0: the capabilities in [the PRD](prd.md), built as the stack of pull requests in the [delivery plan](delivery-plan.md#ordered-work).
- **Explicit exclusions:**
  - what [architecture.md](../architecture.md#not-included-yet) lists as not included, such as request limits beyond the selected identity flows and multi-factor authentication;
  - a user interface;
  - deployment to any particular host.
- **Constraints:**
  - one maintainer;
  - every dependency must build on Rust 1.95.0, the minimum version CI checks;
  - public and MIT-licensed;
  - jobs in RabbitMQ need RabbitMQ 4.4 or later ([ADR 0021](../adr/0021-jobs-on-rabbitmq.md)).
- **Risks and assumptions:** [risk and dependency register](risks.md), [assumptions log](assumptions.md).
- **Questions that could change the decision:**
  - Will teams other than the maintainer's adopt it? Evidence needed: adoption. Owner: Maintainer.
  - Do the planned projects need fixes from Bento after they are created? A trial says that they do ([assumptions](assumptions.md), ASM-08), and the packages are the way chosen to bring them. Evidence needed: a first project that takes a release. Owner: Maintainer.

## Decision

Proceed. On 2026-12-04 the maintainer asked for a boilerplate "that will be used for future projects", and then for each module and adapter in turn. The build was stacked pull requests, merged into `main` on 2026-12-05, then the fixes decided on 2026-12-05, merged on 2026-12-06 ([delivery plan](delivery-plan.md)).

On 2026-12-23 the maintainer accepted that Bento becomes packages that a project installs and upgrades, in place of a copy ([ADR 0117](../adr/0117-ship-bento-as-packages.md)). The first step, merged on 2026-12-25, made it a framework: what every program shares is a crate of its own, and a project's modules plug into it ([ADR 0134](../adr/0134-plug-modules-in-through-one-trait.md)). Next review: the maintainer's decision to publish the first packages.

## Completion check

- [x] The problem is supported by evidence and separated from the proposed solution.
- [x] Users, intended value, constraints, and exclusions are clear.
- [ ] Success measures and the next decision have owners. Owners are named; no targets are set yet.
