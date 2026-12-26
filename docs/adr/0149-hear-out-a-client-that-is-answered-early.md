# 0149. Hear out a client that is answered while it still sends

- Status: accepted
- Date: 2026-12-26
- Amends [0098](0098-time-out-and-cap-connections-when-serving.md)

## Context

The server answers some requests before it has read all of them: an upload with no user behind it ([ADR 0097](0097-refuse-an-upload-with-no-user-before-reading-its-body.md)) or that says it is too large, a request past a limit ([ADR 0084](0084-limit-requests-to-every-route.md)), and one that runs out of time. What is left of the body stands between that request and the next, so hyper closes the connection behind the answer.

The client may still be sending. The kernel answers what comes for a closed connection, or was left there unread, with a reset, and a client that meets this before it looks at the answer reports a broken connection, and never the reason. RFC 9112 [warns of it](https://www.rfc-editor.org/rfc/rfc9112.html#section-9.6), and has servers close in stages.

On 2026-12-26, a debug build of `0bbdf10` refused uploads over loopback, 20 for each client and answer. Of the 401s to an upload of 20 MiB without a token, `http.request` of Node 22 lost 10, its `fetch` 1, and Python's `http.client` all 20, as it did the 413s to one of 120 MiB, over the limit. curl and Python's `requests` lost none.

More answers will come early once uploads go to the store as they arrive (#57): the 403 of a policy, the 422 of a bad name, and one that asks the client to try again in a moment, which has to reach it.

Alternatives:

- **Read the rest of the body first, then answer.** Each refusal would take as long as the upload that it refuses, and an anonymous caller could keep the server at it until the request runs out of time, which ADR 0097 ended.
- **Wait for up to 30 seconds while the client keeps sending**, as nginx does (`lingering_time`). It serves a client that sends for longer than 5 seconds before it looks at anything. But the connection counts among `APP_MAX_CONNECTIONS` for as long, and it takes no token to get there.
- **Give up on a client that is silent for a second.** One on a poor line is silent for longer each time that a few packets in a row are lost.
- **Wait whenever the server closes a connection.** Those that a stop finds idle would hold it up for as long as their clients take to notice.
- **Leave it to the proxy in front.** nginx reads the whole request before it passes any of it on, unless told otherwise (`proxy_request_buffering`). ADR 0098 decided that the server should do by itself what it can.

## Decision

- **Where a connection closes and part of its last request's body was not read, the server first says that nothing more comes, then reads what the client still sends and throws it away**, until the client closes its side, for 5 seconds at most. `Unread`, in [unread.rs](../../framework/src/unread.rs), notes whether a body is dropped before its end, and `TimedWrites`, in [timed_writes.rs](../../framework/src/timed_writes.rs), waits as hyper shuts the connection down.
- **Every other connection closes at once**, as before. hyper reads the rest of a small body by itself, where it is there already, and keeps the connection; that it then goes on to look for the next request tells `Unread` so. Only where such a connection closes right behind the answer, as one with `Connection: close` or at a stop does, may it wait for its client too.
- **There is no setting.** 5 seconds are enough for a client that looks for an answer while it sends, and a stop gives the last client as long ([ADR 0147](0147-close-a-connection-whose-client-takes-nothing.md)).
- `http-body` becomes a direct dependency of `framework`, for the body that notes how it ended. It was in the tree already, under axum.

## Consequences

- On the same day, each of these clients got all of its answers.
- A client that sends for more than 5 seconds after its answer, and does not look, still gets a reset.
- Such a connection counts among `APP_MAX_CONNECTIONS` until it ends. Nothing that it sends is kept: four clients that sent as fast as they could, 2 GB a second each, were cut off after 5.0 seconds, the server stayed at 61 MiB, and another caller got its answers within 8 ms.
- A stop may wait for such a client too, within the 10 seconds that ADR 0147 adds to `APP_REQUEST_TIMEOUT_SECS`.
