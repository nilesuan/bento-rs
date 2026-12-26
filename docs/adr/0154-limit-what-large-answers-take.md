# 0154. Limit what large answers take

- Status: accepted
- Date: 2026-12-26
- Amends [0153](0153-hold-little-of-what-the-server-has-not-read.md): an answer of more than 64 KiB, which it left without a limit, has one
- Amends [0004](0004-rest-and-graphql-share-use-cases.md), whose `async-graphql-axum` is gone, and [0065](0065-test-the-running-server-from-outside.md), whose scan takes the two new codes of what the server failed at for server errors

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
- **One room for all large answers.** An answer takes far more memory while GraphQL puts it together than as JSON, so that even a page of 100 with six fields needs room then. Four callers who leave their answers unread would keep everyone else from such pages.
- **A share that shrinks as the room fills**, so that it takes 8 to 10 callers to fill it, not four. A large answer would then have room only while the server is quiet.

## Decision

- **What the answer to each GraphQL operation takes is counted while it is put together**, by an extension of the schema, in [large_answers.rs](../../framework/src/large_answers.rs): 256 bytes for each value, its name, and its text as JSON writes it, and 3 KiB for each that is not done, with the places of its fields. That is what async-graphql 7.2.1 keeps, as a counting allocator showed.
- **The answers to one request take 8 MiB at most** while they are put together, beside 64 KiB that need no room. An operation that would take more is refused, with `graphql.answer_too_large`. Each field of `Query` or `Mutation` that is not done gets that error in place of what it has, and one that has not begun does not run. Those that are done keep their answers. The operations of a batch have the 8 MiB between them, and what a refused one had goes to the others once it is done. 8 MiB is some 30,000 values. A page of 100 with ten fields has 1,000, and what GraphiQL asks of Bento's own schema counts as 1.4 MiB.
- **async-graphql's checks report 100 errors to an operation at most**, as graphql-js does, and one more says how many are left out.
- **What an answer takes past 64 KiB needs room, which all of them share**: 32 MiB for those that GraphQL puts together, and 32 for those that wait for their clients, REST's too. The second has them from before they are written as JSON until their client has taken them. So whoever takes no answers keeps nobody from asking, and an answer of up to 64 KiB never needs room to wait in. One caller has a quarter of each at most: a user, a service account or, for those who do not sign in, an address. An answer may take more than that quarter if it is its caller's only one, and more than all if there is no other, so that a project's own route can send one. The operations of a batch share their 64 KiB, as they share a connection, and one that is done, or refused, gives back what its answer does not need. What every client gets from the same bytes, as the OpenAPI document, needs no room.
- **An answer that finds no room is refused, and its caller asked to come again in 5 seconds**: past a caller's own quarter with 429 `request.too_many_large_answers`, and otherwise with 503 `request.at_capacity`. While GraphQL puts an answer together, these are errors of the fields that are not done. Once it is to be sent, they are the whole answer to the request, as a problem, over GraphQL too, as for a request that runs out of time. Only what others have taken is a reason to come again: a request that is its caller's only one always finds room in their quarter.
- **The server writes GraphQL's JSON itself**, where `async-graphql-axum` did: it counts how long that is, finds room, and only then writes it, in as much memory as it takes. Else those who find none would cost as much as the others. That crate goes, and with it a WebSocket library that nothing used.
- **What may have written something is not told to come again.** A mutation that ran, and whose answer is refused, gets an error of its own, `graphql.answer_left_out`, which says that what it wrote is saved. One after it in the same operation, which then does not run, is told why, but not to come again: clients send an operation again as a whole. A request with a mutation whose answer finds no room once it is to be sent, and one over REST that is no `GET`, get the 503 without `Retry-After`, whoever took the room, since a 4xx means that nothing was written ([ADR 0087](0087-send-a-callers-reads-to-the-writers-after-they-write.md)).
- There is no setting. As with GraphQL's other limits, `MAX_ANSWER` goes up when a real client needs more.

## Consequences

- **What clients can have the server hold has a limit in all**: 64 MiB of large answers, beside 0.65 for each connection (ADR 0153), and the files (ADRs [0150](0150-store-uploads-as-they-arrive-a-limited-number-at-once.md) and [0151](0151-send-downloads-as-the-store-gives-them-a-limited-number-at-once.md)). The [guide](../guides/run-the-image.md#3-run-it-in-kubernetes) adds them up.
- The request above is now refused at once, and the server goes from 59 to 73 MiB. The 1,024 connections take it from 52 to 77. Eight users with 20 connections each, who all asked for 6 MiB and read nothing, had taken it from 72 to 1,102 MiB, and take it from 76 to 129: five got their answers, and the other 155 were refused. Meanwhile, another user got a page of 100, over GraphQL and over REST, but no answer of 6 MiB.
- **A client that asks for more than 8 MiB in one request gets an error**, where it had an answer. It asks for fewer fields, or shorter pages. `policies`, `roles` and `groups` come without pages: of policies with documents of 17 values, GraphQL gives some 1,300 at once with all their fields, and REST gives more.
- **A caller who leaves large answers unread gets no more of them**, until those are taken or the server gives up on them. Others who share their address do not either, where none of them signs in. Four callers can keep everyone else from answers of more than 64 KiB so, but not from smaller ones, unless the proxy in front reads each answer as it comes.
- **An answer to a mutation may be left out though it ran**, where it is large or finds no room. Its client reads what it wrote with a query. Holding room for each mutation before it runs would avoid that, and let four callers keep everyone else from changing anything.
- **Not counted:** what a resolver or a route holds before its answer is whole, such as a page of 100 items; until the operation is done, the errors that async-graphql adds beside a `null` for a field of type `Option<Result<T>>`, which no extension sees, and which none of Bento's own has; and what the routes hold that a program adds with `Bento::router`. A download has no size that hyper knows, and is limited by ADR 0151.
- Counting what an answer takes, and then how long its JSON is, costs some 0.15 µs of processor time for each value: a page of 100 files takes 2.5 ms with six fields, where it took 2.4, and 4.3 with 30, where it took 3.9.
