# 0242. Answer only for the hosts that a deployment lists

- Status: accepted
- Date: 2027-01-01

## Context

A request names the host that it is for, in its `Host` header, and Bento answered whatever that was. Nothing in Bento uses the host: links in emails begin with `APP_WEB_URL`. On 2026-12-31, each of its 88 routes was called as `evil.example` on a running server, and no answer, table or log line held that name. It matters all the same (#583):

- **A page that somebody opens can have their browser call a server inside their network**, under the page's own name, which its owner points at that server ([DNS rebinding](https://blog.github.com/security/application-security/dns-rebinding-attacks-explained-the-lookup-is-coming-from-inside-the-house/)). For the browser both are one origin, so CORS does not stop it. The page then reads whatever needs no token. [Chrome](https://developer.chrome.com/blog/local-network-access) since version 142 and [Firefox](https://support.mozilla.org/en-US/kb/control-personal-device-local-network-permissions-firefox) since 153 refuse such a call themselves, or ask the person first. Safari [does not](https://web-platform-dx.github.io/web-features-explorer/features/local-network-access/).
- **Anyone can point a name of theirs at the server**, which then serves the page where people sign in to let an app in ([ADR 0165](0165-let-people-connect-apps-on-a-page-of-this-server.md)) under that name.
- **A project's code, or a cache in front, may make a link or a key of the host**, which whoever sends the request chooses. That is how the link of a password reset comes to lead to someone else's site.

**Who refuses a host.**

1. The proxy in front. Most answer only for the hosts that they are set up for. But a tool inside an office, or a server on a developer's machine, often has none.
2. The server, by a list, as [Django](https://docs.djangoproject.com/en/6.1/ref/settings/#allowed-hosts) and [Starlette](https://www.starlette.dev/middleware/) do.

**Whether there is a list from the start**, with `localhost` and the server's own address on it. A deployment that has not heard of it would then refuse every request once it takes the release.

**How health checks pass.** A load balancer calls each instance by its address: AWS's [sends the target's private one](https://repost.aws/knowledge-center/elb-fix-failing-health-checks-alb).

1. By their addresses, on the list. Those change with each instance.
2. By their paths. What they answer is "up" or "not".

**What a refusal is.**

1. A 400, as Starlette's. In the metrics, it is one of many.
2. A [421](https://developer.mozilla.org/en-US/docs/Web/HTTP/Reference/Status/421), which HTTP has for a server that does not answer for the host that it was asked for.

## Decision

- **`APP_ALLOWED_HOSTS` lists the hosts**, separated by commas: a name, an IP address, or `*.example.com`, which is every name under `example.com`, at any depth, and not `example.com` itself. Unset, the default, nothing is checked, and every host is answered.
- **The server does not start with an entry that no request could match, or that allows all**, and says what to write: one with a scheme, a port or a path, `*`, and a value of commas alone, which would have allowed every host and said nothing.
- **The check is a layer of the router** ([hosts.rs](../../framework/src/hosts.rs)), right inside CORS. So a refusal has its request id, its span and its place in the metrics, and a web app may read it; and for a request that is refused, no token is read, nothing is looked up, and no limit counts. Every request meets it, one to a path that no route has too, but for a browser's preflight, which CORS answers first, and which reads nothing.
- **The two health probes answer for any host**, by their paths alone.
- **A request names one host, in one `Host` line.** Where its own address names one as well, as `GET http://api.example.com/health HTTP/1.1` does, both have to be allowed: HTTP goes by the address ([RFC 9112](https://www.rfc-editor.org/rfc/rfc9112.html#section-3.2.2)), and code that reads the header does not.
- **A host is read strictly** ([platform::hosts](../../shared/platform/src/hosts.rs)): letters, digits, `-`, `_` and dots, or an IPv6 address in brackets, then a port or none. The port does not count, nor do capitals, nor the dot that may end a name. Anything else is no host. Rails [let past](https://discuss.rubyonrails.org/t/cve-2021-22881-possible-open-redirect-in-host-authorization-middleware/77130) hosts that only end as a name under an allowed one does (CVE-2021-22881), such as `evil.com#.example.com`: a link made of that leads to `evil.com`.
- **What a proxy may add is never read**, such as `X-Forwarded-Host`, since anyone can send it. The proxy passes on the host that it was asked for.
- **A host that is not allowed gets 421 `request.unknown_host`.** A request that names none, several, or what is no host gets 400 `request.invalid_host`, which [HTTP asks for](https://www.rfc-editor.org/rfc/rfc9112.html#section-3.2). Neither repeats the host. The log has one that is not allowed at `DEBUG` alone, or whoever scans the internet would decide how much is logged.

## Consequences

- Nothing changes until a deployment sets the list.
- **It keeps no program out**, since a program names whatever host it likes. It stops what someone else's page has a browser do, and what is made of a host that the sender chose. Who may do what is for policies to decide, as before.
- **A name that is left out is refused for everyone who uses it**: the one by which other services call the server inside a cluster, or the proxy's own, where the proxy sends that, as nginx does [unless told otherwise](https://nginx.org/r/proxy_set_header). The metrics show the 421s, and the log at `DEBUG` the host.
- A route that a program adds with `Bento::router` is outside this layer, as it is outside all the others.
- **It is written for HTTP/1, which is all that the server speaks.** HTTP/2 names the host in `:authority`, often with no `Host` line, and this check would refuse that. Whoever adds HTTP/2, as gRPC needs (#424), changes it.
- MCP's endpoint (#422) has to know its hosts too, and can take this list.
