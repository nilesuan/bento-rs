# 0239. Test REST from its document, and hold its answers to it

- Status: accepted
- Date: 2027-01-01

## Context

[ADR 0065](0065-test-the-running-server-from-outside.md) had Schemathesis test the GraphQL API alone: the server had no OpenAPI document then, and GraphQL reaches the same use cases as REST. Since #67 it has one, [`server/openapi.json`](../../server/openapi.json). A test keeps it as the code declares it, and the REST compatibility job ([ADR 0090](0090-fail-a-change-that-breaks-a-rest-client-unless-it-says-so.md)) keeps a change to it from breaking a client.

Nothing compared it with what the server answers, but for the errors of the token endpoint. Each handler names its statuses and bodies by hand, in an attribute beside the code, so an answer that is not what its attribute says passed every check, and broke the clients that are generated from the document. And REST runs code that GraphQL does not: the extractors of bodies, paths and queries, and each route's own.

Schemathesis tests a REST API as it does a GraphQL one, and checks more: that each status, content type, header and body is as the document says, that what the document forbids is refused, and that what was deleted is gone. Tried on 2026-12-31, it found two bugs in its first 20 runs, which this record's change fixes (#581):

- **A JSON array passed for an object**, its values taken in the order of the fields: `[4200]` placed an order, and `["nightly", "…"]` made a service account.
- **A filter with a zero byte answered 500**: `GET /api/v1/access/changes?resource=%00`. GraphQL did the same, where no run of Schemathesis had come across it.

Three things stood between it and the API. A user who has just signed up is refused by most operations, so that there is nothing to compare but a 403. An ID or a name that it makes up names nothing, and gets a 404. And the limits on attempts soon refuse every sign-up and sign-in of an address, for 15 minutes.

## Decision

**On a pull request that can change the server, a step of the DAST job sends the REST API requests made from `server/openapi.json`, and fails on a server error or an answer that is not as the document says.** It follows the run on GraphQL, against the same server, with Schemathesis' own checks. [`.github/dast/rest.toml`](../../.github/dast/rest.toml) holds its settings, each with its reason:

- **Two checks are left out.** That the server takes all that the document allows waits for #518, since the document does not state most limits yet. And a file's content is held to no schema, since it comes back as it was uploaded.
- **It runs as an admin of its own**, on the data that `bento seed` makes. A policy denies it only what would end its own reach, such as deleting its user. And it never learns that user's password: a run that shared the seeded admin's signed in as that one, then ended that user's other sessions, its own among them.
- **Dictionaries give it names that the server knows**, such as the seeded users' addresses and the IDs that a list returns, for a part of its requests. It makes up the rest. An entry whose operation the document no longer has fails the run.
- **The limits on attempts count for a second** in this job's server, so they still refuse, and do not hide the rest.

**The job's summary gives each finding with the request to send again**, and names the operations that never answered with a success. Of those, the run compared only the errors. It fails when they are more than a quarter of all: then something keeps it out, and that it finds nothing says little.

**Each run tries other values**, as on GraphQL, rather than the same ones from a fixed seed. It prints its seed, and `--seed` sends the same requests again.

## Consequences

- **An operation's attribute is now checked against its handler**, and a wrong status, type or field in it fails the pull request that brings it, or soon after one. A new operation is checked without a line of its own. If it needs a name that the server knows, `rest.toml` gets one.
- **A run may find what was there before its pull request.** That is a bug all the same, and gets a pull request of its own.
- **Nine of the 79 operations never succeed here**, since they need what the run cannot make: an app from another host that asks for access, a link from an email, a dead job, or the run's own password changed, which would end its session. The tests of `server/tests/api/` send those. And some runs never come to end the other sessions of a user that they signed in.
- **The DAST job takes about a minute longer**, for some 3,400 requests.
- **Who is refused is not what it checks.** The document has a token as optional on every operation, and the run is an admin's. `server/tests/api/refusals.rs` sends each route as a caller whom no policy allows it.
- **GraphQL's answers need no such check**: async-graphql makes each from the types that the schema is made of, and refuses a query that the schema does not allow.
