# 0101. Make the configured email sender only in a process that sends email

- Status: accepted
- Date: 2026-12-23
- Amends [0048](0048-amazon-ses-api.md) and [0053](0053-reach-only-the-services-a-command-uses.md)

## Context

The maintainer decided on 2026-12-06 that an admin must be able to repair access during an outage, so [ADR 0053](0053-reach-only-the-services-a-command-uses.md) has each command reach, as it starts, only the services it uses. A command can also stop at a setting that it checks and never uses. Every command but `migrate` made the configured email sender as it started, and a sender checks its settings as it is made: the SMTP URL, the sender's address, a provider's key and URL. So a mail setting that the sender refused stopped `grant-role`, `attach-policy` and `detach-policy` too, which send nothing (#122). lettre 0.11.26 made that likelier: it refuses a fragment, a second `tls` and any other parameter in `MAIL_SMTP_URL`, which 0.11.25 ignored.

Only the notification worker sends email. `work` runs it, and so does `serve`, unless `APP_RUN_WORKERS=false`. `Command::sends_email` said so already, but only SES's sender asked: the other commands got `SesEmailSender::lazy`, which checked `MAIL_FROM`, and left the rest to a first email that never came.

Alternatives:

- **Leave it, and document it.** Those commands reach no mail service, so ADR 0053 holds as written. But a mail setting that they do not use would stay a reason for them to fail, where the operator may not be able to correct it at once.
- **A lazy constructor for each sender, as SES's had.** Two more constructors that only processes which never send would use, and a refused `MAIL_FROM` would still stop them.

## Decision

- **A process that sends no email gets `RefusingEmailSender`**, which takes no setting and refuses each email. `email_sender`, in `server/src/main.rs`, returns it before it reads `MAIL_TRANSPORT`, so one branch covers every transport.
- **It refuses for now, not for good** (`DeliveryError::temporary`), and says that the process sends no email. Nothing gives it one. If a later command sends email and does not say so in `Command::sends_email`, a process that does send tries each of its emails again, as long as the email has tries left.
- **`work`, and `serve` while it runs the workers, make the configured sender as they start**, as before, and stop where it refuses a setting, with an error that says which.
- **`SesEmailSender::lazy` goes**, and with it the client that a sender could make at its first email. ADR 0053's rule for adapters stands for the others: one that reaches its service when it is made has a constructor that does not, for the commands that do not use the service.

## Consequences

- The commands that repair access, and `serve` without its workers, start whatever the configured sender would refuse.
- A deployment that runs `serve` with `APP_RUN_WORKERS=false` learns of a refused mail setting from `work`, which sends the email, and no longer from `serve`.
- A command that sends no email no longer warns that `MAIL_TRANSPORT=log` sends none. `work`, and `serve` with its workers, still do.
- What the configuration itself refuses still stops every command, `migrate` included: an unknown `MAIL_TRANSPORT`, an API without its `MAIL_API_KEY`, or a password in `MAIL_SMTP_URL` that would cross the network in clear.
