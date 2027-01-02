# 0238. Fail a change that breaks a GraphQL client, unless it says so

- Status: accepted
- Date: 2027-01-01
- Amends [0037](0037-what-the-api-promises-its-clients.md)

## Context

[ADR 0037](0037-what-the-api-promises-its-clients.md) says what breaks a client of either API. Since [ADR 0090](0090-fail-a-change-that-breaks-a-rest-client-unless-it-says-so.md), a change that breaks a REST client fails its checks, unless it declares the break. For GraphQL, a snapshot test says that `server/schema.graphql` changed, and not that the change breaks anyone: `UPDATE_SNAPSHOTS=1` accepts whatever it is. Whoever read the diff judged the rest, among 29 queries, 45 mutations and 1,314 lines (#580).

A break costs more there. GraphQL has no versions, so the old shape cannot live on under `/api/v1` while a new one starts.

What compares two schemas already, on 2026-12-31:

- [GraphQL Inspector](https://the-guild.dev/graphql/inspector) brings a large tree of npm packages to a repository whose checks need no Node.
- `findBreakingChanges` of graphql-js, GraphQL's reference implementation, or its port in Python, graphql-core, is one more download, with a script around it that no test covers.
- oasdiff, which compares REST, reads OpenAPI alone.

The first two do not follow ADR 0037 as they come. They call a new value of an enum that answers hold dangerous, and not a break. And they fail on a deprecated field that goes, which is how ADR 0037 retires one.

## Decision

**`cargo xtask graphql-compatibility` compares `server/schema.graphql` with the one where the change left its base, and fails on each change that breaks a client that worked before.** It names the type and the field, and says what to do instead. It reads both schemas with async-graphql's own parser, which the lockfile has already, so it needs no network and no database. The rules are ADR 0037's, in [`xtask/src/graphql.rs`](../../xtask/src/graphql.rs):

- **These fail.** A type, a field, an argument, a value of an enum or an operation that goes, or changes its name. An operation that starts at another type. A field that changes its type, or may be null where it could not. An argument or an input field that takes less than it did, is new and required, or loses the default that made it optional. A new value of an enum that answers hold, even one whose description said that more may come, which ADR 0037 lets grow: the command does not judge words, so its line says that. A type that leaves a union or an interface. And what a client writes of a directive goes, but for `@include` and `@skip`, which every server has, whether its schema says so or not.
- **These pass.** What only adds. A field that is never null any more, and an argument that need not be sent any more. And whatever goes that the base had deprecated, with the types that nothing else led to. What is deprecated may go, and may not change under those who still use it. An argument or an input field that is required counts as not deprecated, whatever the schema says: every request has to send it, so it becomes optional first. A union or an interface counts as used while one of its types is, and a type while a union or an interface that it is part of is, since a fragment may go either way. GraphQL cannot mark a type, or what it is part of, deprecated, so the change that takes one out there declares that.
- **These still rest on review**, as for REST: a default that changes, what a field means, and that what is deprecated stays for a release at least.

**A break that is meant is declared in [`server/graphql-breaking.md`](../../server/graphql-breaking.md)**, one line each: the date, the finding as the command prints it, and what replaces the thing. The command prints the lines to fill in. A line matches its finding whole, so it lets no other pass. Nor does it hide one: where a type takes the place of another, as one with a new name does, the command compares the two, and names what else went, at the first place where that happens. So it does with the objects that a union or an interface stands for, when another takes its place. The file is emptied at each release, as REST's is.

**A job, GraphQL compatibility, runs it on each pull request and on each push to `main`**, with the same base as REST compatibility. Most changes leave the schema as it was, and build nothing there. The maintainer makes it a required check once it has passed on `main`, as [`.github/AGENTS.md`](../../.github/AGENTS.md) asks of a new job.

**It finds what the reference implementation finds, but where the rules differ.** It was compared with graphql-core 3.3.3, on 5,000 random changes of Bento's own schema, with what that lacks today put in, such as unions, interfaces and deprecated fields. 4,116 of them broke a client, and the two named the same breaks in each, but for these, which are meant:

- what the base had deprecated goes, with what only it led to;
- a new value in answers fails, and so does a lost default that makes an input required, both of which the reference calls dangerous;
- an input object that takes only one of its fields now (`@oneOf`) fails, which the reference does not see;
- where a type takes the place of another, what it lacks of that one is named too, such as an object that the one before could stand for;
- an operation that goes, or starts at another type, fails, though its type stays;
- a directive that only a schema holds, such as `@specifiedBy`, is no client's to write, and may change.

On 650 more, requests that together use each part of the old schema that is not deprecated, 233,491 in all, were checked against the new one, with graphql-core too. It refuses 2,715 of them, and the command names the cause of each.

## Consequences

- **A break no longer depends on who reads the diff.** The snapshot test still shows each change, and review still reads it, for what the command does not judge.
- **Taking something out takes two releases**, as ADR 0037 had it: one deprecates it, and a later one drops it, which passes with no line in the file.
- **A project made from a copy of this repository** takes the job and the file with this change, and requires the job in its ruleset. **One that takes Bento as packages** has the command, and no job: GraphQL is off there until its `app.toml`, or `APP_GRAPHQL=true`, turns it on. [The list of commands](../commands.md#test-and-check-it) says how to add the step.
- **A few changes need a line though they break no client**, which then says so: a new value of an enum that had said that more may come; a union or an interface that goes with all that returned it, which was deprecated; and a change to a type that only deprecated fields returned, and that a new field returns once they are gone.
- **A change that keeps the schema and breaks a client all the same**, such as another error code or a tighter limit, is not seen.
- **Nor is a field that is never null any more, where a request asks two types of a union for that name**, as in `... on Order { note } ... on Line { note }`, and the other one may still be null. GraphQL's rules refuse such a request. async-graphql answers it all the same, so only a client whose build checks its requests against the schema fails. The reference does not call it a break either.
- **Nor is a directive that a request could repeat and may not any more**: the parser says of every directive that it may be repeated. Bento has none that a client can write but GraphQL's own.
