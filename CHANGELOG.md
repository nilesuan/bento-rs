# Changelog

Notable changes to bento-rs, newest first. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/). A version is a tag of this repository. What a version number promises for a template is still to be decided ([PRD](docs/product/prd.md#open-questions-and-decision)).

Projects copy the template rather than depend on it, so they receive no change by themselves. Each fix below says what a project made from an earlier release must change to get it.

## [Unreleased]

Planned as 0.1.0, the first release: the initial template, with the pull requests below. It has not been released.

### Added

- **Accounts** (#1): sign-up, sign-in and sign-out, email verification and password reset. Passwords are hashed with Argon2id. Access tokens last 15 minutes, and refresh tokens rotate; reusing one ends its session.
- **Authorization** (#1): IAM-style policies, attached to roles and denied unless allowed, with conditions. Admins change them at run time.
- **Email** (#1, #8): sent through an outbox, which a worker delivers and retries. It goes over SMTP, or through Mailgun, Mailchimp Transactional, SendGrid, Postmark or Resend.
- **Files** (#2): uploads, with records in Postgres and contents in a directory or S3. Every port has a contract suite that each adapter passes.
- **Databases and caches per module** (#3): the central ones by default, or a module's own database, read replica or cache, set by one variable each.
- **Feature flags** (#4): every feature is off until an admin turns it on, for named users, a share of users or everyone.
- **Independent modules** (#5): no module depends on another, and bridges in `server` connect them.
- **Identity providers** (#6): Firebase, Auth0, Cognito, Entra ID, Okta or Keycloak can keep the accounts instead, over OpenID Connect.
- **Telemetry** (#10): traces, metrics and logs over OpenTelemetry, and errors and panics to Sentry, each set by environment variables.
- **Pagination** (#11): lists are read a page at a time by keyset, with opaque cursors over REST and Relay connections over GraphQL.
- **Background jobs** (#12, #13, #14): jobs are retried with growing waits, and those that die are kept for admins. They wait in Postgres, SQS, or RabbitMQ 4.4 or later.
- **Documentation** (#16):
  - the product's documents, from status to maintenance, in [docs/product](docs/product/status.md);
  - this changelog;
  - a [security policy](SECURITY.md).
- **CI that checks what a change can affect** (#17):
  - a pull request lints, tests and checks only the packages its change can affect, and builds the image only when the binary can change;
  - `cargo xtask affected` lists those packages, and a push to `main` checks everything ([ADR 0022](docs/adr/0022-check-what-a-change-affects.md)).
- **Rules for changing the database schema, and a check** (#22):
  - a [guide](docs/guides/change-the-database-schema.md) to changing tables while the previous release serves: expand, then contract; lock timeouts; indexes built concurrently; constraints validated later; and how to release and recover;
  - the same rules for agents, in AGENTS.md;
  - `cargo xtask migrations`, which fails on an edited merged migration, and on a new one that would break or block the running release. CI runs it in a new job, Migrations.

  A project made from an earlier commit copies `xtask/src/migrations.rs`, `xtask/tests/migrations.rs`, the `migrations` command in `xtask/src/main.rs`, and the Migrations job of `.github/workflows/ci.yml`. Its branch protection then requires that job too.
- **Groups, and policies attached to groups and users** (#23, [ADR 0024](docs/adr/0024-groups-and-policies-on-users.md)):
  - groups hold users, and are given roles and policies, which apply to their members from their next request;
  - a policy can be attached to one user, for an exception;
  - policies can test the caller's groups, with `principal:Group`, and tell a role given to a group from one given to a user, with `access:GroupName`;
  - `/api/v1/groups`, `/api/v1/users/{id}/groups` and `/api/v1/users/{id}/policies`, and the same over GraphQL. A group's members come a page at a time;
  - every user may list their own groups and policies (`AccessSelfService`).
- **Service accounts, for programs that call the API** (#24, [ADR 0025](docs/adr/0025-service-accounts.md)):
  - a program trades its client secret for a 15-minute access token at `POST /api/v1/auth/token`, by OAuth 2.0's client credentials grant, so any OAuth library can sign it in;
  - client secrets expire, after 90 days by default, and at most two work at once, so that a program can rotate its own ([guide](docs/guides/call-the-api-from-another-service.md)). An admin can revoke one at once;
  - service accounts hold roles, join groups and have policies attached, as users do. Each holds the implicit role `service`, whose `IdentitySelfService` lets it see itself and rotate its own secrets;
  - `/api/v1/service-accounts`, with their secrets, roles, groups and policies, and the same over GraphQL. Deleting a service account takes its secrets, roles, groups and policies with it;
  - a group's member can be a service account, so `addGroupMember` and `removeGroupMember` take `memberId` in place of #23's `userId`, and an unknown member is `access.unknown_principal`.
- **Signing out stops access tokens at once** (#25, [ADR 0026](docs/adr/0026-revoke-access-tokens.md)):
  - access tokens carry their session in `sid`: a user's session, or the client secret that bought a service account's token;
  - signing out, a password reset and a reused refresh token stop the session's access tokens at once, revoking a client secret stops the tokens it bought, and deleting a service account stops all of its own;
  - every request with a token asks a list of revoked tokens, kept in Redis on the identity module's cache server (`IDENTITY_CACHE_URL` or `CACHE_URL`), each entry until the tokens it stops have expired. Without a cache server, the list is in memory, which suits one instance;
  - while the list cannot answer, requests with a token fail with 500 rather than let a revoked token in.

  With more than one instance, a deployment needs `CACHE_URL` or `IDENTITY_CACHE_URL`, on a server set to `maxmemory-policy noeviction` ([KI-20](docs/product/known-issues.md)).
- **Every primary key is made of UUIDs** (#26, [ADR 0028](docs/adr/0028-uuid-primary-keys.md)):
  - roles, policies and groups have ids, which their responses carry as `id`, and the tables that link them hold ids, not names. Routes and policies still name them;
  - refresh and one-time tokens, links to a provider's users, and rollouts have an `id` key, beside the hash, issuer and subject, or feature they are found by;
  - a built-in role's or policy's id comes from its name, and two requests that create the same name at once get 409 `access.changed_concurrently` for the second;
  - `cargo xtask migrations` refuses a new table whose primary key is not made of UUIDs.

  The access, identity and features migrations were rewritten in place, since none was on `main` ([ADR 0027](docs/adr/0027-merged-means-on-the-default-branch.md)). A database that ran an earlier version of the stack refuses them: drop the `access`, `identity` and `features` schemas, and migrate again.
- **A signed image, from pinned inputs** (#28, [ADR 0030](docs/adr/0030-pin-scan-and-sign-the-image.md)):
  - the base images and the Dockerfile's frontend are pinned by digest, and the actions by commit. Dependabot proposes updates weekly;
  - the binary lists its crates inside it (`cargo auditable`), and CI scans the image with Grype on every change that can change it. A high or critical vulnerability with a fix fails the job;
  - a version tag publishes the image to the GitHub Container Registry, with an SBOM and provenance, and signs it with cosign: without a key for a public repository, with one for a private repository;
  - [run the image](docs/guides/run-the-image.md) checks a signature, and runs the image read-only, without capabilities or new privileges, in Docker and in Kubernetes.

  CI's jobs now get a token that can only read.

### Changed

- **Instructions for agents, by folder** (#29, [ADR 0031](docs/adr/0031-instructions-per-folder.md)):
  - the root's AGENTS.md keeps what applies everywhere, and went from 32 KB, near the 32 KiB that Codex reads, to 16 KB;
  - nine folders have an AGENTS.md of their own: `modules/`, which holds the recipes for work in a module, `modules/identity/`, `modules/access/`, `modules/notifications/`, `server/`, `shared/`, `xtask/`, `docs/` and `.github/`. A CLAUDE.md beside each imports it, so that Claude Code loads it;
  - `cargo xtask architecture` checks that the files are paired, linked both ways, and fit in Codex's 32 KiB from the root down to any folder.

  A project that added to its AGENTS.md moves each addition to the file of the folder it is about.
- **Resources are named by URNs** (#27, [ADR 0029](docs/adr/0029-urn-resource-names.md)): `urn:<app>:<tenant>:<module>:<type>/<id>`, such as `urn:bento::orders:order/<id>`, where the name was `orders:order/<id>`:
  - the app is the project's name, which `cargo xtask rename` sets. The tenant is empty: it is there so that resources can belong to tenants later without names changing shape;
  - in a policy, `*` and `?` may stand in any part (`urn:bento::orders:*`, `urn:bento::*`), and a resource of another application, of a tenant, or of a module or type that does not exist is refused, wildcards included;
  - modules build the names with `kernel::urn`.

  A database that ran an earlier version of the stack holds built-in policies with the old names, and the server refuses to start on it: drop the `access` schema, and migrate again.

- **A migration is merged once it is on `main`** (#26, [ADR 0027](docs/adr/0027-merged-means-on-the-default-branch.md)): CI compares a pull request's migrations with where it left the default branch, as the check does locally, so a pull request stacked on another may still change the migrations that one adds.

- **The minimum Rust version is 1.94.1** (#21), so the AWS SDK crates move to their newest releases, `aws-config` 1.13.4 and `aws-sdk-sqs` 1.123.0 ([ADR 0023](docs/adr/0023-minimum-rust-1-94-1.md)). CI's minimum-version job reads the version from `Cargo.toml`, and is named "Minimum Rust version", without the number. Someone on Rust 1.94.0 runs `rustup update`.

### Fixed

- **The image's base** (#18): both stages are Debian 13, `rust:1-slim-trixie` and `gcr.io/distroless/cc-debian13:nonroot`, since distroless no longer updates its Debian 12 images ([KI-01](docs/product/known-issues.md)). A project made from an earlier commit changes the two `FROM` lines of its Dockerfile.

- **The example `AUTH_JWT_SECRET` is refused** (#19): the server does not start with the secret `.env.example` used to hold, since anyone could sign tokens with it, and `.env.example` now holds none ([KI-11](docs/product/known-issues.md)). The quick start writes a generated secret to `.env`. A project that still uses the old example sets its own: the server says how.

- **Limits on `/graphql`** (#20) ([KI-10](docs/product/known-issues.md)):
  - it reads a JSON body of up to 2 MB, and a batch of up to 10 operations; past either it answers 413, and a body that is not a GraphQL request gets a 422, all as problem details, as over REST;
  - one HTTP request runs one field that checks a password or sends an email, whatever its aliases and batch, so a rate limit per request holds for GraphQL as it does for REST;
  - a client that batched more than 10 operations, or ran two such fields in one request, splits them. Multipart GraphQL requests are no longer read: no field takes a file.

- **The server stops at start when it cannot store files** (#30) ([KI-21](docs/product/known-issues.md)): with `FILES_STORAGE=local`, `serve` and `work` write a file in `FILES_LOCAL_DIR` and remove it before they connect to anything, and stop with an error that says to mount a writable volume or keep files in S3. Before, a read-only container without a volume started, served, and failed each upload. `migrate`, `grant-role` and the policy commands store no files, and still run there. A project made from an earlier commit copies `LocalBlobStore::check_writable` from `modules/files/infrastructure/src/local.rs`, and `check_file_storage` and its call at the start of `run` from `server/src/main.rs`.

### Required action

None: this is the first release. To start a project, create a repository from the template and follow the [new project guide](docs/guides/new-project.md).

### Known issues

| Issue | Affected | Workaround | Tracking |
|---|---|---|---|
| Nothing limits how often a caller may sign in, sign up or ask for an email | Projects that expose the API | Limit requests per address in a gateway or proxy | [KI-02](docs/product/known-issues.md) |
| Sent emails, with their working links, and other old rows are kept | Projects that hold real users' data | Restrict access to the tables, and delete old rows on a schedule | [KI-04, KI-05](docs/product/known-issues.md) |

The full list is in [known issues](docs/product/known-issues.md).

### Security

No security advisory has been published.
