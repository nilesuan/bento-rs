# Upgrade a project to a newer Bento

What each release of Bento asks of a project that takes it as packages, the newest release first. It is for the person who upgrades a project, and for an agent that does it for them. Each release has it in its package `bento-framework`.

**`cargo bento update` does the work.** Run it in the project, once everything there is committed. It goes to the newest release that one deploy can take the project to. It raises Bento's packages, makes the changes that a program can make, brings what is new into the files that `cargo bento new` wrote and into the packages that the project took over, and prints the sections below of the releases that it passes. It commits nothing. Read what it changed, settle the conflicts that it left, do what the sections say, run the checks, and commit all of it together. It also finishes an upgrade that something else began, such as `cargo update` or Dependabot: until then, the project's checks fail wherever that upgrade asks for something.

**How to read a section.** It names the oldest release that one deploy takes a project here from. Then it says that there is nothing to do, or has a heading for each thing that the release asks of a project: how likely that is to matter, what to search the project for, and what to do with what you find. Where the search finds nothing, there is nothing to do for it. Do the sections in turn, the oldest first.

**By hand,** an upgrade takes these steps:

1. Read `release` under `[workspace.metadata.bento]` in the root `Cargo.toml`: the project's files are of that release. What the sections after it ask is yours to do, up to the release that you go to.
2. In the root `Cargo.toml`, give every package of Bento's the tag of the release that you go to. Where Bento's own `Cargo.toml` has an incompatible version of a crate that the project uses too, such as axum, raise that one with them.
3. Do what each of those sections asks. Then compare the files that `cargo bento new` wrote with those of a new project made from that release, and take what is new.
4. If the project took a package over, bring what changed in it between the two tags into the copy, and give the copy the version of the release.
5. Write that release as `release` under `[workspace.metadata.bento]`, run the checks, and commit all of it together.

**A release may be more than one deploy away.** While a deploy runs, the old release and the new one work on one database, which the new one has migrated already, and a migration may take away what a much older release still reads. So go to the newest release whose section names yours, or an older one, deploy it everywhere, and go on from there. `cargo bento update` stops at that release too, and in the project's CI `cargo xtask migrations` refuses to go further.

**An advisory may name the releases on the way.** Only the newest release gets a security fix. So a project that is some deploys behind passes releases that the advisory still names, and `cargo deny` fails on each. Add the advisory to `ignore`, under `[advisories]` in the project's `deny.toml`, with the release that fixes it as the reason and a day by which you will be there. Take it out with the upgrade to that release:

```toml
ignore = [
    { id = "RUSTSEC-2027-0001", reason = "fixed in Bento 0.7.1, one deploy further", expiry = "2027-02-01" },
]
```

**While Bento is not on crates.io,** Cargo takes it from its repository, by the tag of a release. It never moves a tag, so `cargo update` brings no release of Bento, not even a fix. And no advisory reaches a project: `cargo deny` and Dependabot match one only to packages from crates.io. Watch the [releases](https://github.com/nilesuan/bento-rs/releases) and the [security advisories](https://github.com/nilesuan/bento-rs/security/advisories) of the repository instead.

## Unreleased

One deploy takes a project here from 0.5.0 or later.

### Ask people for a password that is hard to guess

- **Likely to matter:** to a project whose people sign in with a password, and hardly to one behind an identity provider. A new password now has 15 to 128 characters, not 12, and is refused if many people use it, if it follows a pattern, such as a row of keys, and if it is made of the person's address or name, of the program's name, or of the address of the web app. Whoever has a password that would be refused now still signs in with it. The link of a reset works on after a refusal, for 10 tries in 15 minutes by default (`AUTH_LIMIT_PASSWORD_CHANGE_PER_USER`): then the answer is 429 `identity.too_many_attempts`.
- **Search for:** `weak_password`, and a least length of 12, in the web app and in every other client that signs people up, resets a password or changes one; `SEED_PASSWORD` wherever it is set; and `"password"` in `server/tests/`, for tests that sign up with a password of their own.
- **Do:** have each form ask for 15 characters, suggest a few words that have nothing to do with each other, and show the answer's `detail` where its `code` is `identity.weak_password`: it says why, and what to choose instead. Give `SEED_PASSWORD` and the tests a password that passes, such as `testing::PASSWORD`.

### Give the server's database role its rights on two new tables

- **Likely to matter:** to a deployment without a cache server, whose instances connect as a database role that does not own the tables, and where the default privileges are not set. Without `CACHE_URL` or `IDENTITY_CACHE_URL`, the list of signed-out tokens and the counts of wrong passwords now live in `identity.revoked_tokens` and `identity.attempt_counts`, so that every instance shares them. `serve` and `work` stop as they start where their role may not read and write both.
- **Search for:** nothing in the project, but for each database that it is deployed to: once `migrate` has run, the query under "Check each database" in [two database roles](https://github.com/nilesuan/bento-rs/blob/main/docs/product/build-and-deployment.md#two-database-roles) lists what the role lacks.
- **Do:** run `GRANT SELECT, INSERT, UPDATE, DELETE ON identity.revoked_tokens, identity.attempt_counts TO <role>;` as the role that runs the migrations, between `migrate` and the rollout. The same page has the default privileges, which spare you that from then on.

### Give the server's database role its rights on a table of access's

- **Likely to matter:** to a deployment whose instances connect as a database role that does not own the tables, and where the default privileges are not set. Access has a new table, `access.role_policies_taken_off`, which it reads with each request.
- **Search for:** nothing in the project, but for each database that it is deployed to: once `migrate` has run, the query under "Check each database" in [two database roles](https://github.com/nilesuan/bento-rs/blob/main/docs/product/build-and-deployment.md#two-database-roles) lists what the role lacks.
- **Do:** run `GRANT SELECT, INSERT, UPDATE, DELETE ON access.role_policies_taken_off TO <role>;` as the role that runs the migrations, between `migrate` and the rollout.

### Do without the cache server, if you ran one only for sign-outs

- **Likely to matter:** to a project that set `CACHE_URL` only because it runs more than one instance. Sign-outs and the limits on wrong passwords now hold on all of them with Postgres alone. A cache server still counts the limits on requests, `APP_RATE_LIMIT_*`, for all of them, and keeps the modules' caches.
- **Search for:** `CACHE_URL` in the deployment's settings.
- **Do:** nothing, to keep it: with a cache server, nothing changes. To take it away, follow "Moving the list from a cache server to Postgres" in [run the image](https://github.com/nilesuan/bento-rs/blob/main/docs/guides/run-the-image.md#3-run-it-in-kubernetes): it stops every instance first.

### Look for 503s where you looked for 500s of a busy database

- **Likely to matter:** to a deployment that learns from an `ERROR` in its log, from Sentry or from the status 500 that its database is too busy, or gone. Such a request now gets 503 `request.server_busy`, where it got 500 `internal`. The log has one `WARN` for all of them every 5 seconds at most, "the server was too busy for a request, …", and Sentry has nothing. It matters too where something in front of the server sends any request again by itself after a 503, as Istio does by default [before 1.24](https://istio.io/latest/news/releases/1.24.x/announcing-1.24/change-notes): what a request saved before it met the busy database may then be saved twice.
- **Search for:** nothing in the project, but in the deployment: alerts on `ERROR`s, on new issues in Sentry, on the status 500 alone, or on `internal` as the `error.type` of a GraphQL operation; and what its proxy, its service mesh and its clients send again by themselves.
- **Do:** alert on `/health/ready`, or on the share of 5xx in `http.server.request.duration`, and add `request.server_busy` to what an alert on `api.graphql.operation.duration` looks for. Have a proxy send only a `GET` again after a 503.

### Let the role behind a connection pooler limit waits for locks

- **Likely to matter:** to a deployment behind PgBouncer in transaction mode, or RDS Proxy. A statement now waits 2 seconds at most for a lock that another transaction holds, so that while somebody locks one table, only the requests that need it fail. Each connection to Postgres asks for that as it opens. Through such a pooler none can, so there everything is as before, and each command warns as it starts.
- **Search for:** nothing in the project, but `pool_mode = transaction` in PgBouncer's settings, or the address of an RDS Proxy in a database URL.
- **Do:** run `ALTER ROLE <role> SET lock_timeout = '2s';` for the role that the server connects as, then `RECONNECT;` on PgBouncer's console. Where `migrate` connects as the same role, give `migrate`'s own URL `options=-c%20lock_timeout%3D0`, as [the guide](https://github.com/nilesuan/bento-rs/blob/main/docs/guides/run-the-image.md#5-put-a-connection-pooler-in-front-of-postgres) says.

### Say so where a statement of your own may wait longer than 2 seconds

- **Likely to matter:** seldom: to a project with a statement that waits for a lock which another transaction rightly holds for longer than 2 seconds, such as while that one calls another service. After 2 seconds, Postgres now ends the wait with `canceling statement due to lock timeout`, and the request fails with 503 `request.server_busy`.
- **Search for:** `FOR UPDATE`, `FOR NO KEY UPDATE`, `FOR SHARE`, `FOR KEY SHARE`, `pg_advisory_lock`, `pg_advisory_xact_lock` and `LOCK TABLE`, in `modules/*/infrastructure/src/` and `server/src/`. A plain `UPDATE` or `DELETE` waits too, for another transaction that has changed the same row, and an `INSERT` for one that has inserted the same key.
- **Do:** nothing where that other transaction is short, as nearly all are. Otherwise, have the one that waits say for how long it may: `self.db.writer().begin_with("BEGIN; SET LOCAL lock_timeout = '1min'")` in place of `begin()`. `ALTER ROLE <role> SET lock_timeout = 0;` turns the limit off for the whole deployment.

### Say which hosts an `App` of your own answers for

- **Likely to matter:** hardly. `App` has a new field, `allowed_hosts`, so a project whose own code or tests build one does not compile without it. Nothing that `cargo bento new` writes builds one, and `testing::TestApp` builds its own.
- **Search for:** `App {` in the project's Rust files, where the `App` is `framework`'s.
- **Do:** add `allowed_hosts: Vec::new(),`. It then answers for any host, as before. What `serve` builds takes the hosts from `APP_ALLOWED_HOSTS`, and answers for any while that is unset.

### Say whether a provider's token may come in, where you read it yourself

- **Likely to matter:** hardly: to a project that implements identity's port `ExternalTokens` itself, or whose own code or tests build an `OidcSettings` or an `OidcConfig`. Each has a new field, `required_claim`, for the claim that `AUTH_OIDC_REQUIRED_CLAIM` may ask of an identity provider's tokens.
- **Search for:** `ExternalClaims {`, `OidcSettings {` and `OidcConfig {`.
- **Do:** add `required_claim: Ok(())` to the first, and `required_claim: None` to the others. Everyone with a good token then comes in, as before, and **whatever the setting says**. Where it should count, put the claim and the value of `OidcConfig::required_claim`, which `Config` reads from it, into the `OidcSettings`. Code that reads the tokens itself makes an `identity_domain::RequiredClaim` of the two, and puts into the `ExternalClaims` what its `check` says of the texts in the token's claim.

### Put each value in `.env` in quotes, and on one line

- **Likely to matter:** to whoever runs the project with a `.env` in which a value holds a space, a quote or a backslash and is not in quotes, or has several lines, or is followed by two spaces and a comment with an apostrophe. Bento could not read such a line, or took the lines after it for a part of the value, and said nothing, so that those lines, often all of them, counted as unset. Now it reads each line by itself, and every command stops at one that it cannot read, and names the file and the line. It stops too at a `.env` that is there and that it may not read, such as one of root's that systemd reads as its `EnvironmentFile`.
- **Search for:** nothing in the repository, since git ignores `.env`. `cargo run -p server -- routes` says whether yours can be read.
- **Do:** put the value in quotes, as in `APP_ALLOWED_HOSTS='localhost, 127.0.0.1'`, a line break in it as `\n` between double quotes, and a comment on a line of its own. Then look at the lines after it, which count from now on. The `.env` is the one in the directory that the program starts in, or else the nearest above it. Where that belongs to something else, an empty `.env` in the project keeps Bento from reading it. Where systemd reads it, give it another name.

### Start one command at a time where `.env` is a named pipe

- **Likely to matter:** to whoever has a secret manager that puts a `.env` there as a named pipe, as 1Password does. Bento passed over it and said nothing, so what it gives counted as unset. Now each command waits until something has written to it, and after a second says so. Where it gives nothing, the command stops.
- **Search for:** nothing in the repository. Where `ls -l .env` shows a line that begins with `p`, yours is one.
- **Do:** start one command at a time: of two that read the pipe at the same moment, one gets nothing, and stops. Where nothing can write to it, as in a container that the secret manager does not reach, hide it with `docker run -v /dev/null:/app/.env`, with the project's directory there in place of `/app`.

### Write each setting in UTF-8

- **Likely to matter:** hardly: to whoever gives a setting a value with a letter such as `ü` in another encoding, such as Latin-1. Bento took it for unset, and said nothing. Now every command that reads it stops, and names the variable.
- **Search for:** letters outside ASCII in the deployment's settings.
- **Do:** write them in UTF-8.

### Say of each type of resource whose it is

- **Likely to matter:** to every project with a module of its own, which does not compile until then. `MODULE_ACCESS.resource_types` held names, and now holds `kernel::ResourceType`, which says whose such things are in a deployment with [tenants](https://github.com/nilesuan/bento-rs/blob/main/docs/architecture.md#tenants).
- **Search for:** `resource_types:`, in `modules/*/domain/src/authorization.rs`.
- **Do:** write `ResourceType::new("invoice")` in place of `"invoice"`, and take `ResourceType` from `kernel`. Such a thing is then one tenant's, which is right for what an organization or its people have. Add `.of_the_deployment()` to a type that no tenant has any of, such as a price list that all of them read, and `.of_both()` to one that the deployment has as well as each tenant. Nothing else changes while there are no tenants.

### Give your own adapters of two ports their new method

- **Likely to matter:** hardly: to a project that took over the package `identity-infrastructure` or `identity-application`, or that implements `RevokedTokens` or `AttemptLimiter` itself, as for a test.
- **Search for:** `impl RevokedTokens for`, `impl AttemptLimiter for` and `DeletedTokens {`.
- **Do:** add `delete_expired` to the first and `delete_ended` to the second. Each deletes up to `limit` entries that are over, and returns how many; one that keeps nothing past its time returns `Ok(0)`. `DeletedTokens` has two more fields, `revocations` and `attempt_counts`.

### Refuse in `decide`, if you wrote an `Authorizer` of your own

- **Likely to matter:** hardly: only to a project that wrote an `Authorizer` of its own, or wrapped Bento's in one, and refuses somebody in its `authorize` or `authorize_each`. Bento's lists now ask with [`authorize_first`](https://github.com/nilesuan/bento-rs/blob/main/docs/adr/0234-read-the-callers-policies-once-for-a-list.md), which reads the caller's policies once for the list and for what is on its page, and goes through neither. What `decide` refuses, a list refuses as before.
- **Search for:** `impl Authorizer for`, and in it `fn authorize`.
- **Do:** move what it refuses into its `decide`. Leave out `decider_for`, whose default asks `decide` each time; hand on another's only where yours allows whatever that one does.

### Name what makes a row of each list

- **Likely to matter:** to a project with modules of its own. A new test asks for each of their lists, over REST and GraphQL, on Postgres with 2 rows and again with 20. It fails where that takes more queries, since a list that asks the database again for each of its rows is slow for whoever has many. The upgrade brings the test, in `server/tests/api/queries.rs`, and `server/queries.txt`, which says how many queries each list makes. Both know the example's list at most, so until the project adds its own, the test `every_list_has_a_row` fails.
- **Search for:** what `cargo test -p server --test api every_list_has_a_row` names.
- **Do:** give each list its row in `LISTS`, in `server/tests/api/queries.rs`: the route, the field, and the requests that make one row of it, such as `list("GET /api/v1/invoices", "invoices").rows(&[("POST /api/v1/invoices", Some(r#"{ "name": "Invoice <n>" }"#))])`. Then set `DATABASE_URL`, as for the other tests on Postgres, run `UPDATE_SNAPSHOTS=1 cargo test -p server --test api -- --ignored queries`, and commit `server/queries.txt`. Where that prints that a list asks again for each of its rows, have it load what they all need in one query, such as with `WHERE id = ANY($1)`. [Bento's guide to testing](https://github.com/nilesuan/bento-rs/blob/main/docs/testing.md#writing-tests) says what else a row may hold.

### Ask a module's database for its pool where a function takes one

- **Likely to matter:** hardly. `Database::writer()` and `reader()` gave sqlx's `&PgPool`, and now give `platform::database::Connections`, which know for which [tenant](https://github.com/nilesuan/bento-rs/blob/main/docs/architecture.md#tenants) the task works. They take the calls that the pool takes, such as `.fetch_all(self.db.reader())` and `self.db.writer().begin()`, so an adapter that `cargo xtask new-module` wrote compiles as it is. One that hands them to a function of its own that takes a `&PgPool`, or holds a connection for several statements, does not.
- **Search for:** `PgPool`, `PoolConnection` and `.acquire()`, in `modules/*/infrastructure/src/` and `server/src/`.
- **Do:** have such a function take `platform::database::Connections<'_>` in place of `&PgPool`. Where it is about connections and not about rows, such as one that runs a migration, give it `self.db.writer().pool()`. `acquire()` gives a `platform::database::Held`, which stands for the connection as sqlx's did, `&mut *held`: call `held.done().await?` after the last statement. What a struct kept of `writer()` or `reader()`, it asks for anew for each statement.

### Narrow a list by a caller's text with `push_equals`

- **Likely to matter:** to a project whose own list takes a filter that is any text, as `GET /api/v1/jobs/dead?kind=…` does. Postgres holds no NUL in a text, and refuses a query that binds one, so `%00` in such a filter answers 500. A text that a type of the domain has checked, such as a name, holds none.
- **Search for:** `push_bind(` and `.bind(` in `modules/*/infrastructure/src/`, where what is bound is a text as the request had it.
- **Do:** write `push_equals(&mut query, "status", status)`, from `platform::database`, in place of `query.push("status = ").push_bind(status)`. A test for the port's contract: the list is empty for a filter of `"\0"`.

### Send an object where a route takes one

- **Likely to matter:** hardly. `web::Json` also read a JSON array where the body, or something in it, is an object, with the values in the order of the fields. It refuses one now, with 422 `request.invalid_body`, but for an enum with `#[serde(tag = "…")]` or `#[serde(untagged)]` and what is flattened, which it reads as before. The OpenAPI document never allowed it.
- **Search for:** nothing in the project, but a client, or a test, that sends such an array.
- **Do:** send the object.

### Refuse a change that breaks a GraphQL client

- **Likely to matter:** to a project whose clients use GraphQL. Nothing fails without this, and GraphQL is off in a project until something turns it on.
- **Search for:** `graphql = true` in `app.toml`, and `APP_GRAPHQL=true` where a deployment gets its settings.
- **Do:** in `.github/workflows/ci.yml`, after each `cargo --locked xtask migrations --base <ref>`, add `cargo --locked xtask graphql-compatibility --base <ref>`, with the same `<ref>`. It compares `server/schema.graphql` with what it was there, and fails on a change that breaks a client, unless `server/graphql-breaking.md` declares it. It prints the line to declare it with.

## 0.5.0

One deploy takes a project here from 0.4.0 or later.

This is the first release that a project can take as packages. A project that is a copy of Bento's repository moves to them once: make a new project with `cargo bento new`, and move the modules of your own there.

### Encrypt and sign what the database holds already

- **Likely to matter:** to a project whose database holds accounts from before 0.5.0: one made from a commit of `main` before that was out, or one that was a copy of Bento's repository and keeps its database. One made from 0.5.0 has nothing to do. Only what the server encrypted or signed itself counts from now on, everyone's address and name included, and it does not start on a database that holds anything else: it says that a column "has values that are not encrypted", or that a table "has rows that are not signed".
- **Search for:** nothing in the project, but for each database that its server has run on: the one that `docker compose` starts on your machine, and any that you deployed to.
- **Do:** set `APP_ENCRYPTION_KEY`, if it is not set yet, to what `openssl rand -base64 48` prints. Where the data may go, `docker compose down --volumes` leaves you an empty database. Otherwise set `APP_ENCRYPTION=both` in the environment, and start the server with it. See with `cargo run -p server -- admins` that nobody is an admin who should not be, since the next command signs what is there. Run `cargo run -p server -- keys rotate --all`, also with that setting, and then start the server without it. [Bento's guide](https://github.com/nilesuan/bento-rs/blob/main/docs/guides/encrypt-sensitive-data.md#2-bring-a-database-that-was-used-without-encryption) says how to do that while an older version still runs.

### Let no crate bring the library ring

- **Likely to matter:** to a project that was made from a commit of `main` before 0.5.0 was out, and to one whose own crates bring ring, as sqlx's feature `tls-rustls` and lettre's `tokio1-rustls-tls` do. The program now asks Postgres first for a key exchange that no quantum computer is known to undo, and ring has none. So `cargo deny` refuses ring from now on. And as soon as one crate has sqlx use it, every connection to Postgres does, which the test `postgres_is_asked_first_for_a_post_quantum_key_exchange` refuses.
- **Search for:** what `cargo tree --target all --invert ring` prints. No crate brings ring if there is "nothing to print".
- **Do:** see which crate asks for it with `cargo tree --target all --edges features --invert rustls`, right under `rustls feature "ring"`, and have it use aws-lc-rs instead. For sqlx, `tls-rustls-ring-native-roots` becomes `tls-rustls-aws-lc-rs-native-roots`, which trusts the same authorities, and `tls-rustls`, `tls-rustls-ring` and `tls-rustls-ring-webpki` become `tls-rustls-aws-lc-rs`. `cargo bento update` has done that in the root `Cargo.toml`, unless you had changed the entry. For lettre, `tokio1-rustls-tls` becomes `aws-lc-rs`, `tokio1-rustls` and `webpki-roots`. A crate that cannot do without ring may keep it: the comment in `deny.toml` says what to name there. [Bento's guide](https://github.com/nilesuan/bento-rs/blob/main/docs/guides/run-the-image.md#2-run-it-with-docker) says what the database needs.

### Give no command a word that it does not take

- **Likely to matter:** hardly. `serve` and `work` passed over whatever followed them, such as `--port 9000`, and `grant-role`, `attach-policy` and `detach-policy` over a third word. Each refuses it now, so a deployment that starts the program with such a word does not start.
- **Search for:** `serve`, `work` and those three, wherever the program is started: a container's `command` or `args`, a service file, a script.
- **Do:** take out what follows `serve` or `work`, and the third word of the others. What it was meant to set may have an environment variable, such as `APP_PORT`.
