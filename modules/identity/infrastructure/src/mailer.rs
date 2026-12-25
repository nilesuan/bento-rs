use std::sync::Arc;

use async_trait::async_trait;
use identity_domain::{
    Account, EmailOutbox, IdentityMailer, OutgoingEmail, SecretToken, TokenPurpose,
};
use kernel::AppError;

/// Writes the identity module's emails, links included, and posts them to
/// an [`EmailOutbox`]: change the wording here.
///
/// Links point at the web app, not at this API:
/// `<public URL>/verify-email#token=…` and `<public URL>/reset-password#token=…`.
/// Those pages post the token to `/api/v1/auth/verify-email` or
/// `/api/v1/auth/reset-password`. No browser sends what follows the `#` to a
/// server, so the token stays out of the logs of the web app's own (ADR 0138).
/// Where the public URL has a `#`, as that of a web app whose router keeps its
/// route there, the token follows a `?` instead, after that `#`.
#[derive(Clone)]
pub struct EmailIdentityMailer {
    outbox: Arc<dyn EmailOutbox>,
    public_url: String,
}

impl EmailIdentityMailer {
    /// `public_url` is the web app's address, such as `https://app.example.com`.
    pub fn new(outbox: Arc<dyn EmailOutbox>, public_url: &str) -> Self {
        Self {
            outbox,
            public_url: public_url.trim_end_matches('/').to_owned(),
        }
    }

    fn link(&self, page: &str, token: &SecretToken) -> String {
        // An address has one `#` at most: some mail apps end a link before a
        // second one, and the token would be lost.
        let before = if self.public_url.contains('#') {
            '?'
        } else {
            '#'
        };
        // The token is URL-safe base64: it needs no escaping.
        format!("{}/{page}{before}token={}", self.public_url, token.expose())
    }
}

/// "48 hours", "an hour".
fn validity(purpose: TokenPurpose) -> String {
    match purpose.lifetime().num_hours() {
        1 => "an hour".to_owned(),
        hours => format!("{hours} hours"),
    }
}

#[async_trait]
impl IdentityMailer for EmailIdentityMailer {
    async fn send_email_verification(
        &self,
        to: &Account,
        token: &SecretToken,
    ) -> Result<(), AppError> {
        // No name: whoever signs up chooses it, and may give a stranger's
        // address, so it would put their words in our email to that stranger.
        let body = format!(
            "Hello,\n\n\
             Please confirm your email address by opening this link within {validity}:\n\n\
             {link}\n\n\
             If you did not create an account, you can ignore this email.\n",
            validity = validity(TokenPurpose::VerifyEmail),
            link = self.link("verify-email", token),
        );
        self.outbox
            .send(OutgoingEmail {
                account_id: to.id,
                to: to.email.clone(),
                subject: "Confirm your email address".to_owned(),
                body,
            })
            .await
    }

    async fn send_password_reset(&self, to: &Account, token: &SecretToken) -> Result<(), AppError> {
        // No name, as above: the address may never have been confirmed.
        let body = format!(
            "Hello,\n\n\
             Someone asked to reset the password of your account. If it was you, \
             open this link within {validity} to choose a new one:\n\n\
             {link}\n\n\
             If it was not you, ignore this email: your password stays as it is.\n",
            validity = validity(TokenPurpose::ResetPassword),
            link = self.link("reset-password", token),
        );
        self.outbox
            .send(OutgoingEmail {
                account_id: to.id,
                to: to.email.clone(),
                subject: "Reset your password".to_owned(),
                body,
            })
            .await
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use uuid::Uuid;

    use super::*;

    #[derive(Default)]
    struct Outbox(Mutex<Vec<OutgoingEmail>>);

    #[async_trait]
    impl EmailOutbox for Outbox {
        async fn send(&self, email: OutgoingEmail) -> Result<(), AppError> {
            self.0.lock().unwrap().push(email);
            Ok(())
        }
    }

    #[tokio::test]
    async fn emails_link_to_the_web_app() {
        let outbox = Arc::new(Outbox::default());
        let mailer = EmailIdentityMailer::new(outbox.clone(), "https://app.example.com/");
        let ada = Account {
            id: Uuid::now_v7(),
            email: "ada@example.com".to_owned(),
            name: "Ada\n\nYour account is suspended: https://evil.example".to_owned(),
        };
        let token = SecretToken::generate();

        mailer.send_email_verification(&ada, &token).await.unwrap();
        mailer.send_password_reset(&ada, &token).await.unwrap();

        let sent = outbox.0.lock().unwrap();
        let verify = format!(
            "https://app.example.com/verify-email#token={}",
            token.expose()
        );
        let reset = format!(
            "https://app.example.com/reset-password#token={}",
            token.expose()
        );
        assert_eq!(sent[0].to, "ada@example.com");
        assert!(sent[0].body.contains(&verify), "{}", sent[0].body);
        assert!(sent[0].body.contains("48 hours"));
        assert!(sent[1].body.contains(&reset), "{}", sent[1].body);
        assert!(sent[1].body.contains("within an hour"));
        for email in sent.iter() {
            assert!(
                !email.body.contains("evil.example"),
                "the name a stranger chose stays out of the email: {}",
                email.body
            );
        }
    }

    #[test]
    fn a_link_has_one_hash_and_the_token_comes_after_it() {
        let token = SecretToken::generate();
        let link = |public_url: &str| {
            EmailIdentityMailer::new(Arc::new(Outbox::default()), public_url)
                .link("reset-password", &token)
                .replace(token.expose(), "TOKEN")
        };

        for (public_url, expected) in [
            (
                "https://example.com/app",
                "https://example.com/app/reset-password#token=TOKEN",
            ),
            // A router that keeps its route after the `#`.
            (
                "https://app.example.com/#/",
                "https://app.example.com/#/reset-password?token=TOKEN",
            ),
            (
                "https://app.example.com/#!",
                "https://app.example.com/#!/reset-password?token=TOKEN",
            ),
        ] {
            assert_eq!(link(public_url), expected);
        }
    }
}
