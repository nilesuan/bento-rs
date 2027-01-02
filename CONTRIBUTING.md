# Contributing

Thank you for coming by. Whether you fix a typo or add a module, by hand or with a coding agent, you are welcome here, and this page takes you from the idea to the merge.

- **Looking for somewhere to start?** Take a [good first issue](https://github.com/nilesuan/bento-rs/labels/good%20first%20issue). Each says what to change, where, and how you will know that it works. Say in it that you are on it, so that nobody does the same work.
- **You don't need to know the whole repository.** Each module can be read, changed and tested on its own (`cargo test -p 'orders-*'`), and a check that fails says how to fix what it found.
- **Stuck?** Ask in the issue, or open a draft pull request and say where. Half a change with a question is a fine way to start.

This repository is AI-first: coding agents write most of its changes. The same rules apply to them and to people. The [code of conduct](CODE_OF_CONDUCT.md) says how we treat each other, and [GOVERNANCE.md](GOVERNANCE.md) who decides what.

## Before you start

- Read [AGENTS.md](AGENTS.md): commands, rules and the definition of done, and the folders that have instructions of their own, such as [modules/AGENTS.md](modules/AGENTS.md), with the recipes for work in a module. Agents read them too.
- For anything bigger than a small fix, open an issue with the **Task** template first. It asks for a goal, acceptance criteria and what is out of scope. A good issue is the best prompt you can give an agent.
- For a new module or feature, answer [what to decide first](docs/decide-first.md) in that issue, in its **Decisions** field: who may use it, what it records, whose data it keeps and for how long, and what will show that it is used.

## Workflow

1. Branch from `main`: `<type>/<short-description>`, for example `feat/order-refunds`. If you can't push to this repository, do it in [your own fork](https://github.com/nilesuan/bento-rs/fork).
2. Make the change, following AGENTS.md and the AGENTS.md of each folder you change.
   - **Style:** code follows the [Rust Style Guide](https://doc.rust-lang.org/style-guide/), which `cargo fmt` applies, clippy's lints, and the [conventions](docs/conventions.md) of this repository.
   - **Tests:** new behaviour comes with its tests, in the same pull request, at the lowest level that can show it ([testing](docs/testing.md)). The fix of a bug comes with a test that fails without it.
3. Check your change as CI will, committed or not:
   ```sh
   cargo xtask check
   ```
   It ends with a table of what passed and what failed, and names what it could not run here, such as a check whose tool you don't have, with the command that installs it ([testing](docs/testing.md#check-a-change)). `--fix` first formats the code, and writes the snapshots of the API anew.
4. Add an entry to the Unreleased section of [CHANGELOG.md](CHANGELOG.md) for a notable change. A fix says what a project built on Bento must change to get it.
5. Open a pull request with the template and link the issue.
6. CI must be green. On a pull request, it checks the packages your change can affect, and builds the image when the binary can change ([testing](docs/testing.md#what-ci-runs)). A push to `main` checks everything. A pull request from a fork gets the same checks. GitHub may hold them until the maintainer lets them run, so a check that waits is nothing you did wrong. Twelve of them show twice: `Format and lint`, for one, says how it ended, and `Commit checks / Format and lint` has its log.
7. Every pull request is reviewed before it merges, whoever wrote it. In this repository, coding agents have reviewed and merged since 2026-12-23, as the maintainer decided. The reviewer has not seen the reasoning behind the change, and reads it at its final commit. The change merges once every required check has passed.

## Work in more than one checkout

A git worktree holds a second change beside the first. It builds in a folder of its own, `target/`, and a new one compiles every dependency again, unless you copy them from a checkout that has:

```sh
git worktree add ../my-change -b feat/my-change origin/main
cargo xtask copy-dependencies ../my-change
```

Run it in the checkout that is built: it copies from the one that you are in to the one that you name. That one then compiles only the workspace's own crates: its first `cargo build` takes 50 seconds with the copy, instead of 173 on 4 cores. A project that starts as a copy of this repository can take them the same way, and a checkout that was filled can fill the next.

Copy before you build anything there, `cargo xtask` included, and from a checkout whose tests are built too, which need more dependencies. The command refuses a checkout where something is compiled, since the two builds may not fit together: run `cargo clean` in it first. If a dependency misses a file there, `cargo clean -p <crate>` has Cargo compile it again.

Never let two checkouts build in one folder, as `CARGO_TARGET_DIR`, or a `target-dir` or `build-dir` in Cargo's configuration, can make them. Cargo then takes what it compiled of one's code for the other's, and a test passes on code that it never read ([ADR 0114](docs/adr/0114-give-each-checkout-its-own-build-folder.md)).

## Reviewing a pull request

CI already checks formatting, lints, tests, proofs, the dependency rule, the GraphQL snapshot and the OpenAPI snapshot, and fails a change that breaks a client of REST or of GraphQL, unless `server/openapi-breaking.md` or `server/graphql-breaking.md` declares it. Reviewers focus on what machines can't check:

- Does it do what the issue asked, and nothing more?
- Are the business rules in the domain and the use cases, rather than in handlers, resolvers or adapters?
- Does every use case that reads or changes data ask the authorizer about its caller (`&Actor`) first, and do the tests try the callers who must be refused: another user, someone no policy allows, nobody signed in? Does a new action have a place in a built-in policy, or a reason not to?
- Do passwords, tokens and other secrets stay out of logs, `Debug` output and error messages?
- Do the tests show the behaviour, or do they just execute the code?
- Does each new or changed contract in a `verus!` block promise all that the function should do, and no less than before? A proof shows only that the code keeps its contract ([ADR 0091](docs/adr/0091-prove-what-tests-cannot-cover-with-verus.md)).
- Is every new dependency needed, and is it in the right layer?
- Does it change `.github/`, a `build.rs`, a procedural macro or `.cargo/`? Read that first. GitHub runs a pull request's own workflows, so one of them could leave out a check, or a part of CodeQL's scan. The others run wherever CI builds the code, and could change what a check says ([ADR 0141](docs/adr/0141-let-no-pull-request-choose-its-checks-or-get-a-token.md#consequences)).
- Do new error codes follow `<module>.<snake_case>`, with no shipped code changed?
- Are the `server/schema.graphql` and `server/openapi.json` diffs intended, and backward compatible ([ADR 0037](docs/adr/0037-what-the-api-promises-its-clients.md))? A REST change shows in `server/openapi.json`. The jobs REST compatibility and GraphQL compatibility do not catch every break, such as something deprecated that goes too soon (ADRs [0090](docs/adr/0090-fail-a-change-that-breaks-a-rest-client-unless-it-says-so.md) and [0238](docs/adr/0238-fail-a-change-that-breaks-a-graphql-client-unless-it-says-so.md)); and is each line a change adds to `server/openapi-breaking.md` or `server/graphql-breaking.md` a break ADR 0037 allows, with its replacement, and in the changelog?
- Does each number that grew in `server/queries.txt` have a reason? It says how many queries a list makes of the database, for whoever reads it ([ADR 0235](docs/adr/0235-keep-how-many-queries-each-list-makes.md)).
- Are migrations only added, never edited, and deleted only with their whole module?
- Are the docs and the AGENTS.md files still true?

## Commits

[Conventional Commits](https://www.conventionalcommits.org/), scoped to a module or crate where it helps: `feat(orders): add refunds`, `fix(users): trim names`, `docs: explain contracts`. Types: `feat`, `fix`, `docs`, `refactor`, `test`, `chore`, `ci`.

## Keep secrets out of commits

The Secrets job of CI reads every commit of a branch for a secret, such as a token, a key or a password in a URL, with [Betterleaks](https://github.com/betterleaks/betterleaks) ([ADR 0061](docs/adr/0061-scan-every-commit-for-secrets-with-betterleaks.md)). By then the secret has been pushed, and it stays in the branch's history: rotate it, then take it out. A pre-commit hook runs the same scan on what each commit adds, before the commit is made. It needs Docker. Install it once, from your clone:

```sh
hook="$(git rev-parse --git-path hooks)/pre-commit"
if [ -e "$hook" ]; then echo "$hook exists: add the commands below to it"; else
cat > "$hook" <<'EOF'
#!/bin/sh
# Scans what this commit adds for a secret, as the Secrets job of CI does
# (CONTRIBUTING.md). GIT_INDEX_FILE names the index the commit is made
# from, which `git commit -a` and `git commit <path>` build apart. The
# settings come from that index too, as CI reads them from the commit.
top=$(git rev-parse --show-toplevel) &&
common=$(git rev-parse --path-format=absolute --git-common-dir) &&
config=$(git cat-file blob :.github/betterleaks.toml) &&
exec docker run --rm -e GIT_INDEX_FILE -e "BETTERLEAKS_CONFIG_TOML=$config" \
  -v "$top":"$top":ro -v "$common":"$common":ro -w "$top" \
  ghcr.io/betterleaks/betterleaks:v1.10.1@sha256:f345c1ac502abc51ec334c3d815ad18a79fb1509555fc4496b2cb88e760681b3 \
  git --pre-commit --staged --redact --no-banner .
EOF
chmod +x "$hook"; fi
```

The hook serves every worktree of the clone. When it stops a commit, take the secret out of the files, and keep it in `.env`, which git ignores, or in a secret store. A value that is no secret, such as a password that a test sends, may be allowed in [`.github/betterleaks.toml`](.github/betterleaks.toml), with the maintainer's agreement, in the commit that adds it: the hook reads the settings that the commit holds. `git commit --no-verify` skips the hook, for when Docker is not running, never to commit what it found: CI scans the commit anyway.

## Security

Report vulnerabilities privately, as [SECURITY.md](SECURITY.md) describes, never in an issue or a pull request.

## Architecture decisions

Decisions that change the architecture, a rule, or the stack get an ADR in [docs/adr/](docs/adr/), in the same pull request.

## License

By contributing, you agree that your contributions are licensed under the [MIT License](LICENSE), and that what `cargo bento new`, `cargo xtask new-module`, `new-use-case` and `new-migration` write of them into a project is that project's, to use under any license and [without the notice](README.md#license). You say that you have the right to license them so: you wrote them, by hand or with a coding agent, or whoever owns them lets you. [GitHub's terms](https://docs.github.com/en/site-policy/github-terms/github-terms-of-service#6-contributions-under-repository-license) ask the same of everyone who adds to a repository that has a license.
