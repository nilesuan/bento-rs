# 0048. Send email through Amazon SES's API, signed with the AWS SDK's credentials

- Status: accepted
- Date: 2026-12-07
- Amends [0016](0016-email-providers.md)
- Amended by [0050](0050-hold-the-aws-sdk-at-debug.md): the server holds the AWS SDK's crates at `DEBUG`, whatever `RUST_LOG` says, so no setting logs its requests whole
- Amended by [0101](0101-make-the-email-sender-only-where-email-is-sent.md): a process that sends no email makes no SES sender, lazy or not, so `SesEmailSender::lazy` is gone
- Amended by [0102](0102-keep-emails-while-the-provider-refuses-the-sender.md): a 403, as when the role may not send, refuses the sender and not the email, which waits for up to a day
- Amended by [0103](0103-send-email-through-jobs.md): a job sends each email, in up to 8 tries, whose waits take 16 to 32 minutes in all, where the outbox's retries took about 15 minutes. An email over the daily quota still fails unless the quota is raised

## Context

[ADR 0016](0016-email-providers.md) sends email through the HTTP APIs of five providers, and left Amazon SES to its SMTP relay, since SES's API needs each request signed with AWS credentials (SigV4), which a key in a header cannot do. The request was for SES in the notifications module.

The relay works, but it needs SMTP credentials of its own: a user name and password derived from an IAM user's access key, for one region. That is a long-lived secret to store and rotate, where a deployment on AWS already has the instance's, task's or pod's role, whose credentials expire and renew themselves. The relay also needs outgoing SMTP, and its refusals are SMTP replies rather than SES's errors.

Alternatives:

- **The relay only, with the guide.** It needs no code, and still works. It does not answer the request.
- **A variant of `EmailApi` that signs its own requests.** SigV4 is canonical requests, credential scopes and signing keys, and the credentials of a role are more: the instance's metadata, the container's credentials endpoint, a pod's web identity token, each refreshed before it expires. Writing that again is more code to trust than any provider's request.
- **SES's v1 API, `aws-sdk-ses`.** It would send the same email; v2 is the newer of the two.
- **SES's API v2, through `aws-sdk-sesv2`.** It shares its runtime crates with `aws-sdk-sqs`, which the job queue uses, at the releases in the build, so the build gains one crate. It finds credentials and the region as every AWS SDK does.

## Decision

- **`MAIL_TRANSPORT=ses`** sends each email with SES's API v2, `SendEmail`, as simple content: the subject and the text, in UTF-8. The adapter is `SesEmailSender`, in the notifications module's infrastructure, over `aws-sdk-sesv2`.
  - There is no new secret. Requests are signed with the credentials of the AWS SDK's chain: `AWS_ACCESS_KEY_ID` and `AWS_SECRET_ACCESS_KEY`, a profile, or the instance, task or pod role, which needs `ses:SendEmail` on the sender's identity, and on the configuration set when one is named.
  - `MAIL_SES_REGION` names the region to send from; without it, the SDK's region is used (`AWS_REGION`, a profile, or the instance's). `work`, and `serve` while it runs the workers, do not start without a region. Only workers deliver email. An API-only `serve` (`APP_RUN_WORKERS=false`) and the access repair commands use a lazy SES sender that reads AWS SDK settings and checks the SES region at its first send. This deferral applies to the SES sender. With `JOBS_QUEUE=sqs`, `SqsJobQueue` still loads AWS SDK settings at startup and may consult instance metadata, including for API-only `serve` and `grant-role`.
  - `MAIL_SES_CONFIGURATION_SET` names the configuration set that each email is sent with, for its event destinations or IP pool.
  - The SDK's own `AWS_ENDPOINT_URL_SESV2` points it at another service, such as an emulator. As for the other APIs, an email goes over HTTPS only, or over HTTP to this machine: a request to any other `http` endpoint is refused before it leaves, by an interceptor on the SDK's client. The SDK finds the endpoint itself, from its settings, so this is checked as each email is sent, not at start; the email is tried again, as in an outage, since the settings may be fixed meanwhile. No redirect is followed.
  - `MAIL_FROM` is the `FromEmailAddress`. SES does not encode a display name, so one that is not ASCII is written as encoded-words (RFC 2047). SES takes only ASCII addresses: an address in `MAIL_FROM` that is not ASCII stops the server at start, and asks for its domain in Punycode. The recipient is the bare address, as for every sender.
- **Failures are sorted by ADR 0016's rule, by the HTTP status of SES's answer**, read as SES writes it:
  - a 4xx is permanent, except 408, 420, 425 and 429, so that a message SES rejects (`MessageRejected`), an identity it has not verified, a paused account or a request the role may not make fails the email at once;
  - SES holds an account to its sending rate and its daily quota with a `ThrottlingException` and a 400, and documents that the sender should wait up to 10 minutes and try again ([quota errors](https://docs.aws.amazon.com/ses/latest/dg/manage-sending-quotas-errors.html), [common errors](https://docs.aws.amazon.com/ses/latest/APIReference-V2/CommonErrors.html)). The status alone would make it final, so that code is temporary, as a rate limit is for every sender. Mailchimp's 200 that refuses a recipient is the same kind of reading;
  - a 5xx, no answer, or no answer in time is temporary;
  - the reason names SES, the error's code, from `x-amzn-ErrorType` or the body, and its message, at most 300 characters of them. When the body is lost, the SDK reads neither, and the header alone names the code, so that a `ThrottlingException` cut short is still tried again;
  - a 2xx is sent, even when the rest of the answer is lost, or never comes. The SDK returns only once it has read the whole body, so the status and `x-amzn-ErrorType` are kept as soon as they arrive, by an interceptor on each request: when time runs out after them, they decide, and only an answer that never started is no answer.
- **The outbox tries again, not the SDK.** The SDK's retries are off. SES gets 5 seconds to connect and 15 for the request, as the other APIs do, and never more than the worker's deadline leaves.
- **It is tested against `FakeApi`**, with static credentials, a region and an endpoint URL. The tests check the exact request: `POST /v2/email/outbound-emails`, its JSON, the configuration set only when one is named, and a SigV4 `Authorization` for the service `ses` in the region, `MAIL_SES_REGION`'s when it is set. They send it each answer: accepted, refused, throttled, limited, failed, cut short, throttled and cut short, a body that never ends, redirected, not reached, too slow, and past the deadline, and an `http` endpoint elsewhere.

## Consequences

- An account on SES moves between its relay and its API with settings alone. Through the API, with a role, there is no SMTP password to store or rotate.
- `aws-sdk-sesv2` is updated with `aws-sdk-sqs` and `aws-config`: the crates of one release share their runtime crates, and a mismatch would build two copies of them. `Cargo.toml` says so beside them.
- A new account is in SES's sandbox in each region: it sends only to verified addresses and domains, 200 messages in 24 hours, one a second. Until AWS moves it out, an email to anyone else fails at once (`MessageRejected`), and one over the rate is tried again.
- An email over the daily quota is tried again, but the outbox's retries last about 15 minutes and the quota counts 24 hours, so it fails unless the quota is raised.
- At `TRACE`, the AWS SDK logs each request it sends whole: for SES, the email, its link included. The default `RUST_LOG` never lets that through. Where it lets `TRACE` through, it must hold the SDK's crates to `DEBUG`, such as `RUST_LOG=trace,aws=debug` (AGENTS.md's rule 14, [KI-22](../product/known-issues.md)).
- As for the other providers, only the answer at sending time is recorded: bounces and complaints, which SES reports later through a configuration set's event destinations, are not read.
- The tests check our request, and our reading of SES's answers, against a fake. SES itself is not reached in CI.
