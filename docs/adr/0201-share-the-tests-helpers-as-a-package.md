# 0201. Share the tests' helpers as a package, and have a project's table list its own actions alone

- Status: accepted
- Date: 2026-12-29
- Amends [0117](0117-ship-bento-as-packages.md): the helpers of the end-to-end tests are a package of their own, `bento-testing`, tried in a project outside this repository
- Amended by [0235](0235-keep-how-many-queries-each-list-makes.md): `bento-testing` also starts a program on Postgres, and checks how many queries each list makes

## Context

The end-to-end tests start the whole program in memory, sign users up, send requests, and look at what came of them. Some of them check rules that every program keeps, over all of its API: each route and field refuses a caller whom no policy allows it (`refusals.rs`), the document of the REST API follows its rules (`openapi.rs`), and that document, the GraphQL schema and the built-in policies change only on purpose (`schema.rs`, `built_ins.rs`). What these tests stand on was some 2,000 lines of `server/tests/api/`, written for this repository's program alone. A project that takes Bento as packages has none of them, and [ADR 0117](0117-ship-bento-as-packages.md) left them as not tried.

The ways to give them to a project:

1. **`cargo bento new` writes a copy into each project.** It would own 2,000 lines that nobody there wrote, and a hole found later in the check of refusals would stay open in every copy.
2. **A Cargo feature of `bento-framework`**, as `kernel` and `platform` have for their fakes. Cargo turns a feature on for all that it builds together, so the server that the tests start would hold these lines too, and a program that asked for the feature in the wrong place would ship them.
3. **A package that only tests name.**

`refusals.rs` is also a table, `ASKS`, of what each route and field asks its `Authorizer` for. Of its 77 rows here, 70 are about Bento's own modules.

## Decision

- **`testing/` holds `bento-testing`, which code calls `testing`**: `TestApp`, made from any `framework::Program`, with its users, requests, jobs, emails and clock; and the checks of a whole API, `refusals`, `openapi`, `schema` and `built_ins`. A test of the program's own calls each check, and keeps its name and its file. So `cargo test -p server --test api openapi` stays the command everywhere, and what fails is a test of the project's.
- **Only the tests of `server` may use it, and it may use anything but the program.** `cargo xtask architecture` holds both.
- **`TestApp` has GraphQL and every module on**, whatever the project's `app.toml` says ([ADR 0170](0170-turn-apis-and-modules-on-with-switches.md)), unless a test turns one off. So what a project leaves off is still in its snapshots and under its checks, and is right on the day that it is turned on.
- **A project's table lists what its own modules add, and no more**: the actions, routes and fields that its program has, and that `Bento::new(…)` without a module of the project's has not. One that the table leaves out fails. The rows of Bento's own modules stay in this repository, whose table has to be whole (`check_every_action`, `check_every_route_and_field`), and whose CI sends their requests. With those rows, a project would test Bento's code again, and its tests would fail at each release that adds a route, until someone copied the row. A project's row may still name what is Bento's, as where a route of its own asks for an action of Bento's. A row for what no module has fails.
- **A snapshot that is missing is written by a run on someone's machine, and fails where `CI` is set.** So a new project has its three snapshots once it has run its tests, and CI never passes for want of one.
- **The tests that are about the example alone are in one file**, `server/tests/api/orders.rs`, written with what a project has too. A new project takes it as it is, or leaves it out with the example.
- **What only one program's tests need stays in its `support.rs`.** This repository's wraps `testing::TestApp`, and adds the settings that only Bento's own tests change, such as an identity provider. A new project's has 25 lines.

Rejected besides: **a test here that compiles the files which a new project gets**, those in `cargo-bento/template/server/tests/api/`, against this repository's program. `cargo xtask new-module` writes its rows into this repository's table and not into theirs, so that test would fail in the pull request of the next module. They are for the demo project of ADR 0117's step 2, which CI is to make with `cargo bento new`. Until it does, nothing compiles them after a change: `xtask/tests/project.rs` lays them out, and tries the generators on them, no more.

## Consequences

- A project has the checks of its whole API from the first run of its tests, and a fix to them with the release that it takes. A new rule comes the same way, and the project's code may break it: that is a breaking change, for the upgrade guide.
- What `testing` offers is a promise, as the other packages that a project names are. `Options` can gain a field, since tests build it with `..Options::default()`. `refusals::Table` cannot, since each project writes out all of its fields.
- On 2026-12-29, a project in a folder outside this workspace, which took the packages by path and `orders` as its module, passed its tests. Its GraphQL schema and its built-in policies were this repository's, byte for byte, and so was its OpenAPI document but for its title and version. A use case that asked its authorizer for nothing, an action without a row and a route without one each failed the test that is there for it. Without `orders`, a program with no module of its own passed too. The dev-dependencies of its `server` were `testing`, `axum`, `serde_json` and `tokio`.
