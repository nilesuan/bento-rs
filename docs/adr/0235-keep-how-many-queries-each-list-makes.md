# 0235. Keep how many queries each list makes, and fail a list that makes one for each row

- Status: accepted
- Date: 2027-01-02
- Amends [0201](0201-share-the-tests-helpers-as-a-package.md): `bento-testing` also starts a program on Postgres, and checks the queries of its lists

## Context

A list that asks the database again for each of its rows answers right. Every test passes, since a test has a few rows, and so does a review that does not look for it: the query is often in another file, in a bridge, or behind a GraphQL field of the item. It is slow once somebody has many rows, which is in production.

On 2027-01-02, no list of Bento's did so: each made as many queries for 20 rows as for 2, from 3 for most to 10 for the changes of every module. Nothing would have said so if one began to.

The ways to find it:

1. **Review.** It is what there was.
2. **Measure the time.** A time changes with the machine, and a slow query for each of 20 rows takes less than a shared machine's noise.
3. **Count the queries**, which are the same on every machine.

## Decision

- **One test asks for every list on Postgres with 2 rows, and again with 20**, over REST and over GraphQL, and fails where the second takes more queries. It names the list, and the query that repeats, with how often.
- **It asks for each twice in a row, and the time with fewer queries counts.** What the server reads again now and then, such as the versions of each module's key once a minute, falls to whichever list comes next, and is no query of the list. One for each of its rows comes both times, unless the process keeps what it read. So the list fails too where the first time repeats one query for each row that was added.
- **How many queries each list makes is committed**, in `server/queries.txt`, a line for each, in order. The test fails while a line says something else, as the tests of the schema and of the OpenAPI document do, and `UPDATE_SNAPSHOTS=1` writes the file. So a review sees a list that begins to make one query more for everyone, and one that makes fewer.
- **The lists are found in what the program says of its API**: each `GET` whose answer is an array, or has an array `items`, whatever stands beside it, and each field of `Query` that is a list, or a connection, for as long as it is served ([ADR 0037](0037-what-the-api-promises-its-clients.md)). A list that the table in `server/tests/api/queries.rs` leaves out fails a test that needs no database, which says what to add.
- **A row of the table is data**: the route, the field, and the requests that make one row of the list. Where no request makes one, as for a job that died, a function does. A list whose rows are in the code, as the features are, is asked for once, and its count is kept.
- **The test writes the GraphQL operation itself**, from the schema: every field of the item that needs no argument, in depth. So it also runs what somebody adds to an item next year, which no hand-written operation would select.
- **Everything that runs until the answer is there counts**, tasks that the request spawned included, for that test alone. `platform::testing::every_statement_of` takes the statements from sqlx's own log, on a runtime of one thread, and refuses one of several, where it would miss some in silence. What such a task runs after the answer is left out, since no caller waits for it. Of a transaction, `COMMIT` counts and `BEGIN` does not, since sqlx logs the one and not the other. What sqlx asks for itself is left out: each connection looks up a type that is new to it, such as an enum of a module's, and which list that falls to is chance.
- **A project's table and file list its own modules' lists alone**, as its table of refusals does ([ADR 0201](0201-share-the-tests-helpers-as-a-package.md)). Those of Bento's modules are in this repository. With them, each release that changes one would fail the project's tests, until somebody with a database wrote the file again.
- **`cargo xtask new-module` writes the row and the lines**, and `cargo bento new` the test and the file, so both pass at once. `cargo bento new` gives the file, while the tests write a project's other snapshots when they first run: this test needs a database, and CI writes none.

Rejected besides:

- **A list that may make a query for each row, if it gives a reason.** Nobody has one. `= ANY($1)` and a contract that takes many ids serve every list that there is.
- **A limit of queries for each request**, in the server. It would fail a caller's request for what a developer did.
- **The same test in each module's own crate.** A list's queries are also those of the authorizer and of the bridges, which only the program has.

## Consequences

- **A change to how the modules are put together runs the test before it merges**, as one to a list does: a pull request that changes `server/src/` or `framework/src/` runs Postgres's tests too, besides the binary's.
- A change that adds a query to a list touches `server/queries.txt`, and so does one that saves one. Two pull requests that change the same line conflict, and whoever merges second runs the test again.
- **What every list asks of Bento is in a project's file too**: whether the caller's token was revoked, and the caller's policies. A release that changes that, as #533 and #526 both did while this was being built, makes the file of each project stale. The test prints the command that writes it again, as those of the schema and of the OpenAPI document do.
- **The file says how many queries, not how long they take**, nor whether an index serves them. That is for a test under load.
- **It sees lists, no other request.** A route that reads one thing with a query for each of its parts, or a mutation that does for each of its inputs, is not found. `testing::queries::every_statement_of` is there for a test of one.
- **Rows that all refer to one thing hide a query for each different one.** All of the 20 orders are the admin's, so a list that asked once for each different customer would pass. Bento's API lets nobody place an order for somebody else. Where a project's does, its row can make another customer for each.
- **An item inside itself is not selected**, such as the customer of an order of a customer, since that would never end. Neither is a field that needs an argument, nor one of a union: a row may give the field a selection of its own.
- The test took 12 seconds on 2027-01-02: 384 rows, and 172 requests for lists.
- It needs `DATABASE_URL`, so whoever runs `cargo test` without one learns of a query for each row from CI.
