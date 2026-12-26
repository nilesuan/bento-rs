# 0154. Limit what large answers take

- Status: accepted
- Date: 2026-12-26
- Amends [0153](0153-hold-little-of-what-the-server-has-not-read.md): an answer of more than 64 KiB, which it left without a limit, has one

## Context

An answer in JSON is put together whole, in memory, and goes to hyper in one piece, which hyper keeps until its client has taken it, however large it is. [ADR 0153](0153-hold-little-of-what-the-server-has-not-read.md) limits all else that a connection holds. Two things made such an answer large:

- **A GraphQL query may ask for a field under as many names as it likes.** A field counts once towards the limits on a query, however many items its page has. So 980 names for a file's name, on a page of 100, are within all of them, and have an answer of 98,000 values.
- **async-graphql's checks report each field that does not exist**, in an error of some 90 bytes.

The first took a sign-in, which anyone has where sign-up is open, and the second none (#484, KI-62). On 2026-12-26, a release build that serves as `d06ec85` does ran with the default limits:

- A new user with 100 files, whose names were as long as names may be, sent one request of 59 KiB: a batch of seven such operations. Its answer came to 665 MiB, and the server went from 56 to 1,504 MiB within 1.4 seconds. It keeps nearly all of that until it gives up on a client that reads nothing, after `APP_WRITE_TIMEOUT_SECS`.
- 1,024 connections without a sign-in each asked for 9,800 fields that do not exist, in 19 KiB, and read nothing. The server went from 48 to 955 MiB.

Alternatives:

- **Count a list once for each item that it may hold, towards a query's complexity.** Many APIs do, and async-graphql lets a field say how. But each list of each module would have to, a project's own too, and one that forgets stays open. It cannot know how long a value is. And a page of 100 with a dozen fields would be over the limit of 1,000 that we have.
- **Limit the names in a query.** That bounds one factor only: a list within a list multiplies as well.
- **Refuse an answer once it is JSON.** By then its values are there, and they take more than the JSON does.
- **Send an answer as it is made.** async-graphql gives it only once it is whole.
- **Leave it to the proxy in front.** One that takes each answer as it comes shortens how long the server keeps it. The one request above takes 1.5 GiB all the same.

## Decision

- **What the answer to each GraphQL operation takes is counted while it is put together**, by an extension of the schema, in [large_answers.rs](../../framework/src/large_answers.rs): 256 bytes for each value, its name, and its text as JSON writes it, and 3 KiB for each that is not done, with the places of its fields. That is what async-graphql 7.2.1 keeps, as a counting allocator showed.
- **Past 8 MiB, the operation is refused**, with `graphql.answer_too_large`. Each field of `Query` or `Mutation` that is not done gets that error in place of what it has, and one that has not begun does not run. Those that are done keep their answers. The operations of a batch count each for itself, so that none fails for what another asks. 8 MiB is some 30,000 values. A page of 100 with ten fields has 1,000, and what GraphiQL asks of Bento's own schema counts as 1.4 MiB.
- **async-graphql's checks report 100 errors to an operation at most**, as graphql-js does, and one more says how many are left out.
- **What each answer takes past 64 KiB, over REST too, needs room in 64 MiB that all of them share**, from when it is put together until its client has taken it. One caller has a quarter of that at most: a user, a service account or, for those who do not sign in, an address. An answer may take more than that quarter if it is its caller's only one, and more than all if there is no other, so that a project's own route can send one. The operations of a batch share their 64 KiB, as they share a connection, and have their caller's quarter at most between them. What every client gets from the same bytes, as the OpenAPI document, needs no room.
- **An answer that finds no room is refused, and its caller asked to come again in 5 seconds**: past a caller's own quarter with 429 `request.too_many_large_answers`, and otherwise with 503 `request.at_capacity`, or with errors of these codes where the room runs out while a GraphQL answer is put together. Once that is whole, it keeps its room, and is not refused any more.
- **What may have written something is not told to come again.** A mutation that ran, and whose answer is refused, gets an error of its own, `graphql.answer_left_out`, which says that what it wrote is saved. A REST request that is no `GET` gets the 503 without `Retry-After`, whoever took the room, since a 4xx means that nothing was written ([ADR 0087](0087-send-a-callers-reads-to-the-writers-after-they-write.md)).
- There is no setting. As with GraphQL's other limits, `MAX_ANSWER` goes up when a real client needs more.

## Consequences

- **What clients can have the server hold has a limit in all**: 64 MiB of large answers, beside 0.65 for each connection (ADR 0153), and the files (ADRs [0150](0150-store-uploads-as-they-arrive-a-limited-number-at-once.md) and [0151](0151-send-downloads-as-the-store-gives-them-a-limited-number-at-once.md)). The [guide](../guides/run-the-image.md#3-run-it-in-kubernetes) adds them up.
- The request above is now refused at once, and the server goes from 58 to 77 MiB. The 1,024 connections take it from 52 to 78. Eight users with 20 connections each, who all asked for 6 MiB and read nothing, had taken it from 72 to 1,102 MiB, and take it from 76 to 159: ten got their answers, and the other 150 were refused. Meanwhile, another user got a small answer, and a page of 100 over REST, but no large one over GraphQL.
- **A client that asks for more than 8 MiB in one operation gets an error**, where it had an answer. It asks for fewer fields, or shorter pages. `policies`, `roles` and `groups` come without pages: of policies with documents of 17 values, GraphQL gives some 1,300 at once with all their fields, and REST gives more.
- **A caller who leaves large answers unread gets no more of them**, until those are taken or the server gives up on them. Others who share their address do not either, where none of them signs in. Four callers can keep everyone else from large answers so, and from no small one, unless the proxy in front reads each answer as it comes.
- **An answer to a mutation may be left out though it ran**, where it is large or finds no room. Its client reads what it wrote with a query. Holding room for each mutation before it runs would avoid that, and let four callers keep everyone else from changing anything.
- **Not counted:** what a resolver holds before it returns, such as a page of 100 items; an answer as JSON while its values are still there, which each of the server's threads can have one of; and what the routes hold that a program adds with `Bento::router`. A download has no size that hyper knows, and is limited by ADR 0151.
- The count costs some 0.15 µs of processor time for each value: a page of 100 files takes 2.5 ms with six fields, where it took 2.4, and 4.2 with 30, where it took 3.8.
