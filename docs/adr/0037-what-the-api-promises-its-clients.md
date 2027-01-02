# 0037. What the API promises its clients across releases

- Status: accepted
- Date: 2026-12-06
- Amended by [0078](0078-describe-the-rest-api-with-a-generated-openapi-document.md): the REST API is described by an OpenAPI document generated from the code, committed as `server/openapi.json`, whose diff shows each REST change in review, and a deprecated route shows there as `deprecated: true` beside its `Deprecation` header
- Amended by [0090](0090-fail-a-change-that-breaks-a-rest-client-unless-it-says-so.md): a CI job, REST compatibility, compares each change's `server/openapi.json` with its base's, with oasdiff, and fails a break that oasdiff rates ERR unless `server/openapi-breaking.md` declares it; what it passes still rests on review
- Amended by [0238](0238-fail-a-change-that-breaks-a-graphql-client-unless-it-says-so.md): another, GraphQL compatibility, does the same for `server/schema.graphql`, with a command of xtask, unless `server/graphql-breaking.md` declares the break

## Context

The API that a deployment serves (REST under `/api/v1`, GraphQL at `/graphql`, the OAuth token endpoint) had one rule about change: an error code is never changed or reused ([ADR 0006](0006-one-error-model.md), rule 6). Reviewers were asked whether a schema diff was "intended, and backward compatible" ([CONTRIBUTING.md](../../CONTRIBUTING.md)), with nothing to say what backward compatible meant. Nothing said how a route or a field is retired, whether a 0.x release may break clients, or whether the [changelog](../../CHANGELOG.md) lists API changes ([API contract](../product/api-contract.md#change-and-verification)).

The template serves no client of its own. Its routes are what every project made from it starts with, and the habits it shows are the ones projects copy. A project's clients, such as a web app or a mobile app that users do not update at once, are what a breaking change hurts.

## Decision

- **A change breaks clients** when a client that worked before can fail after it:
  - removing or renaming a route, a method, a GraphQL type, field, argument or enum value, or a field of a wire type;
  - changing a field's type or meaning, making an output field nullable, or making an input required that was optional, or adding a required input;
  - changing the status or kind that an error code answers with, or the code a situation answers with (rule 6 already forbids changing or reusing a code);
  - tightening a limit, such as a body size, a page size or an attempt limit, or asking for authentication or an action where none was needed before.
- **A change does not break clients** when it only adds: a route, a field, an optional input, a type, an error code for a new situation, a header. That rests on a rule for clients, which the [API contract](../product/api-contract.md) states: **a client ignores what it does not know** in a response, such as a field, a header or a type, and a client that refuses an unknown output field is the one at fault when an addition breaks it. Human-readable messages may change at any time; clients branch on codes.
- **A new optional input breaks a client that sends it where it is not known**, on the routes that refuse unknown fields with 422: the orders routes, body and query, and a feature's rollout (`PUT /api/v1/features/{name}`). An instance of an earlier release, during a rollout or after a rollback, refuses the new field there. Clients send a new input to those routes only once every instance accepts it, and the changelog says so. Everywhere else, unknown input fields are ignored.
- **A new value of an output enum breaks clients**, since one that matches every value it knows fails on a new one, unless the enum's description already said that new values may come. An enum that is meant to grow says so from its first release.
- **A breaking change retires the old shape first**, rather than replacing it in place:
  - in GraphQL, mark the field or argument deprecated (`#[graphql(deprecation = "use … instead")]`), which the schema shows as `@deprecated`, and add its replacement beside it;
  - over REST, answer the old route with the `Deprecation` header ([RFC 9745](https://www.rfc-editor.org/rfc/rfc9745)) and, once its end is set, `Sunset` ([RFC 8594](https://www.rfc-editor.org/rfc/rfc8594)), with a `Link` to the replacement where there is one;
  - the old shape keeps working for at least one release after the release that deprecates it, and longer when a project's clients need it, then goes in a later release.
- **GraphQL has no versions.** It changes by addition and deprecation only. REST stays at `/api/v1` the same way; `/api/v2` is for a change that cannot be made by adding routes, and then both are served until `v1` is retired as above.
- **The changelog lists every change to the HTTP surface**: routes, fields, error codes, limits and headers, with breaking ones marked as such and the replacement named.
- **Before the template's 1.0.0**, a minor release of the template may break the example API, following [ADR 0036](0036-version-numbers-say-what-porting-costs.md), and always says so in the changelog. It never breaks it without notice, and never in a patch, but for one case: a vulnerability's fix that can only be made by breaking clients, such as tightening a limit. That fix ships as a patch, as [ADR 0036](0036-version-numbers-say-what-porting-costs.md) requires, under "Security", marked as breaking, with what clients must change.
- **Each project makes this promise to its own clients**, and may make it stronger, such as a fixed period before a deprecated field goes. The template's policy is the default it inherits.

## Consequences

- Reviewers have a definition to check a schema diff and a REST change against: CONTRIBUTING's question links here, and the GraphQL snapshot test still shows every schema change.
- Removing something takes two releases instead of one, and the code carries both shapes in between.
- Nothing checks REST compatibility mechanically, since there is no REST schema ([KI-08](../product/known-issues.md)); reviewers do.
- A breaking change that slips through is fixed by bringing the old shape back, deprecated, in the next release.
