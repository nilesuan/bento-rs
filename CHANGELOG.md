# Changelog

Notable changes to bento-rs, newest first. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/). A version is a tag of this repository. Its number says what taking the release costs a project made from an earlier one: a patch only fixes, and security fixes come as patches; a minor adds; a major changes what a project's modules are built on, and before 1.0.0 a minor may too ([ADR 0036](docs/adr/0036-version-numbers-say-what-porting-costs.md)). Every change to the HTTP surface is listed, breaking ones marked ([ADR 0037](docs/adr/0037-what-the-api-promises-its-clients.md)).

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

  A project made from an earlier commit copies `xtask/src/migrations.rs`, `xtask/tests/migrations.rs`, the `migrations` command in `xtask/src/main.rs`, and the Migrations job of `.github/workflows/ci.yml`. It adds `pub mod migrations;` to `xtask/src/lib.rs`, and makes `git` in `xtask/src/affected.rs` `pub(crate)`, since the new module calls it. Its branch protection then requires that job too.
- **Groups, and policies attached to groups and users** (#23, [ADR 0024](docs/adr/0024-groups-and-policies-on-users.md)):
  - groups hold users, and are given roles and policies, which apply to their members from their next request;
  - a policy can be attached to one user, for an exception;
  - giving a role to a group, or taking it away, is `access:AssignGroupRole` or `access:RevokeGroupRole` on the role: a policy that allows `access:AssignRole` gives roles to users only. `access:GroupName` names the group, and `principal:Group` lets policies test the caller's groups;
  - while the previous release serves, during the rollout or after a rollback, its instances ignore groups and policies attached to users, a deny among them included. Rely on them once no earlier instance serves;
  - `/api/v1/groups`, `/api/v1/users/{id}/groups` and `/api/v1/users/{id}/policies`, and the same over GraphQL. A group's members come a page at a time;
  - every user may list their own groups and policies (`AccessSelfService`).
- **Service accounts, for programs that call the API** (#24, [ADR 0025](docs/adr/0025-service-accounts.md)):
  - a program trades its client secret for a 15-minute access token at `POST /api/v1/auth/token`, by OAuth 2.0's client credentials grant, so any OAuth library can sign it in;
  - client secrets expire, after 90 days by default, and at most two work at once, so that a program can rotate its own ([guide](docs/guides/call-the-api-from-another-service.md)). An admin can revoke one at once;
  - service accounts hold roles, join groups and have policies attached, as users do. Each holds the implicit role `service`, whose `IdentitySelfService` lets it see itself and rotate its own secrets;
  - `/api/v1/service-accounts`, with their secrets, roles, groups and policies, and the same over GraphQL. Deleting a service account takes its secrets, roles, groups and policies with it;
  - a group's member can be a service account, so `addGroupMember` and `removeGroupMember` take `memberId` in place of #23's `userId`, and an unknown member is `access.unknown_principal`;
  - a service account's access token has `sub` `service-account:<id>`, so that a release from before service accounts, still serving during the rollout or after a rollback, refuses it instead of reading it as a user's;
  - every `/graphql` answer carries `Cache-Control: no-store`, since `createClientSecret`, like the sign-in mutations, returns a secret.

  Before upgrading, rename any role an admin made named `service`: the new built-in role takes that name, and the server refuses to start while an ordinary role holds it.
- **Signing out stops access tokens at once** (#25, [ADR 0026](docs/adr/0026-revoke-access-tokens.md)):
  - access tokens carry their session in `sid`: a user's session, or the client secret that bought a service account's token;
  - signing out, a password reset and a reused refresh token stop the session's access tokens at once, revoking a client secret stops the tokens it bought, and deleting a service account stops all of its own;
  - every request with a token asks a list of revoked tokens, kept in Redis on the identity module's cache server (`IDENTITY_CACHE_URL` or `CACHE_URL`), each entry until the tokens it stops have expired. Without a cache server, the list is in memory, which suits one instance;
  - while the list cannot answer, requests with a token fail with 500 rather than let a revoked token in;
  - a list knows when it began, and refuses every token issued before: after a restart, or once Redis has lost its data, clients refresh once, and no revoked token works again;
  - an entry is kept for an hour and a minute, the longest an access token may live, whatever its setting: `AUTH_ACCESS_TOKEN_TTL_SECS` above 3600 stops the start, and a token that claims a longer life is refused;
  - sign-out and a reused refresh token revoke the session's refresh tokens before they list its access tokens, so that an outage of the list leaves no session refreshing.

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
  - a version tag publishes the image to the GitHub Container Registry, with an SBOM and provenance, and signs it with cosign: without a key for a public repository, with one for a private repository, whose signature records the ref. The image is pushed by digest, scanned there, signed and verified, and only then tagged, so a tag never names an image that failed. The major and minor tag moves only to the newest patch of its line;
  - [run the image](docs/guides/run-the-image.md) checks a signature, and runs the image read-only, without capabilities or new privileges, in Docker and in Kubernetes.

  CI's jobs now get a token that can only read.
- **What a version number promises** (#35, [ADR 0036](docs/adr/0036-version-numbers-say-what-porting-costs.md)), and **what the API promises its clients across releases** (#35, [ADR 0037](docs/adr/0037-what-the-api-promises-its-clients.md)): which changes break clients, how a field or route is retired, and that this changelog lists every change to the HTTP surface. A project sets its own version when it starts ([new project](docs/guides/new-project.md)).

- **CORS, for the origins a project lists** (#41, [KI-03](docs/product/known-issues.md)): `APP_CORS_ALLOWED_ORIGINS` takes the web apps' origins, separated by commas and written as browsers send them (`https://app.example.com,http://localhost:3000`); the server does not start with `*`, or with an entry such as `https://app.example.com/`, that no browser sends. Unset, the default, there is no CORS, as before. A listed origin's preflights are answered before the access token is read, for REST and `/graphql`, and browsers may keep the answer an hour; its requests may send `Authorization`, `Content-Type`, `X-Request-Id` and the trace headers, and read `WWW-Authenticate`, `X-Request-Id` and `Content-Disposition`. Credentials are not allowed: the API reads no cookie. This turns on tower-http's `cors` feature. A project made from an earlier commit copies `cors_allowed_origins` and `Env::origins` from `shared/platform/src/config.rs`, the `cors` function, its two header lists and the `cors_allowed_origins` field from `server/src/app.rs`, with its `.option_layer(cors)` between the metrics and the timeout, and the field's value from `server/src/main.rs`.

### Changed

- **Instructions for agents, by folder** (#29, [ADR 0031](docs/adr/0031-instructions-per-folder.md)):
  - the root's AGENTS.md keeps what applies everywhere, and went from 32 KB, near the 32 KiB that Codex reads, to 16 KB;
  - nine folders have an AGENTS.md of their own: `modules/`, which holds the recipes for work in a module, `modules/identity/`, `modules/access/`, `modules/notifications/`, `server/`, `shared/`, `xtask/`, `docs/` and `.github/`. A CLAUDE.md beside each imports it, so that Claude Code loads it;
  - `cargo xtask architecture` checks that the files are paired, linked both ways, and fit in Codex's 32 KiB from the root down to any folder.

  A project that added to its AGENTS.md moves each addition to the file of the folder it is about.
- **Resources are named by URNs** (#27, [ADR 0029](docs/adr/0029-urn-resource-names.md)): `urn:<app>:<tenant>:<module>:<type>/<id>`, such as `urn:bento::orders:order/<id>`, where the name was `orders:order/<id>`:
  - the app is the project's name, which `cargo xtask rename` sets. The tenant is empty: it is there so that resources can belong to tenants later without names changing shape;
  - in a policy, `*` and `?` may stand in any part (`urn:bento::orders:*`, `urn:bento::*`), and a resource of another application, of a tenant, or of a module or type that does not exist is refused, wildcards included. Nothing after the first `*` is checked, since it may stand for anything: `urn:bento::*:ordr/*` is accepted, and matches nothing;
  - modules build the names with `kernel::urn`.

  A database that ran an earlier version of the stack holds built-in policies with the old names, and the server refuses to start on it: drop the `access` schema, and migrate again. No release has the old names, so only development and test databases are concerned. Dropping the schema deletes every policy, role and group that an admin made, every group's members, and every role and policy given to a user or a service account, `admin` included; migrating restores the built-in roles and policies alone, with their default attachments, even those an admin had detached. So before dropping it, export what was made (`GET /api/v1/policies`, `/roles`, `/groups`, and each group's members). After migrating:
  - put the policies again, each resource but `*` with `urn:bento::` in front, which keeps its meaning (`orders:order/*` becomes `urn:bento::orders:order/*`);
  - put the roles and groups again, with their policies and members;
  - give `admin` again, with `bento grant-role <email> admin`, and the other roles;
  - detach again any built-in policy that had been detached.

- **A migration is merged once it is on `main`** (#26, [ADR 0027](docs/adr/0027-merged-means-on-the-default-branch.md)): CI compares a pull request's migrations with where it left the default branch, as the check does locally, so a pull request stacked on another may still change the migrations that one adds. A migration that a lower pull request has brought onto the default branch since, squashed or rebased, counts as merged too: a copy that differs is refused. Such a stack is merged from the top down.

- **The minimum Rust version is 1.94.1** (#21), so the AWS SDK crates move to their newest releases, `aws-config` 1.13.4 and `aws-sdk-sqs` 1.123.0 ([ADR 0023](docs/adr/0023-minimum-rust-1-94-1.md)). CI's minimum-version job reads the version from `Cargo.toml`, and is named "Minimum Rust version", without the number. A project on a tracking toolchain, such as `stable`, gets a new enough compiler with `rustup update`. One pinned to 1.94.0, in `rust-toolchain.toml`, CI or a Dockerfile, changes the pin to 1.94.1 or later: `rustup update` leaves a pinned version as it is.

- **Rules 6 and 13 name their exceptions** (#32, [ADR 0033](docs/adr/0033-who-authorizes.md), [ADR 0034](docs/adr/0034-delivery-errors.md)): a use case asks its authorizer before it returns or changes anything, after a feature check and, when policies test the resource's facts, loading it; identity's flows that prove who the caller is, and use cases that only a bridge or the system calls, take no actor; and `EmailSender::send` returns `DeliveryError`, which never reaches a client. The code already did so: only the rules and docs changed.

- **Every error answers in problem details** (#40): a path that no route has answers 404 `request.unknown_route`, a method that the route does not take 405 `request.method_not_allowed`, with the `Allow` header axum sets, and a request that runs out of `APP_REQUEST_TIMEOUT_SECS` 503 `request.timeout`, each as `application/problem+json`, where their bodies were empty. The OAuth token endpoint's own errors keep OAuth's format; a wrong method there gets the 405 problem, as it is not a token request. `web::problem` builds such a response for what no `AppError` kind names. The timeout is now a middleware in `server/src/app.rs` rather than tower-http's `TimeoutLayer`, whose feature the workspace no longer turns on. A project made from an earlier commit copies `problem` from `shared/web/src/error.rs` (exported from `lib.rs`), and from `server/src/app.rs` the `fallback` and `method_not_allowed_fallback` calls, after every route, with `unknown_route`, `method_not_allowed` and `time_out`, which replaces `TimeoutLayer`. A client that read an empty body on these statuses now gets JSON; one that branches on the status needs no change.

### Fixed

- **The image's base** (#18): both stages are Debian 13, `rust:1-slim-trixie` and `gcr.io/distroless/cc-debian13:nonroot`, since distroless no longer updates its Debian 12 images ([KI-01](docs/product/known-issues.md)). A project made from an earlier commit changes the two `FROM` lines of its Dockerfile.

- **The example `AUTH_JWT_SECRET` is refused** (#19): the server does not start with the secret `.env.example` used to hold, since anyone could sign tokens with it, and `.env.example` now holds none ([KI-11](docs/product/known-issues.md)). The quick start writes a generated secret to `.env`. Projects copied from an earlier template must port the validation from [`JwtAccessTokens::new`](modules/identity/infrastructure/src/jwt.rs) to their JWT constructor so it rejects the published example at startup even if their configuration changes later. Replace the example with a generated secret wherever it is still configured.

- **Limits on `/graphql`** (#20) ([KI-10](docs/product/known-issues.md)):
  - it reads a JSON body of up to 2 MB, and a batch of up to 10 operations; past either it answers 413, and a body that is not a GraphQL request gets a 422, all as problem details, as over REST;
  - one HTTP request runs one field that checks a password or sends an email, whatever its aliases and batch, so a rate limit per request holds for GraphQL as it does for REST;
  - a client that batched more than 10 operations, or ran two such fields in one request, splits them. A refused field does not undo the fields before it in the same request: an email sent or a password changed stays so, even when the error hides their result, so check what happened before sending again, and send the refused field alone. Multipart GraphQL requests are no longer read: no field takes a file;
  - projects copied from an earlier template port it from four places: `shared/web/src/costly.rs` (the `Costly` guard and `CostlyCalls`, exported from `shared/web/src/lib.rs`); the `graphql` handler in `server/src/app.rs`, which reads the body with `web::Bytes`, refuses a batch over `MAX_BATCH`, and gives each request a fresh `CostlyCalls`; `server/src/graphql.rs`, for the limits; and `#[graphql(guard = "Costly")]` on every field that hashes or checks a password or sends an email, as in `modules/identity/api/src/graphql.rs`.

- **The server stops at start when it cannot store files** (#30) ([KI-21](docs/product/known-issues.md)): with `FILES_STORAGE=local`, `serve` and `work` write a file in `FILES_LOCAL_DIR` and remove it before they connect to anything, and stop with an error that says to mount a writable volume or keep files in S3. Before, a read-only container without a volume started, served, and failed each upload. `migrate`, `grant-role` and the policy commands store no files, and still run there, even where `FILES_LOCAL_DIR` is missing and cannot be made. A project made from an earlier commit copies `LocalBlobStore::new` and `LocalBlobStore::check_writable` from `modules/files/infrastructure/src/local.rs`: `new` now creates nothing, and returns the store rather than a `Result`, so a `new` that creates the directory or writes a file in it goes. It also copies `blob_store`, `check_file_storage` and its call at the start of `run` from `server/src/main.rs`.

- **Sent emails keep no link** (#32) ([KI-04](docs/product/known-issues.md)): the outbox empties an email's body once it is sent or given up on, so only an email still waiting to go holds its link. A project made from an earlier commit copies `Message::forget_contents`, with its calls in `record_delivery` and `record_failure` (`modules/notifications/domain/src/notification.rs`), and `Email::forget_body` (`email.rs`); and in `PgNotificationRepository::update`, `body = $9` with `.bind(email.body())` as the ninth binding. A worker of an earlier build still keeps the body of what it sends, so once no earlier build runs, the project empties the bodies already kept with `UPDATE notifications.notifications SET body = '' WHERE status <> 'pending'`, and again after any rollback to one.

- **The `log` mail transport logs no body** (#32) ([KI-12](docs/product/known-issues.md)): it logs each email's recipient and subject, where it logged the whole email, links included. Read links in development through Mailpit. A project made from an earlier commit removes `body = email.body()` from `LogEmailSender` in `modules/notifications/infrastructure/src/senders.rs`.

- **One unreadable outbox row no longer stops email** (#32): the outbox claims only email rows, and marks a row it cannot read failed, with the field in `last_error`, where one such row failed every batch and kept the rest leased until it ended. Each failed delivery is logged, at WARN while it will be retried and at ERROR once given up, naming the notification but not the reason, which can repeat the address. The run's summary is now `notification delivery run`. A project made from an earlier commit copies `claim_due` in `modules/notifications/infrastructure/src/postgres.rs` and the logging in `modules/notifications/application/src/deliver_due.rs`, and renames the event in its alerts.

- **SMTP opens a connection for each email** (#32): lettre's `pool` feature is off, so an email whose send ran out of time can no longer leave its connection, with a reply still due, to the next email. A project made from an earlier commit removes `"pool"` from lettre's features in the root `Cargo.toml`.

- **Text with control characters is refused** (#32): an email address, a user's name, an email's subject, and the description of a role, policy, group or service account answer 422 with their module's code (`users.invalid_email`, `users.invalid_name`, `access.invalid_description`, `identity.invalid_description`) where a NUL made Postgres fail with 500. Descriptions keep line breaks and tabs. An email address also refuses `<>"(),;:[]\`, so that no sender reads it as a display name, a comment, a route or a list, and SMTP sends to the bare address. Emails greet "Hello" rather than the name given at sign-up, which anyone can choose for a stranger's address. A project made from an earlier commit copies the parsers in `modules/users/domain/src/email.rs` and `name.rs`, `modules/notifications/domain/src/email.rs`, `check_description` in `modules/access/domain/src/policy.rs` and `ServiceAccount::create`, the recipient in `SmtpEmailSender::send`, and the greetings in `modules/identity/infrastructure/src/mailer.rs`. Before it deploys, it looks for stored rows that no longer parse, which the users adapter would report as corrupt: `SELECT id FROM users.users WHERE name ~ '[[:cntrl:]]' OR email ~ '[<>"(),;:\[\]\\[:cntrl:]]'`.

- **The orders routes refuse fields they do not know** (#32): `POST /api/v1/orders` with a `customerId`, which it ignored before placing the order for the caller, and `GET /api/v1/orders` with a misspelt filter such as `customer_id`, which listed the caller's own orders, now answer 422 `request.invalid_body` and `request.invalid_query`, as GraphQL already refused them. A project made from an earlier commit adds `deny_unknown_fields` to `PlaceOrderRequest` in `modules/orders/api/src/dto.rs` and `ListOrdersParams` in `rest.rs`, and to the request types of its own modules where a stale field could act for the caller.

- **A proxy's address with a port is read** (#32): with `APP_CLIENT_IP_HEADER` set, an entry such as `203.0.113.7:51234` or `[2001:db8::1]:51234` gives `request:SourceIp`, where it left it unset and policies that test it refused the caller. A header with no address logs a WARN, without its value. A project made from an earlier commit copies `source_ip` and `parse_address` in `server/src/auth.rs`.

- **A sign-in that a password reset overtakes is ended** (#32): sign-in reads the credential again once it has begun the session, and revokes the session and answers `identity.invalid_credentials` when a reset changed the password meanwhile, as sign-up already did. A project made from an earlier commit copies the end of `SignIn::execute` in `modules/identity/application/src/sign_in.rs`.

- **A session's lifetime is at most ten years** (#32): `AUTH_REFRESH_TOKEN_TTL_SECS` above 315360000 stops the server at start, where a value meant as "never" passed startup and made every sign-in panic. A project made from an earlier commit copies `MAX_REFRESH_TOKEN_TTL` in `modules/identity/application/src/sessions.rs` and `refresh_token_ttl` in `server/src/modules.rs`.

- **`bento migrate` needs no `AUTH_JWT_SECRET`** (#32): a migration job needs only the database. The other commands still stop without the secret, now when they wire the modules. A project made from an earlier commit makes `BuiltinAuthConfig::jwt_secret` an `Option` in `shared/platform/src/config.rs`, and requires it in `Settings::from_config` in `server/src/modules.rs`.

- **A refused access token is reported over GraphQL too** (#32): every response to a request whose token was refused carries `WWW-Authenticate: Bearer error="invalid_token"`, GraphQL's 200 included, so a client can tell a refused token from none. A project made from an earlier commit drops the 401 condition in `resolve_actor` in `server/src/auth.rs`.

- **An older build no longer undoes a newer one's built-ins** (#32, [ADR 0032](docs/adr/0032-retire-built-ins-by-name.md)) ([KI-14](docs/product/known-issues.md)): a build retires only the built-in policies listed in `RETIRED_BUILT_IN_POLICIES` (`server/src/modules.rs`) and the roles in `RETIRED_ROLES`, and leaves the built-ins it does not know as they are, with a WARN. Before, an older build that started during a rollout or after a rollback deleted the newer built-in policies with their attachments, and demoted the newer roles, after which the newer build refused to start. A new built-in role is created with its built-in policies in one transaction, two modules cannot ship a policy with the same name, and startup warns about stored policies that the catalog no longer accepts. A project made from an earlier commit copies `modules/access/application/src/install_built_ins.rs`, `Catalog::retiring` and the name check in `Catalog::new` (`modules/access/domain/src/catalog.rs`), `RoleRepository::install` with both adapters and its contract check, `RETIRED_ROLES`, and `RETIRED_BUILT_IN_POLICIES` with the warnings in `server/src/modules.rs`; and it lists there the built-in policies it removed since it was made, or they stay installed.

- **Policy documents and names that could never work are refused** (#32): an IPv4-mapped range such as `::ffff:10.0.0.0/104` is read as the IPv4 range it maps, where it never matched an IPv4 caller; `${principal:Role}` and `${principal:Group}`, which hold lists, are refused as variables (422 `access.invalid_policy`); and a policy name made only of dots, which no REST route can reach, is refused (422 `access.invalid_policy_name`), in the domain and by a new `CHECK` on `access.policies`, added `NOT VALID` for a later migration to validate. A project made from an earlier commit copies `Cidr` in `modules/access/domain/src/condition.rs`, the variable check in `Catalog::validate_statement`, `PolicyName::parse`, and the migration `20261205203810_policy_names_not_only_dots.sql`. Before it deploys, it renames any stored policy named only with dots.

- **The image has no OpenSSL** (#33, [ADR 0035](docs/adr/0035-image-without-openssl.md)): it runs on `gcr.io/distroless/base-nossl-debian13:nonroot`, with libgcc copied from the build stage, in place of `cc-debian13`. bento speaks TLS with rustls and never used OpenSSL. `cc-debian13` carried `libssl3t64` 3.5.9, whose high vulnerabilities Debian fixed in 3.5.10, so every image build failed its scan until distroless published a new image. A project made from an earlier commit copies the `Dockerfile`, and the step "Start the binary" of `.github/workflows/ci.yml` and `release.yml`, which fails an image whose binary cannot find a library; if it added a crate that links OpenSSL or libstdc++, it copies that library into the image the same way, or stays on `cc`.

- **`MAIL_TRANSPORT=log` warns at start** (#46) ([KI-12](docs/product/known-issues.md)): each start that uses it logs one WARN, exported like any other, that no email is sent and that the transport is for development, so that a deployment that chose it by mistake shows it. Nothing refuses it: `log` stays an explicit choice, and there is no development or production setting to tell them apart. Before, only each email's INFO, which is never exported, said so. A project made from an earlier commit copies the `MailTransport::Log` arm of `email_sender` in `server/src/main.rs`.
- **Old rows are deleted after a retention period** (#37, [ADR 0039](docs/adr/0039-delete-rows-past-their-retention-period.md)) ([KI-05](docs/product/known-issues.md)): a sweeper, one of the background workers, runs as each instance starts and every hour, and each module deletes its own rows, up to 1000 a statement, skipping those another instance holds. Refresh and email-link tokens go 30 days after they expired, used or not (`AUTH_TOKEN_RETENTION_DAYS`); client secrets 30 days after they expired or were revoked (the same setting); sent and failed emails, with their addresses, 30 days after their last try (`MAIL_RETENTION_DAYS`); and dead jobs 90 days after they died, unless an admin acted first (`JOBS_DEAD_RETENTION_DAYS`). Each takes whole days from 1 to 3650, and anything else stops the server at start. It logs how many rows it deleted, including counts from identity stores that succeeded before a later store failed, and never what the rows held. On shutdown it finishes the current batch and starts no more; a sweeper started after shutdown is already set exits immediately. A pending email is never deleted. A reused refresh token, or a sign-out with an old one, now ends its session only until that token's row is deleted, 60 days after it was issued by default; after that it is refused as unknown. Revoking a client secret that was deleted answers 404 `identity.unknown_client_secret`, where a second revocation answered 204. A project made from an earlier commit:
  - copies the port methods and both adapters of each, with their contract checks: `delete_expired` on `RefreshTokenRepository` and `OneTimeTokenRepository` and `delete_stopped` on `ClientSecretRepository` (`modules/identity/domain/src/ports.rs`, `ClientSecret::works_until`), `delete_settled` on `NotificationRepository` (`Notification::settled_by`), and `delete_died_before` on `DeadJobRepository`; and adds them to any adapter of its own;
  - copies the use cases `DeleteExpiredTokens` (`modules/identity/application/src/delete_expired_tokens.rs`, `SessionSettings::token_retention`, `IdentityUseCases::delete_expired_tokens`), `DeleteOldNotifications` (`modules/notifications/application/src/delete_old.rs`, and the retention that `NotificationsUseCases::new` takes) and `DeleteOldDeadJobs` (`modules/jobs/application/src/delete_old_dead_jobs.rs`, and the retention that `JobsUseCases::new` takes);
  - copies `server/src/retention.rs`, its exports in `server/src/lib.rs`, its line in `start_workers` (`server/src/main.rs`), the retention fields of `Settings` (`server/src/modules.rs`), and the three settings with `Env::days` in `shared/platform/src/config.rs`;
  - copies the migrations `20261205233900_index_refresh_tokens_by_expiry.sql`, `20261205233901_index_one_time_tokens_by_expiry.sql` and `20261205233902_index_settled_notifications.sql`, which build their indexes concurrently, and runs them before the new release;
  - sets the three periods where it must keep rows longer, before it deploys: the first sweep deletes, in batches, everything older.

- **A provider's token must say that its address is confirmed** (#38, [ADR 0043](docs/adr/0043-only-confirmed-provider-addresses.md)) ([KI-13](docs/product/known-issues.md)): with `AUTH_PROVIDER=oidc`, a new user's token without the email verified claim is refused with `identity.email_unverified` (403), as one that says `false` already was, where it counted as confirmed. Where a provider let someone put an address that is not theirs in their token, they got a user with it, and `bento grant-role` finds users by address. A claim that is neither a boolean nor the string `true` or `false`, in any case, is refused too, whatever the setting below; `null` counts as no claim. The server logs a WARN, naming the issuer, for each token it refuses for want of the claim. `AUTH_OIDC_EMAIL_ALWAYS_VERIFIED=true` says the provider confirms every address it sends, and lets a token without the claim, or with `null`, through again. Users already linked to their identity are not affected: the check runs when a user is made.

  **Required action** for a deployment that relied on the old behaviour, whose provider leaves the claim out, such as Entra ID: its new users are refused until it does one of these ([guide](docs/guides/use-an-identity-provider.md#providers)):
  - has the provider send a claim that says whether the address is confirmed, and names it with `AUTH_OIDC_EMAIL_VERIFIED_CLAIM`;
  - or, only where the provider's own documentation says it confirms every address it sends, sets `AUTH_OIDC_EMAIL_ALWAYS_VERIFIED=true`.

  **Account audit** for any deployment that used the old OIDC behaviour: review all accounts linked through affected providers under the old behaviour and confirm that each stored address belongs to the linked user. Earlier releases could accept a missing, `null`, or unreadable verification claim. Historical claims are not stored, so operators cannot use them to narrow the audit, and existing links bypass the new confirmation check. Audit once all earlier instances have stopped, and repeat after any rollback to an earlier release.

  A project made from an earlier commit:
  - Copies `ProviderSettings` and the `ProviderSignIn` changes in `modules/identity/application/src/provider.rs`: add the `settings: ProviderSettings` field, have `ProviderSignIn::new(ports, settings)` accept and store it, and copy the confirmation check in `first_call`. Pass the settings through `IdentityUseCases::with_provider` and `Authenticate::with_provider` to the constructor, and copy the `pub use provider::ProviderSettings;` re-export in `modules/identity/application/src/lib.rs`.
  - Copies the claim parsing in `OidcTokens::read` (`modules/identity/infrastructure/src/oidc.rs`), the `email_always_verified` field in `OidcConfig`, and the line that reads it in `Config::from_lookup`: `email_always_verified: env.flag("AUTH_OIDC_EMAIL_ALWAYS_VERIFIED")?` (`shared/platform/src/config.rs`), without which the setting is ignored.
  - Changes `Authentication::Provider` to the struct variant `{ tokens, sign_in }` in `server/src/modules.rs`. Copy the construction in `Settings::from_config` and replace the tuple construction in `Settings::with_provider` with `with_provider_trusted`, which constructs the struct variant. Match the struct variant in `Modules::wire` and pass `sign_in` to `IdentityUseCases::with_provider`.
  - Adds `ProviderHarness::with_settings` in `modules/identity/application/src/testing.rs`, which passes its settings to `IdentityUseCases::with_provider`, and has `ProviderHarness::new` call it with `ProviderSettings::default()`.

### Required action

None: this is the first release. To start a project, create a repository from the template and follow the [new project guide](docs/guides/new-project.md).

### Known issues

| Issue | Affected | Workaround | Tracking |
|---|---|---|---|
| Nothing limits how often a caller may sign in, sign up or ask for an email | Projects that expose the API | Limit requests per address in a gateway or proxy | [KI-02](docs/product/known-issues.md) |

The full list is in [known issues](docs/product/known-issues.md).

### Security

No security advisory has been published.
