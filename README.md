# bento-rs

[![CI](https://github.com/nilesuan/bento-rs/actions/workflows/ci.yml/badge.svg)](https://github.com/nilesuan/bento-rs/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
![Rust 1.94+](https://img.shields.io/badge/rust-1.94%2B-orange.svg)

A Rust API boilerplate: a **modular monolith** built with **clean architecture**, serving **REST and GraphQL** from one binary. It is designed to be extended by AI coding agents, with people reviewing.

One box, separate compartments: every module owns its code and its data, and modules meet only through published contracts. The compiler and an architecture test keep it that way.

## What you get

- **One binary, many modules.** Each module is a set of crates, one per layer: `contracts`, `domain`, `application`, `infrastructure`, `api`. The `server` crate wires them into a single `bento` binary.
- **Dependency inversion, enforced.** The domain declares ports (traits), infrastructure implements them, and only `server` chooses the implementations. `cargo test` fails when a dependency points the wrong way or a framework leaks into an inner layer.
- **REST and GraphQL over the same use cases.** axum 0.8 and async-graphql 7 share one set of wire types. GraphiQL is included, and the GraphQL schema is committed as a snapshot that the tests compare against.
- **PostgreSQL, partitioned by module.** sqlx 0.9; each module has its own schema and its own migration history; migrations are embedded in the binary.
- **One error model.** Stable error codes, [RFC 9457](https://www.rfc-editor.org/rfc/rfc9457) problem details over REST, and the same codes in GraphQL `extensions`.
- **Production basics.** Configuration from the environment, structured logs (pretty or JSON), request IDs, timeouts, health probes, graceful shutdown, and a distroless Docker image of about 70 MB.
- **Fast tests.** In-memory adapters mean `cargo test` needs no database and finishes in seconds. CI also runs the Postgres tests.
- **AI-first.** [AGENTS.md](AGENTS.md), decision records, step-by-step guides, issue templates that double as prompts, and checks that say how to fix what they catch.

## Quick start

You need [Rust](https://rustup.rs) (`rust-toolchain.toml` selects the stable toolchain) and Docker.

```sh
docker compose up -d     # PostgreSQL 18 on localhost:5432
cp .env.example .env
cargo run -p server      # applies migrations, then listens on 127.0.0.1:8080
```

Register a user, then place an order for them, over REST:

```sh
curl -s localhost:8080/api/v1/users -H 'content-type: application/json' \
  -d '{"email": "ada@example.com", "name": "Ada Lovelace"}'
# {"id":"01a23e3e-d889-7343-9581-9a5ae99d6ec7","email":"ada@example.com","name":"Ada Lovelace","createdAt":"2026-12-03T23:30:35.785200Z"}

curl -s localhost:8080/api/v1/orders -H 'content-type: application/json' \
  -d '{"customerId": "<the user id>", "totalCents": 4200}'
# {"id":"01a23e3e-d8ad-71a2-9849-249760305009","customerId":"01a23e3e-d889-...","totalCents":4200,"status":"PLACED",...}
```

Errors carry a stable code:

```sh
curl -s localhost:8080/api/v1/users -H 'content-type: application/json' \
  -d '{"email": "ada@example.com", "name": "Ada again"}'
# HTTP 409, application/problem+json
# {"type":"about:blank","title":"Conflict","status":409,"detail":"a user with this email already exists","code":"users.email_taken"}
```

The same use cases over GraphQL:

```sh
curl -s localhost:8080/graphql -H 'content-type: application/json' \
  -d '{"query": "{ users { id email name } }"}'
```

Or open <http://localhost:8080/graphql> for GraphiQL and try:

```graphql
mutation {
  placeOrder(input: { customerId: "<the user id>", totalCents: 4200 }) {
    id
    status
  }
}
```

## Architecture

```mermaid
flowchart TB
    clients(["REST and GraphQL clients"]) --> server["server<br/>the bento binary: router, GraphQL schema, wiring"]
    server --> users
    server --> orders
    subgraph users["modules/users"]
        uapi["api"] --> uapp["application"] --> udom["domain"]
        uapp --> ucon["contracts"]
        uinf["infrastructure"] --> udom
    end
    subgraph orders["modules/orders"]
        oapi["api"] --> oapp["application"] --> odom["domain"]
        oinf["infrastructure"] --> odom
    end
    oinf -.->|only through the contract| ucon
    uinf --> pgu[("Postgres schema users")]
    oinf --> pgo[("Postgres schema orders")]
```

Arrows are compile-time dependencies, and they point inward: the domain depends on nothing, and everything else depends on it. `users` and `orders` are working examples. `orders` checks that a customer exists through `users`' contract, never its internals or its tables.

The design is described in [docs/architecture.md](docs/architecture.md), and the reasoning behind each choice in the [decision records](docs/adr/).

```text
server/            the bento binary: composition root, router, GraphQL schema, end-to-end tests
shared/kernel/     AppError, Clock, PageRequest (no I/O)
shared/platform/   configuration, logging, Postgres pool and migrations
shared/web/        error mapping for REST and GraphQL, request extractors
modules/users/     example module: contracts, domain, application, infrastructure, api
modules/orders/    example module that uses users through its contract
xtask/             cargo xtask architecture | rename
docs/              architecture, conventions, testing, guides, decision records
```

## Commands

| Command | |
| --- | --- |
| `cargo run -p server` | Run the API (start Postgres first: `docker compose up -d`) |
| `cargo run -p server -- migrate` | Apply migrations and exit |
| `cargo test --workspace` | Every test except Postgres; no database needed |
| `cargo test --workspace -- --include-ignored` | Every test, with `DATABASE_URL` set to a running Postgres |
| `cargo clippy --workspace --all-targets -- -D warnings` | Lint, as CI does |
| `cargo xtask architecture` | Check the dependency rule and migration layout |
| `cargo xtask rename <name>` | Turn the template into your project |
| `docker build -t bento .` | Build the production image |

Configuration is read from environment variables; see [the table](docs/architecture.md#configuration).

## Start a new project

1. Create your repository from this one: **Use this template** on GitHub, or `gh repo create --template`.
2. Run `cargo xtask rename my-api` to rename the binary, database, docs and links.
3. Keep `users` or remove it, remove `orders`, and add your own modules.

The full steps are in [docs/guides/new-project.md](docs/guides/new-project.md).

## Working with AI agents

This repository is built to be changed by coding agents and reviewed by people:

- **[AGENTS.md](AGENTS.md)** holds the commands, rules, recipes and definition of done. Codex, Cursor, Copilot, Gemini and others read it directly; Claude Code reads it through [CLAUDE.md](CLAUDE.md).
- **Rules are executable.** Layer dependencies, framework-free inner layers, migration names, `unwrap` outside tests and changes to the GraphQL schema are all checked by `cargo test`, clippy and CI, with messages that explain the fix.
- **Feedback is fast.** The test suite runs in seconds without a database, so agents can run it after every change.
- **There are patterns to copy.** Two complete modules, and guides for [adding a use case](docs/guides/add-a-use-case.md) and [adding a module](docs/guides/add-a-module.md) whose code has been compiled and tested.
- **Decisions are written down** in [docs/adr/](docs/adr/), so they are not undone by accident.

To hand work to an agent, open an issue with the **Task** template (goal, acceptance criteria, what is out of scope), then tell the agent: *"Implement issue #12, following AGENTS.md."*

## Documentation

| | |
| --- | --- |
| [AGENTS.md](AGENTS.md) | Commands, rules, recipes and definition of done |
| [docs/architecture.md](docs/architecture.md) | Layers, the dependency rule, modules, data, errors, HTTP surface, configuration |
| [docs/conventions.md](docs/conventions.md) | Naming, modelling, errors, logging, dependencies, git |
| [docs/testing.md](docs/testing.md) | What to test where, and how to run it |
| [docs/guides/](docs/guides/) | Add a use case, add a module, start a new project |
| [docs/adr/](docs/adr/) | Architecture decision records |
| [CONTRIBUTING.md](CONTRIBUTING.md) | Workflow, review checklist, commits |

## Not included yet

These are deliberate gaps, each a good first decision record and pull request: authentication and authorization, asynchronous events between modules (outbox), an OpenAPI document, metrics and OpenTelemetry export, CORS and rate limiting.

## License

[MIT](LICENSE)
