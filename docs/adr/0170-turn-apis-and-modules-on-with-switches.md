# 0170. Turn APIs and modules on with switches, which the server reads as it starts

- Status: accepted
- Date: 2026-12-29
- Amends [0019](0019-background-jobs.md) and [0042](0042-erase-a-user-in-every-module.md): while the files module is off, what removes a deleted user's files fails where it finds no files, rather than take theirs for removed
- Amends [0164](0164-sweep-the-contents-that-no-file-record-names.md): while the files module is off, the daily sweep of the contents that no file record names rests
- Amends [0134](0134-plug-modules-in-through-one-trait.md): a project that stores no files leaves the files module off, where it had to take it out of `framework`; and a module's `Manifest` says when the module runs
- Amends [0076](0076-leave-graphiql-and-introspection-off-unless-set-and-pin-graphiqls-scripts.md): `/graphql` is there only once GraphQL is turned on, and `serve` refuses GraphiQL and introspection without it
- Amends [0078](0078-describe-the-rest-api-with-a-generated-openapi-document.md): `GET /api/openapi.json` describes what is on, where `server/openapi.json` describes every module
- Amended by [0171](0171-keep-the-flag-of-an-optional-part.md): a process that has a module off leaves a job that waits for one of its features, for a day, to a process that has the module on

## Context

Every program built on Bento served GraphQL and took uploads, whether its project used them or not. What nobody uses still answers strangers, still needs somewhere to keep files, and still has to be watched. To leave `files` out, a project edited seven source files of `framework`, which it otherwise never touches, and seventeen test files. GraphQL could not be left out at all.

On 2026-12-26 the maintainer asked that whatever is not core be off until someone turns it on, with a variable or a file; that turning on a module may take a restart; and that the features inside a module turn on and off while the server runs ([#439](https://github.com/nilesuan/bento-rs/issues/439)). [Feature flags](0013-feature-flags.md) do the last of these. For the first, the options were:

1. **A feature flag for each API and module.** A flag may change at any moment, so a module that is off would still need its tables and its settings. A flag that cannot be read counts as off, so a slow database would take a whole API away.
2. **A Cargo feature for each.** What is off is then not even in the program. But one image could not serve two environments that differ. It comes with Bento's packages ([ADR 0117](0117-ship-bento-as-packages.md)), and does not replace a switch.
3. **Variables alone.** Each environment repeats what the project uses, and one that misses a variable serves less than it should.
4. **A file alone.** An environment that differs needs an image of its own.
5. **A file that says what the project uses, and variables that win over it.**

## Decision

Option 5. An API or a module has a **switch**, `true` or `false`, which the server reads once, as it starts.

### What has one

| What | Runs | In the file | Variable |
| --- | --- | --- | --- |
| REST | Always | | |
| `identity`, `access`, `users`, `features`, `notifications`, `jobs` and `audit` | Always | | |
| GraphQL | Once turned on | `graphql`, under `[apis]` | `APP_GRAPHQL` |
| `files` | Once turned on | `files`, under `[modules]` | `FILES_ENABLED` |
| A project's own module, such as `orders` | Unless turned off | `orders`, under `[modules]` | `ORDERS_ENABLED` |

- **A module's variable is its name in capitals and `_ENABLED`.** That joins the endings, such as `DATABASE_URL`, that a module cannot use for a setting of its own.
- **What always runs is what the rest needs.** Uploads and the token endpoint have no way in but REST. Each call needs to know who is calling and what they may do. Any module may ask for a flag, queue a job or send an email. Nothing needs `audit`, but a missing setting should not hide who changed what, and it keeps no data of its own.
- **A project's own module runs unless it is turned off**, since the project's code lists it already, and a new module that answers 404 would puzzle whoever just wrote it. Its `Manifest` can say otherwise: `off_until_turned_on()`, or `always_on()` for one that has no switch.
- `APP_MCP`, `APP_WEBSOCKETS` and `APP_GRPC` are kept for the APIs that #422, #228 and #424 add.

### Where it is set

- **The file is `app.toml`**, in the directory that the server starts in, or the one that `APP_CONFIG_FILE` names. A program without a file goes by the variables and the defaults. One that `APP_CONFIG_FILE` names has to be there. The Docker image carries the project's, at `/app.toml`, so that `serve`, `work` and `migrate` agree.
- **A variable wins over the file, and the file over the default**, both ways: `APP_GRAPHQL=false` turns off what the file turns on.
- **The file holds switches and nothing else.** Every other setting stays a variable, so that no secret ends up in a file that is committed. No feature is in it: [ADR 0128](0128-set-a-rollout-from-the-command-line-never-from-configuration.md) stands, and nothing in configuration turns a feature on.
- **A mistake stops every command before it reaches anything, with an error that names it**: a name that the program does not have, a switch for what always runs, a value other than `true` or `false`, a blank one included, or a file that cannot be read. The error quotes neither a wrong value nor a line that is not TOML, which it names by its number, since either may hold what does not belong there.
- **Each start logs what is on**, and whether the file, a variable or the default said so. A misspelt variable shows there, since the server cannot tell it from another program's.
- **The repository's `app.toml` lists what is off by default**, for a project to change, and not `orders`, so that removing or adding a module takes no step more. `.env.example` turns GraphQL and `files` on, so that development and the quick start have them.

### What off does

An API that is off is not there: its path answers 404 `request.unknown_route`, as one that no route has. Nor is anything that a caller could see of a module that is off: its routes, its GraphQL fields and the types that only they use, its features, which no admin sees or changes, and what it adds to the seed. `bento routes` and `GET /api/openapi.json` leave them out too.

Behind that, it depends on whether the module ever ran on its database, which its history of migrations there tells, by whether one has succeeded:

| | It never ran there | It ran there before |
| --- | --- | --- |
| Its tables | Not made | Kept, and still migrated, so that it can be turned on again |
| Its settings, such as `FILES_LOCAL_DIR` | Not read | Still read, since what follows goes by them |
| Its built-in policies | Not installed | Still installed. Nothing asks for what they allow |
| Its background jobs | None | Still run, or they would die after a day ([ADR 0040](0040-leave-a-newer-releases-jobs-and-built-ins.md)) |
| What it deletes after a while | None | Still deleted |
| A deleted user's data | None | Still erased ([ADR 0042](0042-erase-a-user-in-every-module.md)) |
| Its records of changes | None | Still in the admins' list |

- **The daily sweep of the contents that no file record names rests while `files` is off** ([ADR 0164](0164-sweep-the-contents-that-no-file-record-names.md)). A feature lets an admin turn its removals on, and stop them at once, and the module's features are gone with it, so nobody could stop them. No pass is queued then, and one that was queued before only counts.
- **A module without migrations counts as one that never ran**, since nothing tells, and the jobs that it left waiting die after a day, unless its `Manifest` says `built_while_off()`: then it counts as one that ran. One that gives an eraser, a sweep or records of changes keeps data all the same, somewhere else, such as with another service. It has to say that, or `always_on()`: otherwise the program does not start while the module is on, rather than leave a deleted user's data behind once it is off.
- **What a process does for everyone goes by every module, on or off**, since another process may run what is off here. A policy that ships, or that an admin writes, may name what such a module has, but none that an admin writes takes the name of a policy that ships with it, or no server would start with the module on. A new built-in role gets the policies of such a module that are stored, since no start attaches them later. A dead job that only such a module can finish is never swept, and an admin's retry queues a job of its for a worker that has it. The last pass over a deleted user's data waits for the longest job of any module.
- **A project's own module learns whether it is on**, from `Host::on`, for a job that has nothing to do meanwhile.
- **A deleted user is never said to be erased where a module was turned on elsewhere.** A process that started before that has none of the module. Its step for the module fails once the module's tables are there, so that the job is tried again, and then waits for an admin, rather than end with the user's data left. The error says to start that process again with the switch.
- **Each start logs each module that is off**: with where it still keeps files, if it ran before, and otherwise with the variable of the database that has no tables of it.

### What needs what

- `serve` refuses GraphiQL or introspection without GraphQL.
- A module that asks for a contract of one that is off stops the start, with an error that names both. One that can do without it goes on with `host.contract::<…>().ok()`. A module that is off, and is built for what it kept, gets the contract of another that is off as long as that one is built too.
- With `DATABASE_RUN_MIGRATIONS=false`, `serve` and `work` stop while `migrate` has not run for a module that they build, rather than answer each of its calls with an internal error.

### In the code

`platform::switches` reads the switches, with the `toml` crate, in the version that sqlx brings into the program already. `framework` alone goes by them: the crates of a module know nothing of its switch. async-graphql reads the fields of `Query` and `Mutation` off their Rust types, not off what runs, so a wrapper around a module's fields leaves them out as the schema is built. Two modules may still not give one field, on or off, so that no switch can break the schema.

## Consequences

- **Breaking for every deployment that uses GraphQL or uploads**: both answer 404 after the upgrade. Set `APP_GRAPHQL=true` and `FILES_ENABLED=true` before it, which the release before ignores, or turn them on in `app.toml`. Breaking changes are allowed before 1.0.0.
- **Turning a module on for the first time is like deploying a release that adds it**: `migrate` runs first, with the same switches. Every process of a deployment needs the same ones. A worker without a module passes over its jobs, as over those of a newer release.
- **The settings of a module that is off should stay until its data is gone, but a server that has lost those of `files` forgets no file.** Whoever turns the module off may well drop its settings too. The server then looks for a deleted user's files where the defaults say, or its image, such as in an empty directory rather than in their bucket, and there every content seems to be gone already. So while the module is off, what removes a content first looks for the store that the files are in: it holds that content, or that of one of the 10 newest files, or, among the first 1,000 that it lists, one that a file's record names.
  - The erasure's step for `files` fails until it has found the store, so the user's files keep their records, which name the contents. Its job is tried again, and then waits for an admin however long that takes. Once it has, it leaves the files to a `files:EraseOwnerFilesUntil` job, which says so: a try of that job which stops partway may have removed the last content of all, and nothing shows the store any more.
  - A job that finds no content that is known, while other files have records, fails too. A dead `files:DeleteContent` job waits for as long as dead jobs are kept (`JOBS_DEAD_RETENTION_DAYS`), as one that cannot reach its store does. After that, the content goes with the daily sweep, once the module and the sweep's feature are on.

  With the settings back, all of them end well. Where the contents are gone for good, they end once they run with the module on.

  Two mistakes still pass. A store that holds an old copy of the files looks like the right one, so delete the old one after a move, as [the runbook](../product/runbook.md#rb-09-change-the-job-queue-or-the-blob-store) says. And where the settings are lost while the jobs that delete the last files of all still wait, nothing is left to tell an empty store from another: these jobs end, as one that runs twice has to, and log the key of each content.
- **`serve` and `work` do not check, while `files` is off, that they can write in its directory**, so that a deployment that never took an upload has nothing to set.
- **Nothing can tell that a module's own database is no longer named.** A server that has lost `FILES_DATABASE_URL` asks the central database, and takes the module for one that never ran. So each start logs the variable of the database that it asked.
- **To be rid of a module's data for good**, a project follows the steps of [removing a module](../guides/change-the-database-schema.md#common-changes), which drop its schema.
- Each command that connects asks the database of each module that is off whether it ran there: one query for each.
- The code of what is off stays in the program, and in its image. Bento's packages will let a project leave it out.
- `server/openapi.json`, `server/schema.graphql` and the end-to-end tests are of a program with everything on. `server/tests/switches.rs` runs the real one with nothing set, and turns `files` off and on again.
- A change of a switch needs a restart. Settings that an admin changes while the server runs are for the features inside a module (#446).
