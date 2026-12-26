//! [`SesEmailSender`]: email through Amazon SES's API v2, `SendEmail`,
//! signed with the AWS SDK. Its failures are sorted by the rule of the
//! other providers' APIs, which [`api`](crate::api) holds.

use std::{
    error::Error,
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};

use async_trait::async_trait;
use aws_config::{BehaviorVersion, Region, SdkConfig};
use aws_sdk_sesv2::{
    Client,
    config::{
        ConfigBag, Intercept, RuntimeComponents,
        interceptors::{
            BeforeDeserializationInterceptorContextRef, BeforeTransmitInterceptorContextRef,
        },
        retry::RetryConfig,
        timeout::TimeoutConfig,
    },
    error::{BoxError, ProvideErrorMetadata, SdkError},
    operation::send_email::SendEmailError,
    types::{Body, Content, Destination, EmailContent, Message},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use lettre::message::Mailbox;
use notifications_domain::{DeliveryError, Email, EmailSender};
use reqwest::{StatusCode, Url};

use crate::{
    MailSetupError,
    api::{bounded, chain, failure, is_this_machine},
};

/// The longest a connection to SES may take to open.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// The longest one request may take, unless the worker's deadline is
/// sooner.
const TIMEOUT: Duration = Duration::from_secs(15);

/// What a [`SesEmailSender`] needs besides the AWS SDK's own settings.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SesSettings {
    /// The region to send from, if not the AWS SDK's (`AWS_REGION`). Each
    /// region has its own verified identities, sending quota and
    /// configuration sets.
    pub region: Option<String>,
    /// The configuration set to send each email with, such as one that
    /// publishes bounces and complaints. Without one, SES uses the
    /// identity's default configuration set, if it has one.
    pub configuration_set: Option<String>,
}

/// Sends email through Amazon SES's API v2 (`SendEmail`), as simple
/// content: the subject and the text, in UTF-8. Each request is signed
/// (SigV4) with the credentials that every AWS SDK finds: environment
/// variables, a profile, or the instance, task or pod role, which needs
/// `ses:SendEmail` on the sender's identity, and on the configuration set
/// if one is named.
///
/// It sorts failures as [`ApiEmailSender`](crate::ApiEmailSender) does, by
/// the HTTP status of SES's answer. A 403 refuses the sender, so the email
/// waits: its credentials are wrong or have expired, or its role lacks
/// `ses:SendEmail`. Any other 4xx is permanent, so the email fails at once,
/// unless it is 408, 420, 425 or 429: a message SES rejects
/// (`MessageRejected`), an identity it has not verified, or an account that
/// it has paused would be refused again. Anything else is tried again:
/// SES could not be reached, took too long, held the account to its
/// sending rate or daily quota (a `ThrottlingException`, which comes with a
/// 400, or `TooManyRequestsException`, a 429) or failed (5xx). The SDK's
/// own retries are off, since the outbox tries again, and a request never
/// runs past the worker's deadline. An email SES took is never sent again,
/// even if the rest of its answer is cut short or never comes.
///
/// As for the other APIs, an email goes over HTTPS only, or over HTTP to
/// this machine, where tests and emulators run: a request to any other
/// `http` endpoint is refused before it leaves.
#[derive(Clone)]
pub struct SesEmailSender {
    client: Client,
    /// `FromEmailAddress`, as SES takes it.
    from: String,
    configuration_set: Option<String>,
}

impl SesEmailSender {
    /// Sends with the AWS settings of the environment, as every AWS SDK
    /// reads them: credentials, and the region unless `settings` names
    /// one, from environment variables, a profile, or the instance, task
    /// or pod role; and `AWS_ENDPOINT_URL_SESV2` for a service other than
    /// SES. `from` is an address such as `Shop <no-reply@shop.example>`,
    /// on an identity that SES has verified in that region. Without a
    /// region, it is an error. Finding the region may reach the instance's
    /// metadata service.
    pub async fn from_env(settings: SesSettings, from: &str) -> Result<Self, MailSetupError> {
        let config = load(settings.region.as_deref()).await;
        Self::new(&config, settings, from)
    }

    /// Sends with `config`'s credentials, region and endpoint, unless
    /// `settings` names another region.
    pub fn new(
        config: &SdkConfig,
        settings: SesSettings,
        from: &str,
    ) -> Result<Self, MailSetupError> {
        let from = from_address(from)?;
        let client = client(config, settings.region.as_deref())?;
        Ok(Self {
            client,
            from,
            configuration_set: settings.configuration_set,
        })
    }
}

/// The AWS settings of the environment, as every AWS SDK reads them, in
/// `region` if one is named.
async fn load(region: Option<&str>) -> SdkConfig {
    let mut loader = aws_config::defaults(BehaviorVersion::latest());
    if let Some(region) = region {
        loader = loader.region(Region::new(region.to_owned()));
    }
    loader.load().await
}

/// SES's client, with `config`'s credentials, region and endpoint, unless
/// `region` names another region.
fn client(config: &SdkConfig, region: Option<&str>) -> Result<Client, MailSetupError> {
    let mut ses = aws_sdk_sesv2::config::Builder::from(config)
        .interceptor(HttpsOnly)
        // The outbox tries again, and knows the worker's deadline.
        .retry_config(RetryConfig::disabled())
        .timeout_config(
            TimeoutConfig::builder()
                .connect_timeout(CONNECT_TIMEOUT)
                .build(),
        );
    if let Some(region) = region {
        ses = ses.region(Region::new(region.to_owned()));
    }
    let ses = ses.build();
    if ses.region().is_none() {
        return Err(MailSetupError::SesRegion);
    }
    Ok(Client::from_conf(ses))
}

#[async_trait]
impl EmailSender for SesEmailSender {
    async fn send(&self, email: &Email, deadline: Instant) -> Result<(), DeliveryError> {
        let message = Message::builder()
            .subject(utf8(email.subject().as_str())?)
            .body(Body::builder().text(utf8(email.body())?).build())
            .build();
        // The worker's deadline leaves time to record the outcome.
        let left = deadline
            .checked_duration_since(Instant::now())
            .filter(|left| !left.is_zero())
            .ok_or_else(|| DeliveryError::temporary("delivery lease expired"))?;
        let limit = left.min(TIMEOUT);
        // The SDK reads the whole answer before it returns: if its body
        // never ends, the head still says what SES did with the email.
        let head = Arc::new(OnceLock::new());
        let sent = async {
            self.client
                .send_email()
                .from_email_address(&self.from)
                // A bare address, never a mailbox with a display name: what
                // the domain checked is the one address the email goes to.
                .destination(
                    Destination::builder()
                        .to_addresses(email.to().as_str())
                        .build(),
                )
                .content(EmailContent::builder().simple(message).build())
                .set_configuration_set_name(self.configuration_set.clone())
                .customize()
                .interceptor(KeepHead(head.clone()))
                .send()
                .await
                .map(drop)
                .or_else(|err| outcome(&err))
        };
        match tokio::time::timeout(limit, sent).await {
            Ok(result) => result,
            Err(_) => match head.get() {
                Some(Head { status, error }) => answered(*status, error.as_deref(), None),
                None => Err(DeliveryError::temporary(format!(
                    "SES could not be reached: no answer within {:.1}s",
                    limit.as_secs_f64()
                ))),
            },
        }
    }
}

/// The start of SES's answer, before its body: the status, and the error
/// that `x-amzn-ErrorType` names, if it names one.
#[derive(Debug)]
struct Head {
    status: StatusCode,
    error: Option<String>,
}

/// Keeps the [`Head`] of SES's answer as soon as it comes.
#[derive(Debug)]
struct KeepHead(Arc<OnceLock<Head>>);

impl Intercept for KeepHead {
    fn name(&self) -> &'static str {
        "KeepHead"
    }

    fn read_after_transmit(
        &self,
        context: &BeforeDeserializationInterceptorContextRef<'_>,
        _: &RuntimeComponents,
        _: &mut ConfigBag,
    ) -> Result<(), BoxError> {
        let answer = context.response();
        if let Ok(status) = StatusCode::from_u16(answer.status().as_u16()) {
            let error = answer
                .headers()
                .get("x-amzn-errortype")
                .and_then(error_type)
                .map(str::to_owned);
            // One request, since the SDK's retries are off.
            let _ = self.0.set(Head { status, error });
        }
        Ok(())
    }
}

/// Refuses a request to an `http` endpoint other than this machine, such
/// as one that `AWS_ENDPOINT_URL_SESV2` names, before it is sent: it would
/// carry the email, its link included, in clear. The SDK finds the
/// endpoint itself, so this is checked as each email is sent, not at start.
#[derive(Debug)]
struct HttpsOnly;

impl Intercept for HttpsOnly {
    fn name(&self) -> &'static str {
        "HttpsOnly"
    }

    fn read_before_transmit(
        &self,
        context: &BeforeTransmitInterceptorContextRef<'_>,
        _: &RuntimeComponents,
        _: &mut ConfigBag,
    ) -> Result<(), BoxError> {
        let url = Url::parse(context.request().uri())?;
        match url.scheme() {
            "https" => Ok(()),
            "http" if is_this_machine(&url) => Ok(()),
            _ => Err(Box::new(InClear)),
        }
    }
}

/// What [`HttpsOnly`] refuses.
#[derive(Debug, thiserror::Error)]
#[error(
    "not sent: SES's endpoint, from AWS_ENDPOINT_URL_SESV2 or AWS_ENDPOINT_URL, \
     must use https (http only on localhost)"
)]
struct InClear;

/// Whether [`HttpsOnly`] refused the request that failed with `err`.
fn is_in_clear(err: &(dyn Error + 'static)) -> bool {
    let mut cause = Some(err);
    while let Some(err) = cause {
        if err.is::<InClear>() {
            return true;
        }
        cause = err.source();
    }
    false
}

/// `text`, as SES takes a subject or a body.
fn utf8(text: &str) -> Result<Content, DeliveryError> {
    Content::builder()
        .data(text)
        .charset("UTF-8")
        .build()
        .map_err(|err| DeliveryError::permanent(format!("cannot build the message: {err}")))
}

/// What a request that did not succeed means for the email: SES's answer,
/// by its HTTP status, or the lack of one.
fn outcome(err: &SdkError<SendEmailError>) -> Result<(), DeliveryError> {
    let Some(answer) = err.raw_response() else {
        // Tried again, as an outage is: the settings may be fixed meanwhile.
        if is_in_clear(err) {
            return Err(DeliveryError::temporary(InClear.to_string()));
        }
        return Err(DeliveryError::temporary(format!(
            "SES could not be reached: {}",
            bounded(chain(err))
        )));
    };
    let status = StatusCode::from_u16(answer.status().as_u16())
        .expect("the SDK takes only statuses from 100 to 999, as HTTP does");
    // SES names the error in `x-amzn-ErrorType`, and explains it in the
    // body's `message`. When the body is lost, the SDK reads neither, and
    // the header is all there is.
    let code = err.code().or_else(|| {
        answer
            .headers()
            .get("x-amzn-errortype")
            .and_then(error_type)
    });
    answered(status, code, err.message())
}

/// What an answer with `status` means for the email, with the error `code`
/// and `message` that explain a failure. What the status says stands even
/// if the rest of the answer is lost: an email SES took must not be sent
/// twice.
fn answered(
    status: StatusCode,
    code: Option<&str>,
    message: Option<&str>,
) -> Result<(), DeliveryError> {
    if status.is_success() {
        return Ok(());
    }
    let words = match (code, message) {
        (Some(code), Some(message)) => format!("{code}: {message}"),
        (Some(words), None) | (None, Some(words)) => words.to_owned(),
        (None, None) => "no details".to_owned(),
    };
    let reason = format!("SES answered {status}: {}", bounded(words));
    if is_throttling(code) {
        return Err(DeliveryError::temporary(reason));
    }
    Err(failure("SES", status, reason))
}

/// The error that an `x-amzn-ErrorType` header names, as the SDK reads it:
/// without a URL after a `:`, or a namespace before a `#`. For example,
/// `ThrottlingException` from
/// `aws.ses#ThrottlingException:http://internal.amazon.com/`.
fn error_type(header: &str) -> Option<&str> {
    let name = header.split(':').next().unwrap_or(header);
    let name = name.split_once('#').map_or(name, |(_, name)| name).trim();
    (!name.is_empty()).then_some(name)
}

/// Whether SES held the account to its sending rate or its daily quota.
/// It says so with a `ThrottlingException` and a 400, which the status
/// alone would make final, and asks to be asked again within 10 minutes.
fn is_throttling(code: Option<&str>) -> bool {
    matches!(code, Some("ThrottlingException" | "Throttling"))
}

/// `from` as SES takes it in `FromEmailAddress`. SES does not encode a
/// display name: one that is not ASCII is written as MIME encoded-words
/// (RFC 2047). The address itself must be ASCII, with an international
/// domain in Punycode.
fn from_address(from: &str) -> Result<String, MailSetupError> {
    let mailbox: Mailbox = from.parse().map_err(|source| MailSetupError::From {
        address: from.to_owned(),
        source,
    })?;
    let address = mailbox.email.to_string();
    if !address.is_ascii() {
        return Err(MailSetupError::SesAddress { address });
    }
    Ok(match &mailbox.name {
        Some(name) if !name.is_ascii() => format!("{} <{address}>", encoded_words(name)),
        _ => mailbox.to_string(),
    })
}

/// `text` as encoded-words of UTF-8 in base64, separated by spaces. Each
/// holds whole characters, and is at most 75 characters long, as RFC 2047
/// asks.
fn encoded_words(text: &str) -> String {
    /// 45 bytes are 60 characters of base64, and 72 with `=?UTF-8?B?` and
    /// `?=`.
    const MOST_BYTES: usize = 45;
    let mut parts = Vec::new();
    let mut part = String::new();
    for character in text.chars() {
        if part.len() + character.len_utf8() > MOST_BYTES {
            parts.push(std::mem::take(&mut part));
        }
        part.push(character);
    }
    parts.push(part);
    parts
        .into_iter()
        .map(|part| format!("=?UTF-8?B?{}?=", STANDARD.encode(part)))
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use aws_sdk_sesv2::config::{Credentials, SharedCredentialsProvider};
    use notifications_domain::{
        DeliveryErrorKind::{self, Permanent, SenderRefused, Temporary},
        EmailAddress, SenderRefusal, Subject,
    };
    use serde_json::json;
    use tokio::net::TcpListener;

    use super::*;
    use crate::api::fake::{FakeApi, Rest};

    const FROM: &str = "Shop <no-reply@shop.example>";
    const SECRET_KEY: &str = "test-secret-key-that-opens-nothing";

    /// A deadline that a test never reaches.
    fn later() -> Instant {
        Instant::now() + Duration::from_secs(60)
    }

    fn email() -> Email {
        Email::new(
            EmailAddress::parse("ada@example.com").unwrap(),
            Subject::parse("Confirm your address").unwrap(),
            "Open https://app.example/verify-email#token=s3cr3t",
        )
    }

    /// A test's AWS settings: SES at `url`, in eu-west-1, with keys that
    /// sign but open nothing.
    fn aws(url: &str) -> SdkConfig {
        SdkConfig::builder()
            .behavior_version(BehaviorVersion::latest())
            .region(Region::new("eu-west-1"))
            .credentials_provider(SharedCredentialsProvider::new(Credentials::new(
                "AKIDTESTS",
                SECRET_KEY,
                None,
                None,
                "tests",
            )))
            .endpoint_url(url)
            .build()
    }

    fn sender(url: &str, settings: SesSettings) -> SesEmailSender {
        SesEmailSender::new(&aws(url), settings, FROM).unwrap()
    }

    #[tokio::test]
    async fn posts_signed_json_to_send_email() {
        let api = FakeApi::start().await;
        api.answer(200, r#"{"MessageId": "0102019a-example"}"#);
        let settings = SesSettings {
            region: None,
            configuration_set: Some("transactional".to_owned()),
        };

        sender(api.url(), settings)
            .send(&email(), later())
            .await
            .unwrap();

        let [request] = api.requests().try_into().expect("one request");
        assert_eq!(request.method, "POST");
        assert_eq!(request.path, "/v2/email/outbound-emails");
        assert_eq!(request.header("content-type"), Some("application/json"));
        let signature = request.header("authorization").expect("a signed request");
        assert!(
            signature.starts_with("AWS4-HMAC-SHA256 Credential=AKIDTESTS/"),
            "{signature}"
        );
        assert!(
            signature.contains("/eu-west-1/ses/aws4_request"),
            "{signature}"
        );
        assert!(!signature.contains(SECRET_KEY), "{signature}");
        assert_eq!(
            request.json(),
            json!({
                "FromEmailAddress": FROM,
                "Destination": {"ToAddresses": ["ada@example.com"]},
                "Content": {"Simple": {
                    "Subject": {"Data": "Confirm your address", "Charset": "UTF-8"},
                    "Body": {"Text": {
                        "Data": "Open https://app.example/verify-email#token=s3cr3t",
                        "Charset": "UTF-8",
                    }},
                }},
                "ConfigurationSetName": "transactional",
            })
        );
    }

    #[tokio::test]
    async fn names_a_configuration_set_only_when_told_one() {
        let api = FakeApi::start().await;

        sender(api.url(), SesSettings::default())
            .send(&email(), later())
            .await
            .unwrap();

        let [request] = api.requests().try_into().expect("one request");
        assert_eq!(request.json().get("ConfigurationSetName"), None);
    }

    #[tokio::test]
    async fn sends_from_the_region_it_is_told() {
        let api = FakeApi::start().await;
        let settings = SesSettings {
            region: Some("ap-southeast-2".to_owned()),
            configuration_set: None,
        };

        sender(api.url(), settings)
            .send(&email(), later())
            .await
            .unwrap();

        let [request] = api.requests().try_into().expect("one request");
        let signature = request.header("authorization").expect("a signed request");
        assert!(
            signature.contains("/ap-southeast-2/ses/aws4_request"),
            "{signature}"
        );
    }

    #[tokio::test]
    async fn what_ses_refuses_is_not_tried_again_until_it_accepts_the_sender() {
        let api = FakeApi::start().await;
        let sender = sender(api.url(), SesSettings::default());
        let refused = SenderRefused(SenderRefusal {
            provider: "SES",
            status: 403,
        });
        for (status, error_type, message, kind) in [
            (
                400,
                "MessageRejected:http://internal.amazon.com/coral/com.amazonaws.services.email/",
                "Email address is not verified. The following identities failed the check \
                 in region EU-WEST-1: no-reply@shop.example",
                Permanent,
            ),
            (
                400,
                "MailFromDomainNotVerifiedException",
                "The MAIL FROM domain is not verified.",
                Permanent,
            ),
            (
                403,
                "AccessDeniedException",
                "User is not authorized to perform: ses:SendEmail",
                refused,
            ),
            (
                403,
                "UnrecognizedClientException",
                "The security token included in the request is invalid.",
                refused,
            ),
            (
                404,
                "NotFoundException",
                "Configuration set <transactional> does not exist.",
                Permanent,
            ),
        ] {
            api.answer_with_headers(
                status,
                &[("x-amzn-ErrorType", error_type)],
                &json!({ "message": message }).to_string(),
            );

            let err = sender.send(&email(), later()).await.unwrap_err();

            assert_eq!(err.kind, kind, "{error_type}: {err:?}");
            let code = error_type.split(':').next().unwrap();
            assert!(
                err.reason.starts_with(&format!("SES answered {status} "))
                    && err.reason.ends_with(&format!(": {code}: {message}")),
                "{}",
                err.reason
            );
        }
    }

    #[tokio::test]
    async fn outages_and_limits_are_tried_again() {
        let api = FakeApi::start().await;
        let sender = sender(api.url(), SesSettings::default());
        for status in [408, 420, 425, 429, 500, 502, 503, 504] {
            api.answer(status, "");

            let err = sender.send(&email(), later()).await.unwrap_err();

            assert_eq!(err.kind, Temporary, "{status}: {err:?}");
            assert!(err.reason.contains(&status.to_string()), "{}", err.reason);
        }

        api.answer_with_headers(
            429,
            &[("x-amzn-ErrorType", "TooManyRequestsException")],
            r#"{"message": "Too many requests have been made to the operation."}"#,
        );
        let err = sender.send(&email(), later()).await.unwrap_err();
        assert_eq!(err.kind, Temporary, "{err:?}");
        assert_eq!(
            err.reason,
            "SES answered 429 Too Many Requests: TooManyRequestsException: Too many requests \
             have been made to the operation."
        );
    }

    #[tokio::test]
    async fn the_sending_rate_and_the_daily_quota_are_waited_out() {
        let api = FakeApi::start().await;
        let sender = sender(api.url(), SesSettings::default());
        // SES names the error in a header, or in the body.
        for (headers, body) in [
            (
                &[("x-amzn-ErrorType", "ThrottlingException")][..],
                r#"{"message": "Maximum sending rate exceeded."}"#,
            ),
            (
                &[][..],
                r#"{"__type": "ThrottlingException", "message": "Daily message quota exceeded."}"#,
            ),
        ] {
            api.answer_with_headers(400, headers, body);

            let err = sender.send(&email(), later()).await.unwrap_err();

            assert_eq!(err.kind, Temporary, "{body}: {err:?}");
            assert!(
                err.reason
                    .starts_with("SES answered 400 Bad Request: ThrottlingException: "),
                "{}",
                err.reason
            );
        }
    }

    #[tokio::test]
    async fn ses_that_cannot_be_reached_is_tried_again() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        drop(listener);

        let err = sender(&url, SesSettings::default())
            .send(&email(), later())
            .await
            .unwrap_err();

        assert_eq!(err.kind, Temporary, "{err:?}");
        assert!(
            err.reason.starts_with("SES could not be reached: "),
            "{}",
            err.reason
        );
        assert!(!err.reason.contains(SECRET_KEY), "{}", err.reason);
    }

    #[tokio::test]
    async fn ses_that_does_not_answer_by_the_deadline_is_tried_again() {
        // It takes connections, and never answers.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let started = Instant::now();

        let err = sender(&url, SesSettings::default())
            .send(&email(), started + Duration::from_millis(300))
            .await
            .unwrap_err();

        assert_eq!(err.kind, Temporary, "{err:?}");
        assert!(
            err.reason
                .starts_with("SES could not be reached: no answer within"),
            "{}",
            err.reason
        );
        assert!(started.elapsed() < Duration::from_secs(5), "it waited on");
        drop(listener);
    }

    #[tokio::test]
    async fn an_answer_cut_short_still_says_what_happened() {
        let api = FakeApi::start().await;
        let sender = sender(api.url(), SesSettings::default());

        api.answer_cut_short(200);
        sender
            .send(&email(), later())
            .await
            .unwrap_or_else(|err| panic!("SES took it, so it is sent: {err:?}"));

        api.answer_cut_short(400);
        let err = sender.send(&email(), later()).await.unwrap_err();
        assert_eq!(err.kind, Permanent, "{err:?}");

        api.answer_cut_short(503);
        let err = sender.send(&email(), later()).await.unwrap_err();
        assert_eq!(err.kind, Temporary, "{err:?}");
    }

    #[tokio::test]
    async fn an_answer_cut_short_is_still_read_by_its_error_type() {
        let api = FakeApi::start().await;
        let sender = sender(api.url(), SesSettings::default());
        for (error, kind) in [
            ("ThrottlingException", Temporary),
            ("MessageRejected", Permanent),
        ] {
            let header = format!("aws.ses#{error}:http://internal.amazon.com/coral/");
            api.answer_part(
                400,
                &[("x-amzn-ErrorType", &header)],
                r#"{"message": "Explained here."}"#,
                Some(Rest::Lost),
            );

            let err = sender.send(&email(), later()).await.unwrap_err();

            assert_eq!(err.kind, kind, "{error}: {err:?}");
            assert_eq!(err.reason, format!("SES answered 400 Bad Request: {error}"));
        }
    }

    #[tokio::test]
    async fn an_answer_whose_body_never_ends_still_says_what_happened() {
        let refused = SenderRefusal {
            provider: "SES",
            status: 403,
        };
        let explained = r#"{"message": "Explained here."}"#;
        let answers: [(_, _, _, Option<(DeliveryErrorKind, _)>); 5] = [
            (200, "", r#"{"MessageId": "0102019a-example"}"#, None),
            (
                400,
                "MessageRejected",
                explained,
                Some((Permanent, "SES answered 400 Bad Request: MessageRejected")),
            ),
            (
                400,
                "ThrottlingException",
                explained,
                Some((
                    Temporary,
                    "SES answered 400 Bad Request: ThrottlingException",
                )),
            ),
            (
                403,
                "AccessDeniedException",
                explained,
                Some((
                    SenderRefused(refused),
                    "SES answered 403 Forbidden: AccessDeniedException",
                )),
            ),
            (
                503,
                "",
                explained,
                Some((
                    Temporary,
                    "SES answered 503 Service Unavailable: no details",
                )),
            ),
        ];
        let (mut apis, mut sends) = (Vec::new(), Vec::new());
        for (status, error, body, failure) in answers {
            let api = FakeApi::start().await;
            let headers = [("x-amzn-ErrorType", error)];
            let headers = if error.is_empty() {
                &[][..]
            } else {
                &headers[..]
            };
            api.answer_part(status, headers, body, Some(Rest::Stalled));
            sends.push((
                sender(api.url(), SesSettings::default()),
                status,
                error,
                failure,
            ));
            apis.push(api);
        }

        // Each send ends at its deadline, so they run side by side. Until
        // the start of the answer comes, the sender could only say that SES
        // could not be reached: the deadline gives it seconds to come, since
        // a machine that runs CI may stand still for longer than a fraction
        // of one. It stays shorter than the SDK's own wait for a stalled
        // body, 5 seconds, which would otherwise end the request first: the
        // SDK's error carries the start of the answer too, so the cases
        // would then pass even if the sender no longer kept it (`KeepHead`).
        let deadline = Instant::now() + Duration::from_secs(4);
        let mut cases = tokio::task::JoinSet::new();
        for (sender, status, error, failure) in sends {
            cases.spawn(async move {
                let sent = sender.send(&email(), deadline).await;
                (status, error, failure, sent)
            });
        }
        while let Some(case) = cases.join_next().await {
            let (status, error, failure, sent) = case.expect("the case ran to its end");
            match failure {
                None => {
                    sent.unwrap_or_else(|err| panic!("SES took it, so it is sent: {err:?}"));
                }
                Some((kind, reason)) => {
                    let err = sent.expect_err("refused");
                    assert_eq!(err.kind, kind, "{status} {error}: {err:?}");
                    assert_eq!(err.reason, reason);
                }
            }
        }
        drop(apis);
    }

    #[test]
    fn the_error_type_header_is_read_as_the_sdk_reads_it() {
        for (header, name) in [
            ("ThrottlingException", Some("ThrottlingException")),
            (
                "ThrottlingException:http://internal.amazon.com/coral/com.amazon.coral.availability/",
                Some("ThrottlingException"),
            ),
            (
                "aws.ses#MessageRejected:http://internal.amazon.com/",
                Some("MessageRejected"),
            ),
            ("", None),
            (":http://internal.amazon.com/", None),
        ] {
            assert_eq!(error_type(header), name, "{header:?}");
        }
    }

    #[tokio::test]
    async fn an_endpoint_elsewhere_is_reached_over_https_only() {
        let err = sender("http://ses.example.invalid", SesSettings::default())
            .send(&email(), later())
            .await
            .unwrap_err();

        assert_eq!(err.kind, Temporary, "{err:?}");
        assert_eq!(
            err.reason,
            "not sent: SES's endpoint, from AWS_ENDPOINT_URL_SESV2 or AWS_ENDPOINT_URL, \
             must use https (http only on localhost)"
        );
    }

    #[tokio::test]
    async fn redirects_are_not_followed() {
        let elsewhere = FakeApi::start().await;
        let api = FakeApi::start().await;
        api.redirect_to(elsewhere.url());

        let err = sender(api.url(), SesSettings::default())
            .send(&email(), later())
            .await
            .unwrap_err();

        assert_eq!(err.kind, Temporary, "{err:?}");
        assert_eq!(api.requests().len(), 1);
        assert!(elsewhere.requests().is_empty(), "the email went elsewhere");
    }

    #[tokio::test]
    async fn nothing_is_sent_once_the_deadline_has_passed() {
        let api = FakeApi::start().await;

        let err = sender(api.url(), SesSettings::default())
            .send(&email(), Instant::now())
            .await
            .unwrap_err();

        assert_eq!(err.kind, Temporary, "{err:?}");
        assert!(api.requests().is_empty());
    }

    #[test]
    fn a_region_and_an_ascii_sender_are_needed() {
        let refused = |config: &SdkConfig, settings, from| {
            SesEmailSender::new(config, settings, from)
                .err()
                .expect("refused")
        };
        let no_region = SdkConfig::builder()
            .behavior_version(BehaviorVersion::latest())
            .build();
        let ses = aws("https://email.eu-west-1.amazonaws.com");

        assert!(matches!(
            refused(&no_region, SesSettings::default(), FROM),
            MailSetupError::SesRegion
        ));
        let region = SesSettings {
            region: Some("eu-west-1".to_owned()),
            configuration_set: None,
        };
        assert!(SesEmailSender::new(&no_region, region, FROM).is_ok());
        assert!(matches!(
            refused(&ses, SesSettings::default(), "not an address"),
            MailSetupError::From { .. }
        ));
        assert!(matches!(
            refused(
                &ses,
                SesSettings::default(),
                "Shop <no-reply@bücher.example>"
            ),
            MailSetupError::SesAddress { .. }
        ));
    }

    #[test]
    fn a_display_name_beyond_ascii_is_encoded() {
        for (from, expected) in [
            (FROM, FROM),
            ("no-reply@shop.example", "no-reply@shop.example"),
            (
                r#""Shop, Inc." <no-reply@shop.example>"#,
                r#""Shop, Inc." <no-reply@shop.example>"#,
            ),
            (
                "Café Ünïcödé <no-reply@shop.example>",
                "=?UTF-8?B?Q2Fmw6kgw5xuw69jw7Zkw6k=?= <no-reply@shop.example>",
            ),
        ] {
            assert_eq!(from_address(from).unwrap(), expected);
        }

        // A long name takes several words, of whole characters each.
        let name = "書店".repeat(20);
        let from = from_address(&format!("{name} <no-reply@shop.example>")).unwrap();
        let (words, address) = from.rsplit_once(' ').unwrap();
        assert_eq!(address, "<no-reply@shop.example>");
        let words: Vec<&str> = words.split(' ').collect();
        assert!(words.len() > 1, "{from}");
        let decoded: String = words
            .iter()
            .map(|word| {
                assert!(word.len() <= 75, "{word}");
                let base64 = word
                    .strip_prefix("=?UTF-8?B?")
                    .and_then(|word| word.strip_suffix("?="))
                    .expect("an encoded-word");
                String::from_utf8(STANDARD.decode(base64).unwrap()).expect("whole characters")
            })
            .collect();
        assert_eq!(decoded, name);
    }
}
