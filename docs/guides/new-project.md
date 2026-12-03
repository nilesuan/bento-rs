# Start a new project from bento-rs

## 1. Create the repository

Use the template on GitHub ("Use this template"), or with the GitHub CLI:

```sh
gh repo create my-api --template nilesuan/bento-rs --private --clone
cd my-api
```

## 2. Rename

```sh
cargo xtask rename my-api
```

This rewrites every `bento-rs` and `bento` in tracked files: the binary name, the database name and credentials in `docker-compose.yml`, `.env.example` and CI, the docs, and the license holder. If the `origin` remote points at your new repository, the repository URL becomes that. Only this guide is left as it is, because it describes the template you started from. Review the result with `git diff`.

## 3. Keep or drop the example modules

`users` is often a useful start. `orders` mostly exists to show how two modules talk. To remove a module, for example `orders`:

1. Delete `modules/orders`.
2. In the root `Cargo.toml`, remove its crates from `members` and `[workspace.dependencies]`.
3. In `server/Cargo.toml`, remove its dependencies.
4. In `server/src/modules.rs`, remove its field, its wiring in `postgres`, `in_memory` and `wire`, and its entry in `migrators()`. In `app.rs`, remove its `.merge(...)`. In `graphql.rs`, remove it from `Query`, `Mutation` and `build_schema`.
5. Remove its tests from `server/tests/api/`.
6. If no module uses `users-contracts` any more, you may keep it for future consumers or delete it together with `UserDirectoryService`.
7. Run `UPDATE_SNAPSHOTS=1 cargo test -p server --test api schema`, then the checks below.

Then add your own modules: [add-a-module.md](add-a-module.md).

## 4. Make it yours

- Rewrite `README.md` for your project.
- Check the copyright holder in `LICENSE`, or replace the license.
- Update the first section of `AGENTS.md` ("What this is") so agents know what the product does.
- Keep `docs/adr/`. The records explain the architecture you inherited. Add your own from `0008` on.

## 5. Check and push

```sh
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
git add -A && git commit -m "chore: start my-api from bento-rs" && git push
```
