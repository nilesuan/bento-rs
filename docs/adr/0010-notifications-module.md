# 0010. Send notifications through an outbox, delivered by a worker

- Status: accepted
- Date: 2026-12-04
- Amended by [0014](0014-independent-modules.md): other modules reach the notifier through bridges in the server; identity's emails are written by `EmailIdentityMailer`
- Amended by [0016](0016-email-providers.md): email also goes out through the HTTP APIs of Mailgun, Mailchimp Transactional, SendGrid, Postmark and Resend, and failures are sorted by one rule for SMTP and HTTP
- Amended by [0039](0039-delete-rows-past-their-retention-period.md): sent and failed notifications are deleted once their retention period has passed (`MAIL_RETENTION_DAYS`)
- Amended by [0102](0102-keep-emails-while-the-provider-refuses-the-sender.md): while the provider refuses the sender, as with a revoked key, emails wait for up to a day, and no try counts
- Amended by [0103](0103-send-email-through-jobs.md): a job of the jobs module sends each email, in up to 8 tries, in place of the outbox's own worker
- Amended by [0180](0180-encrypt-what-must-not-be-readable-with-a-key-for-each-module.md): an email's body is encrypted while it waits, with the module's own key

## Context

The identity module sends email: address verification and password resets. SMS and push will follow. Sending inside the request ties the request's latency and success to the mail server, and loses the message if it is down. A spawned task loses messages when the process stops. A message broker (SQS, RabbitMQ) adds infrastructure that a boilerplate should not require.

## Decision

- A `notifications` module offers one contract, `notifications_contracts::Notifier`, to every other module. `send_email` validates the message and stores it in the module's outbox table, `notifications.notifications`, then returns.
- A worker inside `bento serve` (`server/src/worker.rs`) polls for due notifications every 5 seconds and drains a backlog in batches of 20. It claims a batch with `FOR UPDATE SKIP LOCKED` and a 5-minute lease, so instances can run side by side and a crashed worker's batch is retried. Failures are retried after 1, 2, 4 and 8 minutes, then marked failed after the fifth attempt. Errors that the mail server reports as permanent fail at once.
- Email goes out over SMTP with lettre (rustls): Mailpit in development, any provider's relay in production. `MAIL_TRANSPORT=log` writes emails to the log instead.
- Each notification has a channel (`Message::Email`), and each channel has a sender port (`EmailSender`). The wording of a message belongs to the module that sends it (identity's `NotificationsIdentityMailer`).

## Consequences

- Requests never wait for a mail server, and an outage delays email instead of losing it.
- Delivery is at least once: a crash between sending and recording sends the email again.
- The outbox is not in the same transaction as the sender's own writes, which belong to another module. If the process dies between the two, that one email is lost; the user can ask for another link.
- Each instance polls every 5 seconds. A backlog can delay delivery beyond one poll, and a temporary failure delays the first retry by at least one minute.
- Delivered and failed rows are kept until a retention job is added.
- The lease is checked against both the worker's clock and the database's. Keep the servers' and the database's clocks in sync (NTP): if the database runs ahead by a whole lease, each outcome is refused and the email is sent again on every claim.
- SMS or push means a new `Message` variant, a sender port and adapter, a migration that widens the `channel` check, and a method on `Notifier`.
