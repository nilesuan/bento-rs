# 0050. Hold the AWS SDK's crates at `DEBUG`, whatever `RUST_LOG` says

- Status: accepted
- Date: 2026-12-07
- Amends [0048](0048-amazon-ses-api.md)
- Related: [0017](0017-observability.md), [0020](0020-jobs-on-sqs.md)

## Context

The AWS SDK sends email through SES ([ADR 0048](0048-amazon-ses-api.md)) and jobs through SQS ([ADR 0020](0020-jobs-on-sqs.md)). At `TRACE`, its crates log each request they send whole, its body included (`transmitting request`, in aws-smithy-runtime's orchestrator), and each response they read whole, unless its operation marks it sensitive (`read HTTP response body`). Through SES, a request holds an email: its recipient, its subject, and its body, whose link carries a token. Through SQS, a request or a response holds a job's payload. Nothing the SDK logs at `DEBUG` or above holds a body or a secret: there it says what it connects to, what it retries and what it caches. This was read in aws-smithy-runtime 1.16.4, aws-smithy-types 1.9.5, aws-sdk-sesv2 1.150.0 and aws-sdk-sqs 1.123.0.

ADR 0048 left it to `RUST_LOG`: one that lets `TRACE` through must hold the SDK's crates at `DEBUG`, such as `trace,aws=debug` ([KI-22](../product/known-issues.md)). That holds only while nobody forgets it, and only against the directives it outranks. `EnvFilter` follows the most specific directive that matches, so `aws_smithy_runtime=trace`, a directive for one of its modules, or one for a span, such as `[invoke]=trace`, lets the requests through anyway. Logs reach every backend that telemetry goes to ([rule 14](../../AGENTS.md#rules)).

Alternatives:

- **Keep it in `RUST_LOG`, documented.** One directive, in a debugging session, puts emails and their links in every log backend.
- **Add `aws=debug` to `RUST_LOG`'s filter at start.** It holds against `trace`, but not against a directive for an SDK crate or one of its modules, nor against one for a span.
- **Turn the SDK's logs off.** Its `DEBUG`, which tells of a failed connection, a retry or new credentials, would go with them.
- **A second filter, after `RUST_LOG`'s, that every layer is behind.** What it refuses, no directive can let through.

## Decision

- **`platform::telemetry` puts a second global filter after `RUST_LOG`'s, `recordable`.** It refuses each span and event past `DEBUG` whose target starts with `aws_`, as the target of everything the SDK's crates record does: `aws_config`, `aws_sigv4`, `aws_smithy_runtime`, `aws_sdk_sesv2` and the others. Every layer, stdout included, gets only what both filters let through, so `RUST_LOG` still decides everything else, and the SDK's `DEBUG` and above.
- **It is tested** under `RUST_LOG` set to `trace`, `info,aws_smithy_runtime=trace`, `info,aws_smithy_runtime::client::orchestrator=trace` and `info,[invoke]=trace`: a `TRACE` span and event of the orchestrator are not recorded, and its `DEBUG` event is. Without the filter, all four record them; with `aws=debug` added to `RUST_LOG`'s filter instead, three do.

## Consequences

- No `RUST_LOG` logs the SDK's requests whole: neither the emails sent through SES nor the jobs on SQS. [KI-22](../product/known-issues.md) is fixed, and ADR 0048's advice to hold the SDK at `DEBUG` in `RUST_LOG` is no longer needed.
- To see the SDK's `TRACE` while debugging, a developer changes `recordable` in a build of their own, and never ships it.
- The filter goes by target. A crate of the SDK that recorded under a target of its own, one not starting with `aws_`, would get past it; none in the build does. Any crate whose name starts with `aws_`, from AWS or not, is held at `DEBUG` too.
