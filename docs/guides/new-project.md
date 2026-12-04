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

This rewrites every `bento-rs` and `bento` in tracked files: the binary name, the database name and credentials in `docker-compose.yml`, `.env.example` and CI, the default issuer of access tokens, the docs, and the license holder. If the `origin` remote points at your new repository, the repository URL becomes that. Only this guide is left as it is, because it describes the template you started from. Review the result with `git diff`.

## 3. Keep or drop the example modules

`identity`, `access` and `notifications` give the API accounts, sign-in, roles and email; most projects keep them. `identity` and `access` find users through `users-contracts`, so keep `users` as well, and extend it with your own profile fields.

`orders` exists to show how modules talk and how use cases check the caller. Remove it once you have a module of your own:

1. Delete `modules/orders`.
2. In the root `Cargo.toml`, remove its crates from `members` and `[workspace.dependencies]`.
3. In `server/Cargo.toml`, remove its dependencies.
4. In `server/src/modules.rs`, remove its field, its repository in `Adapters`, `postgres` and `in_memory`, its wiring in `wire`, and its entry in `migrators()`. In `app.rs`, remove its `.merge(...)`. In `graphql.rs`, remove it from `Query`, `Mutation` and `build_schema`.
5. Remove its tests from `server/tests/api/rest.rs` and `graphql.rs`.
6. The `support` role grants `orders.read_any`. Remove the grant with a new migration in `modules/access/infrastructure/migrations/` (`UPDATE access.roles SET grants = array_remove(grants, 'orders.read_any') WHERE name = 'support';`) and in `default_roles()` in `modules/access/infrastructure/src/memory.rs`.
7. Run `UPDATE_SNAPSHOTS=1 cargo test -p server --test api schema`, then the checks below.

Then add your own modules: [add-a-module.md](add-a-module.md).

## 4. Configure sign-in and email

- **`AUTH_JWT_SECRET`** signs access tokens. The one in `.env.example` is public: give every deployed environment its own, at least 32 bytes (`openssl rand -base64 48`), kept in your secret store.
- **`APP_WEB_URL`** is your web app. Verification and password-reset emails link to its `/verify-email?token=…` and `/reset-password?token=…` pages, which post the token to `POST /api/v1/auth/verify-email` and `POST /api/v1/auth/reset-password`.
- **`MAIL_SMTP_URL` and `MAIL_FROM`**: your email provider's SMTP relay (`smtps://user:password@smtp.example.com:465`) and a sender address on a domain set up for it (SPF and DKIM).
- **Rate limiting**: put it in front of `/api/v1/auth/*` (at a proxy or gateway, or as a tower layer) before real users arrive. It is not included.
- **The first admin**: sign up, then run `my-api grant-role you@example.com admin` against the database (`cargo run -p server -- grant-role …` in development).

See [Configuration](../architecture.md#configuration) for every variable.

## 5. Make it yours

- Rewrite `README.md` for your project.
- Check the copyright holder in `LICENSE`, or replace the license.
- Update the first section of `AGENTS.md` ("What this is") so agents know what the product does.
- Keep `docs/adr/`. The records explain the architecture you inherited. Add your own from `0011` on.

## 6. Check and push

```sh
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
git add -A && git commit -m "chore: start my-api from bento-rs" && git push
```
