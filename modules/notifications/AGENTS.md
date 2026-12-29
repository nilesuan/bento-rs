# The notifications module

These instructions add to [modules/AGENTS.md](../AGENTS.md) and [the root's AGENTS.md](../../AGENTS.md), whose rules apply here too. Notifications sends email through an outbox: a module posts an email, and a job sends it ([architecture](../../docs/architecture.md#notifications)).

- **Never send from a use case.** Post to the outbox, through the module's own port and a bridge, as identity does. A `notifications:SendEmail` job then sends it, in up to 8 tries ([ADR 0103](../../docs/adr/0103-send-email-through-jobs.md)).
- **The job says when to try, the outbox whether there is something to send.** The job's payload is the email's id alone, and its error never says why a send failed: admins read both, and a mail server's reply often repeats the address. The reason goes in the outbox's `last_error`.
- **A sender says what a failure means**, with a `DeliveryError`, the one exception to rule 6 ([ADR 0034](../../docs/adr/0034-delivery-errors.md)):
  - `permanent`: a refusal, such as an address the provider rejects, fails the email at once;
  - `temporary`: an outage, a timeout or a rate limit is tried again;
  - `sender_refused`: an API's 401 or 403, or a refused SMTP login, is no email's fault, so it waits, for a day at most ([ADR 0102](../../docs/adr/0102-keep-emails-while-the-provider-refuses-the-sender.md));
  - over an API, any other 4xx is permanent, except 408, 420, 425 and 429, and a provider's own rate limit that comes with another status, such as SES's 400 `ThrottlingException`;
  - over an API, the status of an answer stands, even when its body is cut short or never ends: an email that the provider took is not sent again.

  Keep that rule the same for every sender.
- **Another provider's API** is a variant of `EmailApi`, and a file in `infrastructure/src/api/`. Test it against `FakeApi` for each answer it can give, as the others are ([send email](../../docs/guides/send-email.md)). An API that needs a client of its own, as SES's needs the AWS SDK's signing, is a sender of its own, as `SesEmailSender` is (`src/ses.rs`, [ADR 0048](../../docs/adr/0048-amazon-ses-api.md)): it takes the rule for failures and the check of its endpoint from `api.rs`, reads its provider's answers as that provider writes them, and is tested against `FakeApi` the same way.
- **An email's body is a secret** (rule 14), since it may carry a link with a token in it. `Email`'s `Debug` redacts it, and the outbox keeps it encrypted ([ADR 0180](../../docs/adr/0180-encrypt-what-must-not-be-readable-with-a-key-for-each-module.md)), and drops it once the email is sent or given up on. Never log it, not even from the `log` transport, which logs the recipient and the subject.
- **Sent and failed emails are deleted** `MAIL_RETENTION_DAYS` after their last try, by `DeleteOldNotifications`; a pending one never is ([ADR 0039](../../docs/adr/0039-delete-rows-past-their-retention-period.md)).
- **A send holds its email's row.** `hold_claimed` locks the row `FOR UPDATE` until the send ends, so a migration that alters `notifications.notifications` waits for the sends in flight, and the outbox waits behind it. If a send takes longer than the migration's lock timeout, the migration fails: run it again, or stop the workers while it runs. Keep that timeout at 5 seconds: `update` waits for 8, and an email whose send it cannot save goes out again. A send holds a connection too, so `server` limits how many emails a process sends at once.
- **Each outbox row is read on its own.** A row that cannot be read is marked failed, with its reason, and its job dies. One whose body needs a key that this instance's settings do not open is left for another instance; the outbox claims only the channels this build sends.
