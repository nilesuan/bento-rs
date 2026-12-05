//! Resend's emails API: JSON, with the API key as a bearer token.

use reqwest::RequestBuilder;
use serde_json::json;

use super::Outgoing;

pub(super) fn request(post: RequestBuilder, api_key: &str, email: &Outgoing<'_>) -> RequestBuilder {
    post.bearer_auth(api_key).json(&json!({
        "from": email.from.to_string(),
        "to": [email.to],
        "subject": email.subject,
        "text": email.text,
    }))
}

#[cfg(test)]
mod tests {
    use notifications_domain::EmailSender;
    use serde_json::json;

    use super::super::{
        EmailApi,
        fake::FakeApi,
        tests::{FROM, email, later, sender},
    };

    #[tokio::test]
    async fn posts_json_with_the_key_as_a_bearer_token() {
        let api = FakeApi::start().await;
        api.answer(200, r#"{"id": "49a3999c-0ce1-4ea6-ab68-afcd6dc2e794"}"#);

        sender(EmailApi::Resend, api.url(), FROM)
            .send(&email(), later())
            .await
            .unwrap();

        let [request] = api.requests().try_into().expect("one request");
        assert_eq!(request.method, "POST");
        assert_eq!(request.path, "/emails");
        assert_eq!(request.header("authorization"), Some("Bearer key-123"));
        assert!(
            request
                .header("user-agent")
                .is_some_and(|agent| !agent.is_empty()),
            "Resend refuses requests without one"
        );
        assert_eq!(
            request.json(),
            json!({
                "from": FROM,
                "to": ["ada@example.com"],
                "subject": "Confirm your address",
                "text": "Open https://app.example/verify-email?token=s3cr3t",
            })
        );
    }
}
