//! SendGrid's v3 Mail Send API: JSON, with the API key as a bearer token.
//! It answers 202 Accepted.

use reqwest::RequestBuilder;
use serde_json::json;

use super::Outgoing;

pub(super) fn request(post: RequestBuilder, api_key: &str, email: &Outgoing<'_>) -> RequestBuilder {
    let mut from = json!({ "email": email.from.email.to_string() });
    if let Some(name) = &email.from.name {
        from.as_object_mut()
            .expect("json!({ … }) makes an object")
            .insert("name".to_owned(), json!(name));
    }
    post.bearer_auth(api_key).json(&json!({
        "personalizations": [{ "to": [{ "email": email.to }] }],
        "from": from,
        "subject": email.subject,
        "content": [{ "type": "text/plain", "value": email.text }],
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
        api.answer(202, "");

        sender(EmailApi::SendGrid, api.url(), FROM)
            .send(&email(), later())
            .await
            .unwrap();

        let [request] = api.requests().try_into().expect("one request");
        assert_eq!(request.method, "POST");
        assert_eq!(request.path, "/v3/mail/send");
        assert_eq!(request.header("authorization"), Some("Bearer key-123"));
        assert_eq!(request.header("content-type"), Some("application/json"));
        assert_eq!(
            request.json(),
            json!({
                "personalizations": [{ "to": [{ "email": "ada@example.com" }] }],
                "from": { "email": "no-reply@shop.example", "name": "Shop" },
                "subject": "Confirm your address",
                "content": [{
                    "type": "text/plain",
                    "value": "Open https://app.example/verify-email?token=s3cr3t",
                }],
            })
        );
    }
}
