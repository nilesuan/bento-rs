# 0053. Reach, as each command starts, only the services it uses

- Status: accepted
- Date: 2026-12-08
- Amends [0015](0015-identity-providers.md)
- Amended by [0101](0101-make-the-email-sender-only-where-email-is-sent.md): a command that sends no email gets a sender that takes no setting and refuses each email, rather than the configured one made without reaching its service

## Context

[ADR 0015](0015-identity-providers.md) lets an identity provider keep the accounts. One of its consequences reads: "Starting the server, and every command but `migrate`, needs the provider to answer." RabbitMQ was the same: every command but `migrate` stopped at start while a configured provider or RabbitMQ could not be reached. So during an outage of either, an admin could not run `grant-role`, `attach-policy` or `detach-policy` to repair access, and during a provider outage `bento work` could not run jobs.

On 2026-12-06 the maintainer decided that an admin must be able to repair access during an outage, and that `bento work` should start while the provider is down (#35). #45, merged that day, made it so. It wrote no decision record, since ADR 0015's decision on OpenID Connect stands and only that consequence changed. But an accepted record is never rewritten ([docs/AGENTS.md](../AGENTS.md)), so ADR 0015 still said that every command needs the provider. This record states the rule that #45 made, which [server/AGENTS.md](../../server/AGENTS.md#rules) keeps, so that ADR 0015 can point to it.

The alternative was to keep the rule in server/AGENTS.md alone. A reader of the decisions would then find, in ADR 0015, a consequence that no longer holds, and nothing to say so.

## Decision

- **A command reaches, as it starts, only the services it uses.** `serve` checks tokens and queues jobs: it reaches the identity provider (`AUTH_PROVIDER=oidc`) and RabbitMQ (`JOBS_QUEUE=rabbitmq`) as it starts, and does not start without them. `work` reaches RabbitMQ, which it claims jobs from, and not the provider. `migrate`, `grant-role`, `attach-policy` and `detach-policy` reach neither.
- **`serve` still needs the provider.** An instance without the provider's keys would take requests, and refuse each signed-in one that a running instance can serve. Fetching them as it starts also stops a rollout at its first instance when `AUTH_OIDC_ISSUER` is wrong.
- **Each command says what it uses.** `Command::checks_tokens` and `Command::uses_job_queue`, in `server/src/main.rs`, say which commands reach the provider and the job queue. An adapter that reaches its service when it is made has a constructor that does not, for the other commands: `OidcTokens::new`, `RabbitJobQueue::new`.

## Consequences

- An admin can repair access while the provider or RabbitMQ is down, and `bento work` runs jobs while the provider is down.
- A provider outage still keeps new API instances from starting.
- A new command says what it uses, and a new adapter that reaches a service as it is made gets a constructor that does not. SES's settings follow the same rule ([ADR 0048](0048-amazon-ses-api.md)): `Command::sends_email` says which commands read them as they start.
