# bento-rs

[![CI](https://github.com/nilesuan/bento-rs/actions/workflows/ci.yml/badge.svg)](https://github.com/nilesuan/bento-rs/actions/workflows/ci.yml)
[![OpenSSF Scorecard](https://api.scorecard.dev/projects/github.com/nilesuan/bento-rs/badge)](https://scorecard.dev/viewer/?uri=github.com/nilesuan/bento-rs)
[![OpenSSF Best Practices](https://www.bestpractices.dev/projects/18695/badge)](https://www.bestpractices.dev/projects/18695)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
![Rust 1.95.0+](https://img.shields.io/badge/rust-1.95.0%2B-orange.svg)

A Rust API boilerplate: a **modular monolith** built with **clean architecture**, serving **REST and GraphQL** from one binary, with accounts, IAM-style access policies, feature flags, email and file storage ready to use. It is designed to be extended by AI coding agents.

One box, separate compartments: every module owns its code and its data, and no module depends on another. Only the server connects them, and the compiler and an architecture test keep it that way.

## What you get

- **One binary, many modules.** Each module is a set of crates, one per layer: `contracts`, `domain`, `application`, `infrastructure`, `api`. The `framework` crate wires those that come with Bento, and serves every module; your own plug into the `bento` binary with one file each.
- **Dependency inversion, enforced.** The domain declares ports (traits), infrastructure implements them, and only `server` and `framework` choose the implementations. `cargo test` fails when a dependency points the wrong way or a framework leaks into an inner layer.
- **Adapters you can swap.** Each port has one contract suite that every adapter of it must pass: in memory, Postgres, a local directory, S3. Passing it is what lets one adapter replace another.
- **REST and GraphQL over the same use cases.** axum 0.8 and async-graphql 7 share one set of wire types. GraphiQL is included for development, where `.env.example` turns it on with introspection; a deployment serves neither unless it sets `APP_GRAPHIQL` and `APP_GRAPHQL_INTROSPECTION`. The GraphQL schema is committed as a snapshot that the tests compare against.
- **PostgreSQL, partitioned by module.** sqlx 0.9; each module has its own schema and its own migration history; migrations are embedded in the binary.
- **Central by default, separate when needed.** Every module uses the central database and cache, and any one of them can have its own database, read replica or Redis with one variable (`FILES_DATABASE_URL`). Lists read from a replica when there is one (`DATABASE_READ_URL`), but a caller's own, for a few seconds after they write, which show what they wrote.
- **Accounts and sign-in.** Sign-up, sign-in, email verification and password reset. Passwords are hashed with Argon2id; sessions are 15-minute JWT access tokens and refresh tokens that rotate on every use, and a stolen refresh token that gets used twice ends the session. Signing out stops the session's access tokens at once: on every instance when they share a Redis (`CACHE_URL`), and only on the one that took it when they do not. A user can also sign out of every session but the one they use. Sign-up is limited per address; sign-in and password reset link requests are also limited per email, and new verification link requests per user, in addition to their address limits. Token requests for existing service accounts have only an address limit. Disabling it leaves those requests unlimited, with no per-account limit. Past a limit, REST and the token endpoint answer 429 with `Retry-After`, and GraphQL a 200 with a `TOO_MANY_REQUESTS` error that carries `retryAfter`.
- **Limits on every route, once you set them.** Two environment variables say how many requests a signed-in caller, and anonymous callers from one address, may make to the API in a window, over REST and GraphQL alike, and a costly route, such as uploads, can have limits of its own. Instances that share a Redis share the counts, unless an identity provider keeps the accounts, and past a limit the caller is told how long to wait.
- **Service accounts for other programs.** A program trades a client secret for a 15-minute access token, with OAuth's client credentials grant, so any OAuth library can sign it in. Secrets expire, and the program rotates its own. Like users, service accounts hold roles, join groups and have policies attached, and an admin can take a secret back at once, with the access tokens it bought.
- **Or your identity provider.** Let Firebase, Auth0, Cognito, Entra ID, Okta or Keycloak keep the accounts instead, with a few environment variables (`AUTH_PROVIDER=oidc`) and no code. The API checks their tokens against the provider's published keys, and creates each user on their first call. It is also the way to single sign-on (SSO): your provider can send a company's people to sign in at the company's own, over SAML or OpenID Connect ([guide](docs/guides/use-an-identity-provider.md#single-sign-on-sso)).
- **IAM-style policies.** Who may do what to which resources, under which conditions, in the JSON grammar of AWS IAM, and everything else denied. Resources are named by URNs, such as `urn:bento::orders:order/<id>`, and a policy may put wildcards in any part. Every use case asks before it acts, except the sign-in and account flows that prove who is calling, so REST and GraphQL enforce the same rules. Admins write policies and attach them to roles, groups, users and service accounts at run time, changes apply from the next request, and other people's data looks like it does not exist (404). From the release that brings records in, each change is recorded with who made it and when; an instance of an earlier release, still serving during the rollout or after a rollback, records nothing ([ADR 0041](docs/adr/0041-record-changes-to-who-may-do-what.md)).
- **Feature flags, off by default.** Merge a feature before it is ready, then release it from the API, to named users, a share of users or everyone, and turn it off again without a deploy. A feature that is off does not exist for the caller, and one whose state cannot be read is off.
- **Email that gets delivered.** Messages go into an outbox in Postgres, and a background worker sends them and retries failures. They go over SMTP, or through the API of Amazon SES, Mailgun, Mailchimp Transactional, SendGrid, Postmark or Resend, chosen by one environment variable. Mailpit catches them in development. SMS and push have a place to plug in.
- **Erasing a user, everywhere.** An admin deletes a user with one request, and a job that survives failures erases what every module holds about them: tokens, sessions, roles, orders, files and emails. Each module erases its own data, so a new module adds one eraser.
- **Background jobs that survive failures.** Modules queue work as jobs, and a worker runs them with a timeout, tries them again after longer and longer waits, with jitter, and keeps the jobs that die for an admin to retry or delete. Jobs wait in Postgres, SQS or RabbitMQ, chosen by one environment variable, and `bento work` runs the workers apart from the API.
- **File storage, local or S3.** Users upload and download files; records live in Postgres and contents in a directory or an S3 bucket (AWS, or MinIO, R2 and others), chosen by one environment variable. Policies can test what is uploaded, and downloads cannot run as pages.
- **Pagination by cursor.** Lists come a page at a time, read by keyset: pages hold still while rows are added and removed, and the thousandth page costs what the first does. REST returns the items with the cursors of the pages on either side; GraphQL returns Relay connections.
- **One error model.** Stable error codes, [RFC 9457](https://www.rfc-editor.org/rfc/rfc9457) problem details over REST, and the same codes in GraphQL `extensions`.
- **Observability, wherever you send it.** Traces, metrics and logs over OpenTelemetry, to a collector or straight to Grafana, Honeycomb, New Relic, Dynatrace, Datadog or any backend that takes OTLP, and errors and panics to Sentry, chosen by environment variables. Each request is a trace named after its route, which continues its caller's, and its duration is measured. Nothing is exported until it is configured.
- **Production basics.** Configuration from the environment, structured logs (pretty or JSON), request IDs, timeouts, health probes, graceful shutdown, and a distroless Docker image of about 100 MB, built from pinned images, scanned in CI, and published signed, with an SBOM, from a version tag ([run the image](docs/guides/run-the-image.md)).
- **Fast tests.** In-memory adapters, an in-memory mailbox and cheap password hashing in tests mean `cargo test` needs no database or mail server and finishes in seconds. CI also runs the Postgres, S3, SQS, RabbitMQ and Redis tests.
- **AI-first.** [AGENTS.md](AGENTS.md), decision records, step-by-step guides, issue templates that double as prompts, and checks that say how to fix what they catch.

## Quick start

You need [Rust](https://rustup.rs) (`rust-toolchain.toml` selects the stable toolchain) and Docker.

```sh
docker compose up -d     # PostgreSQL 18 on :5432, Mailpit (a test mail server) on :8025, S3Mock on :9090, ElasticMQ (SQS) on :9324, RabbitMQ on :5672, Valkey on :6379
cp .env.example .env
echo "AUTH_JWT_SECRET=$(openssl rand -base64 48)" >> .env   # signs access tokens; each environment has its own
cargo run -p server      # applies migrations, then listens on 127.0.0.1:8080
```

To start with some data, fill the database before anyone signs up. This makes an admin, five customers and their orders, and prints their addresses. Each signs in with the password you choose, of 12 characters or more:

```sh
SEED_PASSWORD='<password>' cargo run -p server -- seed
# admin@example.com
# alice@example.com
# ...
```

Sign up over REST:

```sh
curl -s localhost:8080/api/v1/auth/sign-up -H 'content-type: application/json' \
  -d '{"email": "ada@example.com", "name": "Ada Lovelace", "password": "correct horse battery staple"}'
# {"accessToken":"eyJ0eXAiOiJKV1Qi…","tokenType":"Bearer","expiresIn":900,"refreshToken":"…","userId":"01a23e7c-fcbf-77c7-b536-cd57d9f17e3f","emailVerified":false}
```

Signing up also sent an email to confirm the address: open Mailpit at <http://localhost:8025> to read it. Its link points at your web app (`APP_WEB_URL`), which posts the token to `POST /api/v1/auth/verify-email`.

Place an order with the access token. The order belongs to the caller, so there is no customer id to send:

```sh
TOKEN=<the accessToken>
curl -s localhost:8080/api/v1/orders -H "authorization: Bearer $TOKEN" \
  -H 'content-type: application/json' -d '{"totalCents": 4200}'
# {"id":"01a23e7c-fd37-75c4-97cc-3591321873fb","customerId":"01a23e7c-fcbf-77c7-b536-cd57d9f17e3f","totalCents":4200,"status":"PLACED",...}
```

Upload a file, and download it. Its content goes to `data/files`, the default `FILES_STORAGE=local`; with `FILES_STORAGE=s3` it would go to S3 instead, and nothing else would change:

```sh
curl -s 'localhost:8080/api/v1/files?name=notes.txt' -H "authorization: Bearer $TOKEN" \
  -H 'content-type: text/plain' --data-binary 'Hello, Ada'
# {"id":"01a23e7d-1a4f-7c4e-9a0e-5b3c2f8d4e61","ownerId":"01a23e7c-fcbf-77c7-b536-cd57d9f17e3f","name":"notes.txt","contentType":"text/plain","sizeBytes":10,...}
FILE_ID=<the id>
curl -s "localhost:8080/api/v1/files/$FILE_ID/content" -H "authorization: Bearer $TOKEN"
# Hello, Ada
```

Errors carry a stable code. Listing every user needs a policy that allows `users:ListUsers`, and none of Ada's roles has one:

```sh
curl -s localhost:8080/api/v1/users -H "authorization: Bearer $TOKEN"
# HTTP 403, application/problem+json
# {"type":"about:blank","title":"Forbidden","status":403,"detail":"you may not perform users:ListUsers on urn:bento::users:user/*: no policy allows it","code":"authorization.denied"}
```

Give Ada the `admin` role from the command line, by the user id that Ada reads with the access token. It applies from Ada's next request, with the same access token:

```sh
curl -s localhost:8080/api/v1/users/me -H "authorization: Bearer $TOKEN"
# {"id":"01a23e7c-fcbf-77c7-b536-cd57d9f17e3f","email":"ada@example.com","name":"Ada Lovelace",...}
ADA_ID=<the id>
cargo run -p server -- grant-role "$ADA_ID" admin
# ada@example.com has the admin role, from their next request.
```

The command refuses an address: anyone can sign up with one before its owner does, so only the id that a person reads with their own token says which account is theirs. When the role is for someone else, take the id from them in person, or over a channel where you know that it is them.

Now `GET /api/v1/users` answers, and Ada can manage access. This policy lets support staff cancel orders under $50, and attaching it to the `support` role puts it into effect:

```sh
curl -s -X PUT localhost:8080/api/v1/policies/CancelSmallOrders -H "authorization: Bearer $TOKEN" \
  -H 'content-type: application/json' -d '{
    "description": "Cancel orders under $50.",
    "document": {"Statement": {"Effect": "Allow", "Action": "orders:CancelOrder", "Resource": "urn:bento::orders:order/*",
                               "Condition": {"NumericLessThan": {"orders:TotalCents": 5000}}}}}'
curl -s -X PUT localhost:8080/api/v1/roles/support/policies/CancelSmallOrders -H "authorization: Bearer $TOKEN"
```

The same use cases work over GraphQL:

```sh
curl -s localhost:8080/graphql -H "authorization: Bearer $TOKEN" -H 'content-type: application/json' \
  -d '{"query": "{ me { email name } orders { totalCents status } }"}'
# {"data":{"me":{"email":"ada@example.com","name":"Ada Lovelace"},"orders":[{"totalCents":4200,"status":"PLACED"}]}}
```

Or open <http://localhost:8080/graphql> for GraphiQL, which the `.env` made from `.env.example` turns on. Its history keeps the headers of each operation it runs, a token among them, in the browser's local storage for that address. Add `{"Authorization": "Bearer <the accessToken>"}` under Headers, and try:

```graphql
mutation {
  placeOrder(input: { totalCents: 4200 }) {
    id
    status
  }
}
```

## Architecture

Eight modules, each with its own code and data. None of them depends on another: where one needs another, the server answers its port with a bridge (dotted arrows):

```mermaid
flowchart LR
    clients(["REST and GraphQL clients"]) --> server["server<br/>the bento binary"]
    server --> identity["identity<br/>sign-up, sign-in, sessions,<br/>service accounts,<br/>or a provider's tokens"]
    server --> access["access<br/>policies, roles, groups"]
    server --> features["features<br/>feature flags"]
    server --> users["users"]
    server --> orders["orders<br/>example"]
    server --> notifications["notifications<br/>email outbox"]
    server --> files["files<br/>uploads, local or S3"]
    server --> jobs["jobs<br/>background jobs, dead jobs"]
    identity -.->|bridged| users
    identity -.->|bridged| notifications
    access -.->|bridged| users
    access -.->|bridged| identity
    identity -.->|bridged| access
    orders -.->|bridged| users
```

Inside, every module has the same layers. Here is `orders` using `users`:

```mermaid
flowchart TB
    clients(["REST and GraphQL clients"]) --> server["server<br/>the bento binary, and its own modules"]
    server --> framework["framework<br/>router, GraphQL schema, wiring of Bento's modules"]
    server --> plug["server/src/orders.rs<br/>plugs orders in, and bridges it to users:<br/>UsersCustomerDirectory"]
    framework --> users
    plug --> orders
    subgraph users["modules/users"]
        uapi["api"] --> uapp["application"] --> udom["domain"]
        uapp --> ucon["contracts"]
        uinf["infrastructure"] --> udom
    end
    subgraph orders["modules/orders"]
        oapi["api"] --> oapp["application"] --> odom["domain"]
        oinf["infrastructure"] --> odom
    end
    plug --> ucon
    uinf --> pgu[("Postgres schema users")]
    oinf --> pgo[("Postgres schema orders")]
```

Every module also asks `access` what a caller may do, and `features` what is released, and queues its background work with `jobs`, through ports in the shared kernel, so none of them depends on those either.

Arrows are compile-time dependencies, and they point inward: the domain depends on nothing, and everything else depends on it. `orders` checks that a customer exists through a port of its own, `CustomerDirectory`, which the server answers with `users`' contract: neither module knows the other, or the other's tables. `identity`, `access`, `notifications` and `files` are modules you keep; `orders` is an example to replace with your own.

The design is described in [docs/architecture.md](docs/architecture.md), and the reasoning behind each choice in the [decision records](docs/adr/).

```text
server/                  the bento binary: its name, your modules plugged in, one file each, and the end-to-end tests
framework/               what every program shares: the modules that come with Bento, wired and bridged, router, auth middleware, background workers, commands
shared/kernel/           AppError, Actor, the Authorizer, FeatureFlags and Jobs ports, Clock, pages of lists (no I/O)
shared/platform/         configuration, telemetry, each module's database and cache, migrations
shared/web/              error mapping for REST and GraphQL, request extractors, the caller
modules/identity/        authentication: credentials, sessions, email verification, password reset, service accounts, or an identity provider's tokens
modules/access/          authorization: IAM-style policies, roles, groups, who holds them
modules/features/        feature flags: who each feature is on for
modules/notifications/   email outbox and delivery
modules/files/           uploads: records in Postgres, contents in a directory or S3
modules/jobs/            background jobs: the queue, retries, dead jobs
modules/users/           users and their profiles (keep and extend)
modules/orders/          example module: ownership, policies with conditions, a port another module answers (replace it)
xtask/                   cargo xtask architecture | rename
docs/                    architecture, conventions, testing, guides, decision records
```

## Commands

| Command | |
| --- | --- |
| `docker compose up -d` | Start Postgres, Mailpit (sent email at <http://localhost:8025>), S3Mock (an S3 API on localhost:9090), ElasticMQ (an SQS API on localhost:9324), RabbitMQ (on localhost:5672, with its UI at <http://localhost:15672>) and Valkey (a Redis-compatible cache on localhost:6379) |
| `docker compose --profile observability up -d` | Also start Grafana, with OTLP on localhost:4318 and its UI at <http://localhost:3001> ([guide](docs/guides/observability.md)) |
| `cargo run -p server` | Run the API and the background workers: jobs and email |
| `cargo run -p server -- work` | Run only the background workers, to scale them apart from the API (`APP_RUN_WORKERS=false` there) |
| `cargo run -p server -- migrate` | Apply migrations and exit |
| `cargo run -p server -- migrations` | List each module's migrations, and which have run. It runs none, and exits 1 where `migrate` would refuse what it finds |
| `cargo run -p server -- routes` | List the REST routes and the GraphQL fields. It needs no database and no `.env` |
| `cargo run -p server -- grant-role <user-id> <role>` | Give a user a role, such as the first `admin`, by the id they read with their own token at `GET /api/v1/users/me` |
| `cargo run -p server -- attach-policy <role> <policy>` | Attach a policy to a role; `detach-policy` takes it off. The way back after a lockout |
| `cargo run -p server -- dead-jobs list` | List the background jobs that died. `dead-jobs show`, `retry` or `delete <id>` handles one |
| `cargo run -p server -- set-rollout <feature> '{"percent": 10}'` | Set who a feature is on for, such as `orders:Reorder`; `'{}'` turns it off |
| `SEED_PASSWORD='<password>' cargo run -p server -- seed` | Fill an empty development database with an admin, five customers and their orders. Each signs in with that password |
| `cargo test --workspace` | Every test that needs no service, as CI runs them on each push |
| `cargo test -p 'users-*'` | One module's tests: every crate whose name starts with `users-` |
| `cargo xtask affected` | The packages your change can affect, which CI checks on each push: `if packages=$(cargo xtask affected); then [ -z "$packages" ] \|\| cargo test $packages; fi`, which tests nothing when nothing is affected. On stderr, the integration tests a pull request runs for it, and the commands that run them |
| `cargo test --workspace -- --include-ignored` | Every test, as CI runs them on `main`, with `DATABASE_URL` set to a running Postgres, and S3Mock, ElasticMQ, RabbitMQ and Valkey running |
| `cargo clippy --workspace --all-targets -- -D warnings` | Lint, as CI does |
| `cargo xtask architecture` | Check the dependency rule, the migration layout, the AGENTS.md files, that the Markdown files' relative links resolve, anchors included ([ADR 0089](docs/adr/0089-check-that-markdown-links-resolve.md)), and that each job's and step's `uses:` names its action, reusable workflow or `docker://` image by commit or digest, or a path in the repository. The images that `container:`, `services:` or a script start, and what a step's local action runs, are left to review ([ADR 0075](docs/adr/0075-check-that-workflows-pin-what-they-run.md), [ADR 0081](docs/adr/0081-pass-a-local-step-action-until-the-repository-has-one.md)). Also that each step that runs ClusterFuzzLite's images ends its listing of the repository's artifacts at the last page ([ADR 0095](docs/adr/0095-end-clusterfuzzlites-listing-of-artifacts-at-the-last-page.md)) |
| `cargo xtask prove` | Prove, with Verus, the contracts that some functions state, such as the matcher of policies' wildcards ([guide](docs/guides/prove-a-function.md)) |
| `cargo xtask copy-dependencies <checkout>` | Copy the compiled dependencies to another checkout, such as a new git worktree, which then compiles only its own crates ([contributing](CONTRIBUTING.md#work-in-more-than-one-checkout)) |
| `cargo xtask migrations` | Check that your new migrations keep the running release working, and that merged ones are unchanged |
| `cargo xtask new-module <module>` | Write a new module that keeps one kind of thing, such as invoices, plugged into the server and tested, for you to make yours ([guide](docs/guides/add-a-module.md)) |
| `cargo xtask new-use-case <module> <UseCase>` | Write a use case, such as `GetInvoice`, with its REST route, its GraphQL field and its tests ([guide](docs/guides/add-a-use-case.md)) |
| `cargo xtask new-migration <module> <description>` | Start a new migration of a module, named by the current time in UTC, for you to fill in ([guide](docs/guides/change-the-database-schema.md)) |
| `cargo xtask rename <name>` | Turn the template into your project |
| `docker build -t bento .` | Build the production image |

Configuration is read from environment variables; see [the table](docs/architecture.md#configuration).

## Start a new project

1. Create your repository from this one: **Use this template** on GitHub, or `gh repo create --template`.
2. Run `cargo xtask rename my-api` to rename the binary, database, docs and links.
3. Keep `identity`, `access`, `features`, `notifications`, `jobs` and `users`, and `files` if you store files; remove `orders` and add your own modules.
4. Give each environment its own `AUTH_JWT_SECRET`, or an identity provider ([guide](docs/guides/use-an-identity-provider.md)), an email provider ([guide](docs/guides/send-email.md)), the URL of your web app, somewhere to keep files, and a backend for its telemetry ([guide](docs/guides/observability.md)).

The full steps are in [docs/guides/new-project.md](docs/guides/new-project.md).

## Working with AI agents

This repository is built to be changed by coding agents:

- **[AGENTS.md](AGENTS.md)** holds the commands, rules and definition of done. Each folder with rules of its own has an AGENTS.md too, such as [modules/AGENTS.md](modules/AGENTS.md), with the recipes for work in a module. Codex, Cursor, Copilot, Gemini and others read them directly; Claude Code reads each through the CLAUDE.md beside it.
- **Rules are executable.** Layer dependencies, framework-free inner layers, migration names, migrations that would break or block the running release, actions and images that a workflow does not pin, `unwrap`, indexing, slicing and `panic!` outside tests, the contracts of the functions that state one, and changes to the GraphQL schema are all checked by `cargo test`, `cargo xtask`, clippy and CI, with messages that explain the fix.
- **Feedback is fast.** The test suite runs in seconds without a database, so agents can run it after every change.
- **There are patterns to copy.** Eight complete modules, commands that write a new module and a new use case, and guides for [adding a use case](docs/guides/add-a-use-case.md), [adding a module](docs/guides/add-a-module.md) and [running work in the background](docs/guides/run-work-in-the-background.md) whose code has been compiled and tested.
- **Decisions are written down** in [docs/adr/](docs/adr/), so they are not undone by accident.

To hand work to an agent, open an issue with the **Task** template (goal, acceptance criteria, what is out of scope), then tell the agent: *"Implement issue #12, following AGENTS.md."* Another agent reviews each pull request before it merges ([workflow](CONTRIBUTING.md#workflow)).

## Documentation

| | |
| --- | --- |
| [AGENTS.md](AGENTS.md) | Commands, rules and definition of done, and the folders that have instructions of their own |
| [docs/architecture.md](docs/architecture.md) | Modules, layers, the dependency rule, swapping adapters, security, notifications, files, data, databases and caches per module, errors, HTTP surface, configuration |
| [docs/conventions.md](docs/conventions.md) | Naming, modelling, authorization, errors, logging, dependencies, git |
| [docs/testing.md](docs/testing.md) | What to test where, and how to run it |
| [docs/decide-first.md](docs/decide-first.md) | What to decide before you build a module or a feature |
| [docs/guides/](docs/guides/) | Add a use case, add a module, prove a function, run work in the background, cache what a module reads, change the database schema, start a new project, use an identity provider, call the API from another service, send email, send telemetry to a backend |
| [docs/adr/](docs/adr/) | Architecture decision records |
| [docs/product/](docs/product/status.md) | The product's documents: status, requirements, plans, risks, designs, the test report and operations, listed in the [register](docs/product/register.md) |
| [CONTRIBUTING.md](CONTRIBUTING.md) | Workflow, review checklist, commits |
| [SECURITY.md](SECURITY.md) | How to report a vulnerability |
| [CHANGELOG.md](CHANGELOG.md) | What changed in each release |

## Not included yet

These are deliberate gaps, each a good first decision record and pull request: passwords and an identity provider together, multi-factor authentication without a provider, SMS and push notifications, asynchronous events between modules, and streaming uploads and presigned S3 URLs.

## License

[MIT](LICENSE)
