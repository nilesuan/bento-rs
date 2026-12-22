# 0084. Limit requests to every route, per principal and per address, in a layer of the server

- Status: accepted
- Date: 2026-12-22
- Amends [0038](0038-limit-attempts.md): its store and its keys count requests too

## Context

[ADR 0038](0038-limit-attempts.md) limits how often the account flows and the token endpoint are tried. Nothing else was limited ([KI-02](../product/known-issues.md), [RISK-03](../product/risks.md)): any project that exposes the API without a gateway in front could be scraped or flooded through every list, upload and GraphQL query, and uploads and GraphQL are the costliest. `MAX_BODY_BYTES`, `MAX_BATCH`, the GraphQL query limits and the `Costly` guard bound what one request does, not how many a caller sends. "Put a gateway in front" is a fair answer for some deployments, but not one a template should leave as the only answer (#213).

Where a limit on requests can live:
- **A tower layer in `server`**, over the routes, after the caller is resolved. It sees every request, REST and GraphQL, knows the caller and its address (`auth::resolve_actor`), and the route that matched. A new route is limited without anyone remembering to.
- **In the use cases**, as the attempts are. Each module would have to ask, and the limit is not about what a use case does but about how often anyone calls.
- **In a GraphQL extension or guard, per field**, besides the layer. Worth it for a field much costlier than the rest; the template has none that the `Costly` guard does not already bound to one a request.

Where the counts can live: the identity module's `AttemptLimiter` already counts in a fixed window, atomically, in memory (`InMemoryAttemptLimiter`) and on Redis (`RedisAttemptLimiter`, one Lua script), with a contract that both pass, under keyed hashes ([ADR 0038](0038-limit-attempts.md)). Its keys are HMAC-SHA256 under a key derived from `AUTH_JWT_SECRET`, which every instance shares. A port of its own, in `shared/kernel` or `platform`, would copy both adapters and their contract.

Which algorithm: the store keeps a fixed window that starts with a key's first count, and checks and counts in one step, in memory under a lock and on Redis in one script. GCRA or a token bucket would smooth the burst at a window's edge, where a caller can make twice the limit across the end of one window and the start of the next, at the cost of another script, other state in memory, and a contract to match. The limits this guards against, floods and scraping, are far above what that burst changes.

## Decision

- **A layer in `server`** (`server/src/rate_limits.rs`, `limit_requests`), mounted in `App::router` with `route_layer` over every REST route and `/graphql`, inside `auth::resolve_actor`, so that it knows the caller. The probes are merged after it, so they are never counted, and nor are an unknown path (404) or a method that a route does not take (405), which run no use case.
- **Counted by the attempts store**, wired in `server`, which sees every module (rule 3): on the identity module's cache server, where the attempts and the list of revoked tokens are, under keys of their own, `server:requests:<hex>`, or in memory when there is none, as the attempts are. Two instances that share the cache server share one count. A fixed window, as the store keeps it.
- **Keyed hashes, as the attempts'**: `AttemptKeys::requests_by(bucket, id)` for a signed-in user or service account, by its id, and `AttemptKeys::requests_from(bucket, ip)` for an anonymous caller, by its address as `ClientIp` resolves it, an IPv4 address alone or an IPv6 address by its /64. They hash a new flow, `AttemptFlow::Request`, with the bucket's name, so that no flow's attempt and no other bucket shares their count. The store holds no id and no address. Their key is derived from `AUTH_JWT_SECRET`, as the attempts' is, and the attempts' own keys do not change. Behind an identity provider (`AUTH_PROVIDER=oidc`) this server has no such secret: each process draws a key of its own (`AttemptKeys::random`), and logs at start that each instance counts apart, even on a shared cache server.
- **One count per caller.** A signed-in caller counts by its principal alone; an anonymous one by its address alone. An anonymous caller whose address is unknown, behind a proxy that did not set `APP_CLIENT_IP_HEADER`'s header, is not counted, as the attempts skip it.
- **Settings, off by default:** `APP_RATE_LIMIT_PER_PRINCIPAL` and `APP_RATE_LIMIT_PER_ADDRESS`, the requests in a window of `APP_RATE_LIMIT_WINDOW_SECS` (60 by default, 1 to 86400, or the server does not start). Both are 0 by default, which limits nothing and costs nothing: no request reaches the store. A project sets them when no gateway in front limits requests.
- **A route's own limits are declared in code**, beside the routes, in `app::route_limits()`: a `RouteLimit` with the method, the route as the router declares it, per principal, per address, and a window. Its requests count in a bucket of their own, named after the route (`POST /api/v1/files`), against those limits, in place of the default: tighter, looser, or none when both are 0. A `HEAD` request counts against its route's `GET` limits, unless `HEAD` has its own, since the router runs the `GET` handler for it. Declared, it applies whatever the settings say. The template declares none.
- **Past a limit**, the request is refused before its handler runs, with 429 and the wait in `Retry-After`, as the attempts' refusals are, plus `RateLimit-Policy` and `RateLimit`, the IETF draft's headers ([draft-ietf-httpapi-ratelimit-headers](https://datatracker.ietf.org/doc/draft-ietf-httpapi-ratelimit-headers/)), which name the bucket, its quota and window, and that none is left: `RateLimit-Policy: "default";q=600;w=60`, `RateLimit: "default";r=0;t=17`. CORS exposes both.
  - Over REST, problem details, `request.too_many_requests`, of the kind `TooManyRequests`.
  - At `POST /graphql`, HTTP 429 too, with GraphQL's `errors` and no `data`: `extensions.code` `TOO_MANY_REQUESTS`, `reason` `request.too_many_requests`, and `retryAfter`, the same seconds, as `web::graphql_error` writes for the attempts. A batch counts once: `MAX_BATCH` and `MAX_ROOT_FIELDS` bound what it runs.
  - At the token endpoint, which speaks OAuth, `temporarily_unavailable` with `Cache-Control: no-store`, as its own refusals are ([ADR 0038](0038-limit-attempts.md)).
- **It fails closed**, as the attempts do: when the counts cannot be had, the request fails with 500 (OAuth's `server_error` at the token endpoint). Signed-in requests already fail while that server is down, through the list of revoked tokens; anonymous ones now do too, while limits are on.
- **What is recorded:** an INFO event, `too many requests: refused`, with the bucket, which names a route. Never the principal, the address or the key. The refusals show in `http.server.request.duration` as 429s by route; there is no counter of their own.
- **Not included:** a limit per GraphQL field, which a guard could add later with the same store and keys, and limits per tenant or plan (#88, #103).

## Consequences

- With the settings unset, nothing changes: no request is counted, and none costs a Redis command.
- Set, each counted request costs one Redis command, `EVAL` of the attempts' script, before its handler runs, and fails with 500 while the cache server does not answer. The runbook's fallback to memory applies ([RB-07](../product/runbook.md#rb-07-a-dependency-is-down)).
- **Behind a proxy, `APP_CLIENT_IP_HEADER` decides who an anonymous caller is.** Unset, every anonymous caller has the proxy's address, and they share one count: the whole service gets `APP_RATE_LIMIT_PER_ADDRESS` anonymous requests a window. Callers behind one NAT share theirs, as for the attempts.
- **With more than one instance, the cache server is required**, as for the attempts: counted in memory, each instance gives a caller the limit once more. Behind an identity provider, each instance makes keys of its own, so each counts apart even on a shared cache server, until the server has a secret that every instance shares.
- The counts share the cache server's memory with the attempts and the list of revoked tokens: one small key per caller and bucket, for one window. A flood of new addresses fills it as it fills the attempts' ([ADR 0038](0038-limit-attempts.md#consequences)).
- The limits on attempts are unchanged: a sign-in counts against the request limit and against its attempts, each with its own answer (`request.too_many_requests` or `identity.too_many_attempts`).
- A route that should count apart, such as uploads, gets a line in `app::route_limits()`, and a test in `server/tests/api/rate_limits.rs`.
