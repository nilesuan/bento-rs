# Start a new project on Bento

## 1. Create the repository

Bento is a framework that your modules plug into. It is not on crates.io yet, so a project starts as a copy of this repository, the framework included, with a history of its own ([ADR 0143](../adr/0143-start-a-project-from-a-clone.md)). Make the copy, then your repository, here with the GitHub CLI:

```sh
git clone --depth 1 https://github.com/nilesuan/bento-rs my-api && cd my-api &&
  commit=$(git rev-parse HEAD) && rm -rf .git && git init --initial-branch main &&
  git add --all --force && git commit --message "chore: start from bento-rs at $commit [skip ci]" &&
  gh repo create my-api --private --source . --push
```

The first commit takes every file, even one that your own global `.gitignore` names, such as `CLAUDE.md` (`--force`). It names the commit that you start from, so that you can tell later which entries of the [changelog](../../CHANGELOG.md) are new to you. Pushed as it came, it is what the checks compare your changes with, from the first one on. `[skip ci]` has CI pass it over, since Bento's own CI has checked it. If you make the repository on GitHub's website instead, leave it empty, and end with `git remote add origin <its address> && git push -u origin main`.

If you have a checkout of Bento that is built, run `cargo xtask copy-dependencies <path to my-api>` there before you go on, and your project need not compile the dependencies again ([how](../../CONTRIBUTING.md#work-in-more-than-one-checkout)).

Most CI jobs start with Harden-Runner, which is free for public repositories. A private one needs StepSecurity's paid tier, or the step taken out of each job before the push of step 6 ([ADR 0068](../adr/0068-record-what-each-ci-job-connects-to-with-harden-runner.md)).

## 2. Rename

```sh
cargo xtask rename my-api
```

This rewrites every `bento-rs` and `bento` in tracked files, and in their paths: the binary name, the database name and credentials in `docker-compose.yml`, `.env.example` and CI, the default issuer of access tokens, the docs, and the license holder. If the `origin` remote points at your new repository, the repository URL becomes that. What is Bento's own keeps its name: its packages, `bento-kernel` and the others; the `[workspace.metadata.bento]` of the root `Cargo.toml`, which the checks read ([ADR 0200](../adr/0200-give-a-project-the-checks-as-a-package.md)); and the `urn:bento:` that every resource's name starts with, in Bento's policies and in yours (`urn:bento::orders:order/<id>`). This guide is left as it is too, because it describes what you started from. So are the migrations, which name Bento in comments: they are merged already, and a merged migration never changes. Review the result with `git status` and `git diff`. `git reset --hard` takes the rename back, with every other change that you have not committed.

## 3. Keep or drop the example modules

Once a release has run with a module, removing it takes [several releases](change-the-database-schema.md#common-changes): deprecate its API first, and let its jobs run out.

`identity`, `access`, `features`, `notifications` and `jobs` give the API accounts, sign-in, roles, feature flags, email and background jobs; most projects keep them. `files` stores uploads; keep it if users upload anything, and choose where contents go per environment (`FILES_STORAGE`: a directory, or an S3 bucket). These are Bento's own, wired in `framework`, where a project otherwise changes nothing, so that what a later release of Bento changes there is easy to port ([ADR 0134](../adr/0134-plug-modules-in-through-one-trait.md)). To remove `files` all the same, delete `modules/files` and its lines in the root `Cargo.toml` (`object_store` and `futures-util` too, which only it and its tests use), `framework/Cargo.toml`, `server/Cargo.toml` (`futures-util` too), `framework/src/{lib,program,modules,commands,app,graphql}.rs`, `MODULES` in `xtask/src/architecture.rs` and `platform::config`. In `framework/src/openapi.rs`, remove its `.merge(...)`, and the limits on files, `files`, and `request_timeout`, that `rest` takes for it, with what `openapi()` and `App::router` pass there, and in `framework/tests/hooks/app.rs`. Retire its policies, `FilesSelfService` and `FilesReadOnlyAccess`, as step 6 below does with those of orders, and delete its data as step 8 does, with what its uploads left in the directory or the bucket. Remove `mod files;` from `server/tests/api/main.rs`, and delete `server/tests/api/files.rs`. Remove what the other tests take from it: the blob store and the limits on files, `files`, in `support.rs`, the blob store in `provider.rs` and `identity.rs`, its routes in `rate_limits.rs`, and the files they upload, read, list or delete, and their jobs, in `changes.rs`, `erasure.rs`, `jobs.rs`, `retention.rs`, `rest.rs` and `http.rs`, and its rows, the file that `World::new` uploads, the reads of files in `STATE` and the count of their contents in `World::state`, in `refusals.rs`, all in `server/tests/api/`; the blob store and `files` in `server/tests/read_your_writes.rs`; and, in `server/tests/commands.rs`, the two tests of a `FILES_LOCAL_DIR` that cannot be written. In `server/tests/api/openapi.rs`, lower `PATHS` by 3, `OPERATIONS` by 5 and `LISTS` by 1. Then run `UPDATE_SNAPSHOTS=1 cargo test -p server --test api -- schema openapi built_ins`, and the checks of step 6. `identity` and `access` find users through bridges to the users module (`framework/src/bridges/`), so keep `users` as well, and extend it with your own profile fields. To keep users somewhere else, answer `UserAccounts` with a bridge to that store instead. `KnownPrincipals` finds service accounts too: its bridge, `UsersAndServiceAccounts` in `framework/src/bridges/access.rs`, must keep asking the identity module's service-account directory, and ask your store in place of the users module.

`orders` exists to show how modules talk and how use cases check the caller. Remove it once you have a module of your own:

1. Delete `modules/orders`, all of it: its migrations go with the module ([ADR 0126](../adr/0126-a-modules-migrations-go-with-the-module.md)). If a module of your own will be called `orders` too, remove this one first, in a push or a pull request of its own: while the folder stays, the check refuses that its migrations go. Drop its schema too, as step 8 says, and leave out of step 6's list each policy that your module has too, such as the `OrdersSelfService` that `cargo xtask new-module` gives it. Once a release has held this one, its name is taken for good, so call yours something else.
2. In the root `Cargo.toml`, remove its crates from `members` and `[workspace.dependencies]`.
3. In `server/Cargo.toml`, remove its dependencies.
4. Delete `server/src/orders.rs`. In `server/src/lib.rs`, remove `mod orders;`, `pub use orders::Orders;` and `.module(orders)`, and have `program()` build the program itself: `program_with` is there to give a test the orders' memory.
5. Remove its tests from `server/tests/api/rest.rs` and `graphql.rs`, and `features.rs`, which releases `orders:Reorder`: write the same tests for your first feature. In `server/tests/commands.rs`, `set_rollout_runs_while_the_provider_and_rabbitmq_are_down_and_never_migrates` and `set_rollout_gives_up_when_a_request_would_while_the_rollout_is_locked` set that feature too: have them set `identity:ConnectedApps`, which comes with Bento, or yours. In `openapi.rs`, remove `an_order_is_the_order_that_the_openapi_document_describes` and the check that the lists include `/api/v1/orders`, and lower `PATHS` by 4, `OPERATIONS` by 5 and `LISTS` by 1. In `refusals.rs`, remove its rows, the order that `World::new` seeds, and the reads of orders in `STATE`, and name `identity:ConnectedApps` in place of `orders:Reorder` in `SETUP` and in the row of `features:UpdateFeature`. Remove what the other tests take from it: its repository and `seed_order` in `support.rs`; its orders in `changes.rs`, `erasure.rs`, `identity.rs`, `read_your_writes.rs` and `seed.rs`, in `server/tests/read_your_writes.rs`, and in `seed_fills_a_new_database_once_and_prints_the_addresses_alone` in `server/tests/commands.rs`; and its routes in `http.rs` and `rate_limits.rs`. In `changes.rs` and `erasure.rs`, set `identity:ConnectedApps` in place of `orders:Reorder`. Where such a test is about something else, give it another module's route.
6. The orders policies (`OrdersSelfService`, `OrdersReadOnlyAccess`, `OrdersFullAccess`) ship with the module. If your program has started on a database that you keep, have the next start detach and delete them there, with `.retired_policies([…])` in `server/src/lib.rs`; unlisted, they stay installed, and each start warns about them ([ADR 0032](../adr/0032-retire-built-ins-by-name.md)). Once a release has run with the module, list them in a later release only, as step 8 says.
7. Run `UPDATE_SNAPSHOTS=1 cargo test -p server --test api -- schema openapi built_ins`, then the checks below.
8. Its data stays in the database, in the `orders` schema with its migration history. Before anything is deployed, drop it (`DROP SCHEMA orders CASCADE;`), or reset the database. Once a release has run with the module, wait until no instance runs a release that has it, and until you will not roll back to one, then delete its policies and its data as the database guide says ([remove a module](change-the-database-schema.md#common-changes)). A rollback assumes the schema only grew ([change the database schema](change-the-database-schema.md)): a release with the module would find its tables gone, or make them again empty, and its orders lost. No migration drops it, since a module's migrations change only its own schema.

Then add your own modules, which `cargo xtask new-module <module>` writes: [add-a-module.md](add-a-module.md).

## 4. Configure sign-in and email

- **Who keeps the accounts**: this server, by default, or an identity provider such as Firebase, Auth0, Cognito, Entra ID or Okta (`AUTH_PROVIDER=oidc`). Decide before real users arrive: switching later means linking every existing user to their identity at the provider. See [use-an-identity-provider.md](use-an-identity-provider.md).
- **`AUTH_JWT_SECRET`** signs access tokens, when this server keeps the accounts. `.env.example` holds none, and the server refuses the example it once held, since that one is public. Give each environment its own, at least 32 bytes (`openssl rand -base64 48`), kept in your secret store, and an `AUTH_ATTEMPTS_KEY` of its own too, so that [rotating the secret](#rotate-auth_jwt_secret) keeps the limits' counts.
- **`APP_WEB_URL`** is your web app. Verification and password-reset emails link to its `/verify-email#token=…` and `/reset-password#token=…` pages. No browser sends what follows the `#` to a server, so your web app's logs never hold the token ([ADR 0138](../adr/0138-put-the-token-of-an-emailed-link-after-the-hash.md)). The page's scripts do get it, so have any analytics or monitoring in your web app leave what follows a `#` out of each address that it reports: some report the one that the browser opened, even once the page has changed it. The page takes the token out of its address, where people could copy it. In a single-page app, have a script of its own do that, ahead of the app's and without `type="module"`, so that it runs before the router reads the address, and the app's code can read `token` by that name:

  ```js
  const token = new URLSearchParams(location.hash.slice(1)).get("token");
  if (token !== null) history.replaceState(history.state, "", location.pathname);
  // A newer link opened in the same tab changes only that part of the
  // address, which loads nothing.
  addEventListener("hashchange", () => {
    if (location.hash.startsWith("#token=")) location.reload();
  });
  ```

  Then post it to the API as JSON: `{"token": "…"}` to `POST /api/v1/auth/verify-email`, or `{"token": "…", "password": "…"}`, with the new password, to `POST /api/v1/auth/reset-password`. Loaded again, the page has no token: have it ask for the link to be opened again, which works until it is used or expires.

  If your router keeps its route after the `#`, set `APP_WEB_URL=https://app.example.com/#`. The links are then `https://app.example.com/#/reset-password?token=…`, with the token after the `#` too. Whenever the route's query holds a token, take it from there, and replace the route by the same one without it: a newer link opened in the same tab changes only the route.
- **A web app on another origin**, such as `https://app.example.com` calling `https://api.example.com`, needs CORS, or browsers refuse its calls. List each origin that calls the API, in each environment, in `APP_CORS_ALLOWED_ORIGINS` (`https://app.example.com,http://localhost:3000`), as browsers write it: no path, no trailing slash, and no `*`, which the server refuses. A web app served from the API's own origin, through a proxy, needs none. The web app sends its access token in `Authorization`: the API reads no cookie, so CORS allows no credentials.
- **GraphiQL and introspection** are off unless `APP_GRAPHIQL` and `APP_GRAPHQL_INTROSPECTION` are `true`, as `.env.example` sets them for development. Leave both unset wherever those who can reach the API should not read its schema: a tool that generates client code reads `server/schema.graphql` instead ([ADR 0076](../adr/0076-leave-graphiql-and-introspection-off-unless-set-and-pin-graphiqls-scripts.md)).
- **The OpenAPI document** of the REST API is served at `GET /api/openapi.json` only when `APP_OPENAPI` is `true`, as `.env.example` sets it for development. Leave it unset wherever those who can reach the API should not read its map: a tool that generates client code reads `server/openapi.json`.
- **Email**: your provider's API (`MAIL_TRANSPORT=mailgun`, `mailchimp`, `sendgrid`, `postmark` or `resend`, with `MAIL_API_KEY`; or `ses`, with the AWS SDK's credentials) or its SMTP relay (`MAIL_SMTP_URL=smtps://user:password@smtp.example.com:465`). Set `MAIL_FROM` to a sender address on a domain set up for it (SPF and DKIM). See [send-email.md](send-email.md).
- **Telemetry**: choose where each environment's traces, metrics, logs and errors go, and set it in its environment: a collector, or a backend such as Grafana Cloud, Honeycomb, New Relic, Dynatrace, Datadog or Sentry. Nothing is exported until you do. See [observability.md](observability.md).
- **Limits on attempts**: with built-in accounts, sign-up and token requests are limited only per address. Sign-in and password reset link requests are limited per address and per email, and changes of password and requests for a new verification link are limited per address and per user (`AUTH_LIMIT_*`, [ADR 0038](../adr/0038-limit-attempts.md)). Check that the defaults suit your users: many people behind one office or carrier address share its limits. With more than one instance, set `CACHE_URL` or `IDENTITY_CACHE_URL`, or each instance counts on its own. The rest of the API is not limited until you set a limit: with no gateway in front that limits requests, set `APP_RATE_LIMIT_PER_PRINCIPAL` and `APP_RATE_LIMIT_PER_ADDRESS`, the requests to every route that a signed-in caller, and anonymous callers from one address, may make in a window of `APP_RATE_LIMIT_WINDOW_SECS`, before real users arrive. Give a costly route, such as uploads, limits of its own with `.route_limits([…])` in `server/src/lib.rs` ([ADR 0084](../adr/0084-limit-requests-to-every-route.md)).
- **The first admin**: sign up (with a provider, its token is enough), read your user id with your own token, from `GET /api/v1/users/me`, then run `my-api grant-role <user-id> admin` against the database (`cargo run -p server -- grant-role …` in development). When it is for someone else, they read their id the same way, and give it to you in person, or over a channel where you know that it is them. Never look it up by address: anyone can sign up with an address before its owner does ([ADR 0100](../adr/0100-give-a-role-by-the-users-id-never-by-an-address.md)). In development, `SEED_PASSWORD='<password>' cargo run -p server -- seed` makes an admin in an empty database, with customers and orders. If admins ever lock themselves out, run `my-api attach-policy admin AdministratorAccess`. An explicit deny takes precedence: detach each denying policy from the affected role with `my-api detach-policy <role> <policy>`.
- **Behind a reverse proxy**, set `APP_CLIENT_IP_HEADER` to the header that carries the client's address (`X-Forwarded-For`), so that policies see it as `request:SourceIp`, and the limits on attempts and on requests count each client apart rather than every client as the proxy. Only do so when the proxy always sets that header, and the server cannot be reached except through it: the server trusts the header from whoever sends it. The server reads the rightmost address, which is the client's only behind a single proxy. Behind a chain, such as a load balancer then an ingress, it would be the outer proxy's for every client: make the last proxy write the client's address alone, from the header the first one set.

See [Configuration](../architecture.md#configuration) for every variable.

### Rotate `AUTH_JWT_SECRET`

Replace the secret on a schedule, when someone who knew it leaves, or when it may have leaked ([ADR 0085](../adr/0085-rotate-the-jwt-secret-without-signing-anyone-out.md)). The server reads its settings only as it starts, so each step that changes one ends with a restart of every instance, `serve` and `work` alike. On Docker, that takes a new container, since `docker restart` keeps the settings that the old one was created with. Before you remove the old one, save its log, and see that its uploads are on a volume or in S3: both go with it.

**Which way to take.** Whoever knows a secret that the server accepts can sign a token for any user, admins included, and a routine rotation accepts the old secret until its last step. So take it only on a schedule, while everyone who knows the old secret may still have it. When one of them leaves, or the secret may have leaked, make an emergency replacement, which costs each client one refresh.

**A routine rotation** signs nobody out, where the identity module has a cache server:

1. Once, before the first rotation, set `AUTH_ATTEMPTS_KEY`, which the limits on attempts and on requests keep their counts by. Unset, they keep them by `AUTH_JWT_SECRET`, and every new secret starts each count again, which an attacker who sees the rotation can use. Give it the value that `AUTH_JWT_SECRET` has now, and the counts go on as they were; or a new value of its own, from `openssl rand -base64 48`, and every count starts again, this once. Either way, at least 32 bytes, kept in the secret store, and the same on every instance.
2. Make the new secret: `openssl rand -base64 48`.
3. Set `AUTH_JWT_SECRET` to the new secret, and `AUTH_JWT_PREVIOUS_SECRETS` to the old one, then restart every instance. Each signs with the new secret, and reads what either signed.
4. Once the last instance has restarted, wait one access-token lifetime, `AUTH_ACCESS_TOKEN_TTL_SECS`, 15 minutes by default: by then, every token that the old secret signed has expired.
5. Remove the old secret from `AUTH_JWT_PREVIOUS_SECRETS`, and restart every instance again. No token that it signed works from then on. Until you do, each start logs a WARN that the setting holds a secret.
6. Check that every instance has the new settings, as step 6 of the runbook's [RB-08](../product/runbook.md#rb-08-rotate-a-secret) says. A token from before step 3 cannot show it: it has expired by now, and is refused whatever the instance accepts.

While step 3's restart rolls through, an instance still on the old settings refuses the tokens that the restarted ones sign, and its clients refresh, again each time such a token reaches it, until it restarts: refresh tokens owe nothing to the secret, so no session ends. To spare them even that, first add the new secret to `AUTH_JWT_PREVIOUS_SECRETS` alone, and restart every instance; then do step 3.

To go back before step 5, swap the two settings' values, and restart every instance: restoring the old `AUTH_JWT_SECRET` alone leaves it in both, and the server does not start. Then do steps 4 to 6 with the two secrets' parts exchanged: until step 5 removes it from the list, the new secret is still accepted.

**An emergency replacement**, after a departure or a leak. After a leak, or where you cannot rule out that someone who left used the secret, start with the runbook's steps for [a leaked secret](../product/runbook.md#cybersecurity-procedure-selection): they shut that person out first, and then find and undo what was done with it, which outlives it.

1. Set `AUTH_JWT_SECRET` to a new secret, and unset `AUTH_JWT_PREVIOUS_SECRETS`, so that no older one is accepted either. If `AUTH_ATTEMPTS_KEY` is unset, or holds a value that was exposed too, such as the old secret or an earlier one, give it a new value in the same step, and the counts start again; otherwise they go on.
2. Restart every instance at once. Every token that the old secret signed is refused from then on, and its clients refresh, unless their session was ended meanwhile.
3. Check that every instance has the new settings, in the same way.

**Without a cache server** for the identity module, neither `IDENTITY_CACHE_URL` nor `CACHE_URL`, the list of revoked tokens and the counts of attempts are in the server's memory, and begin again as it starts. Any restart, a rotation's included, then refuses the access tokens issued before it, whose clients refresh once, and starts every count again ([ADR 0026](../adr/0026-revoke-access-tokens.md), [ADR 0038](../adr/0038-limit-attempts.md)). With more than one instance, you need the cache server anyway.

The server does not start with a previous secret that is shorter than 32 bytes, is the current secret, or is the example `.env.example` once held: the message names `AUTH_JWT_PREVIOUS_SECRETS` and which of its secrets it is, never the secret. Nor does it start with an `AUTH_ATTEMPTS_KEY` that is shorter than 32 bytes, or is that example. The list is split at its commas, and the spaces around each secret are dropped, so it cannot hold a secret with a comma in it, or with a space or a line break at either end: replacing one of those refuses the tokens that it signed, and their clients refresh. `openssl rand -base64 48` makes none.

## 5. Make it yours

- Rewrite `README.md` for your project. Its pictures are Bento's, and show its name and its modules: replace those in `docs/assets/` with your own, or delete them. [Try the API](try-the-api.md) places orders, so once `orders` is gone, tell it with a module of yours, or delete it. `cargo xtask rename` does not point the README's two OpenSSF badges at your project, so do that by hand, or take them out. Scorecard's names a repository, which must be public ([ADR 0060](../adr/0060-score-the-supply-chain-with-openssf-scorecard.md)). Best Practices' names an entry on [bestpractices.dev](https://www.bestpractices.dev/) by its number: Bento's, until you put in one of your own.
- In `CONTRIBUTING.md`, say who reviews your pull requests and merges them. Step 7 of its workflow says who does in Bento's repository.
- Rewrite `GOVERNANCE.md`: it names Bento's maintainer, and lists what waits for them, a list that `AGENTS.md` sends coding agents to. If you keep `CODE_OF_CONDUCT.md`, say in its "Reporting an Issue" who receives a report in your project, and how one reaches them.
- Check the copyright holder in `LICENSE`, or replace the license.
- `osv-scanner.toml` has Scorecard skip RUSTSEC-2026-0543, chrono is unmaintained, until its `effectiveUntil`, as Bento's maintainer agreed. Keep it only if you agree too, and while `cargo tree -i chrono` shows object_store alone, since it skips the advisory wherever chrono comes from; otherwise delete the file ([ADR 0157](../adr/0157-let-scorecard-skip-an-accepted-advisory-until-a-date.md)).
- Update the first section of `AGENTS.md` ("What this is") so agents know what the product does. Codex reads 32,768 bytes of the root's and a folder's together: `cargo xtask architecture`, part of `cargo test`, names those that hold more.
- Give a module of yours that has rules of its own an `AGENTS.md`, a `CLAUDE.md` beside it holding `@AGENTS.md`, and a row in the root's "Where things are". `cargo xtask architecture` checks all three ([ADR 0031](../adr/0031-instructions-per-folder.md)).
- Keep `docs/adr/`. The records explain the architecture you inherited. Number your own after the last of them.
- Take over `docs/product/`, or delete it. It describes Bento's own release: its status, requirements, risks and test report. If you delete it, also remove what points at it: its line in `AGENTS.md`'s layout and the rule under "Definition of done" that names it, the checklist item in `.github/pull_request_template.md`, the first paragraph of `SECURITY.md`, its rows in `README.md` and `docs/README.md`, the tests that read it, and each link to it, which step 6 takes out. Those tests are `server/tests/telemetry_names.rs` and, in `shared/platform`, `the_resource_has_the_attributes_that_are_promised_and_no_other` and `rb_01s_query_names_the_session_that_holds_the_migration_lock_and_no_other`. To keep the first two, which hold your telemetry to the names that your dashboards use, move the [list](../product/observability-plan.md#stable-names) instead, and give them its new path. Projects that follow the same handbook keep the files whose structure they need, such as `status.md`, `register.md`, `risks.md` and `known-issues.md`, and rewrite them for the product. `threat-model.md`, `assurance-case.md`, `privacy.md`, `runbook.md` and `observability-plan.md` describe the code you inherited, so they are a good start for your own.
- Start `CHANGELOG.md` afresh, or keep Bento's history under a heading of its own. Fixes to Bento that come later say what to port. Bento's version numbers say what porting a release costs: a patch only fixes, and security fixes come as patches ([ADR 0036](../adr/0036-version-numbers-say-what-porting-costs.md)).
- Set `version` under `[workspace.package]` in the root `Cargo.toml` to your project's own, such as `0.1.0`. It is what telemetry reports as `service.version`, Sentry's release and the version in the `User-Agent` of calls to identity and email providers. Bento's number means nothing to your project once you start.
- In `SECURITY.md`, `CODE_OF_CONDUCT.md` and `.github/ISSUE_TEMPLATE/config.yml`, check that the reporting links name your repository. `cargo xtask rename` rewrites their owner only when `origin` names another repository, over `https://` or `git@`: without `origin`, with an `ssh://` one, or with one that still names Bento's, they keep its owner, and reports would go to Bento's maintainer. Change them by hand if so. They point at your repository's private vulnerability reporting, which you turn on in the repository's settings, under "Security". Check the **Task** form's link in `.github/ISSUE_TEMPLATE/task.yml` too: it is rewritten in the same way.
- Before anyone runs your project, change "Disclosure and credit" in `SECURITY.md`. Bento fixes a vulnerability in public before a release holds the fix, since nobody is known to run it. Where people do, everyone can read of a hole that is still open on their servers: fix it in private, release the fix, then publish the advisory.
- Decide whether Claude Code works in your repository's GitHub Actions. Bento brings two workflows: [`claude-code-review.yml`](../../.github/workflows/claude-code-review.yml) reviews each pull request that is not a draft, and [`claude.yml`](../../.github/workflows/claude.yml) answers a mention of Claude in an issue, a comment or a review, from someone with write access.
  - To use them, install the [Claude GitHub App](https://github.com/apps/claude) on the repository, and save the token that `claude setup-token` prints as the secret `CLAUDE_CODE_OAUTH_TOKEN`, with `gh secret set CLAUDE_CODE_OAUTH_TOKEN` ([setup](https://code.claude.com/docs/en/github-actions#manual-setup)). Their runs use the Claude subscription of whoever made the token. Until both are in place, the review's job, `claude-review`, fails on each of those pull requests, and on Dependabot's even after, since their runs get none of these secrets. It holds no merge: the ruleset of step 7 does not require it. In a private repository, set `persist-credentials: true` in the checkout of `claude.yml` as well: the action fetches the branch that Claude works on before it signs in to git with a token of its own ([ADR 0141](../adr/0141-let-no-pull-request-choose-its-checks-or-get-a-token.md)).
  - To do without them, delete both files, with the first one's entry in [`.github/actionlint.yaml`](../../.github/actionlint.yaml).

## 6. Check and push

Push the initial changes before enabling the default branch ruleset in step 7.

If you removed `files` or `orders`, declare each route that went with it in `server/openapi-breaking.md` before you push. The push runs the REST compatibility job, which compares your `server/openapi.json` with the copy's and fails on each break that the file does not declare ([ADR 0090](../adr/0090-fail-a-change-that-breaks-a-rest-client-unless-it-says-so.md)). [Its command](../testing.md#checks-with-other-tools) lists them. Add a line for each, as the file says: the date in UTC, the method and the path, oasdiff's text, and why no client can fail, such as `- 2026-12-22: GET /api/v1/files API path removed without deprecation. No client used it: the module was removed before the first release.`

What you deleted, or started afresh, leaves links to it in other Markdown files, and `cargo test` refuses each ([ADR 0089](../adr/0089-check-that-markdown-links-resolve.md)). `cargo xtask architecture` lists them. Put the link's text in its place, in a decision record too, since that changes no decision. For a whole folder, such as `docs/product/`, one command does it:

```sh
perl -pi -e 's{\[([^][]*)\]\([^)]*\bproduct/[^)]*\)}{$1}g' $(git grep -l 'product/' -- '*.md')
```

The push runs the tests that need a service too, which `cargo test` leaves out. If you removed a module, run those before you push, as "Test everything" in [AGENTS.md](../../AGENTS.md#commands) says: one of them may use what is gone.

Then check, commit and push:

```sh
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
git add -A && git commit -m "chore: make it my-api" && git push
```

## 7. Protect the repository

Your repository starts with GitHub's own settings, and none of this one's. Once that push is in, set yours, so that every later change passes CI before it lands.

First, in your checkout, set the repository that the `gh` commands of this section act on, and check that it prints yours, such as `you/my-api`:

```sh
export GH_REPO=$(gh repo view --json nameWithOwner --jq .nameWithOwner)
echo "$GH_REPO"
```

Once `GH_REPO` is set, `gh pr`, `gh secret` and `gh workflow` act on the repository it names, wherever they run, even over the remote of the checkout they run in, and the `gh api` commands below name it in their paths: a `GH_REPO` left from earlier work would have them change another repository. `gh repo view` does not read it. It names one of the checkout's remotes, which may be another repository's, such as Bento's if you keep it as a remote: hence the check. In a new shell, run both lines again before any other `gh` command. Then:

- Under "General", allow squash merging only, and delete head branches once merged.
- Under "Rules", prepare the checks before adding a ruleset for the default branch. Private repositories need GitHub Pro, Team or Enterprise Cloud to use branch and tag rulesets. On GitHub Free, create a public repository with `--public` in step 1, or use one of those plans to keep the repository private.

  Create a branch in your repository and add a small change, such as a sentence to `README.md`:

  ```sh
  git switch -c setup/ci-checks
  # Edit README.md, then:
  git add README.md && git commit -m "docs: update project readme" &&
    git push -u origin setup/ci-checks &&
    gh pr create --head setup/ci-checks --fill
  ```

  The branch push starts the eleven Commit checks and Secrets, and the pull request starts the six Pull request checks. Wait until each check succeeds or is skipped because it does not apply; fix or rerun checks that fail or are cancelled. This makes the eighteen check names available to select in the ruleset. Then add the default branch ruleset. It requires a linear history, refuses force pushes and deletion, and requires these checks, by name and from GitHub Actions: What changed, Format and lint, Tests without services, Proofs, Migrations, Unused dependencies, Dependencies, Workflow lint, Workflow security, Code patterns and Doc warnings, from `commit.yml`, Secrets, from `secrets.yml`, and What the pull request changes, Integration tests, Minimum Rust version, Docker image, Fuzzing and REST compatibility, from `pull-request.yml` (see [what CI runs](../testing.md#what-ci-runs)). Both What changed jobs are needed: when one fails, the jobs that wait on it are skipped, and a skipped job counts as passed. A pull request from a fork gets the checks of `commit.yml` and `secrets.yml` from `fork.yml`, under the same names ([ADR 0210](../adr/0210-report-the-checks-of-a-push-on-a-forks-pull-request.md)). On one from a branch of yours, that workflow shows three skipped checks, `Commit checks`, `Secret checks` and `matrix.check`: never require those. Let admins pass it only through a pull request. Add a second ruleset that lets only admins create, move or delete tags, for `refs/tags/v*` and `refs/tags/v*/**/*`, since a version tag publishes the image. Name both: a ruleset's `*` does not match `/`, so `v*` alone would leave a tag such as `v1/x` to anyone who can push.
- Under "Security", turn on Dependabot alerts and security updates. Leave code scanning's default setup off: it would disable `codeql.yml`, which runs CodeQL here, on pull requests from forks too ([ADR 0211](../adr/0211-run-codeql-from-a-workflow.md)). An organization can have it on for new repositories, so check that `gh api "repos/$GH_REPO/code-scanning/default-setup" --jq .state` prints `not-configured`. If it prints `configured`, take steps 3 and 4 of [the move away from it](#move-codeql-from-default-setup), which turn it off and `codeql.yml` on. In a private repository, `codeql.yml` does nothing until GitHub Code Security, which takes a plan that includes it, is enabled for the repository, and you take the `if:` out of both of its scans and give each of its three jobs `actions: read`. It scans the workflows and Rust alone. For code in another language, such as a web app's, add a job like the one for the workflows, or, where CodeQL has to build the code, like the two for Rust. Use secret scanning with push protection on public repositories and on private repositories with an eligible plan. Scanning for non-provider patterns requires GitHub Secret Protection. Once CodeQL has run on the default branch, you can add the rule "Require code scanning results" to its ruleset, with CodeQL, as this repository does: "High or higher" for security alerts, and "Errors" for alerts. A pull request then cannot merge while CodeQL reports such an alert on it, is still running on it, or is not set up. [Code scanning merge protection](https://docs.github.com/en/code-security/concepts/code-scanning/merge-protection#exceptions-and-limitations) does not apply to merge queue groups.
- Under "Environments", create `release` before the release workflow first runs: a run that names an environment that does not exist creates it, with no rules. Its one deployment rule lets only tags `v*` use it, so that only a version tag's run can publish and sign ([ADR 0057](../adr/0057-keep-the-signing-key-to-version-tags.md)):

  ```sh
  gh api -X PUT "repos/$GH_REPO/environments/release" --input - <<'EOF' &&
  {"deployment_branch_policy":{"protected_branches":false,"custom_branch_policies":true}}
  EOF
  gh api -X POST "repos/$GH_REPO/environments/release/deployment-branch-policies" --input - <<'EOF'
  {"name":"v*","type":"tag"}
  EOF
  ```

  A repository that signs with a key, as a private one does, keeps it in this environment alone. Make the pair with `cosign generate-key-pair` in an empty directory outside the checkout, as [replace the signing key](run-the-image.md#replace-the-signing-key) does, so that the private key is never where git or a build could copy it, and run there `gh secret set COSIGN_PRIVATE_KEY --env release < cosign.key` and `gh secret set COSIGN_PASSWORD --env release`. Then delete `cosign.key`, and publish `cosign.pub`. Environments with deployment rules and their secrets are available to public repositories and to private ones on GitHub Pro, Team or Enterprise. On this path, the release workflow publishes nothing while either secret is accessible at repository or organization scope.

  A private repository on GitHub Free has neither. Remove `environment: release` from the `image` job of `.github/workflows/release.yml`, set the repository variable `COSIGN_KEY_IN_REPOSITORY` to `accepted` (the workflow honors this only in private repositories), make the pair in the same way, and set both repository secrets from its directory, `gh secret set COSIGN_PRIVATE_KEY < cosign.key` and `gh secret set COSIGN_PASSWORD`. Then delete `cosign.key`, and publish `cosign.pub`. A run on any branch can read repository secrets, so the signature does not prove the image came from a version tag run.

  After upgrading a private repository from GitHub Free, which comes later, likely in another shell, set `GH_REPO` again in the checkout, `export GH_REPO=$(gh repo view --json nameWithOwner --jq .nameWithOwner)`, and check that `echo "$GH_REPO"` prints your repository, as at the start of this section. Then pause releases, `gh workflow disable release.yml`, and create the `release` environment with the tag restriction above. Restore `environment: release` on the `image` job, and delete the repository variable `COSIGN_KEY_IN_REPOSITORY`, since the workflow cannot detect a private repository's plan. Then follow [replace the signing key](run-the-image.md#replace-the-signing-key), which installs a fresh key in the environment alone, removes both secrets from outside it, and resumes releases. Release from a new tag on a commit that holds the restored binding: a tag made before runs the workflow it holds.
- Under "Actions", keep the workflows' token read-only, and require approval to run workflows for all outside contributors.

When you are done, run `unset GH_REPO`: left set, it would have `gh` change this repository from another project's checkout.

### Move CodeQL from default setup

A repository that code scanning's default setup has scanned, as one that had it before it took `codeql.yml`, moves to the workflow with an admin and these steps, in this order. Set `GH_REPO` as [above](#7-protect-the-repository) first, and unset it at the end.

1. See what default setup scans: `gh api "repos/$GH_REPO/code-scanning/default-setup" --jq '.languages, .query_suite'`. The workflow scans `actions` and `rust`, with the suite `extended`. Give it a job for each other language, such as one for a web app in TypeScript, or nothing scans that code any more.
2. Merge the workflow while default setup is still on, whose results its pull request merges on. The workflow's own are refused until the next step: there, both of its uploads fail, and CodeQL's check says "Error when processing the SARIF file". Neither holds the pull request.
3. Turn default setup off at once: `gh api -X PATCH "repos/$GH_REPO/code-scanning/default-setup" -f state=not-configured`. An upload of `main`'s first scan that came before this has failed, so run that job again. The workflow is on if `gh api "repos/$GH_REPO/actions/workflows/codeql.yml" --jq .state` prints `active`. Where default setup had disabled it, `gh workflow enable codeql.yml` turns it on, since GitHub does not, and its first scan of `main` comes with the next push.
4. Once that scan is in, push once more to each open pull request that was last pushed to before the third step. Until then, it lacks the workflow's results.

Leave what default setup uploaded. GitHub keeps an alert only while it keeps an analysis that found it, so deleting those analyses also deletes each alert that you dismissed and that CodeQL no longer finds, with who dismissed it, when and why ([ADR 0212](../adr/0212-keep-the-dismissed-alerts-when-another-scan-takes-over.md)).

The analyses of a scan that no longer runs have to go in two cases:

- CodeQL's check on a pull request goes on saying "configuration not found" for that scan, once the pull request's own are in. That is so after you rename the workflow's file, a job of it that uploads, or a category.
- Alerts that it found last [stay open](https://docs.github.com/en/code-security/reference/code-scanning/troubleshoot-analysis-errors/results-different-than-expected) once their code is fixed, and they are too many to dismiss by hand.

Deleting them cannot be undone, so save the dismissed alerts first, and keep the file out of the repository:

```sh
gh api --paginate "repos/$GH_REPO/code-scanning/alerts?tool_name=CodeQL&state=dismissed&per_page=100" --jq '
  .[] | [.number, .rule.id, .most_recent_instance.location.path, .most_recent_instance.location.start_line,
    .dismissed_by.login, .dismissed_at, .dismissed_reason, .dismissed_comment] | @tsv' > ~/dismissed-alerts.tsv
wc -l ~/dismissed-alerts.tsv
```

Then list the scans that `main` has had, each with its count of analyses, and delete those of the one that no longer runs, from the newest back:

```sh
analyses="repos/$GH_REPO/code-scanning/analyses"
main="$analyses?tool_name=CodeQL&ref=refs/heads/main&per_page=100"
gh api --paginate "$main" --jq '.[] | "\(.analysis_key) \(.category)"' | sort | uniq -c
```

```sh
export OLD_SCAN='<its line above, without the count>'
for id in $(gh api --paginate "$main" --jq '.[] | select("\(.analysis_key) \(.category)" == env.OLD_SCAN) | .id'); do
  gh api -X DELETE "$analyses/$id?confirm_delete=true" >/dev/null || break
done
```
