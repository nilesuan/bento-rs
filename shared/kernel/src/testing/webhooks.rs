//! Requests signed as webhooks' senders sign them.

use base64::{Engine, engine::general_purpose::STANDARD};

use crate::{
    Timestamp,
    webhooks::{Check, hex},
};

/// The headers with which a sender that `check` knows sends `body` at `now`:
/// what it signs with `secret`, as the setting writes that, and the names
/// that it gives the delivery and its news. `delivery` names the delivery
/// where a header does. Stripe and Slack name it in the text, as `id` and
/// `event_id`.
///
/// None for a [check of a project's own](Check::Own): only the project knows
/// how its sender signs.
///
/// ```
/// use kernel::{Clock, SystemClock, testing::webhook_headers, webhooks::{Check, Headers}};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let (secret, now) = ("only the sender and we know this", SystemClock.now());
/// let body = r#"{"action":"opened"}"#;
///
/// let sent = webhook_headers(&Check::GitHub, secret, "72d3162e", now, body);
///
/// let headers = Headers::new(sent.iter().map(|(name, value)| (*name, value.as_bytes())));
/// let secrets = [Check::GitHub.secret(secret)?];
/// assert!(Check::GitHub.claim(&headers, &secrets, now)?.prove(body.as_bytes()).is_ok());
/// # Ok(())
/// # }
/// ```
///
/// # Panics
///
/// If `secret` is none that `check` takes.
pub fn webhook_headers(
    check: &Check,
    secret: &str,
    delivery: &str,
    now: Timestamp,
    body: &str,
) -> Vec<(&'static str, String)> {
    let key = check
        .secret(secret)
        .expect("a secret that the check takes, of 24 characters at least");
    let at = now.timestamp();
    let sign = |before: String| key.sign(&[before.as_bytes(), body.as_bytes()]);
    match check {
        Check::StandardWebhooks => {
            let signature = STANDARD.encode(sign(format!("{delivery}.{at}.")));
            vec![
                ("webhook-id", delivery.to_owned()),
                ("webhook-timestamp", at.to_string()),
                ("webhook-signature", format!("v1,{signature}")),
            ]
        }
        Check::GitHub => vec![
            ("x-github-delivery", delivery.to_owned()),
            (
                "x-hub-signature-256",
                format!("sha256={}", hex(&sign(String::new()))),
            ),
        ],
        Check::Stripe => {
            let signature = hex(&sign(format!("{at}.")));
            vec![("stripe-signature", format!("t={at},v1={signature}"))]
        }
        Check::Slack => {
            let signature = hex(&sign(format!("v0:{at}:")));
            vec![
                ("x-slack-request-timestamp", at.to_string()),
                ("x-slack-signature", format!("v0={signature}")),
            ]
        }
        Check::SecretIn {
            header,
            delivery: names,
        } => vec![(*header, secret.to_owned()), (*names, delivery.to_owned())],
        Check::Own(_) => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::*;
    use crate::{Clock, SystemClock, webhooks::Headers};

    #[test]
    fn each_check_takes_what_is_signed_as_its_sender_signs() {
        let now = SystemClock.now();
        let body = r#"{"id":"evt_1","event_id":"Ev1"}"#;
        let text = Uuid::now_v7().simple().to_string();
        let standard = format!("whsec_{}", STANDARD.encode(&text));
        for (check, secret, name) in [
            (Check::StandardWebhooks, &standard, Some("msg_1")),
            (Check::GitHub, &text, None),
            (Check::Stripe, &text, Some("evt_1")),
            (Check::Slack, &text, Some("Ev1")),
            (Check::GITLAB_TOKEN, &text, Some("msg_1")),
        ] {
            let sent = webhook_headers(&check, secret, "msg_1", now, body);

            let headers = sent.iter().map(|(name, value)| (*name, value.as_bytes()));
            let headers = Headers::new(headers);
            let secrets = [check.secret(secret).expect("a secret")];
            let claim = check.claim(&headers, &secrets, now).expect("a claim");
            let named = claim.prove(body.as_bytes()).expect("its own");
            assert!(name.is_none_or(|name| name == named), "{check:?}");
        }
    }
}
