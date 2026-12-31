<p align="center">
  <a href="https://bento-rs.dev/">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="docs/assets/hero-dark.png">
      <img src="docs/assets/hero-light.png" width="100%" alt="bento-rs — Rust APIs, out of the box. A smiling crab waves from a bento box.">
    </picture>
  </a>
</p>

<p align="center">
  <b>A framework for Rust APIs: plug in your modules, and one binary serves them over REST and GraphQL.</b><br>
  Accounts, access policies, feature flags, email, files, background jobs and an audit log come ready to use.<br>
  You bring the main dish.
</p>

<p align="center">
  <a href="https://github.com/nilesuan/bento-rs/actions/workflows/ci.yml"><img src="https://github.com/nilesuan/bento-rs/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="https://github.com/nilesuan/bento-rs/releases"><img src="https://img.shields.io/github/v/release/nilesuan/bento-rs?label=release&amp;color=d5402b" alt="Latest release"></a>
  <a href="https://scorecard.dev/viewer/?uri=github.com/nilesuan/bento-rs"><img src="https://api.scorecard.dev/projects/github.com/nilesuan/bento-rs/badge" alt="OpenSSF Scorecard"></a>
  <a href="https://www.bestpractices.dev/projects/18695"><img src="https://www.bestpractices.dev/projects/18695/badge" alt="OpenSSF Best Practices"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue.svg" alt="License: MIT"></a>
</p>

<p align="center">
  <a href="#quick-start">Quick start</a> ·
  <a href="#start-a-new-project">Start a new project</a> ·
  <a href="#how-it-fits-together">How it fits together</a> ·
  <a href="https://bento-rs.dev/docs/">Docs</a> ·
  <a href="https://bento-rs.dev/api/">API reference</a> ·
  <a href="https://bento-rs.dev/ai/">AI tools</a> ·
  <a href="#contributing">Contributing</a>
</p>

Every API needs the same things before its first real feature: sign-in, permissions, email, uploads, background work, migrations, logs, CI. Built by hand, they take days, and they come out different each time.

Bento brings them packed already: one box, separate compartments. Each module keeps its own code and its own data, and none depends on another, so you can open one, understand it and change it without spilling the rest.

Your modules go in beside Bento's, with a line each:

```rust
pub fn program() -> Program {
    Bento::new(Service {
        name: "my-api",
        version: env!("CARGO_PKG_VERSION"),
        commit: commit(option_env!("GIT_COMMIT")),
    })
    .module(billing::Billing)
    .module(shipping::Shipping)
    .build()
}
```

That is the whole program, but for the modules and the file that plugs each one in. The framework serves their routes and GraphQL fields, signs callers in, decides what each may do, runs the jobs, applies the migrations and reports what happens.

## What's in the box

<table>
<tr>
<td width="33%" valign="top">

[![identity](docs/assets/modules/identity.svg)](modules/identity/)<br>
**[identity](modules/identity/)**<br>
Sign-up, sign-in, sessions, password resets and service accounts. Or [your own provider](docs/guides/use-an-identity-provider.md), such as Auth0 or Okta.

</td>
<td width="33%" valign="top">

[![access](docs/assets/modules/access.svg)](modules/access/)<br>
**[access](modules/access/)**<br>
Who may do what, in [policies](docs/architecture.md#what-they-may-do) like those of AWS IAM. Change them while the API runs.

</td>
<td width="33%" valign="top">

[![features](docs/assets/modules/features.svg)](modules/features/)<br>
**[features](modules/features/)**<br>
[Feature flags](docs/architecture.md#feature-flags), off by default. Release to a few people, a share of them, or everyone.

</td>
</tr>
<tr>
<td width="33%" valign="top">

[![notifications](docs/assets/modules/notifications.svg)](modules/notifications/)<br>
**[notifications](modules/notifications/)**<br>
[Email](docs/guides/send-email.md) that is tried again when it fails, over SMTP or an API such as SES, Postmark or Resend.

</td>
<td width="33%" valign="top">

[![files](docs/assets/modules/files.svg)](modules/files/)<br>
**[files](modules/files/)**<br>
[Uploads and downloads](docs/architecture.md#files), kept in a folder or in S3. Off until you [turn it on](docs/architecture.md#switches).

</td>
<td width="33%" valign="top">

[![jobs](docs/assets/modules/jobs.svg)](modules/jobs/)<br>
**[jobs](modules/jobs/)**<br>
[Background work](docs/guides/run-work-in-the-background.md) that survives failures, queued in Postgres, SQS or RabbitMQ.

</td>
</tr>
<tr>
<td width="33%" valign="top">

[![audit](docs/assets/modules/audit.svg)](modules/audit/)<br>
**[audit](modules/audit/)**<br>
[One list](docs/architecture.md#modules) of who changed what, and when.

</td>
<td width="33%" valign="top">

[![users](docs/assets/modules/users.svg)](modules/users/)<br>
**[users](modules/users/)**<br>
People and their profiles, and [erasing](docs/architecture.md#erasing-a-user) someone from every module. What else you know about them goes in a module of yours.

</td>
<td width="33%" valign="top">

[![orders](docs/assets/modules/orders.svg)](modules/orders/)<br>
**[orders](modules/orders/)**<br>
The example, with each pattern for you to copy. Then replace it with your main dish.

</td>
</tr>
</table>

Around them, you also get:

- **REST and GraphQL over the same use cases**, so both follow the same rules, with an OpenAPI document and GraphiQL for development.
- **Only what you use.** GraphQL and `files` are off until you [turn them on](docs/architecture.md#switches), with a line in [`app.toml`](app.toml) or a variable, as the quick start does.
- **Adapters you can swap.** S3 or a folder, RabbitMQ or Postgres: a setting decides, and each adapter passes the same tests.
- **Traces, metrics and logs** over OpenTelemetry, to [Grafana, Honeycomb, Datadog and others](docs/guides/observability.md), and errors to Sentry.
- **Tests in seconds**, with no database. When a change breaks one of the design's rules, a test fails and says how to fix it.
- **An image to deploy**, of about 100 MB: scanned, signed, and with a list of all that is in it.

[Everything that is included](docs/whats-included.md) has the full list, with the details.

## Quick start

This runs Bento itself, with its example, for you to look around in. For an API of your own, [start a new project](#start-a-new-project).

You need [Rust](https://rustup.rs) and Docker. The first build takes a few minutes.

```sh
git clone https://github.com/nilesuan/bento-rs && cd bento-rs
docker compose up -d       # Postgres, a mailbox, S3, two queues and a cache, all on your machine
cp .env.example .env
echo "AUTH_JWT_SECRET=$(openssl rand -base64 48)" >> .env       # signs access tokens
echo "APP_ENCRYPTION_KEY=$(openssl rand -base64 48)" >> .env    # opens what the database holds encrypted

export SEED_PASSWORD='correct horse battery staple'
cargo run -p server -- seed    # makes an admin, five customers and their orders
cargo run -p server            # listens on http://localhost:8080
```

Now open GraphiQL, at <http://localhost:8080/graphql>, and sign in as Alice, one of the customers:

```graphql
mutation {
  signIn(input: { email: "alice@example.com", password: "correct horse battery staple" }) {
    accessToken
  }
}
```

Put the token under **Headers**, as `{"Authorization": "Bearer <accessToken>"}`, and ask away. GraphiQL's history keeps these headers, the token among them, in the browser's local storage.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/graphiql-dark.png">
    <img src="docs/assets/graphiql-light.png" width="820" alt="GraphiQL. A query asks for me, with a name and an email, and for my first two orders, with their status and total. The answer holds Alice Martin and two orders that Alice placed.">
  </picture>
</p>

REST gives the same answers, from the same use cases:

```sh
curl localhost:8080/api/v1/orders -H "authorization: Bearer <accessToken>"
```

**Next, [try the API](docs/guides/try-the-api.md)**: sign up, read the email that arrives, upload a file, become an admin and write a policy.

## Start a new project

`cargo bento` makes your project, under a name of your own, with the example, the tests, CI and an image to deploy. Bento is not on crates.io yet ([the plan](docs/adr/0117-ship-bento-as-packages.md)), so Cargo takes it from this repository, by a release's tag. 0.5.0 is the first release that it can take.

```sh
cargo install --locked --git https://github.com/nilesuan/bento-rs --tag v0.5.0 cargo-bento
cargo bento new my-api && cd my-api
```

Bento is a dependency there, so what you read and review is your own code. It starts with your first module:

```sh
cargo xtask new-module billing --entity invoice    # a module, from its table to its REST and GraphQL API
cargo xtask new-use-case billing GetInvoice        # and one more thing that it can do
```

What these write compiles, passes its tests and follows the rules, for you to make yours. And when a newer Bento is out:

```sh
cargo bento update    # its packages, and what changed in the files that your project started with, merged into yours
```

It stops where one deploy safely can, and shows what each release on the way asks of you. [Start a new project](docs/guides/new-project.md) has the rest: what to settle first, how to take `orders` out, and how to copy this whole repository instead, if you want to own Bento's code and change it.

## How it fits together

What you build is a [modular monolith](docs/architecture.md#why-a-modular-monolith): one binary to deploy and watch, made of modules as separate as services would be. This is a module, cut open:

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/module-dark.svg">
    <img src="docs/assets/module-light.svg" width="100%" alt="One module, drawn as a sushi roll cut across. The domain is the filling: the rules, in plain Rust, with no framework and no I/O. The application is the rice around it: the use cases. The api and the infrastructure are the seaweed outside: the REST routes and GraphQL fields, and the adapters for Postgres, S3 and queues. Every dependency points inward. The contracts, what the module offers the others, are on the side.">
  </picture>
</p>

Each layer is a crate of its own, so the compiler keeps it in its place. The domain declares what it needs as traits, and the infrastructure answers them, which is why the tests can run in memory and why you can swap a database or a queue without touching a rule.

Modules don't know each other either. When `orders` must know whether a customer exists, it declares a trait that asks, and [the file that plugs it in](server/src/orders.rs) answers it with `users`.

To see it in code, follow an order: [the rule](modules/orders/domain/src/order.rs), [the use case](modules/orders/application/src/place_order.rs), [its REST route](modules/orders/api/src/rest.rs) and [its GraphQL field](modules/orders/api/src/graphql.rs). [Where things are](AGENTS.md#where-things-are) maps the folders, [the architecture](docs/architecture.md) explains the rest, and [the decision records](docs/adr/README.md) say why.

### Made for coding agents too

[AGENTS.md](AGENTS.md) holds the commands, the rules and what "done" means, and each folder with rules of its own has one too. Codex, Cursor, Copilot, Gemini and Claude Code read them. The rules are also tests, so an agent that breaks one is told how to fix it, as you are. To hand over a piece of work, open an issue with the **Task** form, then tell your agent: *"Implement issue #12, following AGENTS.md."*

## Commands

| Command | What it does |
| --- | --- |
| `cargo bento new <name>` | Starts [a project of your own](#start-a-new-project) |
| `cargo bento update` | Takes it to a newer release of Bento |
| `cargo run -p server` | Runs the API and its background workers |
| `cargo test --workspace` | Runs every test that needs no service |
| `cargo test -p 'orders-*'` | Tests one module |
| `cargo clippy --workspace --all-targets -- -D warnings` | Lints, as CI does |
| `cargo xtask architecture` | Checks the rules that keep layers and modules apart |
| `cargo xtask new-module <module>` | Writes a module, tested and plugged in |
| `cargo xtask new-use-case <module> <UseCase>` | Writes a use case, with its route, its field and its tests |
| `docker build -t bento .` | Builds the image |

[All the commands](docs/commands.md) include those for migrations, roles, dead jobs, feature rollouts and proofs.

## Contributing

<img align="right" width="76" src="docs/assets/bento.svg" alt="">

Come and cook with us, whether you write the code yourself or with an agent. Bento is young, so what you add shapes what it becomes.

- **New here?** Take a [good first issue](https://github.com/nilesuan/bento-rs/labels/good%20first%20issue). Each says what to change, where, and how you will know that it works.
- **Something broke?** [Report it](https://github.com/nilesuan/bento-rs/issues/new?template=bug.yml).
- **Something is missing?** [Suggest it](https://github.com/nilesuan/bento-rs/issues/new?template=task.yml), or look at [what could come next](docs/architecture.md#not-included-yet).
- **A typo, or a sentence that lost you?** Send the fix. It needs no issue.

`cargo test` needs no database, and a check that fails says how to fix what it found. [CONTRIBUTING.md](CONTRIBUTING.md) takes you from your first branch to the merge, [GOVERNANCE.md](GOVERNANCE.md) says who decides what, and the [code of conduct](CODE_OF_CONDUCT.md) how we treat each other.

## Documentation

| Read | To |
| --- | --- |
| [Glossary](docs/glossary.md) | look up what a word means here, such as system admin or rollout |
| [Architecture](docs/architecture.md) | understand the modules, the layers, security, data and [every setting](docs/architecture.md#configuration) |
| [Guides](docs/README.md) | add a module, change the schema, send email, connect an identity provider, run the image |
| [Conventions](docs/conventions.md) and [testing](docs/testing.md) | write code that fits, and test it at the right level |
| [Decision records](docs/adr/README.md) | learn why things are the way they are |
| [Security assurance case](docs/product/assurance-case.md) | see what is promised about security, and why each promise should hold |
| [Status, plans and risks](docs/product/status.md) | see where the release stands and what comes next |
| [Changelog](CHANGELOG.md) | see what changed, and what to do about it in your project |
| [Upgrade guide](framework/UPGRADE.md) | take a newer release of Bento's packages into your project |

Until 1.0.0, a release may change what your modules are built on. The changelog marks each breaking change, and says what to do about it.

Found a vulnerability? Please [report it privately](SECURITY.md), not in an issue.

## License

[MIT](LICENSE). What `cargo bento new` writes is yours, to use under any licence and without Bento's notice, and so is what `cargo xtask new-module`, `new-use-case` and `new-migration` write. Bento's packages stay under the MIT licence.
