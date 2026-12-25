# 0129. Let `bento seed` act as the users that it has just created

- Status: accepted
- Date: 2026-12-23
- Amends [0009](0009-access-module.md)
- Amended by [0134](0134-plug-modules-in-through-one-trait.md): each module adds its own data to the seed, with `Parts::seed`, in place of `server/src/seed.rs`

## Context

A new development database is empty. The README's quick start fills it by hand: it signs up with curl, makes the first admin with `grant-role`, and places each order. Issue #220 asks for one command that does it, `bento seed`.

The commands act as the system, which every authorizer allows everything ([ADR 0009](0009-access-module.md)). Some use cases need a person all the same: the caller of `PlaceOrder` becomes the order's customer, so it refuses the system (`actor.require_user()`, rule 13). Until now, only the server's middleware made an actor of a user, from the access token of a request.

Alternatives:

- **SQL fixtures.** They write in every module's schema (rule 4) and skip the domain's rules, each migration can break them, and they hold the hash of a password that everyone knows.
- **Sign in as each customer, with the tokens that signing up returns.** The command would then check, against the list of revoked tokens on the cache server, a token that it was given a moment ago by the same process. It learns nothing from that, and needs one more service.
- **A use case that places an order for someone else.** The API would have to authorize it, for the sake of development data.
- **A script that calls the API.** It needs an instance that serves, counts against the limits on sign-ups, and still needs `grant-role` for the first admin.

## Decision

- **`bento seed` fills a database that has no user**, through the use cases that the API calls: as the system, it signs up an admin and five customers at `example.com`, and gives the admin the `admin` role; as each customer, it places their orders. It prints the addresses.
- **A command may act as a user that it has just created**, `Actor::user(id)` with the id that creating them returned, for what only a user can do. It never acts as a user who was there before, or whose id it was given: the records of changes would then name them for what an operator did ([ADR 0041](0041-record-changes-to-who-may-do-what.md)). The use cases authorize it as they authorize any user, so a customer whom no policy lets place an order cannot place one here either.
- **`SEED_PASSWORD` is the password of every account**, with no default. No setting names the environment, so the command cannot tell development from production: a password set on purpose, and no user yet, are what it goes by.
- **It turns on no feature** (rule 15), and makes nothing where an identity provider keeps the accounts, which then signs people up.

## Consequences

- One command gives a developer an admin and customers to sign in as, and orders to list. As a use case changes, the seed fails to compile, or its tests fail, where a fixture would go stale.
- On an empty production database with `SEED_PASSWORD` set, `seed` makes an admin whom whoever knows the password can sign in as. Only development sets it.
- A seed that fails part-way leaves what it made, and the next one refuses the database: it starts again from an empty one.
- A project replaces the orders with what its own modules keep, in `server/src/seed.rs`.
