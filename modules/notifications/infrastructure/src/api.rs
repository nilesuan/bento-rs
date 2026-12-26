//! [`ApiEmailSender`]: email through a provider's HTTP API, that of
//! Mailgun, Mailchimp Transactional, SendGrid, Postmark or Resend. Each
//! provider's request is in its own file; what they share, from the client
//! to how an answer becomes a failure, is here.

#[cfg(test)]
pub(crate) mod fake;
mod mailchimp;
mod mailgun;
mod postmark;
mod resend;
mod sendgrid;

use std::{error::Error, fmt, net::IpAddr, time::Duration};

use async_trait::async_trait;
use lettre::message::Mailbox;
use notifications_domain::{DeliveryError, Email, EmailSender, SenderRefusal};
use reqwest::{RequestBuilder, Response, StatusCode, Url, header::HeaderValue, redirect};
use serde_json::Value;

use crate::MailSetupError;

/// The most of a provider's answer that is read: plenty for any error.
const MAX_ANSWER_BYTES: usize = 64 * 1024;

/// The most of a provider's words kept as a failure's reason.
const MAX_REASON_CHARS: usize = 300;

/// An email provider with an HTTP API.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EmailApi {
    /// Mailgun, sending from `domain`, which must be set up there.
    Mailgun { domain: String },
    /// Mailchimp Transactional, formerly Mandrill.
    Mailchimp,
    /// SendGrid, by Twilio.
    SendGrid,
    /// Postmark, through `message_stream`: `outbound`, its transactional
    /// stream, unless you made another.
    Postmark { message_stream: String },
    /// Resend.
    Resend,
}

impl EmailApi {
    /// The provider's name, for logs and failure reasons.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Mailgun { .. } => "Mailgun",
            Self::Mailchimp => "Mailchimp Transactional",
            Self::SendGrid => "SendGrid",
            Self::Postmark { .. } => "Postmark",
            Self::Resend => "Resend",
        }
    }

    /// Where the API is, unless the settings say otherwise.
    fn usual_url(&self) -> &'static str {
        match self {
            Self::Mailgun { .. } => "https://api.mailgun.net",
            Self::Mailchimp => "https://mandrillapp.com",
            Self::SendGrid => "https://api.sendgrid.com",
            Self::Postmark { .. } => "https://api.postmarkapp.com",
            Self::Resend => "https://api.resend.com",
        }
    }

    /// The path that sends an email, below the API's address.
    fn path(&self) -> Vec<&str> {
        match self {
            Self::Mailgun { domain } => vec!["v3", domain, "messages"],
            Self::Mailchimp => vec!["api", "1.4", "messages", "send"],
            Self::SendGrid => vec!["v3", "mail", "send"],
            Self::Postmark { .. } => vec!["email"],
            Self::Resend => vec!["emails"],
        }
    }
}

/// What an [`ApiEmailSender`] needs.
#[derive(Clone)]
pub struct EmailApiSettings {
    pub api: EmailApi,
    /// The provider's API key, or Postmark's server token.
    pub api_key: String,
    /// Where the API is, if not at its usual address: Mailgun's EU region
    /// is `https://api.eu.mailgun.net`, SendGrid's
    /// `https://api.eu.sendgrid.com`.
    pub url: Option<String>,
}

/// Written by hand so neither the API key nor the URL reaches the logs.
impl fmt::Debug for EmailApiSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EmailApiSettings")
            .field("api", &self.api)
            .field("api_key", &"<redacted>")
            .field("url", &"<redacted>")
            .finish()
    }
}

/// Sends email through a provider's HTTP API, over HTTPS: Mailgun,
/// Mailchimp Transactional, SendGrid, Postmark or Resend.
///
/// It sorts failures as [`SmtpEmailSender`](crate::SmtpEmailSender) does.
/// A 401 or a 403, as an SMTP server's refusal of the login, refuses the
/// sender: the key is wrong or was revoked, or the account or the address
/// may not send. The email waits until the provider accepts the sender
/// again. Any other refusal is permanent, so the email fails at once: an
/// HTTP 4xx, as an SMTP server's 5xx, says that the same request would be
/// refused again, because of the recipient, the message or the plan; and so
/// does a rejection in Mailchimp's answer. Anything else is temporary, and
/// the email is tried again: the provider could not be reached, took too
/// long, asked to be asked later (408, 420, 425, 429) or failed (5xx). An
/// email the provider took is never sent again, even if its answer is cut
/// short.
#[derive(Clone)]
pub struct ApiEmailSender {
    http: reqwest::Client,
    api: EmailApi,
    api_key: String,
    endpoint: Url,
    from: Mailbox,
}

impl ApiEmailSender {
    /// The longest one request may take, unless the worker's deadline is
    /// sooner.
    const TIMEOUT: Duration = Duration::from_secs(15);

    /// `from` is an address such as `Bento <no-reply@example.com>`, on a
    /// domain that the provider has verified.
    pub fn new(settings: EmailApiSettings, from: &str) -> Result<Self, MailSetupError> {
        let EmailApiSettings { api, api_key, url } = settings;
        let api_key = api_key.trim().to_owned();
        if api_key.is_empty() {
            return Err(MailSetupError::Missing("API key"));
        }
        // It goes in a header, or for Mailchimp a JSON string; neither may
        // break across lines.
        if HeaderValue::from_str(&api_key).is_err() {
            return Err(MailSetupError::Invalid("API key"));
        }
        if let EmailApi::Mailgun { domain } = &api
            && domain.trim().is_empty()
        {
            return Err(MailSetupError::Missing("Mailgun domain"));
        }
        let url = url.as_deref().unwrap_or(api.usual_url());
        let mut endpoint = trusted_url(url)?;
        endpoint
            .path_segments_mut()
            .map_err(|()| MailSetupError::ApiUrl {
                reason: "it cannot have a path".to_owned(),
            })?
            .pop_if_empty()
            .extend(api.path());
        let from = from.parse().map_err(|source| MailSetupError::From {
            address: from.to_owned(),
            source,
        })?;
        let http = reqwest::Client::builder()
            // Resend refuses requests that do not say what sent them.
            .user_agent(concat!(
                env!("CARGO_PKG_NAME"),
                "/",
                env!("CARGO_PKG_VERSION")
            ))
            .connect_timeout(Duration::from_secs(5))
            .timeout(Self::TIMEOUT)
            // A redirect could take the key, which Mailchimp wants in the
            // body, somewhere else.
            .redirect(redirect::Policy::none())
            .build()
            .map_err(MailSetupError::Client)?;
        Ok(Self {
            http,
            api,
            api_key,
            endpoint,
            from,
        })
    }

    /// The request that sends `email`.
    fn request(&self, email: &Email) -> RequestBuilder {
        let post = self.http.post(self.endpoint.clone());
        let email = Outgoing {
            from: &self.from,
            to: email.to().as_str(),
            subject: email.subject().as_str(),
            text: email.body(),
        };
        match &self.api {
            EmailApi::Mailgun { .. } => mailgun::request(post, &self.api_key, &email),
            EmailApi::Mailchimp => mailchimp::request(post, &self.api_key, &email),
            EmailApi::SendGrid => sendgrid::request(post, &self.api_key, &email),
            EmailApi::Postmark { message_stream } => {
                postmark::request(post, &self.api_key, message_stream, &email)
            }
            EmailApi::Resend => resend::request(post, &self.api_key, &email),
        }
    }
}

#[async_trait]
impl EmailSender for ApiEmailSender {
    async fn send(&self, email: &Email, deadline: std::time::Instant) -> Result<(), DeliveryError> {
        let provider = self.api.name();
        // The worker's deadline leaves time to record the outcome.
        let left = deadline
            .checked_duration_since(std::time::Instant::now())
            .filter(|left| !left.is_zero())
            .ok_or_else(|| DeliveryError::temporary("delivery lease expired"))?;
        let response = self
            .request(email)
            .timeout(left.min(Self::TIMEOUT))
            .send()
            .await
            .map_err(|err| {
                DeliveryError::temporary(format!(
                    "{provider} could not be reached: {}",
                    chain(&err)
                ))
            })?;
        let status = response.status();
        // What the status says stands even if the rest of the answer is
        // lost: an email the provider took must not be sent twice.
        let answer = read(response).await;
        match self.api {
            // Mailchimp says in a 200 whether it refused the recipient.
            EmailApi::Mailchimp if status.is_success() => mailchimp::outcome(&answer),
            _ => outcome(provider, status, &answer),
        }
    }
}

/// One email, as the providers' APIs take it.
struct Outgoing<'a> {
    from: &'a Mailbox,
    to: &'a str,
    subject: &'a str,
    text: &'a str,
}

/// What a provider's answer means for the email.
fn outcome(provider: &'static str, status: StatusCode, answer: &[u8]) -> Result<(), DeliveryError> {
    if status.is_success() {
        return Ok(());
    }
    let reason = format!("{provider} answered {status}: {}", message(answer));
    Err(failure(provider, status, reason))
}

/// What a `provider` that answered `status`, no success, says of the email,
/// for that `reason`.
///
/// With 401 Unauthorized or 403 Forbidden it refuses the sender. With 408
/// Request Timeout, 420, Mailgun's for too many recipients at once, 425 Too
/// Early or 429 Too Many Requests it asks to be asked later. With any other
/// 4xx it would refuse the same request again.
pub(crate) fn failure(provider: &'static str, status: StatusCode, reason: String) -> DeliveryError {
    match status.as_u16() {
        status @ (401 | 403) => {
            DeliveryError::sender_refused(SenderRefusal { provider, status }, reason)
        }
        408 | 420 | 425 | 429 => DeliveryError::temporary(reason),
        400..=499 => DeliveryError::permanent(reason),
        _ => DeliveryError::temporary(reason),
    }
}

/// The provider's own words about a failure. Providers answer with JSON
/// that holds them in `message` (Mailgun, Mailchimp, Resend), `Message`
/// (Postmark) or `errors[0].message` (SendGrid), next to a name or a code
/// (`name`, `ErrorCode`). Otherwise, the start of the answer.
fn message(answer: &[u8]) -> String {
    let json = serde_json::from_slice::<Value>(answer).ok();
    let words = json.as_ref().and_then(|json| {
        let text = json
            .get("message")
            .or_else(|| json.get("Message"))
            .or_else(|| json.pointer("/errors/0/message"))
            .and_then(Value::as_str)?;
        let code = json
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| {
                json.get("ErrorCode")
                    .map(|code| format!("ErrorCode {code}"))
            });
        Some(match code {
            Some(code) => format!("{code}: {text}"),
            None => text.to_owned(),
        })
    });
    let words = words.unwrap_or_else(|| String::from_utf8_lossy(answer).trim().to_owned());
    if words.is_empty() {
        return "no details".to_owned();
    }
    bounded(words)
}

/// `words`, cut to [`MAX_REASON_CHARS`]: what a provider says about a
/// failure is kept in the outbox, so it is kept short.
pub(crate) fn bounded(words: String) -> String {
    if words.chars().count() > MAX_REASON_CHARS {
        let start: String = words.chars().take(MAX_REASON_CHARS).collect();
        return format!("{start}…");
    }
    words
}

/// The answer's body, up to [`MAX_ANSWER_BYTES`], or as much of it as came
/// before the connection failed.
async fn read(mut response: Response) -> Vec<u8> {
    let mut answer = Vec::new();
    while let Ok(Some(chunk)) = response.chunk().await {
        let room = MAX_ANSWER_BYTES - answer.len();
        answer.extend(chunk.iter().take(room));
        if answer.len() == MAX_ANSWER_BYTES {
            break;
        }
    }
    answer
}

/// An error and its causes, such as "error sending request: operation
/// timed out".
pub(crate) fn chain(err: &dyn Error) -> String {
    let mut text = err.to_string();
    let mut source = err.source();
    while let Some(cause) = source {
        text.push_str(": ");
        text.push_str(&cause.to_string());
        source = cause.source();
    }
    text
}

/// `url`, if it is `https`, or `http` on this machine for tests.
fn trusted_url(url: &str) -> Result<Url, MailSetupError> {
    let refused = |reason: &str| MailSetupError::ApiUrl {
        reason: reason.to_owned(),
    };
    let parsed = Url::parse(url).map_err(|err| MailSetupError::ApiUrl {
        reason: err.to_string(),
    })?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(refused(
            "it cannot hold a user name or password; the key is set on its own",
        ));
    }
    match parsed.scheme() {
        "https" => Ok(parsed),
        "http" if is_this_machine(&parsed) => Ok(parsed),
        "http" => Err(refused("it must use https (http only on localhost)")),
        _ => Err(refused("it must use https")),
    }
}

pub(crate) fn is_this_machine(url: &Url) -> bool {
    match url.host_str() {
        Some("localhost") => true,
        Some(host) => host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<IpAddr>()
            .is_ok_and(|ip| ip.is_loopback()),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use notifications_domain::{
        DeliveryErrorKind::{Permanent, SenderRefused, Temporary},
        EmailAddress, Subject,
    };
    use tokio::net::TcpListener;

    use super::{
        fake::{FakeApi, Rest},
        *,
    };

    pub(super) const FROM: &str = "Shop <no-reply@shop.example>";

    /// A deadline that a test never reaches.
    pub(super) fn later() -> std::time::Instant {
        std::time::Instant::now() + Duration::from_secs(60)
    }

    pub(super) fn email() -> Email {
        Email::new(
            EmailAddress::parse("ada@example.com").unwrap(),
            Subject::parse("Confirm your address").unwrap(),
            "Open https://app.example/verify-email#token=s3cr3t",
        )
    }

    pub(super) fn sender(api: EmailApi, url: &str, from: &str) -> ApiEmailSender {
        ApiEmailSender::new(
            EmailApiSettings {
                api,
                api_key: "key-123".to_owned(),
                url: Some(url.to_owned()),
            },
            from,
        )
        .unwrap()
    }

    fn every_api() -> [EmailApi; 5] {
        [
            EmailApi::Mailgun {
                domain: "mg.example.com".to_owned(),
            },
            EmailApi::Mailchimp,
            EmailApi::SendGrid,
            EmailApi::Postmark {
                message_stream: "outbound".to_owned(),
            },
            EmailApi::Resend,
        ]
    }

    fn settings(api: EmailApi, api_key: &str, url: Option<&str>) -> EmailApiSettings {
        EmailApiSettings {
            api,
            api_key: api_key.to_owned(),
            url: url.map(str::to_owned),
        }
    }

    #[tokio::test]
    async fn what_a_provider_refuses_is_not_tried_again() {
        let api = FakeApi::start().await;
        for provider in every_api() {
            for status in [400, 402, 404, 413, 422] {
                api.answer(status, r#"{"message": "'to' is not a valid address"}"#);

                let err = sender(provider.clone(), api.url(), FROM)
                    .send(&email(), later())
                    .await
                    .unwrap_err();

                assert_eq!(err.kind, Permanent, "{provider:?} {status}: {err:?}");
                assert!(err.reason.starts_with(provider.name()), "{}", err.reason);
                assert!(
                    err.reason.contains("'to' is not a valid address"),
                    "{}",
                    err.reason
                );
            }
        }
    }

    #[tokio::test]
    async fn a_provider_that_refuses_the_key_or_the_sender_refuses_no_email() {
        let api = FakeApi::start().await;
        for provider in every_api() {
            for status in [401, 403] {
                api.answer(status, r#"{"message": "bad key"}"#);

                let err = sender(provider.clone(), api.url(), FROM)
                    .send(&email(), later())
                    .await
                    .unwrap_err();

                let refusal = SenderRefusal {
                    provider: provider.name(),
                    status,
                };
                assert_eq!(err.kind, SenderRefused(refusal), "{err:?}");
                assert!(err.reason.starts_with(provider.name()), "{}", err.reason);
                assert!(err.reason.ends_with(": bad key"), "{}", err.reason);
            }
        }
    }

    #[tokio::test]
    async fn outages_and_limits_are_tried_again() {
        let api = FakeApi::start().await;
        for provider in every_api() {
            for status in [408, 420, 425, 429, 500, 502, 503, 504] {
                api.answer(status, "");

                let err = sender(provider.clone(), api.url(), FROM)
                    .send(&email(), later())
                    .await
                    .unwrap_err();

                assert_eq!(err.kind, Temporary, "{provider:?} {status}: {err:?}");
                assert!(err.reason.contains(&status.to_string()), "{}", err.reason);
            }
        }
    }

    #[tokio::test]
    async fn a_provider_that_cannot_be_reached_is_tried_again() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        drop(listener);

        let err = sender(EmailApi::Resend, &url, FROM)
            .send(&email(), later())
            .await
            .unwrap_err();

        assert_eq!(err.kind, Temporary, "{err:?}");
        assert!(
            err.reason.starts_with("Resend could not be reached"),
            "{}",
            err.reason
        );
    }

    #[tokio::test]
    async fn an_answer_cut_short_still_says_what_happened() {
        let api = FakeApi::start().await;
        for provider in every_api() {
            api.answer_cut_short(200);
            sender(provider.clone(), api.url(), FROM)
                .send(&email(), later())
                .await
                .unwrap_or_else(|err| panic!("{provider:?} took it, so it is sent: {err:?}"));

            api.answer_cut_short(422);
            let err = sender(provider.clone(), api.url(), FROM)
                .send(&email(), later())
                .await
                .unwrap_err();
            assert_eq!(err.kind, Permanent, "{provider:?}: {err:?}");

            api.answer_cut_short(503);
            let err = sender(provider.clone(), api.url(), FROM)
                .send(&email(), later())
                .await
                .unwrap_err();
            assert_eq!(err.kind, Temporary, "{provider:?}: {err:?}");
        }
    }

    #[tokio::test]
    async fn an_answer_whose_body_never_ends_still_says_what_happened() {
        let stalled = every_api()
            .map(|provider| (provider, 200, None))
            .into_iter()
            .chain([
                (
                    EmailApi::Resend,
                    422,
                    Some((Permanent, "Resend answered 422 Unprocessable Entity: ")),
                ),
                (
                    EmailApi::Resend,
                    503,
                    Some((Temporary, "Resend answered 503 Service Unavailable: ")),
                ),
            ]);
        let (mut apis, mut sends) = (Vec::new(), Vec::new());
        for (provider, status, failure) in stalled {
            let api = FakeApi::start().await;
            api.answer_part(
                status,
                &[],
                r#"[{"status": "sent", "message": "Queued"}]"#,
                Some(Rest::Stalled),
            );
            sends.push((
                sender(provider.clone(), api.url(), FROM),
                provider,
                status,
                failure,
            ));
            apis.push(api);
        }

        // Each send ends at its deadline, so they run side by side. Until
        // the start of the answer comes, the sender could only say that the
        // provider could not be reached: the deadline gives it seconds to
        // come, since a machine that runs CI may stand still for longer than
        // a fraction of one.
        let deadline = std::time::Instant::now() + Duration::from_secs(4);
        let mut cases = tokio::task::JoinSet::new();
        for (sender, provider, status, failure) in sends {
            cases.spawn(async move {
                let sent = sender.send(&email(), deadline).await;
                (provider, status, failure, sent)
            });
        }
        while let Some(case) = cases.join_next().await {
            let (provider, status, failure, sent) = case.expect("the case ran to its end");
            match failure {
                None => {
                    sent.unwrap_or_else(|err| {
                        panic!("{provider:?} took it, so it is sent: {err:?}")
                    });
                }
                Some((kind, reason)) => {
                    let err = sent.expect_err("refused");
                    assert_eq!(err.kind, kind, "{provider:?} {status}: {err:?}");
                    assert!(err.reason.starts_with(reason), "{}", err.reason);
                }
            }
        }
        drop(apis);
    }

    #[tokio::test]
    async fn nothing_is_sent_once_the_deadline_has_passed() {
        let api = FakeApi::start().await;

        let err = sender(EmailApi::Resend, api.url(), FROM)
            .send(&email(), std::time::Instant::now())
            .await
            .unwrap_err();

        assert_eq!(err.kind, Temporary, "{err:?}");
        assert!(api.requests().is_empty());
    }

    #[tokio::test]
    async fn redirects_are_not_followed() {
        let elsewhere = FakeApi::start().await;
        let api = FakeApi::start().await;
        api.redirect_to(elsewhere.url());

        let err = sender(EmailApi::Mailchimp, api.url(), FROM)
            .send(&email(), later())
            .await
            .unwrap_err();

        assert_eq!(err.kind, Temporary, "{err:?}");
        assert_eq!(api.requests().len(), 1);
        assert!(elsewhere.requests().is_empty(), "the key went elsewhere");
    }

    #[test]
    fn failures_are_told_in_the_providers_words() {
        for (answer, expected) in [
            (
                r#"{"message": "Domain not found: mg.example.com"}"#,
                "Domain not found: mg.example.com",
            ),
            (
                r#"{"status": "error", "code": -1, "name": "Invalid_Key", "message": "Invalid API key"}"#,
                "Invalid_Key: Invalid API key",
            ),
            (
                r#"{"errors": [{"message": "The from address does not match a verified Sender Identity.", "field": "from", "help": null}]}"#,
                "The from address does not match a verified Sender Identity.",
            ),
            (
                r#"{"ErrorCode": 406, "Message": "You tried to send to a recipient that has been marked as inactive."}"#,
                "ErrorCode 406: You tried to send to a recipient that has been marked as inactive.",
            ),
            (
                r#"{"statusCode": 403, "name": "validation_error", "message": "The example.com domain is not verified."}"#,
                "validation_error: The example.com domain is not verified.",
            ),
            ("<html>Bad Gateway</html>", "<html>Bad Gateway</html>"),
            ("   ", "no details"),
        ] {
            assert_eq!(message(answer.as_bytes()), expected);
        }
        let long = "x".repeat(MAX_REASON_CHARS + 50);
        assert_eq!(
            message(long.as_bytes()).chars().count(),
            MAX_REASON_CHARS + 1
        );
    }

    #[test]
    fn each_api_is_at_its_usual_address_unless_told() {
        let endpoint = |api: EmailApi, url: Option<&str>| {
            ApiEmailSender::new(settings(api, "key-123", url), FROM)
                .unwrap()
                .endpoint
                .to_string()
        };
        let mailgun = || EmailApi::Mailgun {
            domain: "mg.example.com".to_owned(),
        };

        assert_eq!(
            endpoint(mailgun(), None),
            "https://api.mailgun.net/v3/mg.example.com/messages"
        );
        assert_eq!(
            endpoint(mailgun(), Some("https://api.eu.mailgun.net/")),
            "https://api.eu.mailgun.net/v3/mg.example.com/messages"
        );
        assert_eq!(
            endpoint(EmailApi::Mailchimp, None),
            "https://mandrillapp.com/api/1.4/messages/send"
        );
        assert_eq!(
            endpoint(EmailApi::SendGrid, Some("https://api.eu.sendgrid.com")),
            "https://api.eu.sendgrid.com/v3/mail/send"
        );
        assert_eq!(
            endpoint(
                EmailApi::Postmark {
                    message_stream: "outbound".to_owned()
                },
                None
            ),
            "https://api.postmarkapp.com/email"
        );
        assert_eq!(
            endpoint(EmailApi::Resend, None),
            "https://api.resend.com/emails"
        );
    }

    #[test]
    fn only_https_apis_are_trusted() {
        for url in [
            "http://api.example.com",
            "ftp://api.example.com",
            "api.example.com",
        ] {
            let err = ApiEmailSender::new(settings(EmailApi::Resend, "key", Some(url)), FROM)
                .err()
                .expect("refused");
            assert!(matches!(err, MailSetupError::ApiUrl { .. }), "{url}: {err}");
        }
        let err = ApiEmailSender::new(
            settings(
                EmailApi::Resend,
                "key",
                Some("https://api:re_s3cr3t@api.resend.com"),
            ),
            FROM,
        )
        .err()
        .expect("refused");
        assert!(matches!(err, MailSetupError::ApiUrl { .. }), "{err}");
        assert!(!err.to_string().contains("s3cr3t"), "{err}");
        for url in [
            "http://localhost:8025",
            "http://127.0.0.1:9",
            "http://[::1]:9",
        ] {
            assert!(
                ApiEmailSender::new(settings(EmailApi::Resend, "key", Some(url)), FROM).is_ok(),
                "{url}"
            );
        }
    }

    #[test]
    fn invalid_api_url_errors_name_the_setting_without_showing_the_value() {
        for (url, reason) in [
            ("https://user:url-secret@[invalid]", "invalid IPv6 address"),
            ("http://example.com/?token=url-secret", "it must use https"),
            (
                "https://user:url-secret@example.com/?token=url-secret",
                "it cannot hold a user name or password",
            ),
        ] {
            let err = ApiEmailSender::new(settings(EmailApi::Resend, "key", Some(url)), FROM)
                .err()
                .expect("refused");
            let message = err.to_string();
            assert!(message.contains("MAIL_API_URL"), "{message}");
            assert!(message.contains(reason), "{message}");
            assert!(!message.contains("url-secret"), "{message}");
            assert!(!format!("{err:?}").contains("url-secret"), "{err:?}");
        }
    }

    #[test]
    fn a_key_a_domain_and_a_sender_are_needed() {
        let refused = |settings, from| ApiEmailSender::new(settings, from).err().expect("refused");

        assert!(matches!(
            refused(settings(EmailApi::SendGrid, " ", None), FROM),
            MailSetupError::Missing("API key")
        ));
        assert!(matches!(
            refused(
                settings(EmailApi::SendGrid, "key\nX-Injected: 1", None),
                FROM
            ),
            MailSetupError::Invalid("API key")
        ));
        assert!(matches!(
            refused(
                settings(
                    EmailApi::Mailgun {
                        domain: String::new()
                    },
                    "key",
                    None
                ),
                FROM
            ),
            MailSetupError::Missing("Mailgun domain")
        ));
        assert!(matches!(
            refused(settings(EmailApi::SendGrid, "key", None), "not an address"),
            MailSetupError::From { .. }
        ));
    }

    #[test]
    fn debug_output_leaves_out_the_key_and_url() {
        let settings = settings(
            EmailApi::Resend,
            "re_s3cr3t",
            Some("https://url-user:url-secret@example.com"),
        );
        let debug = format!("{settings:?}");

        assert!(!debug.contains("s3cr3t"), "{debug}");
        assert!(!debug.contains("url-user"), "{debug}");
        assert!(!debug.contains("url-secret"), "{debug}");
        assert!(debug.contains("Resend"), "{debug}");
    }
}
