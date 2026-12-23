#[cfg(test)]
mod fake;

use async_trait::async_trait;
use lettre::{
    Address, AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor,
    message::{Mailbox, header::ContentType},
};
use notifications_domain::{DeliveryError, Email, EmailSender, SenderRefusal};

/// A mail setting that cannot work. Reported at startup.
#[derive(Debug, thiserror::Error)]
pub enum MailSetupError {
    #[error("invalid SMTP URL: {0}")]
    SmtpUrl(#[source] lettre::transport::smtp::Error),
    #[error("invalid sender address {address:?}: {source}")]
    From {
        address: String,
        #[source]
        source: lettre::address::AddressError,
    },
    #[error("the {0} is empty")]
    Missing(&'static str),
    #[error("the {0} has characters that cannot be sent, such as a line break")]
    Invalid(&'static str),
    #[error("invalid MAIL_API_URL: {reason}")]
    ApiUrl { reason: String },
    #[error("could not set up an HTTP client: {0}")]
    Client(#[source] reqwest::Error),
    #[error("SES needs an AWS region: set MAIL_SES_REGION, or AWS_REGION")]
    SesRegion,
    #[error(
        "SES sends only from an ASCII address, not {address:?}: write an international domain \
         in Punycode (xn--…)"
    )]
    SesAddress { address: String },
}

/// Sends email through an SMTP server, such as Mailpit in development or
/// your provider's relay in production.
///
/// A reply that refuses the login, or asks for one, refuses the sender: the
/// email waits until the server accepts the sender again. Any other 5yz
/// reply is permanent, so the email fails at once. Anything else is
/// temporary, and the email is tried again.
#[derive(Clone)]
pub struct SmtpEmailSender {
    transport: AsyncSmtpTransport<Tokio1Executor>,
    from: Mailbox,
}

impl SmtpEmailSender {
    /// `url` is `smtp://host:port` (plain, for local servers),
    /// `smtp://user:password@host:587?tls=required` (STARTTLS) or
    /// `smtps://user:password@host:465` (TLS). `from` is an address such as
    /// `Bento <no-reply@example.com>`.
    pub fn new(url: &str, from: &str) -> Result<Self, MailSetupError> {
        let transport = AsyncSmtpTransport::<Tokio1Executor>::from_url(url)
            .map_err(MailSetupError::SmtpUrl)?
            .build();
        let from = from.parse().map_err(|source| MailSetupError::From {
            address: from.to_owned(),
            source,
        })?;
        Ok(Self { transport, from })
    }
}

#[async_trait]
impl EmailSender for SmtpEmailSender {
    async fn send(&self, email: &Email, deadline: std::time::Instant) -> Result<(), DeliveryError> {
        // A bare address, never a mailbox with a display name: what the
        // domain checked is the one address the email goes to.
        let to = Mailbox::new(
            None,
            email
                .to()
                .as_str()
                .parse::<Address>()
                .map_err(|err| DeliveryError::permanent(format!("invalid recipient: {err}")))?,
        );
        let message = Message::builder()
            .from(self.from.clone())
            .to(to)
            .subject(email.subject().as_str())
            .header(ContentType::TEXT_PLAIN)
            .body(email.body().to_owned())
            .map_err(|err| DeliveryError::permanent(format!("cannot build the message: {err}")))?;
        if std::time::Instant::now() >= deadline {
            return Err(DeliveryError::temporary("delivery lease expired"));
        }
        // The worker supplies a deadline that reserves time to save the result.
        let timeout = deadline.min(std::time::Instant::now() + std::time::Duration::from_secs(30));
        tokio::select! {
            biased;
            _ = tokio::time::sleep_until(timeout.into()) => return Err(DeliveryError::temporary("SMTP delivery timed out")),
            outcome = self.transport.send(message) => outcome,
        }
            .map(drop)
            .map_err(|err| failure(&err))
    }
}

/// What a send that failed with `err` says of the email.
///
/// Seven replies refuse the sender. Three answer a login alone (RFC 4954,
/// section 6): 534, not with this mechanism, or, from Gmail, not with this
/// password; 535, the user name or the password is wrong; and 538, not
/// without encryption. A 530, sign in, or start TLS, first, may answer any
/// command, the one that names the recipient too, and `err` does not say
/// which it was. The others are a login's in IANA's registry of SMTP codes,
/// which does not say that nothing else gets them: 523, as from Dovecot, and
/// 524, not without encryption; and 525, the account is disabled, or, from
/// Brevo, not from this IP address.
fn failure(err: &lettre::transport::smtp::Error) -> DeliveryError {
    let reason = err.to_string();
    match err.status().map(u16::from) {
        Some(status @ (523 | 524 | 525 | 530 | 534 | 535 | 538)) => {
            let provider = "smtp";
            DeliveryError::sender_refused(SenderRefusal { provider, status }, reason)
        }
        _ if err.is_permanent() => DeliveryError::permanent(reason),
        _ => DeliveryError::temporary(reason),
    }
}

/// Logs that an email would be sent, to whom and with which subject,
/// instead of sending it. The body is never logged: it may hold a working
/// link (rule 14). To read a message's links in development, use the SMTP
/// transport and Mailpit, `docker compose up -d`'s inbox.
#[derive(Debug, Clone, Copy, Default)]
pub struct LogEmailSender;

#[async_trait]
impl EmailSender for LogEmailSender {
    async fn send(&self, email: &Email, deadline: std::time::Instant) -> Result<(), DeliveryError> {
        if std::time::Instant::now() >= deadline {
            return Err(DeliveryError::temporary("delivery lease expired"));
        }
        // Its own target keeps the address out of exported telemetry (see
        // `platform::telemetry::LOCAL_ONLY`).
        tracing::info!(
            target: concat!(module_path!(), "::local_only"),
            to = %email.to(),
            subject = email.subject().as_str(),
            "email (not sent: MAIL_TRANSPORT=log)"
        );
        Ok(())
    }
}

/// Refuses every email: for a process that sends none, such as
/// `grant-role`, or `serve` without its workers. It takes no setting, so
/// such a process starts whatever the mail settings hold (ADR 0101).
///
/// Nothing gives it an email, since only the job worker sends any, and a
/// process that runs that worker has a real sender. One that reached it by
/// mistake is refused for now, not for good: a process that sends tries it
/// again.
#[derive(Debug, Clone, Copy, Default)]
pub struct RefusingEmailSender;

#[async_trait]
impl EmailSender for RefusingEmailSender {
    async fn send(&self, _: &Email, _: std::time::Instant) -> Result<(), DeliveryError> {
        Err(DeliveryError::temporary(
            "not sent: this process sends no email",
        ))
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use notifications_domain::{
        DeliveryErrorKind::{Permanent, SenderRefused, Temporary},
        EmailAddress, Subject,
    };

    use super::{fake::FakeSmtp, *};

    const FROM: &str = "Shop <no-reply@shop.example>";

    /// A deadline that a test never reaches.
    fn later() -> Instant {
        Instant::now() + Duration::from_secs(60)
    }

    fn email() -> Email {
        Email::new(
            EmailAddress::parse("ada@example.com").unwrap(),
            Subject::parse("Confirm your address").unwrap(),
            "Follow the link.",
        )
    }

    #[tokio::test]
    async fn an_smtp_server_that_refuses_the_login_refuses_no_email() {
        let server = FakeSmtp::start().await;
        let url = format!("smtp://user:password@{}", server.address());
        let sender = SmtpEmailSender::new(&url, FROM).unwrap();
        for (status, reply) in [
            (523, "523 5.7.10 Encryption needed to use this mechanism"),
            (524, "524 5.7.11 Encryption required for this mechanism"),
            (525, "525 5.7.1 Unauthorized IP address"),
            (530, "530 5.7.0 Must issue a STARTTLS command first"),
            (534, "534 5.7.9 Application-specific password required"),
            (535, "535 5.7.8 Username and Password not accepted"),
            (538, "538 5.7.11 Encryption required for this mechanism"),
        ] {
            server.answer("AUTH", reply);

            let err = sender.send(&email(), later()).await.unwrap_err();

            let provider = "smtp";
            let refusal = SenderRefusal { provider, status };
            assert_eq!(err.kind, SenderRefused(refusal), "{err:?}");
            let (_, words) = reply.split_once(' ').unwrap();
            assert!(err.reason.contains(words), "{}", err.reason);
        }
        server.answer("AUTH", "454 4.7.0 Temporary authentication failure");
        let err = sender.send(&email(), later()).await.unwrap_err();
        assert_eq!(err.kind, Temporary, "{err:?}");
        assert!(server.taken().is_empty());

        server.answer("AUTH", "235 2.7.0 Accepted");
        sender.send(&email(), later()).await.unwrap();
        assert_eq!(server.taken().len(), 1);
    }

    #[tokio::test]
    async fn an_smtp_server_that_asks_for_a_login_refuses_no_email() {
        let server = FakeSmtp::start().await;
        let url = format!("smtp://{}", server.address());
        let sender = SmtpEmailSender::new(&url, FROM).unwrap();
        // Of whoever sends to an outside address, then of whoever sends.
        for command in ["RCPT", "MAIL"] {
            server.answer(command, "530 5.7.0 Authentication required");

            let err = sender.send(&email(), later()).await.unwrap_err();

            let refusal = SenderRefusal {
                provider: "smtp",
                status: 530,
            };
            assert_eq!(err.kind, SenderRefused(refusal), "{command}: {err:?}");
        }
        assert!(server.taken().is_empty());
    }

    #[tokio::test]
    async fn an_smtp_server_that_refuses_the_recipient_refuses_the_email() {
        let server = FakeSmtp::start().await;
        let url = format!("smtp://user:password@{}", server.address());
        let sender = SmtpEmailSender::new(&url, FROM).unwrap();
        for (reply, kind) in [
            ("550 5.1.1 No such user", Permanent),
            ("450 4.2.1 Try again later", Temporary),
        ] {
            server.answer("RCPT", reply);

            let err = sender.send(&email(), later()).await.unwrap_err();

            assert_eq!(err.kind, kind, "{err:?}");
        }
        assert!(server.taken().is_empty());
    }

    /// The forms that the doc comment of `SmtpEmailSender::new` and the
    /// guide to sending email give.
    #[test]
    fn the_documented_urls_are_accepted() {
        for url in [
            "smtp://localhost:1025",
            "smtp://user:password@smtp.example:587?tls=required",
            "smtps://user:password@smtp.example:465",
        ] {
            assert!(SmtpEmailSender::new(url, FROM).is_ok(), "{url} is refused");
        }
    }

    /// lettre 0.11.25 ignored any parameter but `tls`, so a misspelt `tls`
    /// gave plain SMTP, which sends the password and every email
    /// unencrypted. Since 0.11.26, a parameter other than `tls`, a second
    /// `tls` or a fragment is refused, and what sends email does not start.
    #[test]
    fn a_url_with_a_parameter_other_than_one_tls_or_a_fragment_is_refused() {
        for url in [
            "smtp://user:password@smtp.example:587?tsl=required",
            "smtp://user:password@smtp.example:587?tls=required&tls=none",
            "smtp://user:password@smtp.example:587?tls=required#fragment",
        ] {
            assert!(
                matches!(
                    SmtpEmailSender::new(url, FROM),
                    Err(MailSetupError::SmtpUrl(_))
                ),
                "{url} is accepted"
            );
        }
    }

    #[tokio::test]
    async fn the_sender_of_a_process_that_sends_no_email_refuses_each_for_now() {
        let err = RefusingEmailSender
            .send(&email(), later())
            .await
            .unwrap_err();

        assert_eq!(
            err,
            DeliveryError::temporary("not sent: this process sends no email"),
            "a process that sends tries it again"
        );
    }
}
