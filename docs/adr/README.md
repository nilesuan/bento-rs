# Architecture decision records

An ADR records one decision that shapes the codebase: the context, what was decided, and what follows from it. They tell people and agents *why* things are the way they are, so deliberate choices are not "fixed" by accident.

## When to write one

- You change a rule that `cargo xtask architecture` or clippy enforces.
- You add a framework, a datastore, or a new kind of crate.
- You choose between real alternatives that someone will question later.

## How

1. Copy [0000-template.md](0000-template.md) to the next number, `NNNN-short-title.md`.
2. Fill it in. Keep it short; link to code instead of repeating it.
3. Open the ADR in the same pull request as the change, with status `accepted` once merged.
4. Never rewrite an accepted ADR, nor add to it: one that is on `main`, released or not ([0187](0187-leave-a-record-as-it-is-once-it-is-on-main.md)). To change a decision, or to add to it, write a new one, and mark the old one `superseded by NNNN`, or `amended by NNNN` where the rest of it still holds.

Dates are in UTC, as everywhere ([AGENTS.md](../../AGENTS.md#definition-of-done)). Those of 0001 to 0007, 0019 to 0023, 0032 to 0035 and 0046 were written before that rule, in the maintainer's time zone (AEDT, UTC+11): each is the day after the UTC date. They stay as written, since an accepted ADR is never rewritten.

[ADR 0134](0134-plug-modules-in-through-one-trait.md) moved what every program shares from `server` into `framework`. Where a record older than 0134 names `server`, read `framework`, unless it names what is the project's. So the store that 0011 has `server/src/main.rs` pick is picked in `framework/src/commands.rs`, the middleware of 0017 is in `framework/src/observability.rs`, and the migrations that 0005 runs in `server::migrators()` order run in the order of `Program::migrations()`. In the same way, `server::modules::catalog()` (0009), `server::feature_catalog()` (0013) and `Modules::wire` (0047) are `Program::catalog()`, `Program::feature_catalog()` and `Program::wire`. These records stay as written too.

Since #497, on 2026-12-29, the packages of Bento's own crates have names that begin with `bento-`, and their libraries kept theirs. So where a record older than that names one, as 0045 names `jobs-infrastructure` and 0160 `-p platform`, the package is `bento-jobs-infrastructure` or `bento-platform`. The package in `xtask/` is `bento-checks` ([ADR 0200](0200-give-a-project-the-checks-as-a-package.md)), and `orders`' packages and `server` kept their names.

The commands that 0059, 0061 and 0067 put in `.github/AGENTS.md`, which run zizmor, Betterleaks and ast-grep as CI does, are in [docs/testing.md](../testing.md#checks-with-other-tools) since #343, on 2026-12-24.

## Index

| # | Decision | Status |
| --- | --- | --- |
| [0001](0001-modular-monolith.md) | Ship a modular monolith | accepted; amended by 0014 and 0134 |
| [0002](0002-layers-as-crates.md) | Clean-architecture layers are crates, and a test enforces the rule | accepted; amended by 0082 |
| [0003](0003-modules-communicate-through-contracts.md) | Modules communicate through contracts and consumer-owned ports | superseded by 0014 |
| [0004](0004-rest-and-graphql-share-use-cases.md) | REST and GraphQL are thin adapters over the same use cases | accepted; amended by 0154 and 0227 |
| [0005](0005-postgres-schema-per-module.md) | PostgreSQL with sqlx, one schema per module | accepted; extended by 0012, amended by 0027, 0028, 0055, 0088 and 0220 |
| [0006](0006-one-error-model.md) | One error model with stable codes | accepted; extended by 0011 and 0038, amended by 0034 and 0248 |
| [0007](0007-ai-first-repository.md) | An AI-first repository | accepted; amended by 0031 and 0045 |
| [0008](0008-identity-module.md) | Authenticate with passwords and rotating sessions in an identity module | accepted; amended by 0014, 0015, 0025, 0026, 0038, 0039, 0085, 0146, 0222 and 0229 |
| [0009](0009-access-module.md) | Authorize in use cases, with IAM-style policies | accepted; widened by 0024 and 0025, amended by 0029, 0032, 0033, 0100, 0129, 0140, 0183 and 0221 |
| [0010](0010-notifications-module.md) | Send notifications through an outbox, delivered by a worker | accepted; amended by 0014, 0016, 0039, 0102, 0103 and 0180 |
| [0011](0011-file-storage.md) | Keep file contents behind a port, in a directory or S3 | accepted; amended by 0012, 0097, 0148, 0150, 0151, 0162, 0164 and 0213 |
| [0012](0012-module-resources.md) | Connect every module to the central database and cache, unless it has its own | accepted; amended by 0042, 0084, 0096, 0104, 0113, 0132, 0135, 0213 and 0220 |
| [0013](0013-feature-flags.md) | Release features behind flags that are off until an admin turns them on | accepted; amended by 0128, 0165, 0171, 0221 and 0227 |
| [0014](0014-independent-modules.md) | Keep modules independent: only the server connects them | accepted; amended by 0025 and 0134 |
| [0015](0015-identity-providers.md) | Let an identity provider keep the accounts, over OpenID Connect | accepted; amended by 0043, 0053, 0182, 0222 and 0230 |
| [0016](0016-email-providers.md) | Send email through a provider's HTTP API, or over SMTP | accepted; amended by 0048, 0102 and 0184 |
| [0017](0017-observability.md) | Record with `tracing`, export over OpenTelemetry, and report errors to Sentry | accepted; amended by 0103, 0110, 0111, 0112, 0124 and 0133 |
| [0018](0018-keyset-pagination.md) | Page lists by keyset, with opaque cursors | accepted |
| [0019](0019-background-jobs.md) | Run background jobs from a queue behind a port, with retries and dead jobs | accepted; narrowed by 0020, amended by 0039, 0040, 0071, 0086, 0103, 0112, 0124, 0170, 0220 and 0225 |
| [0020](0020-jobs-on-sqs.md) | Let jobs wait in SQS, and have every queue promise only what all of them keep | accepted; amended by 0040, 0086, 0112 and 0184 |
| [0021](0021-jobs-on-rabbitmq.md) | Let jobs wait in RabbitMQ 4.4 or later, in a quorum queue | accepted; amended by 0112 and 0184 |
| [0022](0022-check-what-a-change-affects.md) | Check only what a change can affect | accepted; amended by 0045, 0089, 0106, 0141, 0191 and 0200 |
| [0023](0023-minimum-rust-1-94-1.md) | Raise the minimum Rust version to 1.94.1, and check exactly that | superseded by 0079 |
| [0024](0024-groups-and-policies-on-users.md) | Let groups hold users, and attach policies to groups and to users | accepted; widened by 0025, amended by 0028 and 0032 |
| [0025](0025-service-accounts.md) | Let programs sign in as service accounts, with client secrets that expire, over OAuth's client credentials grant | accepted; amended by 0026, 0028, 0038, 0039, 0165 and 0222 |
| [0026](0026-revoke-access-tokens.md) | Refuse revoked access tokens through a list in Redis that keeps each entry until the tokens it stops expire | accepted; amended by 0042, 0074, 0085, 0093, 0099, 0131, 0144, 0155, 0165, 0186, 0222 and 0231 |
| [0027](0027-merged-means-on-the-default-branch.md) | A migration is merged once it is on the default branch: until then, a pull request may rewrite it | accepted; amended by 0126 |
| [0028](0028-uuid-primary-keys.md) | Every table's primary key is made of UUIDs | accepted; amended by 0223 |
| [0029](0029-urn-resource-names.md) | Name resources with URNs | accepted; amended by 0117 and 0221 |
| [0030](0030-pin-scan-and-sign-the-image.md) | Pin what builds the image, scan it, describe it and sign it | accepted; amended by 0035, 0045, 0056, 0057, 0060, 0066, 0072, 0073, 0075 and 0145 |
| [0031](0031-instructions-per-folder.md) | Give each folder with rules of its own an AGENTS.md | accepted; amended by 0139 and 0191 |
| [0032](0032-retire-built-ins-by-name.md) | Retire built-in roles and policies by name, and leave the ones a build does not know | accepted; amended by 0040, 0126, 0134 and 0223 |
| [0033](0033-who-authorizes.md) | Authorize before returning or changing anything, and let identity's own flows prove who is calling instead | accepted; amended by 0038, 0080, 0131, 0155 and 0165 |
| [0034](0034-delivery-errors.md) | Let email senders report a failure as permanent or temporary, outside the one error type | accepted; amended by 0102 |
| [0035](0035-image-without-openssl.md) | Run the image on distroless without OpenSSL, with libgcc from the build stage | accepted |
| [0036](0036-version-numbers-say-what-porting-costs.md) | Number the template's releases by what taking them costs a project | accepted |
| [0037](0037-what-the-api-promises-its-clients.md) | What the API promises its clients across releases: breaking changes, deprecation, the changelog | accepted; amended by 0078, 0090 and 0238 |
| [0038](0038-limit-attempts.md) | Limit how often the account flows and the token endpoint are tried, per address and per account, in the identity module | accepted; amended by 0084, 0085, 0096, 0131, 0137, 0155, 0165, 0229 and 0232 |
| [0039](0039-delete-rows-past-their-retention-period.md) | Delete what the modules keep once its retention period has passed, a batch at a time, from each module's own use case | accepted; amended by 0042, 0094, 0103, 0164, 0165, 0228, 0231 and 0232 |
| [0040](0040-leave-a-newer-releases-jobs-and-built-ins.md) | Leave what a newer release queued or wrote: pass jobs over, and record which revision wrote each built-in | accepted; amended by 0103, 0122, 0134 and 0182 |
| [0041](0041-record-changes-to-who-may-do-what.md) | Record each change to who may do what, with its author, in the module's schema and the change's transaction | accepted; amended by 0046, 0047, 0049 and 0165 |
| [0042](0042-erase-a-user-in-every-module.md) | Erase a deleted user in every module, through a port each module implements and one job that runs them all | accepted; amended by 0052, 0074, 0094, 0134, 0144, 0146, 0164, 0170, 0184 and 0220 |
| [0043](0043-only-confirmed-provider-addresses.md) | Use only the addresses a provider says it has confirmed, unless the operator vouches for every address it sends | accepted |
| [0044](0044-drain-probe-workers-and-name-the-commit.md) | Drain before stopping, probe the workers on a port of their own, and name the build's commit | accepted; amended by 0103 and 0147 |
| [0045](0045-test-in-tiers.md) | Check each push without services, a pull request with the services its change touches, and `main` with everything | accepted; amended by 0057, 0141, 0156, 0160, 0210, 0237 and 0240 |
| [0046](0046-refuse-edits-to-records-of-changes.md) | Refuse, in the database, to edit or remove a record of changes | accepted; amended by 0105 |
| [0047](0047-one-list-of-every-modules-changes.md) | Give admins every module's records of changes in one list | accepted; amended by 0049 and 0181 |
| [0048](0048-amazon-ses-api.md) | Send email through Amazon SES's API, signed with the AWS SDK's credentials | accepted; amended by 0050, 0101, 0102 and 0103 |
| [0049](0049-record-every-admin-action.md) | Record every admin action, in the module that does it | accepted; amended by 0051 and 0054 |
| [0050](0050-hold-the-aws-sdk-at-debug.md) | Hold the AWS SDK's crates at `DEBUG`, whatever `RUST_LOG` says | accepted |
| [0051](0051-record-a-retry-with-the-forgetting-of-its-dead-job.md) | Record a dead job's retry with the forgetting of the dead job, once the job is queued again | accepted |
| [0052](0052-record-an-account-the-erasure-job-deletes-as-the-admins-deletion.md) | Record an account that the erasure job deletes as the deletion of whoever asked for it | accepted |
| [0053](0053-reach-only-the-services-a-command-uses.md) | Reach, as each command starts, only the services it uses | accepted; amended by 0101 |
| [0054](0054-record-what-someone-does-to-another-users-data.md) | Record what someone does to another user's data | accepted |
| [0055](0055-a-build-script-watches-the-migrations.md) | Give each module with migrations a build script that watches them | accepted |
| [0056](0056-check-every-crates-advisories-and-licences.md) | Check every crate's advisories, licences and sources | accepted; amended by 0066, 0159 and 0213 |
| [0057](0057-keep-the-signing-key-to-version-tags.md) | Keep the signing key to version tags, in an environment only they may use | accepted |
| [0058](0058-hold-times-in-the-kernels-own-types.md) | Hold times in the kernel's own types, on the time crate | accepted |
| [0059](0059-check-the-workflows-security-with-zizmor.md) | Check the workflows' security with zizmor, and keep no token on disk | accepted; amended by 0073, 0075, 0141 and 0210 |
| [0060](0060-score-the-supply-chain-with-openssf-scorecard.md) | Score the supply chain with OpenSSF Scorecard | accepted; amended by 0157 |
| [0061](0061-scan-every-commit-for-secrets-with-betterleaks.md) | Scan every commit for secrets with Betterleaks | accepted; amended by 0210 |
| [0062](0062-fuzz-the-parsers-of-untrusted-text.md) | Fuzz the parsers of untrusted text, with cargo-fuzz and ClusterFuzzLite | accepted; amended by 0095 and 0141 |
| [0063](0063-refuse-indexing-slicing-and-panic-outside-tests.md) | Refuse indexing, slicing and `panic!` outside tests | accepted |
| [0064](0064-run-codeqls-extended-query-suite.md) | Run CodeQL's extended query suite | accepted; amended by 0073 and 0211 |
| [0065](0065-test-the-running-server-from-outside.md) | Test the running server from outside: Schemathesis, graphql-cop, ZAP and Nuclei | accepted; amended by 0076, 0141, 0154 and 0239 |
| [0066](0066-rescan-the-released-image-and-mains-crates-every-week.md) | Rescan the released image and `main`'s crates every week | accepted; amended by 0073 |
| [0067](0067-check-the-code-for-forbidden-patterns-with-ast-grep.md) | Check the code for the patterns that the rules forbid, with ast-grep | accepted; amended by 0107, 0120, 0125 and 0236 |
| [0068](0068-record-what-each-ci-job-connects-to-with-harden-runner.md) | Record what each CI job connects to, with Harden-Runner | accepted; amended by 0070, 0210 and 0211 |
| [0069](0069-report-the-mutants-no-test-catches.md) | Report the mutants that no test catches, on each pull request, with cargo-mutants | accepted |
| [0070](0070-leave-harden-runner-out-of-the-jobs-that-can-ask-for-an-oidc-token.md) | Leave Harden-Runner out of the jobs that can ask for an OIDC token | accepted |
| [0071](0071-ask-about-each-item-a-list-returns.md) | Ask about each item a list returns, and refuse the page when one is refused | accepted; amended by 0077, 0133 and 0234 |
| [0072](0072-pin-buildkit-and-the-sbom-generator-and-give-the-releases-scan-its-own-settings.md) | Pin BuildKit and the SBOM generator by digest, and give the release's scan its own settings | accepted |
| [0073](0073-pin-dtolnay-rust-toolchain-by-commit-in-every-job.md) | Pin `dtolnay/rust-toolchain` by a commit of its master branch, in every job | accepted |
| [0074](0074-stop-a-deleted-users-tokens-as-the-account-is-deleted.md) | Stop a deleted user's access tokens in the request that deletes the account | accepted; amended by 0093, 0094, 0096, 0099, 0144, 0155 and 0165 |
| [0075](0075-check-that-workflows-pin-what-they-run.md) | Check in `cargo test` that the workflows pin what they run | accepted; amended by 0081 and 0158 |
| [0076](0076-leave-graphiql-and-introspection-off-unless-set-and-pin-graphiqls-scripts.md) | Leave GraphiQL and introspection off unless set, and pin GraphiQL's scripts | accepted; amended by 0170 |
| [0077](0077-ask-about-each-user-policy-and-service-account-a-list-returns.md) | Ask about each user, policy and service account a list returns | accepted |
| [0078](0078-describe-the-rest-api-with-a-generated-openapi-document.md) | Describe the REST API with a generated OpenAPI document, committed as `server/openapi.json` and served at `/api/openapi.json` when `APP_OPENAPI` is on | accepted; amended by 0170 |
| [0079](0079-minimum-rust-1-95-0.md) | Raise the minimum Rust version to 1.95.0, for object_store 0.14.3 | accepted |
| [0080](0080-check-that-use-cases-authorize.md) | Check that each use case asks its authorizer, or names its exception | accepted; amended by 0092, 0120, 0133 and 0234 |
| [0081](0081-pass-a-local-step-action-until-the-repository-has-one.md) | Pass a step's local action in the workflow pin check, until the repository has one | accepted |
| [0082](0082-list-the-external-crates-that-inner-layers-may-use.md) | List the external crates that inner layers may use, and refuse the rest | accepted; amended by 0107 and 0134 |
| [0083](0083-refuse-a-rollout-change-made-from-a-stale-read.md) | Refuse a rollout change made from a stale read, with the version its client read | accepted |
| [0084](0084-limit-requests-to-every-route.md) | Limit requests to every route, per principal and per address, in a layer of the server | accepted; amended by 0132 and 0134 |
| [0085](0085-rotate-the-jwt-secret-without-signing-anyone-out.md) | Rotate the JWT secret without signing anyone out: sign with the current secret, read with the ones it replaced by their `kid`, and keep the attempt counts by a key of their own | accepted |
| [0086](0086-let-a-job-be-unique-by-a-key.md) | Let a job be unique by a key, kept as a hash in the jobs database whatever the queue | accepted; amended by 0103, 0184, 0220, 0225 and 0228 |
| [0087](0087-send-a-callers-reads-to-the-writers-after-they-write.md) | Send a caller's reads to the writers for a few seconds after they write | accepted |
| [0088](0088-keep-what-a-migration-creates-in-its-modules-schema.md) | Keep what a migration creates, and the bodies it writes, in its module's schema | accepted |
| [0089](0089-check-that-markdown-links-resolve.md) | Check in `cargo test` that the Markdown files' links resolve, anchors included | accepted; amended by 0139 and 0191 |
| [0090](0090-fail-a-change-that-breaks-a-rest-client-unless-it-says-so.md) | Fail a change that breaks a REST client, by oasdiff's level ERR, unless `server/openapi-breaking.md` declares it: the REST compatibility job of pull requests and of pushes to `main` | accepted; amended by 0141 |
| [0091](0091-prove-what-tests-cannot-cover-with-verus.md) | Prove what tests cannot cover, with Verus | accepted; amended by 0107 |
| [0092](0092-count-only-the-asks-that-every-build-without-tests-makes.md) | Count only the asks that every build without tests makes | accepted; amended by 0120 |
| [0093](0093-list-revoked-tokens-later-when-the-list-cannot.md) | List the revoked access tokens that a flow could not, with a job that runs once the list answers | accepted; amended by 0084, 0131, 0155, 0165 and 0186 |
| [0094](0094-let-only-the-latest-last-pass-erase-and-make-no-account-under-an-id-being-erased.md) | Let only the latest last pass of an erasure erase, and make no account under an id being erased | accepted; amended by 0142 |
| [0095](0095-end-clusterfuzzlites-listing-of-artifacts-at-the-last-page.md) | End ClusterFuzzLite's listing of artifacts at the last page, and keep every target without looking for a coverage report | accepted; amended by 0141 |
| [0096](0096-pause-the-cache-only-when-its-server-does-not-answer.md) | Pause the cache only when its server does not answer, and run the attempts' script as `serve` and `work` start | accepted; amended by 0084 |
| [0097](0097-refuse-an-upload-with-no-user-before-reading-its-body.md) | Refuse an upload with no user behind it before its body is read, with a `web::CurrentUser` extractor | accepted; amended by 0149, 0150 and 0153 |
| [0098](0098-time-out-and-cap-connections-when-serving.md) | Time out a slow or idle connection and cap how many are served at once, serving through a hyper-util builder with a timer | accepted; amended by 0123, 0147, 0149, 0152 and 0153 |
| [0099](0099-begin-the-list-of-revoked-tokens-again-when-its-server-restarts.md) | Begin the list of revoked tokens again when another run of its server answers | accepted; amended by 0084 and 0231 |
| [0100](0100-give-a-role-by-the-users-id-never-by-an-address.md) | Give a role by the user's id, which the person reads with their own token, and never by an address | accepted; amended by 0127 and 0183 |
| [0101](0101-make-the-email-sender-only-where-email-is-sent.md) | Make the configured email sender only in a process that sends email | accepted |
| [0102](0102-keep-emails-while-the-provider-refuses-the-sender.md) | Keep emails while the provider refuses the sender, for up to a day, with no try counted | accepted |
| [0103](0103-send-email-through-jobs.md) | Send email through jobs: the outbox keeps each email, a job sends it, and an overdue one gets another job. A handler may put its job off, with no try counted | accepted; amended by 0102, 0146 and 0250 |
| [0104](0104-run-every-modules-cache-server-without-cluster-mode.md) | Run every module's cache server without cluster mode | accepted |
| [0105](0105-keep-the-servers-login-from-turning-off-the-refusal-with-a-migration-role.md) | Keep the server's login from turning off the refusal to edit records of changes, with a migration role | accepted; amended by 0220 |
| [0106](0106-generate-modules-and-use-cases-from-templates.md) | Generate modules and use cases from templates, with `cargo xtask` | accepted; amended by 0143 and 0200 |
| [0107](0107-refuse-stds-own-io-in-inner-layers.md) | Refuse std's own I/O in inner layers, with an ast-grep rule | accepted |
| [0110](0110-promise-the-names-of-spans-metrics-and-attributes.md) | Promise the names of spans, metrics and attributes, and name each process | accepted |
| [0111](0111-give-each-graphql-operation-a-span-and-a-duration.md) | Give each GraphQL operation a span and a duration of its own, which say why a failed one failed | accepted; amended by 0154 and 0248 |
| [0112](0112-measure-the-backlogs-of-jobs-and-of-email.md) | Measure the backlogs of jobs and of email, from every process that runs or queues them | accepted |
| [0113](0113-size-each-database-pool-and-run-behind-a-pooler.md) | Size each database pool by its own variable, and let a connection pooler stand in front of Postgres | accepted; amended by 0125, 0136 and 0247 |
| [0114](0114-give-each-checkout-its-own-build-folder.md) | Give each checkout its own build folder, copy compiled dependencies between them with `cargo xtask copy-dependencies`, and trim the dependencies' debug info to line tables | accepted; amended by 0161 |
| [0117](0117-ship-bento-as-packages.md) | Ship Bento as packages that a project installs and upgrades, instead of a template that it copies | accepted; amended by 0121, 0134, 0200, 0201, 0202, 0203 and 0204 |
| [0119](0119-lock-one-existing-table-against-reads-in-each-migration.md) | Lock one existing table against reads in each migration, and list the merged migrations that break a rule newer than they are | accepted; amended by 0200 |
| [0120](0120-count-an-ask-only-when-its-answer-is-heeded.md) | Count an ask only when its answer is heeded, and refuse an entry point that the check cannot read (amends 0067, 0080 and 0092) | accepted; amended by 0234 |
| [0121](0121-let-no-package-upgrade-lose-anything-in-silence.md) | Let no upgrade of Bento's packages lose anything in silence, and try it before publishing | accepted; amended by 0134 and 0203 |
| [0122](0122-read-a-built-in-again-when-another-server-wrote-it-first.md) | Let servers start at the same moment: read a built-in again when another server wrote it first | accepted; amended by 0182 |
| [0123](0123-serve-http1-only.md) | Serve HTTP/1 only, so that an idle HTTP/2 connection cannot hold a connection-cap slot (amends 0098) | accepted |
| [0124](0124-keep-a-jobs-trace-without-its-callers-baggage.md) | Keep a job's trace without its caller's baggage | accepted |
| [0125](0125-refuse-to-start-where-requests-could-run-each-others-statements.md) | Refuse to start where a connection pooler could let requests run each other's statements (amends 0067 and 0113) | accepted |
| [0126](0126-a-modules-migrations-go-with-the-module.md) | Let a module's migrations go with the whole module, and only then (amends 0027 and 0032) | accepted; amended by 0170 |
| [0127](0127-refuse-invisible-characters-in-email-addresses.md) | Refuse invisible characters in email addresses, show the ones stored before, and take out of users' names what controls the direction of text | accepted |
| [0128](0128-set-a-rollout-from-the-command-line-never-from-configuration.md) | Set a rollout from the command line, as the system, and never from configuration | accepted |
| [0129](0129-let-seed-act-as-the-users-it-creates.md) | Let `bento seed` act as the users that it has just created | accepted; amended by 0134 |
| [0130](0130-refuse-to-start-where-postgres-runs-transactions-at-another-isolation-level.md) | Refuse to start where Postgres runs transactions at another isolation level than `READ COMMITTED` | accepted |
| [0131](0131-sign-out-of-every-other-session-with-the-refresh-token-of-the-one-to-keep.md) | Sign out of every other session with the refresh token of the one to keep | accepted |
| [0132](0132-check-tokens-over-a-connection-and-a-thread-of-their-own.md) | Check whether a token is revoked over a connection and a thread of its own (amends 0012 and 0084) | accepted |
| [0133](0133-log-reused-tokens-and-refused-sign-ins-and-count-denials.md) | Log a refresh token used twice and a refused sign-in, and count denials, never saying whose (amends 0017, 0071 and 0080) | accepted; amended by 0137, 0155 and 0165 |
| [0134](0134-plug-modules-in-through-one-trait.md) | Plug modules in through one trait, and keep what every program shares in a crate of its own (amends 0001, 0014, 0032, 0040, 0042, 0082, 0084, 0117 and 0129) | accepted; amended by 0170, 0200, 0225 and 0227 |
| [0135](0135-have-a-remote-postgres-prove-who-it-is.md) | Have a Postgres server on another machine prove who it is over TLS, unless its URL or `PGSSLMODE` says otherwise (amends 0012) | accepted |
| [0136](0136-keep-each-pools-connections-open.md) | Keep each database pool's connections open in `serve` (amends 0113) | accepted |
| [0137](0137-log-refused-attempts-once-every-5-seconds-for-each-flow.md) | Log the attempts refused past their limits once every 5 seconds at most for each flow (amends 0038 and 0133) | accepted; amended by 0155, 0165 and 0229 |
| [0138](0138-put-the-token-of-an-emailed-link-after-the-hash.md) | Put the token of an emailed link after the `#`, where no server gets it | accepted |
| [0139](0139-pass-over-uploads-in-the-checks-of-the-working-tree.md) | Pass over what people upload in the checks that read the working tree (amends 0031 and 0089) | accepted; amended by 0200 |
| [0140](0140-follow-iam-in-a-deny-whose-variable-has-no-value.md) | Follow IAM in a `Deny` whose variable has no value (amends 0009) | accepted |
| [0141](0141-let-no-pull-request-choose-its-checks-or-get-a-token.md) | Let no pull request choose its checks, or get a token (amends 0022, 0045, 0059, 0062, 0065, 0090 and 0095) | accepted |
| [0142](0142-delete-by-an-old-files-job-only-what-was-created-until-it-was-queued.md) | Delete by an old files job only what was created until it was queued (amends 0094) | accepted |
| [0143](0143-start-a-project-from-a-clone.md) | Start a project from a clone, and have CI know Bento's repository by its program's name (amends 0106) | accepted; amended by 0202 |
| [0144](0144-refuse-every-token-of-a-deleted-user-or-service-account.md) | Refuse every token of a deleted user or service account, however the deletion runs (amends 0026, 0042 and 0074) | accepted |
| [0145](0145-run-one-release-at-a-time.md) | Run one release at a time (amends 0030) | accepted |
| [0146](0146-do-the-same-for-every-address-that-asks-for-a-password-reset.md) | Do the same for every address that asks for a password reset (amends 0008, 0042 and 0103) | accepted |
| [0147](0147-close-a-connection-whose-client-takes-nothing.md) | Close a connection whose client takes nothing of its answer, and limit how long a stop waits for clients (amends 0044 and 0098) | accepted; amended by 0152 |
| [0148](0148-take-and-give-a-files-content-in-pieces.md) | Take and give a file's content in pieces, through the port that stores it, and send a large one to S3 in parts (amends 0011) | accepted; amended by 0151 |
| [0149](0149-hear-out-a-client-that-is-answered-early.md) | Hear out a client that is answered while it still sends, so that it gets the answer (amends 0097 and 0098) | accepted; amended by 0152 and 0153 |
| [0150](0150-store-uploads-as-they-arrive-a-limited-number-at-once.md) | Store uploads as they arrive, a limited number at once, and a quarter of them for one caller (amends 0011 and 0097) | accepted; amended by 0162 and 0227 |
| [0151](0151-send-downloads-as-the-store-gives-them-a-limited-number-at-once.md) | Send downloads as the store gives them, a limited number at once, and ask S3 for a range at a time (amends 0011 and 0148) | accepted |
| [0152](0152-count-a-connection-until-its-client-has-its-answers.md) | Count a connection until its client has taken its answers, and have the kernel hold 256 KiB of them at most, so that what it holds for clients that do not take them has a limit (amends 0098, 0147 and 0149) | accepted; amended by 0153 |
| [0153](0153-hold-little-of-what-the-server-has-not-read.md) | Hold 256 KiB at most of what a client has sent and the server has not read, and some 64 KiB in each of hyper's buffers, so that what a connection takes has a limit both ways (amends 0098, 0149 and 0152) | accepted; amended by 0154 and 0163 |
| [0154](0154-limit-what-large-answers-take.md) | Limit what large answers take: 8 MiB for those to a GraphQL request while they are put together, 100 errors from the checks of an operation, and for what all answers take past 64 KiB each, 32 MiB while GraphQL puts them together and 32 until their clients have taken them, a quarter of each for one caller (amends 0004, 0065, 0111 and 0153) | accepted |
| [0155](0155-let-users-change-their-own-password-by-a-default-policy.md) | Let signed-in users change their own password, by a default policy that an admin can take away (amends 0026, 0033, 0038, 0074, 0093, 0133 and 0137) | accepted; amended by 0186 |
| [0156](0156-let-install-action-fall-back-to-nothing.md) | Let `taiki-e/install-action` fall back to nothing, in every step, and check it (amends 0045) | accepted; amended by 0158 |
| [0157](0157-let-scorecard-skip-an-accepted-advisory-until-a-date.md) | Let Scorecard skip an advisory that the maintainer accepts, until a date (amends 0060) | accepted |
| [0158](0158-refuse-a-blank-that-yaml-reads-otherwise-in-the-pin-check.md) | Refuse in the pin check a blank that YAML reads otherwise, and a reference that is not ASCII (amends 0075 and 0156) | accepted |
| [0159](0159-fail-on-an-advisory-that-calls-any-crate-unsound.md) | Fail on an advisory that calls any crate unsound, as on a vulnerability (amends 0056) | accepted |
| [0160](0160-run-the-tests-that-a-listed-file-holds.md) | Run the tests that a listed file holds, in its own package (amends 0045) | accepted |
| [0161](0161-count-only-the-versions-left-out-that-cargo-fetch-brings-back.md) | Count only the versions left out that `cargo fetch` brings back (amends 0114) | accepted |
| [0162](0162-refuse-an-upload-that-does-not-begin-as-files-of-its-type-do.md) | Refuse an upload that does not begin as files of its type do, for the types whose files begin in a way of their own, such as PNG images and PDFs (amends 0011 and 0150) | accepted |
| [0163](0163-let-a-burst-of-connections-wait-to-be-accepted.md) | Let as many connections wait to be accepted as are served at once, 128 at least and 512 at most, so that a burst of them waits for the server and not a second (amends 0153) | accepted |
| [0164](0164-sweep-the-contents-that-no-file-record-names.md) | Sweep the contents that no file record names, a day after they were stored: once a day, a page at a time, behind a feature that is off until an admin turns it on (amends 0011, 0039 and 0042) | accepted; amended by 0170, 0171 and 0190 |
| [0165](0165-let-people-connect-apps-on-a-page-of-this-server.md) | Let people connect apps to their account on a page of this server, as sessions that open one part of the API (amends 0013, 0025, 0026, 0033, 0038, 0039, 0041, 0074, 0093, 0133 and 0137) | accepted |
| [0170](0170-turn-apis-and-modules-on-with-switches.md) | Turn APIs and modules on with switches, which the server reads as it starts from `app.toml` or a variable: GraphQL and `files` are off until then (amends 0019, 0042, 0076, 0078, 0134 and 0164) | accepted; amended by 0171 |
| [0171](0171-keep-the-flag-of-an-optional-part.md) | Keep the flag of an optional part, which its declaration says; take no rollout to some users for what the server does by itself; and have work that waits in a queue ask for its feature again at its turn (amends 0013, 0164, 0170 and 0190) | accepted |
| [0180](0180-encrypt-what-must-not-be-readable-with-a-key-for-each-module.md) | Encrypt what must not be readable, with a key for each module, which a root key in the settings opens (amends 0010) | accepted; amended by 0181, 0182, 0184 and 0187 |
| [0181](0181-change-the-keys-while-the-server-runs.md) | Change a module's key, and the root key, while the server runs: a command makes a new version, it and the workers write the rows anew, and a version that no row has needed for an hour is retired (amends 0047, 0180 and 0182) | accepted; amended by 0184, 0185 and 0187 |
| [0182](0182-count-only-the-rows-that-bento-signed-where-they-give-access.md) | Count only the rows that Bento signed where they say who someone is or what they may do (amends 0015, 0040, 0122 and 0180) | accepted; amended by 0181, 0187, 0221 and 0223 |
| [0183](0183-list-who-may-be-an-admin-in-the-settings.md) | List who may be an admin in the settings, for a project that wants it strict, and show who is one with `bento admins` (amends 0009 and 0100) | accepted; amended by 0221 |
| [0184](0184-encrypt-personal-data-and-find-it-by-a-fingerprint.md) | Encrypt the personal data that modules keep, and find a row by a fingerprint of its value, which keeps the value unique as well, also while the key changes (amends 0016, 0020, 0021, 0042, 0086, 0180 and 0181) | accepted; amended by 0186, 0187 and 0220 |
| [0185](0185-tell-a-rows-fault-from-its-tables-by-what-else-postgres-writes.md) | Tell what is wrong with a row from what is wrong with its table by what else Postgres writes, while a key is changed: neither holds up what can be done (amends 0181) | accepted; amended by 0220 |
| [0186](0186-end-the-sessions-and-links-of-a-user-whose-address-is-corrected.md) | End the sessions and the links of a user whose address an operator corrects, once the new one is saved, so that whoever reads the old one keeps nothing that works (amends 0026, 0093, 0155 and 0184) | accepted; amended by 0231 |
| [0187](0187-leave-a-record-as-it-is-once-it-is-on-main.md) | Leave a decision record as it is once it is on `main`, released or not, and write what is decided later into one of its own; what was added to four after they were accepted stays, and is named (amends 0180, 0181, 0182 and 0184) | accepted |
| [0190](0190-count-the-whole-store-before-the-sweep-removes-anything.md) | Count the whole store before the daily sweep removes anything, and remove only where the files database names at least as many of its contents as it does not, no more than the count found; keep the sweep's feature once it is on for everyone (amends 0164) | accepted; amended by 0171 |
| [0191](0191-test-the-package-that-makes-projects-with-every-change-that-affects-a-package.md) | Test the package that makes projects with every change that affects a package, and run New project for a change to what a new project takes (amends 0022, 0031, 0089 and 0200) | accepted |
| [0200](0200-give-a-project-the-checks-as-a-package.md) | Give a project the checks as a package that its own `xtask` calls, and know the role of each of Bento's packages by its name there (amends 0022, 0106, 0117 and 0134) | accepted; amended by 0191 |
| [0201](0201-share-the-tests-helpers-as-a-package.md) | Share what every program's end-to-end tests need as a package, `bento-testing`, and have a project's table of refusals list its own actions, routes and fields alone (amends 0117) | accepted; amended by 0235 |
| [0202](0202-start-a-project-from-a-recipe-that-each-release-holds.md) | Start a project with `cargo bento new`, from a recipe that each release holds, and take Bento from this repository by a release's tag until it is on crates.io (amends 0117 and 0143) | accepted |
| [0203](0203-show-a-project-what-an-upgrade-asks.md) | Show a project what an upgrade of Bento asks of it, in a guide that a program can read, and fail its checks until it was shown (amends 0117 and 0121) | accepted |
| [0204](0204-update-a-project-by-a-three-way-merge.md) | Update a project with `cargo bento update`, by a three-way merge of what two releases make of it, and copy a package into the project that takes it over with `cargo bento take` (amends 0117) | accepted |
| [0210](0210-report-the-checks-of-a-push-on-a-forks-pull-request.md) | Run the checks of a push on a pull request from a fork, with a token that can only read and no secret, and report them under the names that `main` requires (amends 0045, 0059, 0061 and 0068) | accepted; amended by 0211 |
| [0211](0211-run-codeql-from-a-workflow.md) | Run CodeQL from a workflow, in place of code scanning's default setup, so that a pull request from a fork is scanned too (amends 0064, 0068 and 0210) | accepted; amended by 0212 |
| [0212](0212-keep-the-dismissed-alerts-when-another-scan-takes-over.md) | Keep the dismissed alerts when another scan takes over: leave what default setup uploaded, and keep the names of the workflow's scans (amends 0211) | accepted |
| [0213](0213-ask-postgres-for-a-post-quantum-key-exchange.md) | Ask Postgres first for a post-quantum key exchange, and let no crate of a program take that back: a test and `deny.toml` refuse the library ring (amends 0011, 0012 and 0056) | accepted |
| [0220](0220-keep-each-tenants-rows-apart.md) | Keep each tenant's rows apart in one database, where Postgres hides those of every other tenant, and the server says for each transaction which one it is (amends 0005, 0012, 0019, 0042, 0086, 0105, 0184 and 0185) | accepted |
| [0221](0221-give-each-tenant-policies-of-its-own.md) | Give each tenant roles and policies of its own, under those of the deployment, which reach a tenant's things only where they name them (amends 0009, 0013, 0029, 0182 and 0183) | accepted; amended by 0223 |
| [0223](0223-read-each-layer-within-its-own-rows.md) | Read each layer of policies within its own rows, with a query for each, and sign what somebody holds in a tenant under an id made of the two (amends 0028, 0032, 0182 and 0221) | accepted |
| [0222](0222-let-one-account-belong-to-several-tenants.md) | Let one account belong to several tenants, by invitation, and a session be in one, which its tokens name (amends 0008, 0015, 0025 and 0026) | accepted |
| [0227](0227-take-webhooks-from-other-systems.md) | Take the webhooks of other systems at one route, from a module's declaration, and only queue a job for each; check who sent it in the kernel; off until an admin turns on its feature and its secret is set (amends 0004, 0013, 0134 and 0150) | accepted |
| [0228](0228-remember-each-delivery-of-a-webhook.md) | Remember each delivery of a webhook as a unique key that outlives its job, for 7 days, until that job is dead; and sweep the keys that expired (amends 0039 and 0086) | accepted |
| [0225](0225-run-jobs-on-a-schedule.md) | Run jobs on a schedule, one for each of its times, and none until an admin turns it on: the scheduler claims a time in a small table of the jobs module, and a job asks at its turn whether another of its schedule runs (amends 0019, 0086 and 0134) | accepted |
| [0229](0229-refuse-a-new-password-that-is-easy-to-guess.md) | Refuse a new password that is easy to guess: one that many people use, one that zxcvbn reaches too soon, or one made of the person's address or name or of the service's; and ask for 15 characters (amends 0008, 0038 and 0137) | accepted |
| [0230](0230-let-in-only-tokens-with-a-given-claim.md) | Let in only tokens with a given claim, behind an identity provider that serves other people too: unset by default, and a 403 for everyone else (amends 0015) | accepted |
| [0231](0231-keep-the-list-of-revoked-tokens-in-postgres-without-a-cache-server.md) | Keep the list of revoked tokens in the identity module's database where there is no cache server: an unlogged table, which every instance reads with each token, and which begins again when Postgres restarts or is replaced (amends 0026, 0039, 0099 and 0186) | accepted; amended by 0247 and 0248 |
| [0232](0232-count-attempts-in-postgres-and-in-each-process-without-a-cache-server.md) | Count attempts in the identity module's database where there is no cache server, and in each process too, so that no key gets more than its limit from an instance whatever happens to the table (amends 0038 and 0039) | accepted |
| [0233](0233-check-a-change-with-one-command.md) | Check a change with one command, `cargo xtask check`, whose list of checks a test compares with CI's, and which names what it could not run | accepted |
| [0234](0234-read-the-callers-policies-once-for-a-list.md) | Read the caller's policies once for a list: the first request gives what asks about the items (amends 0071, 0080 and 0120) | accepted |
| [0235](0235-keep-how-many-queries-each-list-makes.md) | Keep how many queries each list makes, and fail a list that makes one for each row (amends 0201) | accepted |
| [0236](0236-give-the-address-of-a-document-that-a-message-names.md) | Give the address of a document that a message names, as the release of the server has it, and refuse a bare path with an ast-grep rule (amends 0067) | accepted |
| [0237](0237-walk-through-the-whole-api-with-hurl.md) | Walk through the whole API with Hurl: eleven journeys on the real program, with every service behind it, on a pull request that can change the server and on each push to `main` (amends 0045) | accepted |
| [0238](0238-fail-a-change-that-breaks-a-graphql-client-unless-it-says-so.md) | Fail a change that breaks a GraphQL client, unless `server/graphql-breaking.md` declares it: `cargo xtask graphql-compatibility`, and the job that runs it on pull requests and on pushes to `main` (amends 0037) | accepted |
| [0239](0239-test-rest-from-its-document-and-hold-its-answers-to-it.md) | Test REST from its document with Schemathesis, as an admin, and fail on an answer that is not as the document says (amends 0065) | accepted |
| [0240](0240-go-through-each-upgrade-in-a-test.md) | Go through an upgrade from the last release to this version, back and forward again, in a test that runs for a change to what two releases share (amends 0045) | accepted |
| [0241](0241-measure-load-beside-the-last-release.md) | Measure load beside the last release, with a program of our own that starts both builds and reads each answer, and report it each week | accepted |
| [0250](0250-let-a-few-jobs-wait-in-the-worker-for-their-turn.md) | Let a few jobs wait in the worker for their turn, where only some of a kind may run at once, and look for those put off as each is due, so that a burst of emails leaves about as fast as it can be sent (amends 0103) | accepted |
| [0242](0242-answer-only-for-the-hosts-that-a-deployment-lists.md) | Answer only for the hosts that a deployment lists, off by default, and the health probes for any | accepted |
| [0247](0247-let-a-lock-on-one-table-fail-only-the-requests-that-need-it.md) | Let a lock on one table fail only the requests that need it: a statement waits 2 seconds at most for a lock, and of a read that nearly every request makes, one at a time waits (amends 0113 and 0231) | accepted |
| [0248](0248-answer-503-while-the-database-is-busy.md) | Answer 503 `request.server_busy`, not 500, while a database has no connection free in time or gives up on a statement: told from the error's causes where it becomes an answer, so that no adapter changes, and logged as one `WARN` in 5 seconds (amends 0006, 0111 and 0231) | accepted |
