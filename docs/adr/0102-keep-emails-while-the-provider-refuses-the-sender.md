# 0102. Keep emails while the provider refuses the sender

- Status: accepted
- Date: 2026-12-23
- Amends [0010](0010-notifications-module.md), [0016](0016-email-providers.md), [0034](0034-delivery-errors.md), [0048](0048-amazon-ses-api.md) and [0103](0103-send-email-through-jobs.md)

## Context

A provider refuses an email for one of two reasons. It may be the email's fault, as when nobody has its address: trying again cannot help. Or it is the sender's: the key was revoked, the password changed, or the role may not send. The provider then refuses every email, until someone puts that right, and takes them again after.

[ADR 0016](0016-email-providers.md) made both final. So while a key was wrong, each email that came due failed for good after one try, and lost its body. Once the key was right, nothing could send them: each user had to ask for another link (#204).

What a change has to settle:

- **Which answers refuse the sender.** Each provider has its own, and one that is about a recipient, but taken for a refusal of the sender, could hold up every other email.
- **How often to ask again.** The provider would refuse every email of a backlog, and a mail server may lock out whoever fails to sign in again and again.
- **How long to wait.** An email's body may hold a working link, so the outbox keeps it no longer than it must ([rule 14](../../AGENTS.md#rules)).

## Decision

- **A third kind of failure, `DeliveryError::sender_refused`**, stands beside `temporary` and `permanent`: the provider refuses whoever sends, whatever the email. It carries the provider and the status (`SenderRefusal`). Every sender reports it by the same rule:
  - over HTTP, SES's API included, for a 401 or a 403;
  - over SMTP, for the seven 5xx replies that ask for a login or refuse one:
    - 534, 535 and 538, which only a login gets ([RFC 4954](https://www.rfc-editor.org/rfc/rfc4954.txt), section 6): it is too weak, wrong or not encrypted. Gmail answers 534 to an account's own password where it wants [one made for the app](https://knowledge.workspace.google.com/admin/support/troubleshooting/gmail-smtp-errors-and-codes);
    - 530, which says that the login, or TLS, is missing (the same section);
    - 523, 524 and 525, which the [registry of codes](https://www.iana.org/assignments/smtp-enhanced-status-codes/smtp-enhanced-status-codes.xhtml) gives to a login too: it is not encrypted, as Dovecot's submission service answers with a 523, or its account is disabled. Brevo answers 525 to a server whose IP address [is not on the account's list](https://help.brevo.com/hc/en-us/articles/115000188150).

  Every other failure is sorted as before.
- **The email waits, and no try counts.** It stays pending, with its body, and its try is taken back, unless the outbox twice fails to save that. Its job is put off ([ADR 0103](0103-send-email-through-jobs.md)), so it loses no try either. Both come back after as long as the email has waited since it was queued, from 1 minute to 15: a mistake that is soon put right costs minutes, and a backlog that waits for hours leaves the workers time for other jobs.
- **It waits for 24 hours at most**, from when it was queued. That is long enough for someone to see the error and act, the next morning too. When its job next comes, the email is tried once more. If the provider refuses the sender then too, it is given up on as a refused one is: its body goes, and its job dies.
- **The process holds the other emails for a minute after such a refusal.** An email whose job comes meanwhile waits as the refused one does, without being tried, unless it has waited for its 24 hours. The first job to come after that minute tries again, and the provider's answer decides. Each process keeps its own minute, in memory: a restart, which a changed setting needs, ends it.
- **Unless the login itself was refused, only emails that have waited before are held.** A 401, 534, 535 or 538 comes before the provider looks at the email. But a 403 may be about its recipient alone. SES gives one under an AWS policy that limits recipients ([`ses:Recipients`](https://docs.aws.amazon.com/ses/latest/dg/control-user-access.html)). So does [Resend](https://resend.com/docs/api-reference/errors) until a domain is verified, for every address but the account's own, and Mailgun from a sandbox domain, as [a user reports](https://laracasts.com/discuss/channels/laravel/please-add-your-own-domain-or-add-the-address-to-authorized-recipients-in-account-settings-code-403), for every address that is not an [authorized recipient](https://help.mailgun.com/hc/en-us/articles/217531258). So may a 530: it can answer any command, the one that names the recipient too, and a mail server may ask for a login only to send outside its own domains. Nothing says that a 523, 524 or 525 is a login's alone either, and [some lists](https://unione.io/en/blog/what-are-smtp-codes/) have a 523 say that the email is too large. If such a refusal held up every email, a stranger could stop everyone's for a day by signing up with some twenty such addresses. So the minute after it holds only an email that has waited for the sender before, as each of those has from its first refusal on. Any other is tried all the same: a new one, and one that has failed in an outage. A status that only a project's own sender reports counts as these do.
- **And none is held for 16 minutes after the provider took an email**, unless the login itself was refused. Once the provider takes one, it accepts the sender, so any other refusal is about its recipient alone. An email that waits comes due every 15 minutes, and so does one whose recipient is refused. So without this rule, the minute after that refusal could hold the same email each time, for a day, long after its own cause was put right. Now each email that waits comes due once while none is held.
- **One ERROR says so for each such minute**, however many emails wait: "the email provider refuses the sender", with the provider, the status and the id of the email that was tried. It leaves out the provider's words, which may repeat the recipient's address: the outbox has them, in `last_error`. A refusal within such a minute begins another only if it is of the login and the minute's own was not. So when a key is revoked just after a 403, the log says so at once, and new emails are held from then on.
- **No metric is added.** An email that waits shows as `put_off` in `jobs.try.duration`. #204 asked for an outcome `held` in `notifications.deliveries`, which ADR 0103 has removed.

### Rejected

- **Leave it.** One wrong setting loses every email that comes due while it lasts.
- **Take a 401 or a 403 as temporary.** The emails are lost all the same, half an hour later.
- **Claim no email while the sender is refused.** Nothing would then give up on one that has waited too long, and all of them would be overdue, so each would get another job (ADR 0103).
- **Give up on an email after 24 hours without a last try**, when its job comes during another email's minute. That refusal may have been about the other's recipient alone, or its cause put right since. Letting it wait until the minute has passed costs more: about one email is tried a minute then, so thousands that are a day old would wait for days, with their bodies.
- **Take a 403, or another that may be about the recipient, for the email's own fault once the provider has accepted another since.** While someone puts a permission right, a provider may accept one email and refuse the next for a while, and the next would be lost.
- **Share the minute, and when the provider last took an email, between processes**, through the database or the cache. That is a table, or a store that may be down, to save each process a request a minute.
- **Only end the minute when the provider takes an email.** Where few emails are sent, the next refusal would hold the same ones again.
- **Take more answers for a refusal of the sender**, such as a 402 for a used-up plan, or SES's 400 for an account that it paused. SES answers 400 to an email that it rejects too, and an answer that is about one recipient after all would hold up every email. SendGrid gives a used-up plan a [401](https://support.sendgrid.com/hc/en-us/articles/18322114821403-4XX-API-Errors-and-Troubleshooting-Suggestions), so its emails wait, and Resend a [429](https://resend.com/docs/api-reference/errors), so they are tried again as after any limit. What the others give was not checked.
- **Let each email say until when it is worth sending**, so that a reset whose link has expired is not sent. It would change what every module posts: a decision of its own.

## Consequences

- **Once a key, a password or a permission is put right, the emails of the 24 hours before go**, within about 15 minutes, as fast as the workers send. If the provider still refuses some recipients, the 15 minutes count from the first email that it takes, and with several processes a few emails may take longer, since each process knows only what it sent.
- **When a permission is taken away, each email that waits asks the provider each time it comes due**, until 16 minutes after the last email that it took. Then one email a minute asks, beside the new ones.
- **A link may have expired by the time its email goes.** A password reset's works for an hour. The user asks for another, as before.
- **A body, link included, may stay in the outbox for a day**, where the first refusal emptied it before.
- **While a cause lasts for more than a day, each email asks the provider once more as its day ends**, minute or not. Before, each asked once as it came due.
- **While a provider refuses the sender but not its login, as with a 403 or a 530, each new email asks it once**, as each did before, and then waits. One that had failed in an outage asks each time its job comes, up to every 15 minutes: nothing in the outbox tells that it has waited since.
- **An email that is refused so for its recipient alone, or with a 523 for its size, waits for a day before it fails**, where it failed at once. Meanwhile the log says, once a minute at most, that the provider refuses the sender. Such an email holds up no other but one that has waited for the sender before, as while a key was wrong, and only until the provider takes another. So limit recipients, at the provider or in the mail server, only where no stranger can sign up, such as in a test environment.
- **Some refusals of the sender still fail each email at once**, since their status says only that the email was refused: SES's 400 for an identity that it has not verified, or an account that it paused; its relay's [554](https://docs.aws.amazon.com/ses/latest/dg/troubleshoot-smtp.html) for such an identity, or for a policy that forbids the send; Postmark's [422](https://postmarkapp.com/developer/api/overview) for an account that it has not approved; and Mailchimp's 200 that rejects each email until the sending domain is verified.
- A mail server that refuses the sender with a temporary reply costs emails their tries, as an outage does. Gmail does so with a 454 after too many failed logins, which the minute's pause makes rarer, and Brevo with a [450](https://help.brevo.com/hc/en-us/articles/115000188150) while an account is not activated, or is suspended.
- An email whose job is lost while it waits gets another only once it has been due for as long as it had waited (ADR 0103): up to a day.
- A sender that a project wrote needs no change if it calls `temporary` and `permanent`. It fails emails at once for a refused key, as before, until it calls `sender_refused` for that.
