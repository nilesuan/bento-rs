# 0034. Let email senders report a failure as permanent or temporary, outside the one error type

- Status: accepted
- Date: 2026-12-06
- Amends [0006](0006-one-error-model.md)
- Amended by [0102](0102-keep-emails-while-the-provider-refuses-the-sender.md): a third kind, `DeliveryError::sender_refused`, says that the provider refuses the sender, whatever the email

## Context

[ADR 0006](0006-one-error-model.md) decided that ports and use cases return one error type, `kernel::AppError`, and AGENTS.md's rule 6 said the same, without exception. The notifications module's `EmailSender::send` returns `DeliveryError` instead, which says why a delivery failed and whether retrying can help ([ADR 0010](0010-notifications-module.md), [ADR 0016](0016-email-providers.md)). The review of #1 found the rule and the code at odds.

`AppError` sorts errors by what a client should be told: validation, not found, conflict, internal. A failed delivery is never told to a client. Only the worker reads it, to fail the email at once or try again later, and it keeps the reason in `last_error`. Mapping it onto `AppError` would need a kind that means "permanent", which no client sees, or a code that the worker parses back.

## Decision

- **`EmailSender::send` returns `DeliveryError`**: `DeliveryError::permanent` for a refusal, `DeliveryError::temporary` for an outage, a timeout or a rate limit, each with its reason. It is the one port that does not return `AppError`.
- It stays inside the notifications module: the use case that delivers turns each one into the notification's outcome, and never returns it. Everything that reaches a client is an `AppError`.
- Another port may do the same only with an ADR of its own, when its callers must tell outcomes apart that `AppError` does not, and no client ever sees them.

## Consequences

- Rule 6 names the exception, so a reviewer does not take it for a mistake, nor copy it into a port that a client's request reaches.
- Senders sort failures by one rule, the same for SMTP and every provider's API ([notifications' AGENTS.md](../../modules/notifications/AGENTS.md)).
