# Send email through a provider

The notifications module puts every email in an outbox ([ADR 0010](../adr/0010-notifications-module.md)), [encrypted](encrypt-sensitive-data.md), and a [background job](run-work-in-the-background.md) sends it ([ADR 0103](../adr/0103-send-email-through-jobs.md)). One setting, `MAIL_TRANSPORT`, decides how emails leave the server:
- through any SMTP server, which every provider runs;
- or through the HTTP API of Mailgun, Mailchimp Transactional, SendGrid, Postmark, Resend or Amazon SES.

Moving from one to another means changing settings, not code ([ADR 0016](../adr/0016-email-providers.md)).

## Choose a transport

| `MAIL_TRANSPORT` | Sends through | Also needs |
| --- | --- | --- |
| `smtp` (the default) | An SMTP server: Mailpit in development, or a provider's relay | `MAIL_SMTP_URL` |
| `mailgun` | [Mailgun's messages API](https://documentation.mailgun.com/docs/mailgun/api-reference/send/mailgun/messages) | `MAIL_API_KEY`, `MAIL_MAILGUN_DOMAIN` |
| `mailchimp` | [Mailchimp Transactional](https://mailchimp.com/developer/transactional/api/messages/send/) (formerly Mandrill) | `MAIL_API_KEY` |
| `sendgrid` | [SendGrid's Mail Send API](https://www.twilio.com/docs/sendgrid/api-reference/mail-send/mail-send) | `MAIL_API_KEY` |
| `postmark` | [Postmark's email API](https://postmarkapp.com/developer/api/email-api) | `MAIL_API_KEY`: the server's API token |
| `resend` | [Resend's emails API](https://resend.com/docs/api-reference/emails/send-email) | `MAIL_API_KEY` |
| `ses` | [Amazon SES's API v2](https://docs.aws.amazon.com/ses/latest/APIReference-V2/API_SendEmail.html) | AWS credentials and a region, found as every AWS SDK finds them: no key ([below](#amazon-ses)) |
| `log` | Nowhere. The log gets each email's recipient and subject, never its body. For development only: `work`, and `serve` while it runs the workers, warn once as they start, `no email is sent (MAIL_TRANSPORT=log)`. To follow a link, use `smtp` and Mailpit | |

Every transport needs `MAIL_FROM`, such as `Shop <no-reply@shop.example>`. Its domain must be one the provider has verified, with the SPF and DKIM records it asks for. Otherwise the provider refuses the emails, or they land in spam.

Only the workers send email. So only `work`, and `serve` while it runs them, stop as they start at a setting that the transport refuses, such as a `MAIL_FROM` that is no address. An API-only `serve` (`APP_RUN_WORKERS=false`) and the commands that repair access start all the same ([ADR 0101](../adr/0101-make-the-email-sender-only-where-email-is-sent.md)). What the configuration itself refuses still stops every command: an unknown `MAIL_TRANSPORT`, a missing `MAIL_API_KEY` or `MAIL_MAILGUN_DOMAIN`, or a password in `MAIL_SMTP_URL` that would leave this machine in clear.

**API or SMTP?** Both send the same emails, and failures are retried the same way. An API goes over HTTPS on port 443, which helps on hosts that block outgoing SMTP. When it refuses an email, it says why, and the reason is kept with the notification. SMTP works with every provider, including those that have no API here, such as Brevo, and with Mailpit in development.

## Settings

| Variable | Default | |
| --- | --- | --- |
| `MAIL_TRANSPORT` | `smtp` | One of the transports above |
| `MAIL_FROM` | `no-reply@example.com` | The sender: an address, or a name and an address |
| `MAIL_SMTP_URL` | `smtp://localhost:1025` | For `smtp`, the server: [below](#smtp-relays). With a password, off this machine, only over TLS |
| `MAIL_API_KEY` | required for an API but SES's | The provider's API key, or Postmark's server token. Keep it in your secret store; it never reaches the logs |
| `MAIL_API_URL` | the provider's usual address | Only when the API is somewhere else, such as another region. `https` only, or `http` on localhost |
| `MAIL_MAILGUN_DOMAIN` | required for `mailgun` | The sending domain you set up at Mailgun, such as `mg.shop.example` |
| `MAIL_POSTMARK_STREAM` | `outbound` | For `postmark`, the message stream. `outbound` is the transactional stream that every server has |
| `MAIL_SES_REGION` | the AWS SDK's region (`AWS_REGION`) | For `ses`, the region to send from. Each region has its own verified identities, quota and sandbox |
| `MAIL_SES_CONFIGURATION_SET` | unset | For `ses`, the configuration set to send each email with, such as one that publishes bounces and complaints. Unset, SES uses the identity's default set, if it has one |

## Providers' APIs

Run the exports for your provider in the same shell you use to start the server. Replace the API key placeholder with your provider's key.

### Mailgun

```sh
export MAIL_TRANSPORT=mailgun
export MAIL_API_KEY="<a Mailgun API key>"
export MAIL_MAILGUN_DOMAIN=mg.shop.example
export MAIL_FROM="Shop <no-reply@mg.shop.example>"
# For a domain in the EU region:
# export MAIL_API_URL=https://api.eu.mailgun.net
```

The server posts a form to `/v3/<domain>/messages`. The key is the password of basic authentication, with the user name `api`.

From a sandbox domain, or a free account without a card, Mailgun sends only to [authorized recipients](https://help.mailgun.com/hc/en-us/articles/217531258), 5 at most, and an email to anyone else [waits for a day, then fails](#when-the-provider-refuses-the-sender). Where strangers can sign up, use a domain of your own, and an account with a card.

### Mailchimp Transactional

```sh
export MAIL_TRANSPORT=mailchimp
export MAIL_API_KEY="<a Mailchimp Transactional API key>"
export MAIL_FROM="Shop <no-reply@shop.example>"
```

Mailchimp Transactional, formerly Mandrill, is an add-on to a Mailchimp account. Its API keys are made in its own settings: Mailchimp's marketing API keys do not work here. The server posts JSON to `https://mandrillapp.com/api/1.4/messages/send`, with the key in the body.

Mailchimp can answer 200 and still refuse a recipient. A readable response that says `rejected` or `invalid` fails the email at once, with Mailchimp's reason, such as `hard-bounce`. Until the sending domain is verified, it rejects every email.

### SendGrid

```sh
export MAIL_TRANSPORT=sendgrid
export MAIL_API_KEY="SG.<a key with Mail Send access>"
export MAIL_FROM="Shop <no-reply@shop.example>"
# For an account in the EU region:
# export MAIL_API_URL=https://api.eu.sendgrid.com
```

The server posts JSON to `/v3/mail/send`, with the key as a bearer token. The sender must be a verified Sender Identity: a single sender, or an address on an authenticated domain.

### Postmark

```sh
export MAIL_TRANSPORT=postmark
export MAIL_API_KEY="<the server's API token>"
export MAIL_FROM="Shop <no-reply@shop.example>"
# export MAIL_POSTMARK_STREAM=outbound
```

Each Postmark server has its own API tokens, under the server's API Tokens tab. Account tokens do not send email. The server posts JSON to `https://api.postmarkapp.com/email`, with the token in the `X-Postmark-Server-Token` header. The sender needs a confirmed sender signature, or a verified domain.

### Resend

```sh
export MAIL_TRANSPORT=resend
export MAIL_API_KEY="re_<a key with sending access>"
export MAIL_FROM="Shop <no-reply@shop.example>"
```

The server posts JSON to `https://api.resend.com/emails`, with the key as a bearer token. The sending domain must be verified at Resend. Until one is, Resend sends only to your account's own address, and an email to anyone else [waits for a day, then fails](#when-the-provider-refuses-the-sender).

### Amazon SES

```sh
export MAIL_TRANSPORT=ses
export MAIL_FROM="Shop <no-reply@shop.example>"
# The region to send from, if it is not AWS_REGION:
# export MAIL_SES_REGION=eu-west-1
# export MAIL_SES_CONFIGURATION_SET=transactional
```

The server sends each email with SES's API v2, [`SendEmail`](https://docs.aws.amazon.com/ses/latest/APIReference-V2/API_SendEmail.html), through the AWS SDK for Rust ([ADR 0048](../adr/0048-amazon-ses-api.md)). There is no key to set. The SDK signs each request with the credentials it finds, as every AWS SDK does: `AWS_ACCESS_KEY_ID` and `AWS_SECRET_ACCESS_KEY`, a profile, or the instance, task or pod role. On AWS, prefer the role: its credentials expire and renew themselves, and nothing is stored.

Profiles that sign in through IAM Identity Center (SSO) require the `aws-config` feature `sso`. Profiles that use `credential_process` require the `credentials-process` feature. This build enables neither. To use one of these profiles, enable its feature in the root `Cargo.toml` and rebuild. If the profile is your only credential source and its feature is disabled, the SDK cannot load those credentials to sign the SES request. Email attempts fail and are retried until the outbox gives up.

The region is `MAIL_SES_REGION`, or else the SDK's (`AWS_REGION`, a profile, or the instance's). Without one, `work` and `serve` with workers do not start. An API-only `serve` (`APP_RUN_WORKERS=false`) and the access repair commands send no email, and start without one.

With `JOBS_QUEUE=sqs`, the SQS adapter still loads its own AWS SDK settings at startup, including for an API-only `serve` and `grant-role`. That can contact the instance metadata service to resolve the AWS region.

- **Allow `ses:SendEmail`** to the role or user, on the identity that `MAIL_FROM` sends as, and on the configuration set if you name one:

  ```json
  {
    "Version": "2012-10-17",
    "Statement": [
      {
        "Effect": "Allow",
        "Action": "ses:SendEmail",
        "Resource": [
          "arn:aws:ses:eu-west-1:<account>:identity/shop.example",
          "arn:aws:ses:eu-west-1:<account>:configuration-set/transactional"
        ]
      }
    ]
  }
  ```

  Without it, SES answers 403 `AccessDeniedException`, and emails [wait](#when-the-provider-refuses-the-sender) until you allow it. Do not limit the recipients here (`ses:Recipients`) where strangers can sign up: SES gives their addresses the same 403, so each email to them waits for a day, then fails.
- **Verify the sender** in that region: its domain, with the DKIM records that SES gives you, or the address itself. SES refuses an email from an identity it has not verified (`MessageRejected`), and the email fails at once.
- **Leave the sandbox** before you go live. A new account is in SES's sandbox, in each region: it sends only to verified addresses and domains, at most 200 messages in 24 hours, and one a second. An email to anyone else fails at once (`MessageRejected`); one over the rate is tried again. Ask AWS for [production access](https://docs.aws.amazon.com/ses/latest/dg/request-production-access.html).
- **Its limits are waited out.** Over the account's sending rate or its daily quota, SES answers `ThrottlingException` with a 400, and the email is tried again, as [SES asks](https://docs.aws.amazon.com/ses/latest/dg/manage-sending-quotas-errors.html). The retries last about 15 minutes, while a daily quota counts 24 hours: raise it before you need it.
- **The sender's name** may be in any language: the server encodes it, as SES asks (RFC 2047). Its address must be ASCII, with an international domain in Punycode (`xn--…`), or `work`, and `serve` with workers, do not start.
- **Another service with SES's API**, such as an emulator, is reached with `AWS_ENDPOINT_URL_SESV2=http://localhost:4566`, which every AWS SDK reads. It must be `https`, or `http` on this machine: an email to any other `http` endpoint is not sent, and is tried again, with a reason that says so.
- **The AWS SDK logs nothing past `DEBUG`.** At `TRACE`, it would log each request it sends whole, and for SES that is the email, its link included, so the server holds its crates at `DEBUG`, whatever `RUST_LOG` says ([ADR 0050](../adr/0050-hold-the-aws-sdk-at-debug.md)).

**API or relay?** Both reach the same account, with the same identities and quota. The API needs no SMTP credentials, which SES derives from an IAM user's access key for one region: with a role, there is no password to store or rotate. Its refusals carry SES's error and message, such as `SES answered 400 Bad Request: MessageRejected: Email address is not verified. …`. And while the role may not send, its 403 has emails wait, where the relay's 554 fails each at once. The relay is [below](#smtp-relays).

## SMTP relays

Every one of these providers also runs an SMTP relay, and so do others, such as Brevo. `MAIL_SMTP_URL` holds the user name and password, as `scheme://user:password@host:port`:

- `smtps://…:465` for TLS from the start.
- `smtp://…:587?tls=required` for STARTTLS.
- Plain `smtp://` sends the password and every email unencrypted, and so does `?tls=opportunistic` whenever the relay does not offer STARTTLS, which whoever is on the way can arrange. A URL that holds a password, for a relay off this machine, must use one of the two above, or no command starts: `invalid value for MAIL_SMTP_URL (not shown, as it may hold a secret)`, followed by what to use. Plain SMTP is for a relay on this machine, such as Mailpit's `smtp://localhost:1025`, or for one that takes no password, whose emails, links included, still cross the network in clear.
- The client trusts only public certificate authorities, so a relay whose certificate a private one signed needs a public certificate, or must take no password.
- `tls` is the only parameter. Any other, such as a misspelt `tls`, a second `tls` or a fragment (`#…`), stops `work`, and `serve` with workers, as they start: `invalid SMTP URL`.

| Provider | `MAIL_SMTP_URL` | User name | Password |
| --- | --- | --- | --- |
| [Mailgun](https://documentation.mailgun.com/docs/mailgun/user-manual/sending-messages/send-smtp) | `smtps://postmaster%40mg.shop.example:<password>@smtp.mailgun.org:465` (EU: `smtp.eu.mailgun.org`) | The domain's SMTP login, such as `postmaster@mg.shop.example` | That login's SMTP password |
| [Mailchimp Transactional](https://mailchimp.com/developer/transactional/docs/smtp-integration/) | `smtps://bento:<api-key>@smtp.mandrillapp.com:465` | Any name | An API key |
| [SendGrid](https://www.twilio.com/docs/sendgrid/for-developers/sending-email/integrating-with-the-smtp-api) | `smtps://apikey:<api-key>@smtp.sendgrid.net:465` | `apikey`, as written | An API key with Mail Send access |
| [Postmark](https://postmarkapp.com/developer/user-guide/send-email-with-smtp) | `smtp://<token>:<token>@smtp.postmarkapp.com:587?tls=required` | The server's API token | The same token |
| [Resend](https://resend.com/docs/send-with-smtp) | `smtps://resend:<api-key>@smtp.resend.com:465` | `resend` | An API key |
| [Amazon SES](https://docs.aws.amazon.com/ses/latest/dg/smtp-connect.html) | `smtps://<user>:<password>@email-smtp.<region>.amazonaws.com:465` | SES SMTP credentials for that region, not an AWS access key | |

Characters such as `@`, `:`, `/` and `#` in a user name or password must be percent-encoded: `@` is `%40`, `/` is `%2F` and `#` is `%23`. Mailgun's logins contain an `@`, and SES passwords are base64, which can contain `/`. To encode one, run this, paste the value, then press Enter and Ctrl-D:

```sh
python3 -c 'import sys, urllib.parse; print(urllib.parse.quote(sys.stdin.read().strip(), safe=""))'
```

## Send an email of your own

A module of your project's declares a port for the emails that it sends, in its own words, such as `Reminders`, and never names the notifications module. Its file in `server/src/` answers the port with a bridge to `host.notifier`, which writes the email ([plug it in](add-a-module.md#4-plug-it-into-the-program)):

```rust
self.notifier
    .send_email(EmailMessage {
        account_id: Some(user.id),
        to: user.email,
        subject: "Your book is due back".to_owned(),
        body: format!("{}: see {}/loans.", user.name, self.web_url),
    })
    .await
```

`framework::notifications` has both types, and `host.web_url` is `APP_WEB_URL`. Name the account that the email is about: its erasure then takes the email out of the outbox too. The email waits in the outbox, and a job sends it a moment later.

The emails that verify an address and reset a password are the identity module's. To write them yourself, in your words or your users' language, give the program an `IdentityMailer` of your own, with `.identity_mailer(|host| …)` in `server/src/lib.rs`: it gets the same `notifier` and `web_url`. Take a last `/` off `web_url`, and put the token after the link's only `#`, as Bento's own emails do, so that it reaches no server's log ([ADR 0138](../adr/0138-put-the-token-of-an-emailed-link-after-the-hash.md)): `<web_url>/reset-password#token=<token>`, or, where `web_url` has a `#` already, `<web_url>/reset-password?token=<token>`. Pages that run no script can read it from the query string only: then keep that out of the logs of your web app and of what is in front of it, and send those pages with `Referrer-Policy: no-referrer`.

## When sending fails

Every transport sorts failures the same way.

| What happened | Over HTTP | Over SMTP | Then |
| --- | --- | --- | --- |
| The provider took the email | 2xx | 250 | Sent |
| It could not be reached, or did not answer in time (an API gets 5 seconds to connect, 15 in all) | | | Tried again after 15 seconds, then twice as long after each failure, each wait cut by up to half. After the eighth attempt, 16 to 32 minutes after the first, it is marked failed |
| It asked to be asked later | 408, 420 (Mailgun's limit), 425, 429, or SES's `ThrottlingException`, a 400 | 4xx | Tried again |
| It failed | 5xx | | Tried again |
| It refused the sender, whatever the email | 401, 403 | 523, 524, 525, 530, 534, 535, 538 | Kept until the provider accepts the sender, for up to 24 hours: [below](#when-the-provider-refuses-the-sender) |
| It refused the email | Any other 4xx, or a recipient that Mailchimp rejects | Any other 5xx | Failed at once |

An email is refused for its recipient, such as an invalid or suppressed address, or for the message. The server does not send it again: a user can ask for another link.

Each failure's reason is kept with the notification, such as `SendGrid answered 403 Forbidden: The from address does not match a verified Sender Identity.` Sent and failed emails are deleted, with their addresses, `MAIL_RETENTION_DAYS` after their last try (30 days by default; [ADR 0039](../adr/0039-delete-rows-past-their-retention-period.md)). To see the latest that failed, or that are still `pending` and wait to be tried again:

```sh
cargo run -p server -- emails list --failing
```

It prints whom each is to, its subject, its tries and the last reason, and never its text. `emails list` alone asks for an address, and shows the latest emails to it, sent or not, and `emails list <id>` shows the one that a dead job names. For a deployment, run it with the service's image ([RB-06](../product/runbook.md#rb-06-email-that-is-not-delivered)). SQL shows none of this, since [it is encrypted](encrypt-sensitive-data.md) in the outbox.

Where metrics are exported, `notifications.pending.count` says how many emails wait, whatever for, and `notifications.pending.longest_wait` for how long the first of them has ([observability](observability.md#what-is-recorded)). An email's eight tries end within 40 minutes: one that has waited for longer waits for its turn behind many others, for a job, or for the provider to accept the sender.

Delivery is at least once. An email can go out twice if the server stops between sending it and recording that it did, or if the outbox's database fails just then, which the log warns of. Over HTTP, once the adapter receives a 2xx status, a body cut short, or one that never ends, does not cause a resend. Over SMTP, or if no HTTP status arrives, a cut-short reply can leave the server unsure whether the provider took the email, so a retry can send it twice.

### When the provider refuses the sender

A provider that does not accept your key, password, account or address refuses every email until you put that right. So the server keeps the emails, and sends them once it does ([ADR 0102](../adr/0102-keep-emails-while-the-provider-refuses-the-sender.md)):

- **The log says so**, in an error with the `provider` and the `status`: `the email provider refuses the sender: emails wait in the outbox until its key, its password or what it may do is put right`. The provider's own words are with the email that it refused: the command above shows them.
- **After a refusal, a process holds its other emails for a minute**, then tries again with the first that is due. Each waits for as long as it has waited already, from 1 minute to 15, and no attempt counts. Unless your login itself was refused (401, 534, 535 or 538), the refusal may be about one recipient alone. So it then holds only those that have waited before, and none for 16 minutes after the provider took an email.
- **A 403 or a 530 about one recipient counts as one about the sender.** Its email waits for a day, then fails, and meanwhile the log has the error above. It holds up no other email but one that has waited for the provider before, as while your key was wrong, and only until the provider takes another. A provider answers so for each address that it does not let you write to: Mailgun from a [sandbox domain](#mailgun), Resend [before your domain is verified](#resend), SES under a policy with [`ses:Recipients`](#amazon-ses), and a mail server that asks for a login only to send outside its own domains. Where strangers can sign up, send in none of these ways.
- **Put the cause right.** For a new key or password, change the setting and restart the processes that run the workers. A permission, a domain, a plan or a list of the servers that may send, such as [Brevo's](https://help.brevo.com/hc/en-us/articles/115000188150), is put right at the provider, and needs no restart. The emails then go within about 15 minutes.
- **An email waits for 24 hours at most.** Then it is tried once more, whatever the provider said of others, and fails as a refused one does if the provider still refuses the sender. A password reset's link works for an hour, so after a longer wait it has expired when it arrives, and the user asks for another.

Some providers refuse the sender with a status that says only that the email was refused. Each email then fails at once: with SES's API, from an identity that it has not verified; with its relay, also while a policy forbids the send; with Postmark, while your account is not approved; and with Mailchimp, until your domain is verified.

## Try it

- In development, keep `smtp` and Mailpit: `docker compose up -d`, then read what the server sent at <http://localhost:8025>.
- Before you go live, send one real email through the provider, from a staging server: sign up with your own address.
- The adapters' tests check each provider's request and answers, SES's included, against a fake API on 127.0.0.1, and an SMTP server's replies against a fake one, with no network: `cargo test -p bento-notifications-infrastructure`.

## Add a provider

If only your project uses it, write an `EmailSender` in a file of `server/src/`, with the types of `framework::notifications`, and have the program send with it, whatever `MAIL_TRANSPORT` says:

```rust
.email_sender(|environment| async move {
    let key: String = environment.settings("POSTAL").required("API_KEY")?;
    Ok(Arc::new(PostalSender::new(key)) as Arc<dyn EmailSender>)
})
```

Say in its `DeliveryError` what each failure means, as the table [above](#when-sending-fails) does: whether to try again, and whether it is about the sender.

In Bento itself, a provider with an HTTP API like these takes four changes:

1. A variant of `EmailApi` (`modules/notifications/infrastructure/src/api.rs`), with its name, usual address and path. Add a match arm in `ApiEmailSender::request` that calls the new request builder.
2. A file in `src/api/` that builds its request, with tests against `FakeApi`. Declare the module in `api.rs` alongside the existing providers. Look at `resend.rs` for the simplest example.
3. A variant of `MailProvider` and `TransportKind` in `platform::config`. Recognize its name in `MAIL_TRANSPORT` parsing and add a match arm for the new `TransportKind` where `Config` constructs the mail transport.
4. A line in `email_sender`, in `framework/src/commands.rs`.

If the provider answers in a way the shared rule does not read, give it an `outcome` of its own, as `mailchimp.rs` does for Mailchimp's 200s. Anything that is not such an API is a new `EmailSender` adapter, as `SesEmailSender` (`src/ses.rs`) is for SES, whose requests the AWS SDK signs. It takes the rule for failures from `api.rs`, and its tests use `FakeApi`.
