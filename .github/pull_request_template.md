## What and why

<!-- One short paragraph. Link the issue: Closes #123 -->

## How

<!-- The key decisions, and anything a reviewer might find surprising. What is deliberately left out. -->

## Tests

<!-- What actually ran on this commit, and the result: commands, services, checks by hand. -->

## Operations and release

<!-- New settings, migrations, dependencies, or anything a deployment must do. "None" is an answer. -->

<!-- If an agent wrote this: which one, and what it checked. If this is stacked on another pull request, say which. -->

## Checklist

- [ ] `cargo fmt --all`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test --workspace` pass
- [ ] New behaviour has tests at the right level ([docs/testing.md](../docs/testing.md))
- [ ] New use cases check the caller, with tests for the callers who must be refused
- [ ] Behaviour that should reach users gradually is behind a feature, off until an admin turns it on
- [ ] A new use case has a REST route and a GraphQL field, or "How" says why it lacks one; a field that hashes or checks a password, or sends an email, is guarded by `Costly`
- [ ] A change to who may do what, or to what only admins may change, and what someone does to another user's data, leave a record in the module's `changes`
- [ ] New data about users is erased with them, but for the records of changes; rows that pile up and stop being needed are deleted after a retention period
- [ ] New logs, spans and metrics show what the issue wants to know, and hold no secret or personal data
- [ ] `server/schema.graphql` is regenerated if the GraphQL schema changed, `server/openapi.json` if a REST route or wire type did, and `server/queries.txt` if a list makes more or fewer queries
- [ ] A change that breaks REST or GraphQL clients on purpose declares each finding of that API's compatibility check in `server/openapi-breaking.md` or `server/graphql-breaking.md`, with its date and replacement, and in `CHANGELOG.md`
- [ ] Migrations are new files only; no merged migration was edited, or deleted without its whole module
- [ ] Contracts in `verus!` blocks are unchanged, or "How" says what each new or changed one promises, and links the maintainer's agreement to a change
- [ ] Docs, and the AGENTS.md of each folder changed, are updated if commands, rules, layout or behaviour changed
- [ ] An ADR is added for any architectural decision
- [ ] `CHANGELOG.md` has an entry for a notable change; a fix says what projects must change
- [ ] `framework/UPGRADE.md` says what this asks of a project that takes Bento as packages, if it asks anything ([what counts](../framework/AGENTS.md#rules))
- [ ] `docs/product/` is updated if the release's scope, risks, known issues or evidence changed, or what is kept about users
