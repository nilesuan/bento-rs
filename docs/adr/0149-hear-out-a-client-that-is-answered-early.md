# 0149. Hear out a client that is answered while it still sends

- Status: accepted
- Date: 2026-12-26
- Amends [0097](0097-refuse-an-upload-with-no-user-before-reading-its-body.md) and [0098](0098-time-out-and-cap-connections-when-serving.md)
- Amended by [0152](0152-count-a-connection-until-its-client-has-its-answers.md): the server says that nothing more comes once the client has taken the answer, and reads on meanwhile
- Amended by [0153](0153-hold-little-of-what-the-server-has-not-read.md): the server reads on for 10 seconds at most, where this had 5, and does so too for a client whose request hyper refuses by itself, such as for its headers

## Context

The server answers some requests before it has read all of them: an upload with no user behind it ([ADR 0097](0097-refuse-an-upload-with-no-user-before-reading-its-body.md)) or that turns out to be too large, a request past a limit ([ADR 0084](0084-limit-requests-to-every-route.md)), and one that runs out of time. What is left of the body stands between that request and the next, so hyper closes the connection behind the answer.

The client may still be sending. The kernel answers what comes for a closed connection, or was left there unread, with a reset, and a client that meets this before it looks at the answer reports a broken connection, and never the reason. RFC 9112 [warns of it](https://www.rfc-editor.org/rfc/rfc9112.html#section-9.6), and has servers close in stages.

On 2026-12-26, a debug build of `0bbdf10` refused uploads over loopback, 20 for each client and answer. Of the 401s to an upload of 20 MiB without a token, `http.request` of Node 22 lost 10, its `fetch` 1, and Python's `http.client` all 20, as it did the 413s to one of 120 MiB, over the limit. curl and Python's `requests` lost none.

More answers will come early once uploads go to the store as they arrive (#57): the 403 of a policy, the 422 of a bad name, and one that asks the client to try again in a moment, which has to reach it.

Alternatives:

- **Read the rest of the body first, then answer.** Each refusal would take as long as the upload that it refuses, and an anonymous caller could keep the server at it until the request runs out of time, which ADR 0097 ended.
- **Go by the connection alone**, and hear out every client whose connection closes, or each that looks as if it were still sending. A wait for those that a stop finds idle would hold the stop up, and neither way to tell them apart was sound: a client on a poor line is silent too, and hyper does not always look for the next request where it waits for one.
- **Read on for up to 30 seconds**, as nginx does (`lingering_time`). It serves a client that sends for longer than 5 seconds before it looks at anything. But the connection counts among `APP_MAX_CONNECTIONS` for as long, and it takes no token to get there.
- **Read the rest in the background, and keep the connection for a client that finishes in time.** It spares that client a new one. But an answer that comes before the request's body, on a connection that lives on, is what [request smuggling](https://portswigger.net/research/http1-must-die) looks for in a server: a proxy in front that took the request for sent passes the next one on, perhaps another caller's, and the server reads its start as the rest of the body, and what follows as a request.
- **Leave it to the proxy in front.** nginx reads the whole request before it passes any of it on, unless told otherwise (`proxy_request_buffering`). ADR 0098 decided that the server should do by itself what it can.

## Decision

- **Where a client has not sent all of a request as it is answered, the connection closes in two steps, as RFC 9112 has it.** The answer says that it closes (`Connection: close`). Behind the answer the server says that nothing more comes, then reads what still does and throws it away, until the client has closed its side too, for 5 seconds at most. Nothing that comes there is taken for another request.
- **The request tells whether that is so.** A body of our own around hyper's, in [unread.rs](../../framework/src/unread.rs), knows whether it was read to its end, or at least had come whole. [serve.rs](../../framework/src/serve.rs) asks it once there is an answer, and tells the connection's stream, in [timed_writes.rs](../../framework/src/timed_writes.rs), which closes.
- **A small request that had come whole keeps its connection**, as before, though nobody read it: hyper reads ahead by about a frame. One with an `Expect` header that nobody read does not any more: a look at its body would ask the client to send it.
- **There is no setting.** 5 seconds are enough for a client that looks for an answer while it sends, and a stop gives the last client as long ([ADR 0147](0147-close-a-connection-whose-client-takes-nothing.md)).
- `http-body` becomes a direct dependency of `framework`, for that body. It was in the tree already, under axum.

## Consequences

- On the same day, each of these clients got all of its answers.
- A client that sends for more than 5 seconds after its answer, and does not look, still gets a reset.
- An upload with no user behind it is read after all, once its caller has the 401 or 403, and none of it is kept.
- Such a connection counts among `APP_MAX_CONNECTIONS` until it ends. Nothing that it sends is kept: four clients that sent as fast as they could, 1.5 GB a second each, were cut off after 5.0 seconds, the server's memory did not grow, and another caller got its answers within 9 ms.
- A stop waits for such a client too, within the 10 seconds that ADR 0147 adds to `APP_REQUEST_TIMEOUT_SECS`.
- A handler that gives the body to a task of its own, which drops it once the answer has begun, leaves the close to hyper, as before. None here does.
