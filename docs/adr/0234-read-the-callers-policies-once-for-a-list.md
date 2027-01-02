# 0234. Read the caller's policies once for a list

- Status: accepted
- Date: 2027-01-01
- Amends [0071](0071-ask-about-each-item-a-list-returns.md): the first request gives what asks about the items, with what was read of the caller for it
- Amends [0080](0080-check-that-use-cases-authorize.md): `PolicyAuthorizer` names its exception for `decider_for` too, and so does what that gives, `HeldPolicies`
- Amends [0120](0120-count-an-ask-only-when-its-answer-is-heeded.md): what the first request gives asks too, and may not be dropped

## Context

A list asks about itself before it reads a page, and about each item on the page before it returns any ([ADR 0071](0071-ask-about-each-item-a-list-returns.md)). Each of the two read the caller's groups, roles and policies from Postgres: for a page of orders, two of its three queries were the same one. The list of recent changes asked three times, for itself and for two modules' own lists. On 2026-12-30, with one core for the server, the two reads took about 35% of the time of a page of 20 orders, and a copy that read once, by the first of the ways below, served 17 to 29% more pages a second (#526).

Three ways to read them once:

1. **Ask everything once the page is read.** The smallest change, and the one that #526 measured. But a caller who may not list still makes the server read a page, and how long the refusal takes may tell them whether there is anything on it.
2. **Keep the policies for a moment**, by caller, in front of `PolicySource`. Every request gains, but a role that was taken away goes on counting until the cache forgets it. [ADR 0009](0009-access-module.md) leaves room for that, and #526 leaves it out.
3. **Let the first answer bring what asks about the rest.**

## Decision

**A list asks with `authorizer.authorize_first(actor, &request)`**, before it reads anything. It fails as `authorize` does. Otherwise it gives the caller's `Permissions`, whose `authorize_each(&requests)` asks about the items on the page, and refuses the page where one is refused, with what was read for the first request:

```rust
let permissions = self.authorizer.authorize_first(actor, &request).await?;
let page = self.orders.list(page).await?;
permissions.authorize_each(&each).await?;
```

- **Only an allowed first request gives `Permissions`**, so no use case can hold what a caller may do without having asked about them. They are of that one caller, whom no method lets a use case change. They borrow the caller's `Actor`, so the compiler refuses code that keeps them past the request.
- **The port stays open to a project's own adapter.** `authorize_first` asks a `Decider`, which `Authorizer::decider_for(actor)` gives. Its default asks the authorizer again each time, as before. Access's `PolicyAuthorizer` reads the policies there, and decides each request as it decides one alone: only the read is shared, not the time or the facts that a policy tests. An adapter says what it refuses in `decide`, which the default asks: `authorize_first` does not go through an `authorize` or `authorize_each` of its own.
- **Each refusal is recorded once, by the authorizer that the use case asked**, and so counted once in `access.denials` ([ADR 0133](0133-log-reused-tokens-and-refused-sign-ins-and-count-denials.md)). An authorizer that wraps another and allows whatever it allows, as the one that counts does, hands on the other's `Decider`. One that refuses more must not: it keeps the default, which asks it.
- **The list of recent changes asks its questions in one `authorize_each`**: it knows all of them before it reads anything.
- **`cargo xtask architecture` counts both as asks.** It refuses a use case that drops what `authorize_first` gives, by `let _ = ….await?;` or as a statement, since that one never asks about its items. So does the ast-grep rule `no-dropped-authorization`. `kernel::testing::FakeAuthorizer::reads()` says how often the policies would have been read, and a test of each list holds that at one.

Three kinds of use case still ask twice, each with a read of its own:

- **An upload of unknown size** asks before it takes the content, and again once it knows the size. The content may take minutes to come.
- **One that holds another**, as `Reorder` holds `GetOrder` and `PlaceOrder`: each asks for itself, whoever calls it.
- **A change that is refused**, where `authorize_or_hide_unless_readable` asks whether the caller may read the thing, to answer with a 403 or a 404: cancelling an order, deleting a file or a user, retrying or deleting a dead job, and disconnecting an app. A change that is allowed reads them once.

## Consequences

- **A list makes one query less, and the list of recent changes two.** Measured as built, on 2027-01-01, with one core for the server: 1,030 pages of 20 orders a second before and 1,270 after, the medians of six pairs of runs in turn, of which each showed 14 to 29% more. Of recent changes, 470 and 690 (three pairs).
- **What is taken from a caller while a page is read counts from their next request**, as it does for a read of one thing. Before, a list noticed it where it happened between its two reads, a few milliseconds. Accepted in #526.
- **Nothing that a client sees changes**: the same callers get the same pages, errors and codes.
- **A project's own lists work as they are**, and read the policies twice until they ask with `authorize_first`. What `cargo xtask new-module` writes does.
- **The check knows `Permissions` where the use case itself names them**, `let permissions = self.authorizer.authorize_first(…).await?;`. In a helper that is given them, only the ast-grep rule, which goes by the method's name, sees a dropped answer.
- **Another slow step between the two requests would stretch what the first point allows.** So a use case that waits on a client or another service in between asks the authorizer again.
