# 0067. Check the code for the patterns that the rules forbid, with ast-grep

- Status: accepted
- Date: 2026-12-13
- Amended by [0107](0107-refuse-stds-own-io-in-inner-layers.md): an eighth rule, `no-std-io-in-inner-layers`, refuses std's own I/O in inner layers
- Amended by [0120](0120-count-an-ask-only-when-its-answer-is-heeded.md): a tenth rule, `no-dropped-authorization`, refuses a use case that drops its authorizer's answer
- Amended by [0125](0125-refuse-to-start-where-requests-could-run-each-others-statements.md): a ninth rule, `no-unnamed-statements`, refuses statements without a name
- Amended by [0236](0236-give-the-address-of-a-document-that-a-message-names.md): an eleventh rule, `no-repository-paths-in-messages`, refuses a message that names one of this repository's files by its path

## Context

AGENTS.md's rules are held by checks where a check can see them: the architecture test, clippy, `cargo xtask migrations` and the schema snapshot. Some of the rules that guard secrets and authority have none, and only a review, by a person or CodeRabbit, looks for them:

- rule 14: a type that holds a secret implements `Debug` by hand, and redacts it;
- never record a secret or personal data in a log, a span or a metric, and record spans with `#[tracing::instrument(skip_all, fields(…))]` ([modules/AGENTS.md](../../modules/AGENTS.md#record-what-happens));
- never build `Actor::system()` from anything a request sent;
- rule 13: use cases authorize, never handlers or resolvers.

Each breach is a pattern in the code, of a few lines, that a review can miss.

Queries are SQL text that sqlx sends with their values bound apart. CodeQL's `rust/sql-injection`, in its default suite, follows a request's text into a query, but only from a source that its models name. On 2026-12-13, github/codeql named the arguments of axum's handlers, and no Rust GraphQL crate, so a resolver's argument reaches a query unseen. The threat model had no threat for SQL injection.

[ast-grep](https://ast-grep.github.io), under the MIT licence, matches patterns in a file's syntax tree, from rules written in YAML, and runs each rule's tests. CodeRabbit runs ast-grep 0.51.3 on the files that each pull request changes, with rules of its own, and with a repository's rules where its settings name them ([its docs](https://docs.coderabbit.ai/tools/ast-grep)).

On 2026-12-13, the seven rules below read the 383 Rust files of this branch in 0.16 seconds. They reported two findings: the two queries of [`database.rs`](../../shared/platform/src/database.rs) that put a table's name in with `format!`, a name that the code passes as a `&'static str`. The rule for `Debug` first matched secret-like names anywhere, in a type's name or a field's. It reported 30 types: 28 held hashes, settings, counts or ids, and no secret, and two were tests' fixtures. It now names fields by their exact names.

## Decision

- **Seven rules, in [`ast-grep/rules`](../../ast-grep/rules), each tested in [`ast-grep/tests`](../../ast-grep/tests)**, with code that it must report and code that it must not. [`sgconfig.yml`](../../sgconfig.yml), at the root, names both. None reads tests: files under a `tests/` folder, or a `mod tests`.

  | Rule | Reports | Holds |
  | --- | --- | --- |
  | `no-debug-on-secrets` | A type that derives `Debug` and has a field named `password`, `secret`, `client_secret`, `token`, `access_token`, `refresh_token`, `api_key`, `private_key` or the like | Rule 14 |
  | `no-secrets-in-telemetry` | A `tracing` event or span that names a value of one of those names, or `email`, unless its target ends in `::local_only`, which keeps it from OpenTelemetry and Sentry | Never record a secret or personal data |
  | `instrument-skip-all` | `#[instrument]` without `skip_all`, which records every argument | modules/AGENTS.md |
  | `no-system-actor-in-api` | `Actor::system()` in an API crate, or `web` | Never build `Actor::system()` from a request |
  | `no-authorization-in-api` | A call to the authorizer in an API crate, or `web` | Rule 13 |
  | `no-insecure-token-decoding` | `jsonwebtoken::dangerous`'s decoding, which checks no signature | A token is checked before it is believed ([ADR 0008](0008-identity-module.md), [ADR 0015](0015-identity-providers.md)) |
  | `no-formatted-sql` | `format!` passed as SQL text to sqlx's `query` and its kin, `raw_sql`, or `QueryBuilder` | Values are bound, never written into SQL |

- **A new job of [`commit.yml`](../../.github/workflows/commit.yml), Code patterns, runs `ast-grep test`, then `ast-grep scan`, on every push**, whatever changed. It fails on any finding, and annotates the line. It downloads ast-grep 0.51.3, the version CodeRabbit runs, and checks its SHA-256: ast-grep publishes no image to pin by digest ([ADR 0030](0030-pin-scan-and-sign-the-image.md)).
- **A finding is fixed, not ignored.** Where the code is right and a rule cannot see why, an `// ast-grep-ignore: <rule>` comment on the line above the finding ignores it, with the reason beside it, and with the maintainer's agreement, as [`.github/AGENTS.md`](../../.github/AGENTS.md#rules) says. The two in `database.rs` are the first: `table` is a name from code, which its doc says, and its type, `&'static str`, holds.
- **Each rule matches what it can see**: syntax, never a value's type or where it came from. It errs toward silence, since a rule that reports what is right teaches people to ignore it.
- **CodeRabbit runs the same rules**, once this is on `main`: the repository's settings, in CodeRabbit's app, set `reviews.tools.ast-grep.rule_dirs` to `ast-grep/rules`, and nothing else, inheriting the rest from the organization's. They are not set in a `.coderabbit.yaml`: CodeRabbit reviews a pull request from a branch of this repository with that branch's file ([its configuration source](https://docs.coderabbit.ai/configuration/branch)), so a pull request could change the settings that decide whether it is approved, such as its risk limits.
- **Code patterns becomes a required check of the `main` ruleset** once it has passed on `main`. From then on, a release also needs it: `release.yml` refuses a commit whose push run of `ci.yml` did not pass each check that the ruleset requires ([ADR 0059](0059-check-the-workflows-security-with-zizmor.md)).

## Consequences

- **A pattern that the rules forbid fails its branch's checks**, with the rule's note on how to fix it, in the log and on the line.
- **The rules miss what they cannot see**: a secret under another name, a `Debug` written by hand that prints it, SQL built in a variable before the call, a handler that calls a helper that authorizes. Reviews still look for those, and CodeQL for SQL built from a REST request.
- **A rule that reports what is right costs an ignore comment, each time.** One that does it often is narrowed, its tests first.
- **ast-grep is updated by hand**: its version and SHA-256 in `commit.yml`, and its version in the command of [`.github/AGENTS.md`](../../.github/AGENTS.md#commands). Dependabot does not see it. CodeRabbit moves its own version: keep the job's in step, as CodeRabbit's docs name it. A new version may parse or match differently, and its pull request's job runs every rule's tests and the whole scan.
- **The job reads the rules from the branch it checks**, so a branch can weaken one. The change shows in its diff, as a change to any check does.
- **A project made from the template gets the rules and the job.** It adds Code patterns to its required checks, keeps the rules in step with its own AGENTS.md, and, if it uses CodeRabbit, points it at `ast-grep/rules` in its repository's settings.
