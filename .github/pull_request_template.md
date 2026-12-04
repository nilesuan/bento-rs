## What and why

<!-- One short paragraph. Link the issue: Closes #123 -->

## How

<!-- The key decisions, and anything a reviewer might find surprising. -->

## Checklist

- [ ] `cargo fmt --all`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test --workspace` pass
- [ ] New behaviour has tests at the right level ([docs/testing.md](../docs/testing.md))
- [ ] New use cases check the caller, with tests for the callers who must be refused
- [ ] Behaviour that should reach users gradually is behind a feature, off until an admin turns it on
- [ ] `server/schema.graphql` is regenerated if the GraphQL schema changed
- [ ] Migrations are new files only; no merged migration was edited
- [ ] Docs and AGENTS.md are updated if commands, rules, layout or behaviour changed
- [ ] An ADR is added for any architectural decision
