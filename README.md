# my-api

Say here what my-api is for, and who uses it.

It is an API built on [Bento](https://github.com/nilesuan/bento-rs/tree/v0.5.0), a framework for Rust APIs: one program, which serves REST and GraphQL from the same use cases. Bento brings accounts and sessions, access policies, feature flags, email, files, background jobs and an audit log. This repository holds the rest: the project's own modules, in `modules/`, and the program that plugs them in, in `server/`.

## Quick start

You need [Rust](https://rustup.rs) and Docker. The first build takes a few minutes.

```sh
cp .env.example .env
echo "AUTH_JWT_SECRET=$(openssl rand -base64 48)" >> .env       # signs access tokens
echo "APP_ENCRYPTION_KEY=$(openssl rand -base64 48)" >> .env    # opens what the database holds encrypted
docker compose up -d       # Postgres, a mailbox, S3, two queues and a cache, all on your machine
SEED_PASSWORD='correct horse battery staple' cargo run -p server -- seed    # an admin and five customers
cargo run -p server        # listens on http://localhost:8080
```

- **GraphQL**: <http://localhost:8080/graphql> opens GraphiQL, to try queries in. Sign in as `alice@example.com`, with that password.
- **REST**: <http://localhost:8080/api/openapi.json> describes it.
- **Emails** that the server sends arrive at <http://localhost:8025>.

[Try the API](https://github.com/nilesuan/bento-rs/blob/v0.5.0/docs/guides/try-the-api.md) goes through it, one request after another: an account, a file, a policy, a feature. `.env.example` explains each setting.

## Turn on what you use

`app.toml` says which parts of Bento run, beside REST and the modules that always do: GraphQL, and `files`, for uploads. Both are off there, so what you deploy serves neither until a line turns it on. `.env.example` turns both on for the quick start, with `APP_GRAPHQL` and `FILES_ENABLED`, which win over the file. Once `app.toml` says what you use, delete the two from `.env.example` and `.env`, so that you develop against what you deploy. Without GraphQL, delete `APP_GRAPHIQL` and `APP_GRAPHQL_INTROSPECTION` as well: the server does not start with them. [Switches](https://github.com/nilesuan/bento-rs/blob/v0.5.0/docs/architecture.md#switches) has the rest.

## Write a module

```sh
cargo xtask new-module billing --entity invoice    # a module, from its table to its REST and GraphQL API
cargo xtask new-use-case billing GetInvoice        # and one more thing that it can do
```

What these write compiles and passes its tests, for you to make yours: [add a module](https://github.com/nilesuan/bento-rs/blob/v0.5.0/docs/guides/add-a-module.md) says how, and [decide first](https://github.com/nilesuan/bento-rs/blob/v0.5.0/docs/decide-first.md) what to settle before.

`orders` is an example, which shows every pattern. To take it out, once you have a module of your own:

1. Delete `modules/orders`, `server/src/orders.rs` and `server/tests/api/orders.rs`.
2. Delete what names it in `Cargo.toml`, `server/Cargo.toml`, `server/src/lib.rs`, `server/tests/api/main.rs` and `server/tests/api/refusals.rs`. In `Cargo.toml`, below `[workspace.metadata.bento]`, say `example = false`, or the next `cargo bento update` brings news of it.
3. Name your own module as the example, in its place, in `AGENTS.md`, `modules/AGENTS.md` and `server/AGENTS.md`.
4. Run `UPDATE_SNAPSHOTS=1 cargo test -p server --test api`, then the checks.

[The guide](https://github.com/nilesuan/bento-rs/blob/v0.5.0/docs/guides/new-project.md) says what it leaves in a database that has run it. Once a release of yours has, [removing it takes more than one](https://github.com/nilesuan/bento-rs/blob/v0.5.0/docs/guides/change-the-database-schema.md#common-changes).

## Check a change

| Command | What it does |
| --- | --- |
| `cargo test --workspace` | Runs every test that needs no database, and the checks of the architecture |
| `cargo clippy --workspace --all-targets -- -D warnings` | Lints |
| `cargo fmt --all` | Formats the code |
| `cargo xtask migrations` | Checks that new migrations keep the running release working |

CI runs them for each pull request, with the tests that need a database, `cargo deny` and a build of the image. [AGENTS.md](AGENTS.md) has the other commands and the rules, for people and for coding agents.

The tests compare the API with three files that describe it: `server/openapi.json`, `server/schema.graphql` and, for the policies, `server/built-ins.json`. Where one is missing, they write it, but in CI they fail: run them before you commit, and commit what they wrote. `UPDATE_SNAPSHOTS=1 cargo test -p server --test api` writes them again.

## Deploy it

`docker build -t my-api .` makes the image: [run it](https://github.com/nilesuan/bento-rs/blob/v0.5.0/docs/guides/run-the-image.md) with Docker or in Kubernetes. Before real users arrive, [settle](https://github.com/nilesuan/bento-rs/blob/v0.5.0/docs/guides/new-project.md) who keeps the accounts, how emails are sent and who the first admin is.

## Change what Bento does

Look first for a setting, which `.env.example` explains, for a [policy](https://github.com/nilesuan/bento-rs/blob/v0.5.0/docs/guides/change-the-default-policies.md), or for a hook of `framework`, which `server/src/lib.rs` calls: those go on working with each new release. If none does what you need, [ask for one that would](https://github.com/nilesuan/bento-rs/issues).

Where that is not enough, take over the package that does it, here the one that says how often an email is tried again:

```sh
cargo bento take bento-notifications-domain
```

This copies the package, as Bento v0.5.0 has it, into the folder that it has in Bento's repository, here [`modules/notifications/domain`](https://github.com/nilesuan/bento-rs/tree/v0.5.0/modules/notifications/domain), and names the copy in `Cargo.toml`. From then on the copy is this project's: the rest of Bento uses it, its tests run with yours, and each update merges the new release into it. What you and Bento both changed, you settle then, so change as little as you can.

Commit the copy before you change it, so that git shows what is yours. Some packages have tests that need more than Postgres: the command says what, and `.github/workflows/ci.yml` has to start it too. To give a package back, delete its folder and its two lines in `Cargo.toml`, then run `cargo update --workspace`. Add no migration to a copy: once a database has run one of yours, the package cannot go back.

## Take a new release of Bento

This project is on Bento v0.5.0. To take it to a newer release, commit what you have, then run:

```sh
cargo bento update
```

It goes to the newest release that one deploy can safely reach from the one on `main`. It moves Bento's packages and the crates that they need, merges what Bento changed in the files that this project started with into yours, and prints what each release on the way asks of you, as [the upgrade guide](https://github.com/nilesuan/bento-rs/blob/main/framework/UPGRADE.md) has it, then what is left to do. It commits nothing, so `git diff` shows what it did. An agent can do all of it: the skill [upgrading-bento](.agents/skills/upgrading-bento/SKILL.md) says how. [The guide](https://github.com/nilesuan/bento-rs/blob/v0.5.0/docs/guides/new-project.md#take-a-newer-release) says how to take one back.

If Cargo knows no such command, install it:

```sh
cargo install --locked --git https://github.com/nilesuan/bento-rs --tag v0.5.0 cargo-bento
```

Bento is not on crates.io yet, so Cargo takes it from its repository, and it lacks two things that crates from there have:

- **Nothing warns you of a flaw in Bento itself.** The databases that `cargo deny` and Dependabot read hold the crates of crates.io alone. Watch [Bento's releases](https://github.com/nilesuan/bento-rs/releases) and its [security advisories](https://github.com/nilesuan/bento-rs/security/advisories).
- **Nothing else moves it**, not even to a fix: neither `cargo update` nor Dependabot.
