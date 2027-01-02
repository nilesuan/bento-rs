# Breaking GraphQL changes declared since the last release

`cargo xtask graphql-compatibility` compares `server/schema.graphql` with the one where a change left `main`, and fails on each change that breaks a client that worked before, as [ADR 0037](../docs/adr/0037-what-the-api-promises-its-clients.md) says, unless this file declares it ([ADR 0238](../docs/adr/0238-fail-a-change-that-breaks-a-graphql-client-unless-it-says-so.md)). The GraphQL compatibility job ([`pull-request.yml`](../.github/workflows/pull-request.yml)) runs it on each pull request.

Most changes need no line here: keep the old field, argument or value, mark it deprecated, add the new one beside it, and take the old one out in a later release. What was deprecated where the change left `main` may go, but for an argument or an input's field that each request has to send: make that optional first.

A pull request that breaks GraphQL clients on purpose declares each of the command's findings, one line each, and says so in the changelog. The command prints the lines. Put what replaces the thing, or why no client that worked can fail, in place of what stands in angle brackets:

    - <date, in UTC>: <the finding, as it is printed>: <what replaces it, or why no client that worked can fail>

A line lets its own finding pass, and no other. Three changes may need one though they break no client: a new value of an enum whose description said that more may come; a union or an interface that goes with all that returned it, once that was deprecated; and a change to a type that only deprecated fields returned, and that a new field returns now that they are gone. The file is emptied at each release, once the changelog's section for the release lists the breaking changes it held.
