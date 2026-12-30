# 0016. Send email through a provider's HTTP API, or over SMTP

- Status: accepted
- Date: 2026-12-04
- Amends [0010](0010-notifications-module.md)
- Amended by [0048](0048-amazon-ses-api.md): Amazon SES's API sends email too, signed with the AWS SDK's credentials, and SES's `ThrottlingException`, which comes with a 400, is tried again
- Amended by [0102](0102-keep-emails-while-the-provider-refuses-the-sender.md): an HTTP 401 or 403, or a refused SMTP login, refuses the sender and not the email, which waits for up to a day and goes once the cause is fixed
- Amended by [0184](0184-encrypt-personal-data-and-find-it-by-a-fingerprint.md): with `APP_ENCRYPTION=on`, the default, what the provider answered is encrypted, in `encrypted_last_error`, and `bento emails` shows it

## Context

[ADR 0010](0010-notifications-module.md) sends email over SMTP, which every provider offers. The request was for direct support of providers such as Mailchimp and Mailgun. Email providers are used mainly through their HTTP APIs, which go over HTTPS on port 443: some hosts block outgoing SMTP. When an API refuses an email, it says why.

The providers differ in their requests:
- Mailgun takes a form, with the key as a basic-auth password.
- Mailchimp Transactional takes JSON, with the key in the body. Its answer of 200 can still say it refused the recipient.
- SendGrid, Postmark and Resend take JSON, each in its own shape, with the key in a header. Resend refuses requests that do not have a User-Agent.

What they share is the rest: an HTTPS client, timeouts, reading an error, and deciding whether to try again.

Alternatives:

- **SMTP only, with a guide per provider.** This works today, and remains an option. It does not answer the request, and outgoing SMTP may be blocked.
- **A crate per provider, where one exists.** Each brings its own HTTP client, dependencies and errors, and each would report a refusal its own way. Each provider's request takes a few lines, which is less code to trust than five crates.
- **An adapter per provider.** Five `EmailSender`s would repeat the client, the timeouts and the rule for failures, and could drift apart.
- **One request, described in configuration** (URL, headers, body template). It cannot express Mailgun's form, Mailchimp's 200 that refuses, or each provider's way of reporting an error.

## Decision

- **`MAIL_TRANSPORT` names the provider**: `mailgun`, `mailchimp`, `sendgrid`, `postmark` or `resend`, besides `smtp` (still the default) and `log`.
  - They all need `MAIL_API_KEY`, which `Debug` redacts.
  - Mailgun also needs its domain (`MAIL_MAILGUN_DOMAIN`), and Postmark takes a message stream (`MAIL_POSTMARK_STREAM`, `outbound` by default).
  - `MAIL_API_URL` moves an API to another address: a region, such as Mailgun's or SendGrid's EU, or a test server.
  - The guide has each provider's settings, and those of their SMTP relays: [send-email.md](../guides/send-email.md).
- **One adapter, `ApiEmailSender`**, in the notifications module's infrastructure, over reqwest with rustls.
  - Each provider has a file in `src/api/` that builds its request. The rest is shared:
    - It accepts only `https` URLs, or `http` on localhost.
    - It follows no redirects, since Mailchimp's key travels in the body.
    - It sends a User-Agent.
    - It gives a provider 5 seconds to connect and 15 in all.
    - It reads at most 64 KiB of an answer, and keeps at most 300 characters of it as the reason.
  - The key is never part of a reason or of `Debug` output, and a URL with a user name or password in it is refused.
- **One rule sorts failures, for SMTP and HTTP alike.** A refusal is permanent, so the email fails at once.
  - Over SMTP, a refusal is a 5xx reply, as lettre reads it.
  - Over HTTP, it is a 4xx other than 408, 420 (Mailgun's rate limit), 425 and 429, or a recipient marked `rejected` or `invalid` in a parseable Mailchimp 200 response. If the body is cut short and cannot be parsed, the adapter treats it as an empty result and the outbox records the email as sent.
  - Everything else is temporary, and retried as ADR 0010 says: the provider could not be reached, took too long, asked to be asked later, or failed (5xx).
  - This is how SMTP replies already work, and it is what HTTP clients usually do: a 4xx means the same request would be refused again.
- **The status of an answer stands**, even when its body is cut short. An email that the provider took is not sent again.
- **Each provider is tested against `FakeApi`**, an HTTP server on 127.0.0.1 that records requests and gives the answers it is told to.
  - Each provider's test checks the exact request: method, path, headers and body.
  - The shared tests send every provider through the same answers: refused, limited, failed, cut short, redirected, or not reached.

## Consequences

- Moving between these providers, or between a provider's API and its SMTP relay, is configuration.
- A wrong or revoked key, an unverified sender or an exhausted plan fails emails at once, as a refused password does over SMTP. They are not sent later, once the cause is fixed. The reason for a recorded failure is in `notifications.notifications.last_error`. A Mailchimp rejection lost in an unparseable 200 response is not recorded there.
- Emails are still plain text, to one recipient. Tags, tracking, templates and the providers' other features are not used.
- Only the answer at sending time is recorded. A bounce that the provider reports later, through its webhooks, is not seen.
- Amazon SES, Brevo and others go through SMTP. SES's own API would be a separate adapter, since it needs AWS request signing.
- The notifications module's infrastructure now depends on reqwest, with its `json` and `multipart` features, and on serde_json. reqwest was already in the build, with the same TLS. `multipart` adds `mime_guess`.
