# 0137. Log the attempts refused past their limits once every 5 seconds at most for each flow

- Status: accepted
- Date: 2026-12-25
- Amends [0038](0038-limit-attempts.md): "What is recorded", whose INFO event was logged for each refusal
- Amends [0133](0133-log-reused-tokens-and-refused-sign-ins-and-count-denials.md): its last consequence lists that event among those left as they were
- Amended by [0155](0155-let-users-change-their-own-password-by-a-default-policy.md): `password_change` is one more flow, so at most six events every 5 seconds in each process
- Amended by [0165](0165-let-people-connect-apps-on-a-page-of-this-server.md): `connect_app` is one more flow, so at most seven events every 5 seconds in each process
- Amended by [0229](0229-refuse-a-new-password-that-is-easy-to-guess.md): `reset_link` is one more flow, so at most eight events every 5 seconds in each process

## Context

[ADR 0038](0038-limit-attempts.md) records each attempt refused past a limit twice: as a point of the counter `identity.attempts.refused`, by flow, and as an INFO event, `too many attempts: refused`, with the flow. Whoever is refused decides how often, so they decided how much was logged too: one line, of about 700 bytes, for each refusal. On 2026-12-24, one address without an account sent sign-ins past its limit over 1,000 connections, and a server with two cores wrote 79 MiB of log in 15 seconds, about 450 GB a day ([KI-45](../product/known-issues.md#known-issues), #380). Whatever keeps the log bills it, drops it or fills its disk, and what else the log says is hard to find in it.

The limits on requests ([ADR 0084](0084-limit-requests-to-every-route.md)) and refused sign-ins ([ADR 0133](0133-log-reused-tokens-and-refused-sign-ins-and-count-denials.md)) log once every 5 seconds at most, for each bucket and for each reason, and [the conventions](../conventions.md#logging) ask it of any new event that a caller can cause at will. This one is older, and ADR 0133 left it as it was.

Where the quiet period could be kept:

1. **In `framework`'s `CountedAttempts`**, the limiter's wrapper that counts `identity.attempts.refused`. It sees every refusal and its flow, and the process has one, whatever builds the use cases. The issue proposed it, before identity had `QuietPeriods`. But the event would leave the identity module: a program that gives the use cases a limiter of its own, without the wrapper, would log no refusal at all, and the event's target, `identity_application::attempts`, which a `RUST_LOG` directive may name, as KI-45's workaround does, would change. And the wrapper has no clock that a test can move.
2. **In the use cases' `Attempts`, which logs the event**, with a `QuietPeriods`, by the `Clock` that the use case is given, as a refused sign-in is. Every program that uses the module gets the event, kept rare, and tests move its clock. A use case that is built twice keeps two quiet periods, where the wrapper would keep one.

## Decision

- **A refusal is logged once every 5 seconds at most for each flow**, in each process: `too many attempts: refused; refusals in this flow in the next 5s are not logged`, at INFO, with the `flow` alone, `sign_in`, `sign_up`, `password_reset`, `email_verification` or `client_credentials`, as before. Never the address, the email, the user or the key. The refusals of that flow in the next 5 seconds log nothing.
- **`Attempts` keeps the quiet period**: a `QuietPeriods` of its own, by the flow's name and the use case's `Clock` ([ADR 0133](0133-log-reused-tokens-and-refused-sign-ins-and-count-denials.md)). A use case's clones share it, and a clock set back does not keep the event quiet for long. Each flow is counted by one use case, which `framework` builds once and clones into REST, GraphQL and the token endpoint: one quiet period for each flow in each process.
- **The counter still counts each refusal**: `identity.attempts.refused`, by flow, from `framework`'s `CountedAttempts`, which this does not change. The event says that there were some; the counter says how many.
- The event keeps its level, its target and its field. Its message grows. Log messages are not among the names that [ADR 0110](0110-promise-the-names-of-spans-metrics-and-attributes.md) promises, so this breaks no promise, but a query that matched the whole old message no longer matches.

## Consequences

- However many attempts are refused, they log at most five events every 5 seconds in each process, one for each flow. On 2026-12-25, a debug build of this change, `8a04ff6`, refused 8,122 sign-ins from one address in 25 seconds on a quarter of a core and wrote 5 such lines, and 34,842 in 15 seconds on two cores and wrote 4.
- An event says that its flow had refusals, never how many, nor whose: alert on `identity.attempts.refused`, never on the events.
- A program that builds the identity use cases more than once, such as once for each transport, gets a quiet period for each, and as many events at most. `framework` builds them once.
- A project made from the template copies `Attempts`, which now takes the use case's clock, and the calls that build it, in the five use cases that count attempts.
- The other events that ADR 0133's last consequence names as left alone, which a caller can also cause at will, still log each time. So does each attempt while the cache server that counts them cannot be reached: it fails closed, with an internal error, which `web` logs at ERROR each time, as it logs every internal error, whether the use case fails it or, for a signed-in caller, the check of its access token against the list of revoked tokens, which that server keeps too. Only where a request limit counts anonymous callers on that server does it fail their attempts first, and log that once every 5 seconds.
