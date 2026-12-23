//! Mailchimp Transactional's (formerly Mandrill's) messages/send API: JSON,
//! with the API key in the body. It answers 200 with one result for each
//! recipient, which says whether it refused them.

use notifications_domain::DeliveryError;
use reqwest::RequestBuilder;
use serde_json::{Value, json};

use super::Outgoing;

pub(super) fn request(post: RequestBuilder, api_key: &str, email: &Outgoing<'_>) -> RequestBuilder {
    let mut message = json!({
        "from_email": email.from.email.to_string(),
        "to": [{ "email": email.to, "type": "to" }],
        "subject": email.subject,
        "text": email.text,
    });
    if let Some(name) = &email.from.name {
        message
            .as_object_mut()
            .expect("json!({ … }) makes an object")
            .insert("from_name".to_owned(), json!(name));
    }
    post.json(&json!({ "key": api_key, "message": message }))
}

/// What a 200 says: the recipient was refused (`rejected` or `invalid`,
/// such as for a hard bounce or an unverified sending domain), or the
/// email was taken (`sent`, `queued` or `scheduled`).
pub(super) fn outcome(answer: &[u8]) -> Result<(), DeliveryError> {
    let results: Vec<Value> = serde_json::from_slice(answer).unwrap_or_default();
    for result in &results {
        let status = result
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if matches!(status, "rejected" | "invalid") {
            let reason = result
                .get("reject_reason")
                .and_then(Value::as_str)
                .unwrap_or("no reason given");
            return Err(DeliveryError::permanent(super::bounded(format!(
                "Mailchimp Transactional did not send it: {status} ({reason})"
            ))));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use notifications_domain::{DeliveryErrorKind, EmailSender};
    use serde_json::json;

    use super::super::{
        EmailApi,
        fake::FakeApi,
        tests::{FROM, email, later, sender},
    };

    #[tokio::test]
    async fn posts_json_with_the_key_in_it() {
        let api = FakeApi::start().await;
        api.answer(200, r#"[{"email": "ada@example.com", "status": "sent", "_id": "abc123", "reject_reason": null}]"#);

        sender(EmailApi::Mailchimp, api.url(), FROM)
            .send(&email(), later())
            .await
            .unwrap();

        let [request] = api.requests().try_into().expect("one request");
        assert_eq!(request.method, "POST");
        assert_eq!(request.path, "/api/1.4/messages/send");
        assert_eq!(request.header("content-type"), Some("application/json"));
        assert_eq!(request.header("authorization"), None);
        assert_eq!(
            request.json(),
            json!({
                "key": "key-123",
                "message": {
                    "from_email": "no-reply@shop.example",
                    "to": [{ "email": "ada@example.com", "type": "to" }],
                    "subject": "Confirm your address",
                    "text": "Open https://app.example/verify-email?token=s3cr3t",
                    "from_name": "Shop",
                },
            })
        );
    }

    #[tokio::test]
    async fn a_sender_without_a_name_is_sent_without_one() {
        let api = FakeApi::start().await;
        api.answer(200, r#"[{"status": "queued"}]"#);

        sender(EmailApi::Mailchimp, api.url(), "no-reply@shop.example")
            .send(&email(), later())
            .await
            .unwrap();

        let [request] = api.requests().try_into().expect("one request");
        assert_eq!(request.json()["message"].get("from_name"), None);
    }

    #[tokio::test]
    async fn recipients_it_refuses_are_not_tried_again() {
        let api = FakeApi::start().await;
        for (answer, reason) in [
            (
                r#"[{"status": "rejected", "reject_reason": "hard-bounce"}]"#,
                "rejected (hard-bounce)",
            ),
            (
                r#"[{"status": "rejected", "reject_reason": "unsigned"}]"#,
                "rejected (unsigned)",
            ),
            (r#"[{"status": "invalid"}]"#, "invalid (no reason given)"),
        ] {
            api.answer(200, answer);

            let err = sender(EmailApi::Mailchimp, api.url(), FROM)
                .send(&email(), later())
                .await
                .unwrap_err();

            assert_eq!(err.kind, DeliveryErrorKind::Permanent, "{err:?}");
            assert!(err.reason.ends_with(reason), "{}", err.reason);
        }
        api.answer(
            200,
            &format!(
                r#"[{{"status": "rejected", "reject_reason": "{}"}}]"#,
                "x".repeat(10_000)
            ),
        );
        let long = sender(EmailApi::Mailchimp, api.url(), FROM)
            .send(&email(), later())
            .await
            .unwrap_err();
        assert!(long.reason.chars().count() <= super::super::MAX_REASON_CHARS + 1);
        api.answer(
            200,
            r#"[{"status": "queued", "queued_reason": "hourly-quota-exhausted"}]"#,
        );
        sender(EmailApi::Mailchimp, api.url(), FROM)
            .send(&email(), later())
            .await
            .unwrap();
    }
}
