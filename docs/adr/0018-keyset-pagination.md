# 0018. Page lists by keyset, with opaque cursors

- Status: accepted
- Date: 2026-12-04

## Context

Lists were paged by offset: `?limit&offset` over REST, `limit` and `offset` arguments over GraphQL, and `LIMIT … OFFSET …` in SQL. The request was for the best way to page lists, whether page numbers or cursors.

Offsets have two flaws:
- **Pages drift.** A row added or removed before a page shifts every page after it. A client walking the list sees an item twice, or never sees it. Files get deleted, and two servers whose clocks differ can give a new row a time older than the last one written.
- **Deep pages are slow.** Postgres reads every row before the offset, then drops it. On a table of 200,000 rows (Postgres 18), a page 100,000 rows in read 100,021 rows from the index, 1,526 buffers. Seeking to a cursor read 21 rows, 4 or 5 buffers, at any depth.

Page numbers are offsets under another name: page 5,000, at 20 items a page, is `OFFSET 99980`. The total that "page 3 of 12" needs is a `count(*)`, which reads every row that matches, on every request.

Alternatives:

- **Page numbers and a total count.** The familiar numbered pages, with both flaws and a count on every request. People rarely jump to page 37 of a list of orders. They page forward or back from where they are, or they search.
- **Keyset, with the key in the query** (`?after_created_at=…&after_id=…`). It works, but each list documents its own key, clients build positions themselves, and a list can never change its order without breaking them.
- **Cursors that hold an offset**, as some GraphQL libraries make them by default. They are opaque, but they drift and slow down as offsets do.
- **Signed or encrypted cursors.** They would hide where an item is in its list. But a cursor holds only what the page already shows, an item's time and its id, and every list checks who may see what it returns. Plain cursors cost nothing to read, and no key rotation can make them expire.
- **GraphQL lists with a `limit` and a cursor**, in place of connections. Relay's cursor connections are what GraphQL clients already know how to page through (Relay, Apollo, urql), and async-graphql builds them.
- **Oldest first**, the order the lists had. The newest items would come last, and a REST client could reach them only by walking every page. People mostly look for recent orders, files and failures.
- **`Link` headers** (RFC 8288), as GitHub's REST API sends them. The body already has the cursors, and a link needs the server's public URL, which a server behind a proxy does not know.

## Decision

- **Every list that grows with use is paged by keyset.** That covers users, a customer's orders and an owner's files, and the lists added later. Lists that admins write, and that stay small, come whole: policies, roles, a user's roles and feature flags.
- **Lists are newest first**, as Stripe's are. The first page holds the most recent items. The next page, `after` a cursor, holds older ones, and the previous page, `before` a cursor, newer ones.
- **The kernel holds the model** (`shared/kernel/src/page.rs`).
  - **`PageRequest`** asks for up to `limit` items: 20 by default, at most 100. It reads forward from the start or after a cursor, or backward from the end or before one.
  - **`Page<T>`** has the items in the list's order, a cursor for each, and whether items lie before and after it.
  - **`Cursor`** is opaque: versioned bytes in base64url, at most 128 characters. A cursor that is malformed, too long or of an unknown version fails with `page.invalid_cursor` (422), as a cursor from a list in another order does. Whether a page gave it is not checked: a cursor is only a position, and the list checks who may see what it returns. A limit that is not a whole number from 1 to 100, such as `-1`, fails with `page.invalid_limit`.
  - **`TimeAndId`** is the order of every list so far: newest first by creation time, then by id, which makes each position unique. Another order is a new `CursorKey`, with a kind byte of its own.
- **Adapters read one row more than the page holds**, so no count is needed to know whether another page follows.
  - Postgres compares row values, `(created_at, id) < ($1, $2)` for older rows, and reads the same index either way. `platform::database::push_page` writes the condition, the order and the limit.
  - The in-memory adapters page with `PageRequest::read`, in the same order, with times to the microsecond, as Postgres keeps them. An adapter converts only the rows on the page (`PageRequest::try_page`): the row read past it only says that more follow. Both pass the same contract checks: pages in both directions, ties on time, and a new row that does not move the next page.
- **REST** takes `?limit&after` or `?limit&before` and returns `{ "items": […], "nextCursor": "…", "previousCursor": null }` (`web::PageDto`). `nextCursor` is `null` on the last page, and `previousCursor` on the first. A page read from a cursor gives the other cursor without looking past it: if every item on that side was deleted since, it leads to an empty page. Looking would cost a query more for every page, for a case that clients see as the end of the list.
- **GraphQL** returns Relay connections: `first` and `after`, or `last` and `before`. A connection has `edges { cursor node }`, `nodes` and `pageInfo { hasNextPage hasPreviousPage startCursor endCursor }`. Asking for both directions at once is refused. `web::graphql_page` reads the arguments, and `web::connection` builds the connection.
- **No migration.** The indexes that served the offsets, `(created_at, id)` and `(<owner>, <time>, id)`, serve the cursors as they are.

## Consequences

- **Pages hold still, and cost the same at any depth.** A row added or removed elsewhere does not move the next page, and the hundredth page reads as many rows as the first.
- **No numbered pages, and no totals.** Clients page forward and back from where they are. A screen that needs "page 3 of 12" needs a count, and offsets, from a port method of its own. That method should be limited to lists that stay small.
- **API clients must change.** A REST list's body is an object now, not an array, a GraphQL list field returns a connection, and both list newest first. Projects with clients already in use should keep the old routes and fields until those clients have moved.
- **`hasPreviousPage`, paging forward, is true whenever the page started from a cursor**, and so is `hasNextPage` paging backward, without checking that an item still lies on that side. Relay's specification leaves this to the server, and checking would take a second query.
- **A cursor outlives its item.** It holds a position, not a reference to the item, so it still reads the next page after the item is deleted.
- **Cursors are not secret.** Each holds an item's time and id, which the page shows anyway. They need no protection beyond the list's own authorization.
- **Each new order needs its own key and index.** A list sorted another way (by name, by total) needs a `CursorKey` that makes every position unique, usually by ending in the id, and an index in that order.
