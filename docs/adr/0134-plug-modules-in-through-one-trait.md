# 0134. Plug modules in through one trait, and keep what every program shares in a crate of its own

- Status: accepted
- Date: 2026-12-25
- Amends [0117](0117-ship-bento-as-packages.md): its first step is built, and differs from the sketch there [in a few points](#where-it-differs-from-the-plan)
- Amends [0001](0001-modular-monolith.md) and [0014](0014-independent-modules.md): two crates connect modules, `framework` Bento's own and `server` the project's
- Amends [0032](0032-retire-built-ins-by-name.md) and [0040](0040-leave-a-newer-releases-jobs-and-built-ins.md): each module numbers the revisions of its own built-in policies, and lists those that it retired
- Amends [0042](0042-erase-a-user-in-every-module.md): a project's modules erase after Bento's own
- Amends [0082](0082-list-the-external-crates-that-inner-layers-may-use.md): a project lists the crates that its own modules' inner layers need in its root `Cargo.toml`
- Amends [0084](0084-limit-requests-to-every-route.md): a route's own limits are given to `Bento::route_limits`
- Amends [0129](0129-let-seed-act-as-the-users-it-creates.md): each module adds its own data to the seed
- Amended by [0170](0170-turn-apis-and-modules-on-with-switches.md): a switch leaves `files` off, and turns off a module of a project's, with no edit to `framework`; and a module's `Manifest` says when the module runs
- Amended by [0200](0200-give-a-project-the-checks-as-a-package.md): `[workspace.metadata.bento]` holds what `cargo bento` keeps in a project too, and in one that takes `framework` as a package the check knows Bento's own modules by name
- Amended by [0227](0227-take-webhooks-from-other-systems.md): a module's `Manifest` lists the webhooks of other systems that it takes too
- Amended by [0225](0225-run-jobs-on-a-schedule.md): a module's `Manifest` names what it runs on a schedule

## Context

[ADR 0117](0117-ship-bento-as-packages.md) makes Bento a set of packages that a project installs, in five steps. The first changes only this repository, and is worth having without the others: a project's modules plug in through a trait, hooks cover whatever else a project may change, and the project's name is out of the code. Until now, a new module took edits to four files of `server`, among the lines of Bento's own modules.

That record sketched the trait, and tried it in a scratch folder. It left open which code goes where, the hooks that it had not tried, and how a module numbers its own policies.

`server` held both what every program shares and what is the project's. The ways to part them:

1. **Keep `server` as the shared part, and add a crate for the program.** ADR 0117 describes the packages so. But then the program's commands, such as `cargo run -p server`, its end-to-end tests, the snapshots of its API and its image would all move to the new crate.
2. **Two folders of one crate.** Nothing would keep either from using the inside of the other, and the next step, which packs the shared part, would have to part them after all.
3. **Keep `server` as the program, and move the shared part to a new crate.**

## Decision

- **`framework` holds what every program shares**: Bento's own modules, with their adapters and bridges, the router, the workers and the commands. A project never edits it, and the next step packs it as `bento-framework`. **`server` is the project's program**, and keeps the end-to-end tests and the snapshots, of which the API's two did not change. Its `lib.rs` puts the program together, and its `main.rs` only runs it, since a test cannot use what is in a binary. Where an older record speaks of `server`, it now means `framework`, unless it speaks of what is the project's.
- **A module plugs in with one file**, `server/src/<module>.rs`, which implements `framework::Module` and holds the module's bridges, and two lines in `lib.rs`. `orders` plugs in so, and `cargo xtask new-module` writes both.
- **Whatever else a project may add or change is a hook**: a method of `Manifest`, `Parts` or `Bento`, or a field of `Host`. Every hook in ADR 0117's table is there, but for schedules (below), and has a test, most of them in a small library program, in `framework/tests/hooks/`. A hook that is given twice adds up, so that a module's second eraser does not silently replace its first. Only where there can be one, such as the program's sender of email, does the last count.
- **Of Bento's modules, a project's code names only what `framework` passes on**: contracts and ports, such as `framework::users::UserDirectory`. `cargo xtask architecture` refuses `server` a dependency on a crate of a module that `framework` wires, but for its tests. So a module is wired in one place, and how one of Bento's is built may change in any release.
- **Each module numbers its own built-in policies and lists those that it retired**, as `revision` and `retired_policies` in its `MODULE_ACCESS`. One number for all cannot be both Bento's and the project's, since each changes its policies when it likes. The built-in roles go by access's number. The policies of a module that is gone are listed in `Bento::retired_policies`. No migration is needed: a stored policy records a revision already, and it is now read as its module's.
- **The built-in roles and policies are installed last, once every module is built**, where they were installed first. A module reads its settings as it is built, so a release that lacks one stops there, and what the running release goes by has not changed.
- **Bento's own modules go first, then the project's in the order of its list**, in migrations and in the erasure of a user's data. Identity has to be the first to erase. The rest may come in any order.
- **A project lists the crates that its own modules' inner layers need** in its root `Cargo.toml`, under `[workspace.metadata.bento.inner-crates]`, each with what it is for, since `INNER_CRATES` is Bento's. The check still refuses one on `FRAMEWORK_CRATES`, listed or not.
- **The project's name is written once**, in the `Service` that `server/src/lib.rs` gives to `Bento`. What takes it from there, and the two things that keep `bento`, are as [ADR 0121](0121-let-no-package-upgrade-lose-anything-in-silence.md#a-projects-name-comes-from-its-mainrs) has them. One text keeps it for now as well: the API's documents give `bento grant-role` as an example of a command, and this step leaves them as they were. The next step changes it.

### Where it differs from the plan

- **`Module::build` is async**, since making an adapter may be, as it is for S3's client.
- **A module builds without a database too.** `Host.database` is `None` in tests and for `bento routes`, which needs no service, and the module then keeps everything in memory.
- **A project's modules may offer each other contracts**, with `Parts::contract` and `Host::contract`, as the [guide to adding a module](../guides/add-a-module.md#8-expose-a-contract-optional) promised already. A module finds what those listed before it offer. The program does not start while nobody offers what a module asks for, or a contract is offered twice.
- **Nor does it start while two modules give one GraphQL field.** async-graphql would answer with one of the two, and never say so.
- **There is no schedule to add to.** The one that Bento keeps is the sweep of old rows, every hour, which `Parts::sweep` joins. Each batch that a project's module deletes there runs in a task of its own, for a minute at most: one that stalls or panics is logged, and holds up neither the other modules' nor the end of the process.
- **Some things still take an edit to `framework`**: a command, a built-in role or a limit on GraphQL queries of a project's own, and leaving out one of Bento's modules, such as `files`. The first three have no hook until a project needs one, which can come in any release. ADR 0117's Cargo feature for `files` comes with the packages.

## Consequences

- But for the root `Cargo.toml`, a project's own code and Bento's no longer share a file.
- What a module needs to be whole is in one file. A kind of job without a handler, a name or a field that another module has, and a missing contract each stop the start, with a message that says what to do.
- A program can have a hundred modules of its own, which a test makes sure of. The limit is rustc's: async-graphql reads the fields of `Query` and `Mutation` off their types, so the list of modules is a type, and those may nest 128 deep.
- `framework` has an interface to keep, though nobody outside this repository depends on it yet. A new hook breaks no project: `Manifest` and `Parts` are filled through functions, `Host` can gain a field, and a method of `Module` can have a default. Changing one, or taking it away, breaks them all.
- Two modules of a project's cannot each need the other, since only one of them can come first. Some of Bento's own do, and are wired by hand.
- A built-in policy that moves to another module needs a revision there that is no lower than its old module's, and a higher one if it changes as it moves: otherwise a start leaves the stored one as it is, or an older build puts its own version back. The test `built_ins` makes sure of it.
- A project that had raised `BUILT_INS_REVISION` has its number stored beside each built-in, Bento's too, whose modules begin at 1. Each start takes those for a newer release's and leaves them as they are, until the project sets the stored numbers back, with the two statements in the [changelog](../../CHANGELOG.md).
- The targets of log lines and the instrumentation scope of metrics that were `server` are `framework`, so a `RUST_LOG` that names `server` has to name `framework` too. No metric's name changed.
