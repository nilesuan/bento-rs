//! Postmark's email API: JSON, with the server token in its own header,
//! through a message stream.

use reqwest::{RequestBuilder, header};
use serde_json::json;

use super::Outgoing;

pub(super) fn request(
    post: RequestBuilder,
    server_token: &str,
    message_stream: &str,
    email: &Outgoing<'_>,
) -> RequestBuilder {
    post.header("X-Postmark-Server-Token", server_token)
        .header(header::ACCEPT, "application/json")
        .json(&json!({
            "From": email.from.to_string(),
            "To": email.to,
            "Subject": email.subject,
            "TextBody": email.text,
            "MessageStream": message_stream,
        }))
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

    fn postmark() -> EmailApi {
        EmailApi::Postmark {
            message_stream: "outbound".to_owned(),
        }
    }

    #[tokio::test]
    async fn posts_json_with_the_server_token() {
        let api = FakeApi::start().await;
        api.answer(
            200,
            r#"{"To": "ada@example.com", "SubmittedAt": "2026-12-04T09:00:00Z", "MessageID": "b7bc2f4a", "ErrorCode": 0, "Message": "OK"}"#,
        );

        sender(postmark(), api.url(), FROM)
            .send(&email(), later())
            .await
            .unwrap();

        let [request] = api.requests().try_into().expect("one request");
        assert_eq!(request.method, "POST");
        assert_eq!(request.path, "/email");
        assert_eq!(request.header("x-postmark-server-token"), Some("key-123"));
        assert_eq!(request.header("accept"), Some("application/json"));
        assert_eq!(request.header("content-type"), Some("application/json"));
        assert_eq!(
            request.json(),
            json!({
                "From": FROM,
                "To": "ada@example.com",
                "Subject": "Confirm your address",
                "TextBody": "Open https://app.example/verify-email?token=s3cr3t",
                "MessageStream": "outbound",
            })
        );
    }

    #[tokio::test]
    async fn inactive_recipients_are_not_tried_again() {
        let api = FakeApi::start().await;
        api.answer(
            422,
            r#"{"ErrorCode": 406, "Message": "You tried to send to a recipient that has been marked as inactive."}"#,
        );

        let err = sender(postmark(), api.url(), FROM)
            .send(&email(), later())
            .await
            .unwrap_err();

        assert_eq!(err.kind, DeliveryErrorKind::Permanent, "{err:?}");
        assert!(err.reason.contains("ErrorCode 406"), "{}", err.reason);
    }
}
