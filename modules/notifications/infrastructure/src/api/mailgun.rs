//! Mailgun's messages API: a form, with the API key as the password of
//! HTTP basic authentication.

use reqwest::{RequestBuilder, multipart::Form};

use super::Outgoing;

pub(super) fn request(post: RequestBuilder, api_key: &str, email: &Outgoing<'_>) -> RequestBuilder {
    let form = Form::new()
        .text("from", email.from.to_string())
        .text("to", email.to.to_owned())
        .text("subject", email.subject.to_owned())
        .text("text", email.text.to_owned());
    post.basic_auth("api", Some(api_key)).multipart(form)
}

#[cfg(test)]
mod tests {
    use notifications_domain::EmailSender;

    use super::super::{
        EmailApi,
        fake::FakeApi,
        tests::{FROM, email, later, sender},
    };

    #[tokio::test]
    async fn posts_a_form_with_the_key_as_the_password() {
        let api = FakeApi::start().await;
        api.answer(
            200,
            r#"{"id": "<20261204.1@mg.example.com>", "message": "Queued. Thank you."}"#,
        );
        let mailgun = EmailApi::Mailgun {
            domain: "mg.example.com".to_owned(),
        };

        sender(mailgun, api.url(), FROM)
            .send(&email(), later())
            .await
            .unwrap();

        let [request] = api.requests().try_into().expect("one request");
        assert_eq!(request.method, "POST");
        assert_eq!(request.path, "/v3/mg.example.com/messages");
        assert_eq!(
            request.header("authorization"),
            Some("Basic YXBpOmtleS0xMjM=")
        );
        assert!(
            request
                .header("content-type")
                .is_some_and(|value| value.starts_with("multipart/form-data; boundary=")),
            "{request:?}"
        );
        let form = request.text();
        for (name, value) in [
            ("from", FROM),
            ("to", "ada@example.com"),
            ("subject", "Confirm your address"),
            ("text", "Open https://app.example/verify-email?token=s3cr3t"),
        ] {
            assert!(
                form.contains(&format!("name=\"{name}\"\r\n\r\n{value}\r\n")),
                "{name}: {form}"
            );
        }
    }
}
