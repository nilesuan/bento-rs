# 0097. Refuse an upload with no user before reading its body

- Status: accepted
- Date: 2026-12-23
- Amends [0011](0011-file-storage.md)
- Amended by [0149](0149-hear-out-a-client-that-is-answered-early.md): once its caller has the 401 or 403, the server reads the body for 5 seconds at most, and throws it away, so that a caller that is still sending can take that answer
- Amended by [0150](0150-store-uploads-as-they-arrive-a-limited-number-at-once.md): an upload that a policy refuses is refused before its body is read too, and none is held in memory whole, unless it does not say how large it is
- Amended by [0153](0153-hold-little-of-what-the-server-has-not-read.md): the server reads the body for 10 seconds at most, where 0149 had 5

## Context

[ADR 0011](0011-file-storage.md) holds an upload as a raw body in memory, up to `FILES_MAX_BYTES` (10 MiB by default), and leaves the `UploadFile` use case to authorize it. The REST handler took `web::CurrentActor`, which resolves the caller and never fails: an anonymous caller or a service account reached the handler, which read the whole body before the use case called `require_user` and returned its 401 or 403. So a caller with no user behind it could make an instance read a body it would never store, and could keep that read open by sending the body slowly, holding a worker and up to `FILES_MAX_BYTES` of memory until the request timeout, without ever signing in. ADR 0011's consequences noted this ("a caller without a token can send up to `FILES_MAX_BYTES` before getting its 401"); [GHSA-cwx3-gmf8-v3hc] reported it as a denial-of-service weakness.

The use case must still authorize every upload, and still reject a caller who is not a user: `require_user` is defence in depth, and the use case is the one place that decides what a caller may do ([ADR 0033](0033-who-authorizes.md)). What is wanted is to turn away a caller who cannot upload before the body is read, not instead of the use case.

In axum, a handler's body extractor (`web::Bytes`, a `FromRequest`) must come last and is the only one that reads the body; every other extractor is a `FromRequestParts` that runs, and may reject, before the body is touched, whatever order the arguments are written in. So an extractor that refuses a caller who is not a user, as a `FromRequestParts`, always runs before the body is read, and its rejection is returned in `web`'s problem-details format.

## Decision

- `web` gains a `CurrentUser` extractor, the sibling of `CurrentActor`. It resolves the actor the same way, then calls `Actor::require_user`: an anonymous caller is rejected with 401 `authentication.required`, a service account with 403 `authorization.denied`, in the standard problem-details format, before the handler runs. The handler and the use case still receive the full `Actor`.
- A REST handler that reads a request body takes `CurrentUser` in place of `CurrentActor`, before the `Bytes` body extractor, so that a caller who cannot be a user is refused before the body is read. The file upload handler (`POST /api/v1/files`) does so.
- The `UploadFile` use case is unchanged: it still calls `require_user` and authorizes the upload. `CurrentUser` only moves the point at which a non-user is turned away earlier; it decides nothing the use case does not also decide, so a handler that forgets it is still safe.

A handler whose body is already bounded to a small size, or that any caller (anonymous included) may reach, keeps `CurrentActor` and leaves the decision to its use case, as before.

## Consequences

- An upload with no user behind it no longer reads the body. The status and code a client sees are unchanged (401 `authentication.required`, 403 `authorization.denied`); only the point at which it is refused moves earlier, so this is not a breaking change for a client. ADR 0011's consequence that "a caller without a token can send up to `FILES_MAX_BYTES` before getting its 401" no longer holds.
- An authenticated caller's upload still holds its body in memory and still counts against the request timeout, and a policy that will refuse the upload is still checked only after the body is read ([ADR 0011](0011-file-storage.md)). Rate limiting of authenticated uploads is still to come, with the limit on how many requests run at once ([not included yet](../architecture.md#not-included-yet)).
- `CurrentUser` is available to any body-reading handler a module adds; the convention is to use it there, with the use case still authorizing.

[GHSA-cwx3-gmf8-v3hc]: https://github.com/nilesuan/bento-rs/security/advisories/GHSA-cwx3-gmf8-v3hc
