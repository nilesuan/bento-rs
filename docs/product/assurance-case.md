# Security assurance case

| Field | Value |
|---|---|
| Document ID | DOC-34 |
| Product or service | Bento, the Rust API framework: `main`, after 0.3.0 |
| Owner | Maintainer |
| Reviewers | Coding agents that had not seen the reasoning behind it, in pull request review |
| Status | Draft |
| Version | 0.1 |
| Last reviewed | 2026-12-25 |
| Review trigger | Each release; a change to authentication, authorization or a trust boundary; a vulnerability, which shows that an argument here was wrong; a new edition of the OWASP Top 10 or the CWE Top 25 |
| Related work | [Threat model](threat-model.md); [known issues](known-issues.md); [architecture: security](../architecture.md#security); [SECURITY.md](../../SECURITY.md); [nonfunctional requirements](nonfunctional-requirements.md); [testing](../testing.md) |

What bento-rs promises about security, why each promise should hold, and where to check it. Most claims name a test, a check that CI runs, or the code, so that you need not take this page's word for them. The exceptions that are known are beside the claim, or in [what this does not claim](#what-this-does-not-claim).

A coding agent wrote it from the code, the tests and the threat model, and others compared its claims with the code. Nobody independent has reviewed it, or tested the security of bento-rs.

## What is promised

A server built from `main`, and set up as the guides say, keeps these six promises, as long as what it [takes for granted](#trust-boundaries) is true.

| Promise | Required by |
|---|---|
| **1. Nobody acts as someone else.** A caller is who their password, token or client secret proves they are, and only until it ends | [FR-04, FR-05](prd.md), [NFR-06](nonfunctional-requirements.md) |
| **2. Nobody reads or changes what no policy lets them.** Someone else's data looks the same as data that does not exist, but that signing up says whether an address has an account. Each change to who may do what is recorded, with who made it | [FR-06](prd.md), [NFR-06](nonfunctional-requirements.md), THR-02, THR-14 |
| **3. Secrets and personal data stay where they belong.** Logs, errors and telemetry hold no secret and no email's text, and name a user by id alone. Nothing goes in clear to a service on another machine unless a setting says so | [NFR-07, NFR-08](nonfunctional-requirements.md), THR-18 |
| **4. What a caller sends stays data.** It never becomes part of a query's text, a command, the path of a file or a page | THR-16, THR-30, THR-32 |
| **5. No single request takes the server from everyone else**, by its size, its shape or its slowness, and nobody signs in, or has it send an email, as often as they like | THR-03, THR-04 |
| **6. A release holds what this repository holds**, built on GitHub's own machine from inputs that are named by digest or commit, but for that machine's image and its buildx, and for one build tool, which is named by its version (A03, below) | [NFR-18](nonfunctional-requirements.md) |

## Threat model

The [threat model](threat-model.md) lists 34 threats (THR-01 to THR-34), each with its treatment, its tests and what risk is left. In short:

- **What is worth attacking:** accounts and their credentials; roles and policies; personal data and files; the emails and jobs that wait; the service's availability; its telemetry and secrets; and the build, whose code every project copies.
- **Who attacks:** anyone on the internet, without an account; a user, or a program with a service account, who reaches for more than is theirs; someone on the network between the server and what it talks to; someone who reads a log, a backup or a copy of the database; and whoever can change a crate, an image or a CI action that the build uses.
- **Who is trusted:** the project's admins, its operators, who hold the production environment, and its identity provider, if it has one.

| Kind of threat | Such as | Promise |
|---|---|---|
| Spoofing | Guessed passwords (THR-01), forged tokens (THR-05, THR-09), stolen tokens and client secrets (THR-10, THR-26) | 1 |
| Tampering | A hostile upload (THR-16), SQL built from a request (THR-30), a compromised crate or action (THR-24) | 4, 6 |
| Repudiation | A change to who may do what that nobody can attribute (THR-14) | 2 |
| Information disclosure | Another user's data, by its id (THR-12); secrets in a log (THR-17); traffic read on the network (THR-18) | 2, 3 |
| Denial of service | One request that holds a core or the memory for minutes (THR-03), bulk email (THR-04) | 5 |
| Elevation of privilege | Someone who may write a policy, and takes `admin` (THR-13); a request that acts as the system (THR-25) | 2 |

## Trust boundaries

A trust boundary is where data passes between parties that trust each other less. The server has ten, numbered as in the [threat model](threat-model.md#security-decomposition-and-trust), which also draws them.

| Boundary | What bento-rs does there | What it takes for granted |
|---|---|---|
| **TB-01.** The internet to the API | Bounds how many connections it serves at once, how long it waits for a request, and how large one may be. Finds out who is calling, once, in [one place](../../framework/src/auth.rs). Parses each input into a type that says what it may be. Asks the policies before it returns or changes anything, but in the flows that prove who the caller is, such as signing in ([ADR 0033](../adr/0033-who-authorizes.md)) | The project's proxy adds TLS, and is the only way to the server where `APP_CLIENT_IP_HEADER` is set |
| **TB-02.** The server to Postgres | Has a server on another machine prove who it is over TLS, before it sends it a user name, a password or data, unless the URL or `PGSSLMODE` says otherwise ([ADR 0135](../adr/0135-have-a-remote-postgres-prove-who-it-is.md)). Sends values apart from the SQL | Only the server and its operators can reach the database |
| **TB-03.** The server to the file store | Names each stored file itself, and never by what a caller sent. Asks the policies before it stores one or hands one out. In a directory, lets only root and its own user read them | Only the server writes there |
| **TB-04.** The workers to a mail relay or an email API | Calls an API over HTTPS, or on this machine over HTTP, and follows no redirect. Refuses to send a password to another machine over plain SMTP | The relay or the provider keeps the mail to itself |
| **TB-05.** The server to the job queue | Puts no secret in a job, and checks what the job says again when it runs. Refuses to send a password to another machine over plain AMQP. It does not sign jobs | Only the server writes to the queue |
| **TB-06.** An identity provider's tokens | Checks each token's signature with the keys that the provider publishes over HTTPS, and its issuer, audience and expiry. Refuses an RSA key shorter than 2048 bits, and a new user whose address the provider has not confirmed, unless a setting says that it confirms every one | The provider tells the truth about who signed in, and which addresses it confirmed. Its tokens are short-lived, since the server cannot revoke them |
| **TB-07.** The server to logs and telemetry | Keeps secrets, addresses and the text of emails out of what it records, with two exceptions: a database error may quote a value that a caller sent ([KI-18](known-issues.md#known-issues)), and `MAIL_TRANSPORT=log`, for development, logs who each email is to, and its subject. Sends nothing to a backend until one is set up, and follows no redirect, which could take the backend's key elsewhere | Only the project's operators read them |
| **TB-08.** An operator's shell | Lets commands act as the system, which no request can. Records what they change as the system's | Only trusted operators hold the production environment |
| **TB-09.** The server to the cache | Refuses every access token of its own while it cannot read the list of those that were revoked, and, once the cache server has restarted, each one that is older than that, since the list may have lost some | Only the server writes there |
| **TB-10.** A mailbox, through the web app, to the API | Has each emailed link work once, for one purpose, and for an hour (a password reset) or two days (an address to confirm) | The web app's analytics and monitoring, where it has any, leave what follows a `#` out of the addresses that they report |

Every expiry also needs a clock that is right.

## Secure design principles

The first eight are [Saltzer and Schroeder's](https://web.mit.edu/Saltzer/www/publications/protection/Basic.html).

| Principle | How it is applied | Where to check |
|---|---|---|
| Economy of mechanism | One place finds out who is calling, one authorizer decides what they may do, and one error type decides what they are told. The rules hold no I/O, and no module depends on another, so each can be read and tested alone | [The dependency rule](../architecture.md#the-dependency-rule), which `cargo xtask architecture` enforces |
| Fail-safe defaults | Nothing is allowed until a policy allows it, and a deny wins. Features, GraphiQL, the API's schema and web apps on other origins are off until someone turns them on. No secret has a default: the server refuses to start with a signing secret that is short, or that is the example which this repository once published. When it cannot read the list of revoked tokens, or count the attempts at signing in, it refuses | `denies_what_no_policy_allows_except_to_the_system`, `a_deny_wins_over_any_allow`, `a_deployment_that_sets_neither_serves_no_graphiql_and_no_schema`, `without_origins_there_is_no_cors`, `short_secrets_are_refused`, `the_published_example_secret_is_refused` |
| Complete mediation | Each use case that reads or changes data asks the authorizer before it returns or changes anything, and a list of what can also be read one by one asks about each item on its page. The exceptions are the flows that prove who the caller is, such as signing in, and what only the server itself calls ([ADR 0033](../adr/0033-who-authorizes.md)). CI refuses a use case that takes the caller and never asks, and calls every other route and field as someone whom no policy allows it. Each request checks that its access token was not revoked, where this server signed it | `cargo xtask architecture`; `each_action_refuses_a_caller_whom_no_policy_allows_it` and `every_route_and_field_has_a_row`; `signing_out_ends_the_session_and_its_access_tokens_at_once` |
| Open design | The code, the threat model, the known issues and this page are public. What must stay secret is keys, passwords and tokens, and each can be replaced | [Known issues](known-issues.md); [advisories](https://github.com/nilesuan/bento-rs/security/advisories); [rotating the signing secret](../guides/new-project.md#rotate-auth_jwt_secret) |
| Separation of privilege | A change merges only once every required check has passed on it, which GitHub holds everyone to, the maintainer included, for as long as the ruleset of `main` stands. A project can give migrations a database role of their own, so that the server's cannot undo the protection of its records of changes. **Not enforced:** that an agent which did not write a change reviews it, and that no agent makes a release unasked. Those are rules, and the agents share the maintainer's account ([the gap](ai-assisted-delivery.md#enforcement-design)) | [Governance](../../GOVERNANCE.md#how-decisions-are-made); [ADR 0057](../adr/0057-keep-the-signing-key-to-version-tags.md); [ADR 0105](../adr/0105-keep-the-servers-login-from-turning-off-the-refusal-with-a-migration-role.md) |
| Least privilege | By default, users reach their own data and nothing else, and a service account its own client secrets, which expire. The image does not run as root, and holds no shell. The guide runs it read-only, with no Linux capability. Workflows get a read-only token, but for the jobs that must write | `files_are_private_to_their_owner`, `a_service_account_rotates_its_own_secrets_and_no_one_elses`; [run the image](../guides/run-the-image.md#2-run-it-with-docker); [the workflows](../../.github/workflows/) |
| Least common mechanism | Each module has a schema of its own, and can have its own database and cache. Whether a token was revoked is asked over a connection of its own, on a thread that serves no requests. A flood that keeps the server busy slows the answer, and in those that were tried it failed none | [Databases and caches per module](../architecture.md#databases-and-caches-per-module); [ADR 0132](../adr/0132-check-tokens-over-a-connection-and-a-thread-of-their-own.md) |
| Psychological acceptability | The safe way is the short one. `cargo xtask new-use-case` writes a use case that already asks the authorizer. A check that fails says how to fix the code. A password needs length, and no mix of symbols. Replacing the signing secret signs nobody out while the old one is listed beside it | [Add a use case](../guides/add-a-use-case.md); `a_new_jwt_secret_reads_the_old_ones_tokens_while_it_is_listed` |
| A small attack surface | HTTP/1 alone, no cookie, and no page but GraphiQL, where it is turned on. The image has no shell and no package manager | [ADR 0123](../adr/0123-serve-http1-only.md); [ADR 0076](../adr/0076-leave-graphiql-and-introspection-off-unless-set-and-pin-graphiqls-scripts.md); the [Dockerfile](../../Dockerfile) |
| Allowlists for what comes in | Names that the server compares, those of roles, groups and policies, and the actions and condition keys in a policy, may hold only what an allowlist names. What people write in their own language, such as a name, an address or a file name, may hold nearly any letter, so there a list says what is refused, or taken out: what could pass for a path, a second address or someone else's | `uploads_are_checked`, `names_that_are_paths_or_could_mislead_are_refused`, `policies_are_checked_when_they_are_written`; the [fuzz targets](../testing.md#fuzzing) |

## Common weaknesses, and what counters them

### OWASP Top 10, 2025

The [ten most serious risks to web applications](https://owasp.org/Top10/2025/).

| Risk | What counters it | Where to check |
|---|---|---|
| A01. Broken access control | Complete mediation, above. Someone else's data answers 404, as data that does not exist does. The server calls the addresses that its settings name, and those that its identity provider or its file store sends it on to, never one from a request. It keeps no session in a cookie, so another site can make no request in a user's name | `each_action_refuses_a_caller_whom_no_policy_allows_it`, `files_are_private_to_their_owner`, `global_keys_come_from_the_caller_and_cannot_be_forged` |
| A02. Security misconfiguration | Safe defaults, above. Settings are read once, at the start, and one that it cannot read stops it. So does one that would send a password in clear to a mail server or a queue on another machine | `passwords_go_over_plain_smtp_and_amqp_only_on_this_machine`, `a_server_off_this_machine_must_prove_who_it_is_unless_something_says_otherwise` |
| A03. Software supply chain failures | `Cargo.lock` pins every crate of the server, a commit every action, and a digest every image that the Dockerfile and the release name. Each crate's advisories, licence and source are checked when dependencies change, and the advisories again each week. One tool is outside both: `cargo-auditable`, which runs the release's compiler, is installed by its version, and nothing checks its crates (THR-24). A release is scanned, signed, and published with an SBOM and its provenance | [ADR 0056](../adr/0056-check-every-crates-advisories-and-licences.md), [ADR 0030](../adr/0030-pin-scan-and-sign-the-image.md), [ADR 0066](../adr/0066-rescan-the-released-image-and-mains-crates-every-week.md), [ADR 0075](../adr/0075-check-that-workflows-pin-what-they-run.md) |
| A04. Cryptographic failures | Passwords are hashed with Argon2id. Refresh tokens, emailed links and client secrets are 256 random bits, stored as SHA-256 hashes. An email that waits to be sent holds its link as it is, until it is sent or given up on (THR-06). Access tokens are signed with HMAC-SHA-256 and a secret of 32 bytes or more. Every algorithm comes from a published crate, and none is written here | `hashes_verify_the_right_password_only`, `refuses_other_secrets_issuers_and_tampering`, `refuses_an_rsa_key_shorter_than_2048_bits`, `a_server_whose_tls_fails_is_told_neither_user_nor_password` |
| A05. Injection | Nothing from a request enters the text of the SQL. sqlx sends values apart, and takes only SQL that stands in the code as it is, unless the code vouches for it with `AssertSqlSafe`: shipped code does so once, for a query that takes nothing from a request. A query built in pieces can hold other text: CI refuses `format!` there, but for a table's name from the code, and the rest is for review. The server starts no other program, and writes no HTML from what it was sent. Emails are plain text | The `no-formatted-sql` rule in [ast-grep/rules](../../ast-grep/rules/); THR-30 |
| A06. Insecure design | The threat model came before the first release. A choice that shapes the system is written down with what was turned down. Attempts at signing in, and requests for an email, are limited per account and per address | [Decision records](../adr/README.md); `an_account_tried_too_often_is_refused_over_rest_and_graphql`, `an_address_that_tries_too_often_is_refused_whatever_it_tries` |
| A07. Authentication failures | An unknown address and a wrong password fail in the same way. A refresh token works once, and using it again ends its session. Signing out, a new password, whether changed or reset, and a deleted account stop the access tokens too. Changing the password takes the current one, so a stolen token alone cannot. Behind an identity provider, signing in is the provider's, and its tokens work until they expire | `a_wrong_password_and_an_unknown_email_fail_the_same_way`, `refresh_tokens_rotate_and_a_reused_one_ends_the_session`, `resets_the_password_and_signs_out_everywhere`, `a_change_ends_every_session_of_the_user_and_begins_a_new_one`, `a_wrong_current_password_changes_nothing`, `refuses_forged_tokens` |
| A08. Software or data integrity failures | A deployer can check that this repository's release workflow built and signed an image. A migration that was merged cannot change. The database refuses to edit or delete a record of changes | [Check the image](../guides/run-the-image.md#1-check-the-image); `cargo xtask migrations`; [ADR 0046](../adr/0046-refuse-edits-to-records-of-changes.md) |
| A09. Security logging and alerting failures | Each change to who may do what is recorded, with who made it. A refresh token used twice is logged once for its session, and refused sign-ins once every 5 seconds at most for each reason; neither line says who. Refusals are counted. **No alert is raised:** a project adds its own | `admins_read_every_modules_changes_in_one_list_over_rest`; [ADR 0133](../adr/0133-log-reused-tokens-and-refused-sign-ins-and-count-denials.md) |
| A10. Mishandling of exceptional conditions | Errors go through one type, which keeps the cause for the log and tells the client only "internal error". Shipped code may not `unwrap`, index or call `panic!`. Each request has a time limit, and so have the wait for a request's headers, a client that takes nothing of its answer, and each try of a job. A client that reads its answer slowly, but takes about 200 KB of it in a minute, has none, and holds one of the connections that are served at once, 1,024 by default | `internal_errors_keep_their_source_out_of_the_message`, `a_connection_that_sends_its_headers_slowly_is_closed`, `a_client_that_takes_nothing_of_its_answer_frees_its_slot`, `the_connection_cap_bounds_how_many_are_served_at_once`; [ADR 0063](../adr/0063-refuse-indexing-slicing-and-panic-outside-tests.md) |

### CWE Top 25, 2026

The [25 most dangerous software weaknesses](https://cwe.mitre.org/top25/archive/2026/2026_cwe_top25.html), by kind.

| Weakness | What counters it |
|---|---|
| Cross-site scripting (CWE-79) | The API answers with JSON. A download comes as an attachment, with `nosniff` and a sandboxing Content Security Policy, so a browser does not open it as a page of the API's (`users_upload_download_list_and_delete_their_own_files`). GraphiQL, the one page, is off by default |
| Command and code injection (CWE-78, CWE-77, CWE-94, CWE-98) | The server starts no other program, and loads no code or template while it runs |
| SQL injection (CWE-89) | A05, above |
| Missing or incorrect authorization, and ways around it (CWE-862, CWE-863, CWE-284, CWE-269, CWE-288, CWE-306) | Complete mediation, above. REST and GraphQL call the same use cases, so neither is a way around the other |
| Improper authentication (CWE-287) | A07, above |
| Path traversal and dangerous uploads (CWE-22, CWE-434) | The server names each stored file by an id that it made. A file's name may hold no separator, and is only ever sent back. Nothing that is uploaded is run. It is **not scanned for malware**, nor is its content checked against the type that its uploader gives |
| Deserialization of untrusted data (CWE-502) | What comes in is read as JSON or form fields, into plain data types, which name no code to run. Its size and its nesting are limited |
| Memory errors (CWE-416, CWE-787, CWE-125, CWE-122, CWE-121) | Safe Rust: `unsafe` is forbidden in every crate of the workspace. The crates it uses do hold some, and are updated and checked as A03 says |
| Improper input validation (CWE-20) | Allowlists for what comes in, above. Text with a NUL is refused before it reaches the database (`a_nul_in_text_is_refused_before_it_reaches_the_database`) |
| Server-side request forgery (CWE-918) | A01, above. Email providers and telemetry backends are sent nothing through a redirect (`redirects_are_not_followed`, `exporters_follow_no_redirect`). An identity provider's is followed to read its keys, five times at most, and never from `https` to `http` (`redirects_never_leave_https`). The S3 client follows those of the file store that the settings name |
| Exposure of sensitive information (CWE-200) | A10, above. Types that hold a secret leave it out when they are printed (`debug_output_redacts_secrets`), and CI looks for code that would log one |
| Protection mechanism failure (CWE-693) | Fail-safe defaults, above: the server refuses a token that it cannot check, and an attempt that it cannot count. While it cannot fetch an identity provider's keys anew, it goes on with those it has |

Three more that a web API must counter, though they are not in that list: hard-coded credentials (CWE-798; the server holds none, only the settings for development name any, for services on the developer's own machine, and CI scans every commit for secrets), use of resources without limits (CWE-770; promise 5) and cross-site request forgery (CWE-352; A01).

For **promise 5**, these tests show the limits: `a_body_over_64_kib_is_refused_unread`, `a_value_nested_too_deep_is_refused_before_it_is_parsed`, `a_request_runs_one_costly_field_whatever_its_aliases`, `a_hash_waits_while_every_permit_is_taken`, `an_anonymous_upload_is_refused_before_its_body_is_read`, `a_client_that_takes_nothing_of_its_answer_frees_its_slot` and `the_connection_cap_bounds_how_many_are_served_at_once`.

## How the evidence stays true

Run any test that this page names with `cargo test --workspace <its name>`. CI runs all of them on each push to `main`, and on a branch those that its change can affect ([what CI runs](../testing.md#what-ci-runs)).

| Check | What it would catch | When it runs |
|---|---|---|
| Tests | A promise that a change breaks | Each push, for what the change can affect |
| Clippy, with every warning an error, and `unsafe_code = "forbid"` | `unwrap`, indexing and `panic!` in shipped code; any `unsafe` | Each push |
| `cargo xtask architecture` | A use case that does not ask the authorizer, I/O in the rules, an action that is not pinned | Each push |
| ast-grep | `format!` passed straight to a query, a secret in a log, a request that acts as the system | Each push |
| CodeQL | Flows from a request to a dangerous use | Each pull request |
| Verus, `cargo xtask prove` | An input for which a policy's wildcards, or the span in which a late job may still revoke a token, break their contract | Each push that can affect them |
| Betterleaks | A secret in any commit | Each push |
| cargo-deny and Grype | A known vulnerability in a crate or in the image | When dependencies or the image change, and each Monday |
| Fuzzing | Text that crashes a parser of the domain | Each pull request that can affect one, and each night |
| Schemathesis and graphql-cop; ZAP and Nuclei | What a running server does with requests made to break it | Each pull request that can change the server; each push to `main`, and each week |
| A reviewer that did not write the change, a coding agent since 2026-12-23 | What no check looks for | Each pull request, as a rule that nothing enforces |

## What this does not claim

- **Nobody independent has checked it.** There has been no outside review, no penetration test and no load test. One review compared the code with the threat model, a coding agent's, on 2026-12-11 and 2026-12-12. It read 0.1.0's code, and what has merged since has not been compared with the model as a whole. Coding agents read `main`'s code again by 2026-12-16. Changes after that were reviewed one at a time, but for [those that record no review, or only their author's](ai-assisted-delivery.md#adoption-evidence). The first review found four high vulnerabilities, and the work after it found more. [The register](maintenance-plan.md#vulnerability-and-security-operations-loop) lists each one that has a published advisory, with its fix. For the rest, read [known issues](known-issues.md#known-issues) and the [changelog](../../CHANGELOG.md).
- **It is not free of known problems.** Those that are open, with a way around each, are in [known issues](known-issues.md#known-issues). Those that count here:
  - many large transfers at once can use up the memory (KI-06);
  - with several instances and no shared cache, a signed-out access token works on the others until it expires (KI-20).
- **The newest release does not have all of it.** This page is about `main`. 0.3.0 does not have a Postgres on another machine prove who it is: name `sslmode=verify-full` in its database URLs (KI-47). Nor does it refuse an identity provider's RSA key shorter than 2048 bits (#398): have the provider sign with one of 2048 bits or more, and publish no shorter one. Nor does it stop a key that an identity provider withdrew from working while the provider publishes no other key for signatures that the server can read (KI-48): publish one that it can, with a `kid`, as you withdraw the old one. Nor does it log refused attempts once every 5 seconds at most for each flow, so one address can fill its log with them (KI-45): add `identity_application::attempts=warn` to what `RUST_LOG` holds. Nor does it keep each pool's connections open from the start of `serve`, so one address can fail requests of a server that has few database connections open (KI-46): limit requests and connections for each address in front of the server. With `FILES_STORAGE=local`, it lets the machine's other users read what people upload: `chmod 700` the directory, where it belongs to the server's user (KI-49). It puts the token of each emailed link in the query string: keep that of `/verify-email` and `/reset-password` out of the web app's logs and analytics, and send both pages with `Referrer-Policy: no-referrer`; or, where `APP_WEB_URL` has a `#`, keep what follows it out of analytics (KI-50). In 0.3.0, a policy's `Deny` with `${principal:Id}` stops no caller who is not signed in: deny those in a statement of their own, with `"Null": { "principal:Id": "true" }`, in a policy attached to `anonymous` (KI-51). Where 0.1.0 or 0.2.0 ran before it, and people sign in through an identity provider, a `files:EraseOwnerFiles` job that one of them left can delete the files of an account that a deleted user made again: leave a dead one until the fix runs (KI-52). In 0.3.0, a worker that takes a deleted user's erasure at once can delete the account a moment before their tokens stop: take their roles, groups and policies away first (KI-54). Where requests may run for over a minute, a token that a service account buys while it is being deleted can work again an hour later, until it expires: keep `APP_REQUEST_TIMEOUT_SECS` at 60 or less (KI-53). How long 0.3.0 takes to answer a request for a password reset tells whether the address has an account, as signing up does: lower `AUTH_LIMIT_PASSWORD_RESET_PER_ADDRESS` (KI-55). And in 0.3.0, a body sent a byte at a time takes thousands of times its size in memory, from a caller who has not signed in: have the proxy in front of the server take each body whole before it passes it on, as nginx does by default (KI-58). Nor does 0.3.0 close a connection whose client reads nothing of its answer, so that 1,024 of them shut everyone else out: have that proxy read each answer as it comes, as nginx does by default too (KI-59). The [changelog](../../CHANGELOG.md#unreleased) lists what else waits for a release.
- **A flood is the project's to stop.** By default, only signing in, signing up, changing a password, asking for an emailed link and asking for a service account's token have a limit: one for each address, and for signing in, changing a password and the links one for each account too. Every other route has one once a project sets `APP_RATE_LIMIT_PER_PRINCIPAL` and `APP_RATE_LIMIT_PER_ADDRESS`, or limits requests at its proxy. The connections served at once, 1,024 by default, are one count for everyone. None of it stops thousands of addresses.
- **An identity provider's tokens are the provider's to stop.** With `AUTH_PROVIDER=oidc`, the server cannot revoke one: it works until it expires, even once its user has signed out or been blocked there ([keep them short-lived](../guides/use-an-identity-provider.md#tokens-are-not-revoked)). A policy that denies everything stops its user from the next request.
- **A deployment is not secure because Bento is.** TLS at the proxy, who can reach the database, backups, alerts, and a second factor, which takes an identity provider, are each project's. The threat model lists [what each project adds](threat-model.md#change-and-completion).
- **The crates it uses are not read line by line.** The scans know only the vulnerabilities that someone has published.
- **Proofs and fuzzing cover little.** Two functions are proved: the one that matches a policy's wildcards, and the one that says how long a late job may still list a revoked token. The fuzzer reads only the parsers of the domain.

## Completion check

- [x] Each promise names the requirement or the threat that it answers.
- [x] Each of the threat model's trust boundaries is here.
- [x] Each entry of the OWASP Top 10 of 2025 and of the CWE Top 25 of 2026 has an answer.
- [x] Each test named here is in the code.
- [ ] Someone who did not build bento-rs has checked the argument. Nobody has.
