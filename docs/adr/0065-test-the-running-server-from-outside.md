# 0065. Test the running server from outside

- Status: accepted
- Date: 2026-12-13
- Amended by [0076](0076-leave-graphiql-and-introspection-off-unless-set-and-pin-graphiqls-scripts.md): the server runs as a deployment that turns neither GraphiQL nor introspection on, and graphql-cop's Introspection, Field Suggestions and GraphQL IDE are accepted no more
- Amended by [0141](0141-let-no-pull-request-choose-its-checks-or-get-a-token.md): DAST scans each pull request that touches what `xtask` is built from, without asking it
- Amended by [0154](0154-limit-what-large-answers-take.md): a GraphQL error that the server marks `SERVICE_UNAVAILABLE`, or `ANSWER_LEFT_OUT` where it had no room, is a server error too
- Amended by [0239](0239-test-rest-from-its-document-and-hold-its-answers-to-it.md): Schemathesis tests REST too, from `server/openapi.json`, as an admin, and fails on an answer that is not as the document says

## Context

Every check of CI reads what the server is made of: its code (clippy, the tests, CodeQL), its dependencies (cargo-deny), its image (Grype), its workflows (zizmor) and its history (Betterleaks). The tests send the server requests, but only those their authors wrote. Nothing sends the running server what a stranger would: input nobody thought of, and the probes of known attacks. The [test report](../product/test-report.md) records no security testing (GAP-05), and the [threat model](../product/threat-model.md) no penetration test.

Tools that test a running service from outside (DAST) do that, and these are free and open source:

- **Schemathesis** (MIT) makes requests from an API's schema, valid and invalid, and checks each answer.
- **graphql-cop** (MIT) checks about a dozen of GraphQL's own risks: introspection, field suggestions, GraphiQL, batches, aliases, mutations over GET, trace mode.
- **ZAP** (Apache 2.0) imports a GraphQL schema, sends its operations, then attacks their arguments with its active scan rules: injections, traversal, and the like.
- **Nuclei** (MIT), with nuclei-templates (MIT), probes for known vulnerabilities, exposures and misconfigurations, a template each.

The server has no OpenAPI document. Its GraphQL API reaches the same use cases as REST (AGENTS.md, rule 9), and its schema is in [`server/schema.graphql`](../../server/schema.graphql), which the schema test keeps equal to the server's. Introspection is on ([KI-17](../product/known-issues.md)), but the depth limit of 10 holds for introspection too ([API contract](../product/api-contract.md)), and refuses the usual introspection query: Schemathesis could not load the schema that way.

On 2026-12-13, the four tools ran locally against the server built from `278f100`, with Postgres and Mailpit from `docker-compose.yml`:

- **Schemathesis 4.35.3** sent 2,514 requests, from 25 examples of each of the 70 queries and mutations, as a user who had signed up, in 53 seconds. None got a 5xx, and none an internal error. 13 operations answered this user only with refusals, and 60 never returned data, since the IDs it made name nothing. An earlier run, with Schemathesis' own check, `not_a_server_error`, reported 57 failures, every one an answer: 49 arguments that async-graphql refused, 6 `NOT_FOUND` and 2 `TOO_MANY_REQUESTS`. That check counts every GraphQL error that names a field as the server's. That run could not make values for the `JSON` scalar of `putPolicy`, either.
- **graphql-cop 1.14** ran 13 checks in 3 seconds. Six found what the threat model already holds: introspection, field suggestions and GraphiQL ([KI-17](../product/known-issues.md)), and the alias, batch and repeated-field checks, which the limits of THR-03 bound: a batch of up to 10 operations, depth 10 and complexity 1,000 per operation, and one field that checks a password or sends an email per request.
- **ZAP 2.17.1**'s API scan sent 919 requests in 43 seconds, 710 of them GraphQL operations, with the user's token. It raised 8 warnings, all on the GraphiQL page that `GET /graphql` serves, 3 of medium risk and none of high: no Content-Security-Policy, anti-clickjacking, `X-Content-Type-Options`, Permissions-Policy or cross-origin policy headers, which the threat model leaves to the proxy; scripts from unpkg.com without integrity attributes, which the [API contract](../product/api-contract.md) records; and HTML where it expected an API's answer. It found no injection.
- **Nuclei 3.11.1** ran 10,144 of nuclei-templates 10.5.4's HTTP templates in 104 seconds. It found 11 things, none above low: GraphiQL at `/graphql` (KI-17), and ten headers that `/` lacks, such as Strict-Transport-Security and Content-Security-Policy, which the threat model leaves to the proxy.

## Decision

- **A workflow of its own, [`dast.yml`](../../.github/workflows/dast.yml)**, starts Postgres and Mailpit from `docker-compose.yml`, builds the server, starts it with a signing key made for the run, waits for `/health/ready`, and signs a user up, whose token the scans send. The token is masked in the log, and the reports leave it out.
- **On a pull request that can change the server**, as `cargo xtask affected` decides for `pull-request.yml` ([ADR 0045](0045-test-in-tiers.md)), or that changes `.github/dast/`, which xtask gives to no package:
  - **Schemathesis fails the job on a server error**: a 5xx, or a GraphQL error that the server marks `INTERNAL_SERVER_ERROR`. It reads `server/schema.graphql`. Its own check is replaced by `server_failure`, in [`.github/dast/schemathesis_hooks.py`](../../.github/dast/schemathesis_hooks.py), which also gives it values for the `JSON` scalar.
  - **graphql-cop reports** what it finds.
- **On each push to `main`, weekly, and from Run workflow, ZAP and Nuclei report** what they find. ZAP's API scan reads `server/schema.graphql`, with the token. Nuclei runs nuclei-templates 10.5.4's HTTP templates, but those that could harm a service (denial of service, fuzzing, intrusive, brute force), and those that send requests to other hosts, such as to check a token with the service that issued it. It calls no out-of-band server (`-ni`), and checks for no update (`-duc`). What they look for, known attacks and misconfigurations, changes with their releases more than with a pull request.
- **Findings are reports, not alerts.** Each tool writes them to the job's summary, and its reports to an artifact kept for 14 days. None uploads SARIF to code scanning: their findings name requests, not lines of code, and the `main` ruleset's code scanning rule names CodeQL alone, so their alerts would hold nothing.
- **A finding is accepted only when a known issue or the threat model already accepts it**, by its title, in the workflow, beside the record that accepts it, with the maintainer's agreement. graphql-cop's Introspection, Field Suggestions and GraphQL IDE are accepted by KI-17, and its Alias Overloading, Array-based Query Batching and Field Duplication by THR-03. An accepted finding still shows in the summary, marked so. Any other is a warning. ZAP's settings can only change a rule's level on every URL, or drop its findings on some: neither marks a finding accepted and still shows it, so ZAP's and Nuclei's findings are all reported, and the maintainer decides which a known issue covers.
- **Each tool runs from its image, pinned by digest, and the templates are pinned by commit**, all updated by hand: Dependabot reads neither a workflow's `env` nor a checkout's `ref`. graphql-cop publishes no versioned image: its newest, of 2025-05-24, holds 1.14, older than its releases 1.15 and 1.16.
- **Neither job is a required check yet.** They become required once DAST has passed on `main`, and on every pull request that changed the server, for four weeks in a row. First, `ci.yml` calls `dast.yml`, as it calls `commit.yml` and `pull-request.yml`: `release.yml` looks for each required check in the run of `ci.yml` on the released commit ([ADR 0059](0059-check-the-workflows-security-with-zizmor.md)), and would refuse every release without it. Then both jobs, DAST scope and DAST, join the `main` ruleset, since a skipped check counts as passed.

## Consequences

- **A pull request that changes the server runs one more job**: the server's build, and a minute of Schemathesis and graphql-cop.
- **A server error fails DAST.** Schemathesis prints the request that reproduces it, and its seed, in the job's public log. A failure that may be a vulnerability is then handled as [SECURITY.md](../../SECURITY.md) says, and discussed nowhere else.
- **The scans reach what a new user may do.** Admins' operations answer them with refusals, and most operations find no data to return. A token with more roles, or data made for the scans, would reach further.
- **The scans aim at the server alone**, which runs on the runner with a database of its own. Nuclei's templates that call other hosts are left out, and it uses no out-of-band server.
- **The tools read `server/schema.graphql`, not introspection**, so turning introspection off for KI-17 changes no scan. graphql-cop's Introspection finding then goes, with its accepted entry.
- **An update of a tool may find more**: its pull request, or the next run on `main`, shows what. A tool's new findings are fixed, or accepted as above.
- **A project made from the template** gets the workflow, Schemathesis' hooks and the accepted findings. It accepts only what its own known issues accept, and makes the jobs required as above.
