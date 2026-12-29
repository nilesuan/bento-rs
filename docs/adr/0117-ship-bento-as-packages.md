# 0117. Ship Bento as packages that a project installs and upgrades

- Status: accepted
- Date: 2026-12-23
- Supersedes [0036](0036-version-numbers-say-what-porting-costs.md), and amends [0029](0029-urn-resource-names.md), [0032](0032-retire-built-ins-by-name.md), [0040](0040-leave-a-newer-releases-jobs-and-built-ins.md) and [0082](0082-list-the-external-crates-that-inner-layers-may-use.md), each once the step that overtakes it has merged ([below](#the-order-of-the-work))
- Amended by [0121](0121-let-no-package-upgrade-lose-anything-in-silence.md): the trial's upgrade brought 7 fixes, not 11, and was numbered as a patch where these rules make it a minor release; no upgrade may drop something of a project's, or ask something of it, in silence; and publishing comes after `cargo bento update`, once a full upgrade is tried
- Amended by [0134](0134-plug-modules-in-through-one-trait.md): the first step is built, with what the trial had not tried, and a project's modules may offer each other contracts
- Amended by [0200](0200-give-a-project-the-checks-as-a-package.md): `bento-checks` is built, a project names a sixth package, `bento-testing`, in the tests of its program, and the check refuses it any other
- Amended by [0201](0201-share-the-tests-helpers-as-a-package.md): the helpers of the end-to-end tests are a package of their own, `bento-testing`, tried in a project outside this repository
- Amended by [0202](0202-start-a-project-from-a-recipe-that-each-release-holds.md): `cargo bento new` is built. Until Bento is on crates.io, a project takes it from this repository, by a release's tag; its files come from that release; and there is no `--no-files`, since uploads are off until the project's `app.toml` turns them on
- Amended by [0203](0203-show-a-project-what-an-upgrade-asks.md): the upgrade guide is built, in `bento-framework` alone and in a form that a program can read, and it names the oldest release that one deploy can replace
- Amended by [0204](0204-update-a-project-by-a-three-way-merge.md): `cargo bento update` is built, and `cargo bento take` copies a package into the project that takes it over

Nothing here was built when this was accepted. The results below come from a trial in a scratch folder on 2026-12-23, whose code is not kept.

## Context

A project copies this template once, and from then on owns every line of it. No later fix reaches it: someone reads each entry of the changelog, and repeats the change by hand in their copy ([ASM-08](../product/assumptions.md), [RISK-01](../product/risks.md)). The [product brief](../product/product-brief.md) calls that the point of a template: "code that the project owns and changes, with no upstream to upgrade".

The price is now clear. In the 12 days after 0.1.0, `main` took 24 fixes, and the [changelog](../../CHANGELOG.md)'s notes on what a project must copy by hand run to about 4,100 words. A project learns of a fix only by reading them, since Dependabot and cargo-deny watch packages, not copies.

In #242, the maintainer asked for what Laravel for Rust offers: install it, and later upgrade it. No project has been made from the template yet, so nobody would have to move.

### What was measured

**Where the fixes since 0.1.0 landed** (the 24 `fix` commits of `v0.1.0..f93e3cd`). All 24 changed code that a package would hold, and 17 of them changed nothing else but docs and generated files. The other seven also touched files that a project would still hold, such as `.env.example`, a workflow, the root `Cargo.toml` or the `orders` example.

**A project on packages.** The trial packed 38 of the 43 crates, and a project outside this repository took them from a local stand-in for crates.io. The project plugged in the `orders` module, unchanged, with 90 lines of its own.

| Question | Result |
|---|---|
| Is it the same API? | Yes. The GraphQL schema is the same, byte for byte, and so is the OpenAPI document but for its title and version |
| Does it run? | Yes, on PostgreSQL 16.16, with the migrations of the eight modules that have any, its own included: sign-up, orders over REST and GraphQL, roles, a feature flag, and the erasure of a user with their orders |
| What does an upgrade take? | One `cargo update`, from 0.2.0 to `fc2e384`, 11 fixes later. Only `Cargo.lock` changed, and the data stayed |
| How heavy is it? | 1.3 MB of packages. On 4 cores, cargo packed them in 30 seconds, and in 6 minutes when it also built each from its packed files, which all 38 passed. The project's first build took 2 minutes |
| Does a project's older code still compile? | Yes. `orders` as it was at 0.1.0 compiles against 0.2.0's packages, after two small changes to its wiring |

**A copied project that merges a release instead** (#70). A project made from 0.1.0, renamed, without `orders` and the product documents, took 0.2.0 by a three-way merge. The release changed 342 files. Besides the 35 that the project had deleted, git stopped at 5, in 11 places, once both releases had been renamed like the project. With the releases as they are, it stopped at 19, in 30 places, and wrote the name `bento` back into 69. The project had changed nothing else, so that is the least a merge can cost: each change of its own to the template's code may add a conflict.

Settling those conflicts was not enough. Three lines that named `orders` had merged without one, and `cargo xtask rename` had cut short an 8-byte constant of 0.2.0, which stops most renamed projects from compiling (#312). With both put right, the server compiled. Its tests: NOT RUN.

### Alternatives

- **Keep the template, and port by hand.** There is nothing to build. It costs what is measured above, and a project that misses a security fix never learns of it.
- **Keep the template, and merge each release into the copies**, with [Copier](https://copier.readthedocs.io/en/latest/updating/) or a command of our own. It can work, and it is the better choice if projects mostly rewrite Bento's own modules. But a project then reviews and tests every change to Bento as its own, and no advisory can name what it uses. Others who hand over source do not solve this: ABP has [no command](https://abp.io/support/questions/8914/Updating-imported-modules-with-source-code) to update a module imported as source, and the sign-in code that Phoenix generates ["will not be updated after it's been generated"](https://phoenix.hexdocs.pm/mix_phx_gen_auth.md).
- **Fewer, larger packages.** With one for everything, a project's `domain` crate would reach axum and sqlx through it, which [rule 2](../../AGENTS.md#rules) forbids. With one for each module, 40 packages would be 14, but a module's layers would no longer be crates, which is how the compiler keeps them apart ([ADR 0002](0002-layers-as-crates.md)).
- **Packages from a git tag**, and not from crates.io. That is enough to try them. But cargo-deny and RustSec match an advisory only to a package from crates.io, so a project would get no warning, and our own `deny.toml` refuses git sources.

## Decision

**Bento becomes a set of packages on crates.io that share one version. A project names four of them, lists its modules in `main.rs`, and edits none of Bento's code. It takes a patch with `cargo update`. For anything larger, `cargo bento update` makes the changes that a program can make, and prints the rest.**

### 1. What is a package, and what is the project's

| | What | Who changes it |
|---|---|---|
| **Packages** | `kernel`, `platform` and `web`; `identity`, `access`, `users`, `jobs`, `notifications`, `features` and `audit`; `server`, but for its list of modules; the checks in `xtask` | Bento |
| **A package that a project may leave out**, by a Cargo feature | `files` | Bento |
| **The project's own code** | `main.rs`, its modules, their wiring and bridges, its tests | The project |
| **Files that other tools read in the project's folder** | Workflows, `Dockerfile`, `docker-compose.yml`, `deny.toml`, `clippy.toml`, `.env.example`, `AGENTS.md`, the agents' skills | Both. `cargo bento update` merges them |
| **An example**, written unless `new` is told not to | `orders` | The project |

```text
my-api/
├── Cargo.toml          bento-framework, -kernel, -platform and -web, at one version
├── src/main.rs         names the project, and lists its modules
├── src/orders.rs       plugs one module in: 74 lines in the trial
├── modules/orders/     that module, in the same layers as today
├── tests/
├── xtask/              a few lines that run Bento's checks
└── .github/, Dockerfile, deny.toml, AGENTS.md and the like
```

There are four packages to name, not one, so that each layer sees only what it may use: `bento-framework` for `main.rs` and the wiring, the other three for the modules. A module's code reads as it does now, `use kernel::AppError`, since the project's `Cargo.toml` gives each package its short name. The project's `xtask` names a fifth, `bento-checks`.

`users` is a package because sign-in and erasure depend on it, and 4 of the 24 fixes touched it. A project keeps what else it knows about a user in a module of its own, by the user's id, with its own route and GraphQL field.

This repository keeps its layout, except that `orders` becomes an example that CI builds as a project would.

### 2. How a project extends Bento

This is the trial's `main.rs`, shortened:

```rust
fn main() -> anyhow::Result<()> {
    Bento::new(Service { name: env!("CARGO_PKG_NAME"), version: …, commit: … })
        .module(Orders)
        .run()
}
```

A module says what it brings, and builds itself from what Bento hands it:

```rust
impl Module for Orders {
    type Query = OrdersQuery;
    type Mutation = OrdersMutation;

    fn manifest(&self) -> Manifest { … } // name, policies, features, jobs, migrations
    fn build(&self, host: Host) -> anyhow::Result<Parts<OrdersQuery, OrdersMutation>> { … }
}
```

| What a project adds or changes | The hook | Tried |
|---|---|---|
| Routes, GraphQL fields, the OpenAPI document | `Parts` holds a router and two GraphQL roots | Yes |
| Policies, actions and resource types | `Manifest` holds the module's `MODULE_ACCESS`, as it is today. Admins still change policies while the server runs | Yes |
| Feature flags, migrations | `Manifest` | Yes |
| Erasing a user's data, records for the audit log | `Parts` | Yes |
| Jobs and schedules | `Manifest` names them, and `Parts` holds their handlers | It builds, but `orders` has none |
| Emails of its own | `host.notifier`, as a module sends them today | It builds, but `orders` sends none |
| The text of the verification and reset emails | `Bento::identity_mailer(…)`, which takes identity's port `IdentityMailer` | No |
| Settings | `host.settings("ORDERS")` reads `ORDERS_…`, and a wrong value stops the start, as one of Bento's does. Today's `Config` has no place for them | No |
| Another email provider, or another file store | `Bento::email_sender(…)` and `Bento::blob_store(…)`, which take the ports | No |
| Rows to delete after a while | `Parts` holds its sweeps. `Sweeper` names three modules today | No |
| Middleware, or a route outside any module | `Bento::router(…)`, a function over the finished router | No |
| What the checks allow, such as a crate in an inner layer | `[workspace.metadata.bento]` in the root `Cargo.toml`, beside our `INNER_CRATES` | No |

A project fills `Manifest` and `Parts` through functions, so both can gain a field without breaking it, and `Module` can gain a method that has a default. So a missing hook can come in any release that adds. Joining the GraphQL roots that a project lists took a type of our own, 30 lines in the trial, since async-graphql merges only the roots that a struct names.

**When no hook fits**, a project asks for one. Until then it can take a package over: it copies the package's source, names the copy under `[patch.crates-io]`, and edits it. Cargo allows that today, with a trap that the trial showed. After an upgrade, cargo leaves the copy out with only a warning, and the project runs Bento's own version again. So `cargo bento update` merges the new release into the copy first. We tried that merge on the package that writes the emails: the release changed five of its files, none in conflict, and the project built with its own text.

### 3. Names, versions and publishing

- **Names.** `bento`, `bento-cli` and `bento-rs` on crates.io are other people's projects, so the issue's `cargo install bento-cli` would install someone else's program. Ours are `bento-framework`, `bento-kernel`, `bento-users-domain` and so on, and `cargo-bento` for the command. All 40 names were free on 2026-12-23.
- **One version for all.** Each package asks for exactly its own version of the others, so moving `bento-framework` moves them all. A project that raised only one of its four to a new minor release would hold two versions, and not compile, so the Dependabot settings that `new` writes raise the four together.
- **What we promise** is what a project uses: the four packages with their test helpers, the `contracts` crates and the ports that they pass on, the settings and the commands. [ADR 0037](0037-what-the-api-promises-its-clients.md) still says what the API promises its clients. We publish the other packages because cargo needs them, and promise nothing about them. The architecture check refuses a project's crate that names one.
- **What the number says.** A patch asks nothing of a project, unless a vulnerability can be fixed in no other way, as [ADR 0036](0036-version-numbers-say-what-porting-costs.md) has it. It does not raise the minimum version of Rust, since cargo would then leave a project on an older one behind, with only a note. Until 1.0.0 a minor release may ask for edits, each in the upgrade guide, and after it only a major one may. Modules use types of axum, async-graphql, sqlx and utoipa, so moving to an incompatible version of one of those is breaking too. 1.0.0 still waits for a first project that has taken an upgrade.
- **Two checks watch the promise in CI.** [cargo-semver-checks](https://github.com/obi1kenobi/cargo-semver-checks) compares each promised package with the last release, and fails a break that the upgrade guide does not list, as [ADR 0090](0090-fail-a-change-that-breaks-a-rest-client-unless-it-says-so.md) does for REST. It is not enough alone. Version 0.52.0 reports the fields that 0.2.0 added to `HttpConfig`, but nothing from 0.2.0 to `fc2e384`, though `platform::database::migrate` returns another error type since. So a committed list of what each promised package exports shows every change in a pull request's diff, as `server/openapi.json` does for REST.
- **The release workflow publishes**, through crates.io's [trusted publishing](https://blog.rust-lang.org/2025/07/11/crates-io-development-update-2025-07), which keeps no long-lived token. The first version of each package has to go up by hand. crates.io takes [5 new names at once, then one every 10 minutes](https://github.com/rust-lang/crates.io/blob/main/src/rate_limiter.rs): about 6 hours, unless its team raises the limit. What is published cannot be changed, and [can hardly be deleted](https://www.crates.io/policies).
- **A security fix is a patch, with an advisory that names `bento-framework`**, in RustSec's database and GitHub's. Then cargo-deny fails in a project's CI, and Dependabot can open the pull request that fixes it. Naming only the package at fault would not do. In the trial, cargo refused to move any package but `bento-framework`, which holds the others at its own version.

### 4. Migrations

- **Each package carries its own**, with its own schema and history, as each module's crate does now. The server runs Bento's first, then the project's, in the order of its list.
- **Each release names the oldest release that it can replace while that one still serves.** A migration only adds, and a later release removes ([rule 10](../../AGENTS.md#rules)), so someone who skips releases could remove a column that the running one still reads. `cargo bento update` goes no further than is safe, and says to deploy before going on. The migrations check in the project's CI refuses the same jump.
- **Each module numbers the revisions of its own built-in policies, and lists those it retired**, since Bento's and the project's change at different times. Today one number and one list in `server/src/modules.rs` cover them all. Each stored policy already records a revision, so this needs no migration.
- **Resource names start with `urn:bento:` in every project**, as Amazon's start with `arn:aws:`. Today `cargo xtask rename` writes the project's name there, in the code and in the built-in policies, and a package cannot be rewritten. ADR 0029 wanted the name to say which application a log speaks of, which telemetry's `service.name` does. What we lose is that a policy copied from another Bento application is no longer refused.

### 5. The command

`cargo install cargo-bento` adds it, once. The server is a program apart, which each project names itself.

**`cargo bento new my-api`** writes a project that builds, passes its checks and serves. `--no-example` leaves out `orders`, and `--no-files` leaves out uploads. We expect about 50 files, where a copy of 0.2.0 holds 716.

**`cargo bento update`** refuses to start on changes that are not committed. Then it:

1. raises Bento's version in `Cargo.toml` and `Cargo.lock`;
2. applies the codemods of each release that it passes;
3. merges what the new release changed in the files that `new` wrote, and in packages taken over. Where both sides changed the same lines, it leaves git's conflict marks. What the project deleted stays deleted;
4. writes the snapshots of the API again, so that the diff shows what changes for clients;
5. prints the upgrade guide's sections for those releases.

It commits nothing. For step 3 it reads the old release's files from crates.io, which keeps them, so the project stores only the answers it gave to `new`.

### 6. The upgrade guide

`UPGRADE.md`, here and inside the packages, has a section for each release, if only to say that there is nothing to do. Each change says how likely it is to matter, what to search for, and the exact edit, as [Laravel for Rust's guide](https://laravel.com/rust/docs/upgrading) does. It replaces the changelog's notes on what to copy.

### 7. Codemods, and a skill for agents

- **A codemod is an ast-grep rule with a fix**, shipped with the release that needs it. We already check code with ast-grep ([ADR 0067](0067-check-the-code-for-forbidden-patterns-with-ast-grep.md)). A rule suits what a pattern can find, such as a renamed function. The guide has the rest.
- **`new` writes a skill, `upgrading-bento`**, in `.agents/skills/`, and lists it in the project's `AGENTS.md`. It has an agent run the update, settle the conflicts, make the edits that the guide asks for, run the checks, and open a pull request.

### 8. Projects made from the template

#242 asks for a guide that moves them. We write none, because there are none. If one appears, it runs `cargo bento new` and moves its own modules over. Their code compiles as it is, as `orders` from 0.1.0 did.

### The order of the work

Each step ends with something that works, and with a choice to go on or stop.

| Step | What | Can it be undone? | Done when |
|---|---|---|---|
| 1 | Inside this repository: `Module`, the hooks above, and the project's name out of the code | Yes | `orders` plugs in as a project's module would, and the API's snapshots have not changed |
| 2 | Packages packed in CI, `cargo bento new`, and a demo project built from the packed files | Yes | `cargo bento new demo` builds, passes its tests and serves |
| 3 | `UPGRADE.md`, the two checks of the promise, and the first version on crates.io | **No** | A project installs Bento from crates.io |
| 4 | `cargo bento update`, codemods and the skill, before the first release that asks for edits | Yes | It moves the demo to the next release, and prints the guide |
| 5 | The docs say "install" where they say "copy", and `cargo xtask rename` goes | Yes | #242 and #70 can close |

Step 1 is worth doing even if the rest never comes. A new module would then take one line in `main.rs` and one file of wiring, where it takes edits to four files of `server` now.

## Consequences

**What gets easier**

- A fix reaches a project as a change to `Cargo.lock`, and a security fix announces itself.
- A project's repository holds its own code and little else, so people and agents have less to read. `AGENTS.md` says where cargo keeps Bento's source and guides for the version in use.
- No project rewrites Bento's code to put its own name in, which is what broke the build in #312.

**What gets harder**

- **A project no longer changes Bento's code**, which is what the template promises today. It cannot add a field to `UserDto`, or a rule inside a use case of Bento's, without a hook or a package taken over. Someone who wants to own it all forks this repository.
- **Bento has a Rust API to keep.** Today any function may change. Then a change to what modules use waits for a minor release, and comes with a note in the upgrade guide.
- **40 names on crates.io are ours for good**, with what we publish under them.
- **CI does more**: it packs the crates, builds a demo project from them, and compares the promised packages with the last release.
- **A project that proves its own code** with Verus uses the Verus release that its Bento uses, since the packages pin it.

**What we do not know**

- Not tried: the hooks marked "No", leaving `files` out, the checks and the end-to-end test helpers outside this repository, revisions for each module, and the list of what each package exports.
- Whether a release still needs its signed image, which would hold no project's modules. Step 3 decides.
- Whether others want this: only the maintainer has asked. If the first projects mostly take packages over, merging releases into copies was the better choice. Steps 1 and 2 leave that open. Step 3 does not.

**What changes with it.** The [roadmap](../product/roadmap.md) and the evidence of ASM-08 change with this record. Each step's pull request updates what it overtakes: ADRs 0032, 0040 and 0082 with step 1, ADR 0029 with step 2, ADR 0036 with step 3, and with step 5 the product brief, RISK-01, the [maintenance plan](../product/maintenance-plan.md), the [new project guide](../guides/new-project.md) and the definition of done in [AGENTS.md](../../AGENTS.md#definition-of-done).
