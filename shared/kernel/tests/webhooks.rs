//! What each kind of sender signs, checked as its documentation describes it.
//!
//! The examples that senders publish are in `published.json`. The others are
//! signed here, by code that shares nothing with the kernel's own but the
//! HMAC itself.

use base64::{Engine, engine::general_purpose::STANDARD};
use hmac::{Hmac, KeyInit, Mac};
use kernel::{
    TimeDelta, Timestamp,
    webhooks::{Check, Delivery, Headers, OwnCheck, Refusal, Secret},
};
use serde::Deserialize;
use sha2::Sha256;
use uuid::Uuid;

/// A request, as a test can change it.
#[derive(Clone)]
struct Sent {
    headers: Vec<(String, Vec<u8>)>,
    body: Vec<u8>,
}

impl Sent {
    fn new<const N: usize>(headers: [(&str, String); N], body: &str) -> Self {
        Self {
            headers: headers
                .into_iter()
                .map(|(name, value)| (name.to_owned(), value.into_bytes()))
                .collect(),
            body: body.as_bytes().to_vec(),
        }
    }

    fn with(mut self, name: &str, value: &str) -> Self {
        self.headers
            .iter_mut()
            .filter(|(given, _)| given == name)
            .for_each(|(_, given)| *given = value.as_bytes().to_vec());
        self
    }

    fn without(mut self, name: &str) -> Self {
        self.headers.retain(|(given, _)| given != name);
        self
    }

    fn and(mut self, name: &str, value: &[u8]) -> Self {
        self.headers.push((name.to_owned(), value.to_vec()));
        self
    }

    /// What names the delivery, if the request is from who has one of
    /// `secrets`.
    fn check(&self, check: Check, secrets: &[Secret], now: i64) -> Result<String, Refusal> {
        let headers = self
            .headers
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_slice()));
        let headers = Headers::new(headers);
        check.claim(&headers, secrets, at(now))?.prove(&self.body)
    }

    /// The same request with one byte of its text, or of a header, another:
    /// each of them in its turn.
    fn each_changed(&self) -> Vec<(String, Self)> {
        let bodies = changed(&self.body).map(|(place, body)| {
            let headers = self.headers.clone();
            (format!("byte {place} of the text"), Self { headers, body })
        });
        let headers = self.headers.iter().flat_map(|(name, value)| {
            changed(value).map(move |(place, value)| {
                let sent = self.clone().without(name);
                (format!("byte {place} of {name}"), sent.and(name, &value))
            })
        });
        bodies.chain(headers).collect()
    }
}

/// `bytes`, with one of them another: each in its turn, and its place.
fn changed(bytes: &[u8]) -> impl Iterator<Item = (usize, Vec<u8>)> {
    (0..bytes.len()).map(|place| {
        let bytes = bytes.iter().enumerate();
        let bytes = bytes.map(|(at, byte)| if at == place { byte ^ 1 } else { *byte });
        (place, bytes.collect())
    })
}

fn at(seconds: i64) -> Timestamp {
    Timestamp::from_timestamp(seconds, 0).expect("a time")
}

const NOW: i64 = 1_800_000_000;

/// A secret that nobody has seen, as `check` takes it.
fn random(check: Check) -> String {
    let text = format!("{}{}", Uuid::now_v7().simple(), Uuid::now_v7().simple());
    match check {
        Check::StandardWebhooks => format!("whsec_{}", STANDARD.encode(text.split_at(32).0)),
        _ => text,
    }
}

fn mac(key: &[u8], text: &str) -> Vec<u8> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("a key of any length");
    mac.update(text.as_bytes());
    mac.finalize().into_bytes().to_vec()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// `<id>.<timestamp>.<body>`, with the bytes that the secret writes in base64
/// after `whsec_`; `v1,` and the signature in base64.
/// <https://github.com/standard-webhooks/standard-webhooks/blob/main/spec/standard-webhooks.md>
fn standard_signature(secret: &str, id: &str, time: i64, body: &str) -> String {
    let key = STANDARD
        .decode(secret.strip_prefix("whsec_").expect("its prefix"))
        .expect("base64");
    let signature = mac(&key, &format!("{id}.{time}.{body}"));
    format!("v1,{}", STANDARD.encode(signature))
}

fn standard(secret: &str, id: &str, time: i64, body: &str) -> Sent {
    Sent::new(
        [
            ("webhook-id", id.to_owned()),
            ("webhook-timestamp", time.to_string()),
            (
                "webhook-signature",
                standard_signature(secret, id, time, body),
            ),
        ],
        body,
    )
}

/// The text alone, in hexadecimal digits after `sha256=`.
/// <https://docs.github.com/en/webhooks/using-webhooks/validating-webhook-deliveries>
fn github(secret: &str, id: &str, body: &str) -> Sent {
    let signature = hex(&mac(secret.as_bytes(), body));
    Sent::new(
        [
            ("x-github-delivery", id.to_owned()),
            ("x-github-event", "push".to_owned()),
            ("x-hub-signature-256", format!("sha256={signature}")),
        ],
        body,
    )
}

/// `<timestamp>.<body>`, with the secret as it is written, `whsec_` included.
/// <https://docs.stripe.com/webhooks?verify=verify-manually>
fn stripe_signature(secret: &str, time: i64, body: &str) -> String {
    hex(&mac(secret.as_bytes(), &format!("{time}.{body}")))
}

fn stripe(secret: &str, time: i64, body: &str) -> Sent {
    let signature = stripe_signature(secret, time, body);
    Sent::new(
        [("stripe-signature", format!("t={time},v1={signature}"))],
        body,
    )
}

/// `v0:<timestamp>:<body>`, in hexadecimal digits after `v0=`.
/// <https://docs.slack.dev/authentication/verifying-requests-from-slack>
fn slack(secret: &str, time: i64, body: &str) -> Sent {
    let signature = hex(&mac(secret.as_bytes(), &format!("v0:{time}:{body}")));
    Sent::new(
        [
            ("x-slack-request-timestamp", time.to_string()),
            ("x-slack-signature", format!("v0={signature}")),
        ],
        body,
    )
}

/// The secret itself.
/// <https://docs.gitlab.com/user/project/integrations/webhooks/>
fn gitlab_token(secret: &str, id: &str, body: &str) -> Sent {
    Sent::new(
        [
            ("x-gitlab-token", secret.to_owned()),
            ("idempotency-key", id.to_owned()),
        ],
        body,
    )
}

fn secrets(check: Check, texts: &[&str]) -> Vec<Secret> {
    texts
        .iter()
        .map(|text| check.secret(text).expect("a secret"))
        .collect()
}

#[derive(Deserialize)]
struct Published {
    source: String,
    sender: String,
    shared: String,
    now: i64,
    headers: std::collections::BTreeMap<String, String>,
    body: String,
}

#[test]
fn the_examples_that_senders_publish_are_accepted_and_no_change_of_a_byte_is() {
    // Read as the test runs: a secret that is in the code is one that a scan
    // of it reports.
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/published.json");
    let text = std::fs::read_to_string(path).expect("the examples");
    let published: Vec<Published> = serde_json::from_str(&text).expect("the examples");
    assert_eq!(published.len(), 3);

    for example in published {
        let check = match example.sender.as_str() {
            "GitHub" => Check::GitHub,
            "Slack" => Check::Slack,
            "StandardWebhooks" => Check::StandardWebhooks,
            other => panic!("{other}"),
        };
        let secrets = secrets(check, &[&example.shared]);
        let sent = Sent {
            headers: example
                .headers
                .into_iter()
                .map(|(name, value)| (name, value.into_bytes()))
                .collect(),
            body: example.body.into_bytes(),
        };
        let checked = |sent: &Sent, now| sent.check(check, &secrets, now);

        assert!(checked(&sent, example.now).is_ok(), "{}", example.source);
        for (what, changed) in sent.each_changed() {
            assert!(
                checked(&changed, example.now).is_err(),
                "{}: {what}",
                example.source
            );
        }
        let within = [-300, 300].map(|off| checked(&sent, example.now + off).is_ok());
        let beyond = [-301, 301].map(|off| checked(&sent, example.now + off).is_ok());
        let signs_no_time = check_signs_no_time(check);
        assert_eq!(within, [true, true]);
        assert_eq!(beyond, [signs_no_time; 2], "{}", example.source);
    }
}

fn check_signs_no_time(check: Check) -> bool {
    matches!(check, Check::GitHub | Check::SecretIn { .. })
}

/// GitHub's others, which it does not sign.
fn is_signed(header: &str) -> bool {
    !header.contains("x-github-")
}

/// A request of each kind of sender, signed at [`NOW`], and what names it.
fn one_of_each() -> Vec<(Check, String, Sent, Option<&'static str>)> {
    let body = r#"{"id":"evt_1","event_id":"Ev1","type":"parcel.delivered"}"#;
    let made = |check: Check, sent: &dyn Fn(&str) -> Sent, name| {
        let secret = random(check);
        let sent = sent(&secret);
        (check, secret, sent, name)
    };
    vec![
        made(
            Check::StandardWebhooks,
            &|secret| standard(secret, "msg_1", NOW, body),
            Some("msg_1"),
        ),
        made(Check::GitHub, &|secret| github(secret, "72d3", body), None),
        made(
            Check::Stripe,
            &|secret| stripe(secret, NOW, body),
            Some("evt_1"),
        ),
        made(
            Check::Slack,
            &|secret| slack(secret, NOW, body),
            Some("Ev1"),
        ),
        made(
            Check::GITLAB_TOKEN,
            &|secret| gitlab_token(secret, "7a1f", body),
            Some("7a1f"),
        ),
    ]
}

#[test]
fn each_sender_is_known_by_its_signature_and_its_delivery_by_what_is_signed() {
    for (check, secret, sent, name) in one_of_each() {
        let set = secrets(check, &[&secret]);

        let named = sent.check(check, &set, NOW).expect("its own request");

        if let Some(name) = name {
            assert_eq!(named, name, "{check:?}");
        }
        let another = secrets(check, &[&random(check)]);
        assert!(sent.check(check, &another, NOW).is_err(), "{check:?}");
        assert!(sent.check(check, &[], NOW).is_err(), "{check:?}: no secret");
    }
}

#[test]
fn no_request_with_a_byte_of_what_is_signed_changed_is_accepted() {
    for (check, secret, sent, _) in one_of_each() {
        let set = secrets(check, &[&secret]);
        for (what, changed) in sent.each_changed() {
            let signed = match check {
                // GitLab signs nothing with this one.
                Check::SecretIn { header, .. } => what.contains(header),
                _ => is_signed(&what),
            };

            let taken = changed.check(check, &set, NOW).is_ok();

            assert_eq!(taken, !signed, "{check:?}: {what}");
        }
    }
}

#[test]
fn a_time_that_is_signed_counts_for_five_minutes_either_way() {
    for (check, secret, sent, _) in one_of_each() {
        let set = secrets(check, &[&secret]);
        for (off, counts) in [(-301, false), (-300, true), (300, true), (301, false)] {
            let taken = sent.check(check, &set, NOW + off).is_ok();

            assert_eq!(
                taken,
                counts || check_signs_no_time(check),
                "{check:?}: {off}"
            );
        }
    }
}

#[test]
fn a_header_that_is_missing_or_there_twice_is_none() {
    for (check, secret, sent, _) in one_of_each() {
        let set = secrets(check, &[&secret]);
        for (name, value) in sent.headers.clone() {
            if !is_signed(&name) {
                continue;
            }
            let without = sent.clone().without(&name);
            let twice = sent.clone().and(&name, &value);
            let upper = without.clone().and(&name.to_uppercase(), &value);

            for refused in [without, twice] {
                assert!(
                    refused.check(check, &set, NOW).is_err(),
                    "{check:?}: {name}"
                );
            }
            assert!(upper.check(check, &set, NOW).is_ok(), "{check:?}: {name}");
        }
    }
}

/// While a sender changes its secret, it signs with both.
#[test]
fn one_signature_of_the_right_kind_is_enough_and_one_of_another_never_counts() {
    let body = r#"{"id":"evt_1"}"#;
    let (ours, theirs) = (
        random(Check::StandardWebhooks),
        random(Check::StandardWebhooks),
    );
    let set = secrets(Check::StandardWebhooks, &[&ours]);
    let sent = standard(&ours, "msg_1", NOW, body);
    let (right, wrong) = (
        standard_signature(&ours, "msg_1", NOW, body),
        standard_signature(&theirs, "msg_1", NOW, body),
    );
    let of_kind = |kind: &str| right.replace("v1,", kind);
    for (given, counts) in [
        (format!("{wrong} {right}"), true),
        (format!("{right} {wrong}"), true),
        (format!("v2a,AAAA {wrong} v1a,AAAA {right} v3"), true),
        (wrong.clone(), false),
        (of_kind("v1a,"), false),
        (of_kind("v2a,"), false),
        (of_kind("v2,"), false),
        (of_kind(""), false),
        (of_kind("V1,"), false),
        (format!("{right}\t{wrong}"), false),
        (format!("{right},{wrong}"), false),
        (right.trim_end_matches('=').to_owned(), false),
        (String::new(), false),
    ] {
        let taken = sent
            .clone()
            .with("webhook-signature", &given)
            .check(Check::StandardWebhooks, &set, NOW)
            .is_ok();

        assert_eq!(taken, counts, "{given}");
    }

    let (ours, theirs) = (random(Check::Stripe), random(Check::Stripe));
    let set = secrets(Check::Stripe, &[&ours]);
    let sent = stripe(&ours, NOW, body);
    let (right, wrong) = (
        stripe_signature(&ours, NOW, body),
        stripe_signature(&theirs, NOW, body),
    );
    for (given, counts) in [
        (format!("t={NOW},v1={wrong},v1={right}"), true),
        (
            format!(
                "destination=we_1,v1={right},v0={wrong},secret=whsec_***,payload=a2,new=1,t={NOW}"
            ),
            true,
        ),
        (format!("t={NOW},v1={wrong}"), false),
        (format!("t={NOW},v0={right}"), false),
        (format!("t={NOW},v2={right}"), false),
        (format!("t={NOW},payload=v1={right}"), false),
        (format!("t={NOW},v1={}", right.to_uppercase()), false),
        (format!("t={NOW},t={NOW},v1={right}"), false),
        (format!("t={},t={NOW},v1={right}", NOW - 1), false),
        (format!("v1={right}"), false),
    ] {
        let taken = sent
            .clone()
            .with("stripe-signature", &given)
            .check(Check::Stripe, &set, NOW)
            .is_ok();

        assert_eq!(taken, counts, "{given}");
    }
}

#[test]
fn while_two_secrets_are_set_either_counts_and_the_delivery_keeps_its_name() {
    for (check, old, sent, _) in one_of_each() {
        let new = random(check);
        let both = secrets(check, &[&new, &old]);
        let one = secrets(check, &[&new]);
        let name = sent
            .check(check, &secrets(check, &[&old]), NOW)
            .expect("signed with it");

        assert_eq!(sent.check(check, &both, NOW), Ok(name), "{check:?}");
        assert!(sent.check(check, &one, NOW).is_err(), "{check:?}: gone");
    }
}

/// Somebody joins a team, leaves it, and joins it again: GitHub signs the
/// text alone, and it is the same both times that they join.
#[test]
fn the_same_text_from_github_is_news_again_under_another_id() {
    let (old, new) = (random(Check::GitHub), random(Check::GitHub));
    let both = secrets(Check::GitHub, &[&new, &old]);
    let named = |sent: Sent| sent.check(Check::GitHub, &both, NOW).expect("its own");
    let (joined, left) = (r#"{"action":"added"}"#, r#"{"action":"removed"}"#);

    let first = named(github(&old, "72d3", joined));

    let sent_again = named(github(&new, "72d3", joined));
    assert_eq!(first, sent_again, "signed with the other secret");
    assert_ne!(first, named(github(&old, "8f3c", joined)), "joined again");
    // Or a request that somebody recorded could take the place of another.
    assert_ne!(first, named(github(&old, "72d3", left)), "the id alone");

    let without = |body| named(github(&old, "", body).without("x-github-delivery"));
    assert_eq!(without(joined), without(joined));
    assert_ne!(without(joined), without(left), "the text names it");
}

/// An id is signed with a full stop after it, and the time next: with one in
/// it, two ids and two times could be signed as the same text.
#[test]
fn an_id_with_a_full_stop_in_it_is_refused() {
    let secret = random(Check::StandardWebhooks);
    let set = secrets(Check::StandardWebhooks, &[&secret]);
    for id in ["msg.1", ".", ""] {
        let sent = standard(&secret, id, NOW, "{}");

        assert!(sent.check(Check::StandardWebhooks, &set, NOW).is_err());
    }
}

/// Slack's commands have no `event_id`, and their text is no JSON.
#[test]
fn a_text_that_names_no_delivery_names_it_itself() {
    let check = |check: Check, sent: &dyn Fn(&str) -> Sent| {
        let secret = random(check);
        let set = secrets(check, &[&secret]);
        sent(&secret).check(check, &set, NOW).expect("its own")
    };
    let slack_at =
        |time, body: &'static str| check(Check::Slack, &move |secret| slack(secret, time, body));

    let command = slack_at(NOW, "token=x&command=%2Fparcel");
    assert_eq!(command.len(), 64);
    assert_eq!(command, slack_at(NOW - 60, "token=x&command=%2Fparcel"));
    assert_ne!(command, slack_at(NOW, "token=y&command=%2Fparcel"));
    for body in [
        r#"{"event_id":7}"#,
        r#"{"event_id":""}"#,
        r#"{"id":"evt_1"}"#,
    ] {
        assert_eq!(slack_at(NOW, body).len(), 64, "{body}");
    }
    let stripe_with_a_number = check(Check::Stripe, &|secret| {
        stripe(secret, NOW, r#"{"id":"evt_1","event_id":7}"#)
    });
    assert_eq!(stripe_with_a_number, "evt_1");
}

/// Whoever sends another secret gets no further than the headers.
#[test]
fn what_the_headers_alone_tell_is_refused_before_the_text_is_read() {
    let refused = |check: Check, sent: &Sent, secrets: &[Secret], now: i64| {
        let headers = sent.headers.iter();
        let headers = Headers::new(headers.map(|(name, value)| (name.as_str(), &value[..])));
        check.claim(&headers, secrets, at(now)).is_err()
    };
    for (check, secret, sent, _) in one_of_each() {
        let set = secrets(check, &[&secret]);
        let another = secrets(check, &[&random(check)]);

        assert!(!refused(check, &sent, &set, NOW), "{check:?}");
        let shows_its_secret = matches!(check, Check::SecretIn { .. });
        assert_eq!(refused(check, &sent, &another, NOW), shows_its_secret);
        if !check_signs_no_time(check) {
            assert!(refused(check, &sent, &set, NOW + 301), "{check:?}: late");
        }
        for (name, _) in &sent.headers {
            if is_signed(name) {
                let without = sent.clone().without(name);
                assert!(refused(check, &without, &set, NOW), "{check:?}: {name}");
            }
        }
    }
}

/// The delivery's number, a new line and the text, in base64.
struct Carrier;

impl OwnCheck for Carrier {
    fn head(&self, headers: &Headers<'_>, _: Timestamp) -> Result<(), Refusal> {
        let signed = headers.get("x-carrier-signature").is_some();
        signed
            .then_some(())
            .ok_or(Refusal::because("it is not signed"))
    }

    fn whole(
        &self,
        delivery: &Delivery<'_>,
        secret: &Secret,
        now: Timestamp,
    ) -> Result<String, Refusal> {
        assert_eq!(now, at(NOW));
        let number = delivery.header("x-carrier-delivery").unwrap_or_default();
        let given = delivery.header("x-carrier-signature").unwrap_or_default();
        let given = STANDARD.decode(given).unwrap_or_default();
        let signed = secret.signed(&[number.as_bytes(), b"\n", delivery.bytes()], &given);
        signed
            .then(|| number.to_owned())
            .ok_or(Refusal::because("its signature is not of this request"))
    }
}

#[test]
fn a_project_can_check_a_sender_that_signs_in_a_way_of_its_own() {
    const CARRIER: Check = Check::Own(&Carrier);
    let (old, new) = (random(CARRIER), random(CARRIER));
    let sent = |number: &str, body: &str| {
        let signature = mac(old.as_bytes(), &format!("{number}\n{body}"));
        Sent::new(
            [
                ("x-carrier-delivery", number.to_owned()),
                ("x-carrier-signature", STANDARD.encode(signature)),
            ],
            body,
        )
    };
    let both = secrets(CARRIER, &[&new, &old]);
    let one = sent("7", "{}");

    assert_eq!(one.check(CARRIER, &both, NOW), Ok("7".to_owned()));
    let another = secrets(CARRIER, &[&new]);
    let unsigned = one.clone().without("x-carrier-signature");
    let renumbered = one.clone().with("x-carrier-delivery", "8");
    for (refused, secrets, why) in [
        (&one, &another, "its signature is not of this request"),
        (&renumbered, &both, "its signature is not of this request"),
        (&unsigned, &both, "it is not signed"),
        (&one, &Vec::new(), "no secret is set"),
    ] {
        let refusal = refused.check(CARRIER, secrets, NOW).unwrap_err();
        assert_eq!(refusal.to_string(), why);
    }

    // Two that the check has no name for are two deliveries all the same.
    let unnamed = |body| sent("", body).check(CARRIER, &both, NOW);
    assert_eq!(unnamed("{}"), unnamed("{}"));
    assert_ne!(unnamed("{}"), unnamed("[]"));
}

#[test]
fn neither_a_check_nor_a_claim_shows_what_a_request_or_a_setting_holds() {
    for (check, secret, sent, _) in one_of_each() {
        let set = secrets(check, &[&secret]);
        let headers = sent.headers.iter();
        let headers = Headers::new(headers.map(|(name, value)| (name.as_str(), &value[..])));
        let claim = check.claim(&headers, &set, at(NOW)).expect("its own");

        let shown = format!("{check:?} {claim:?} {headers:?} {set:?}");

        for (_, value) in &sent.headers {
            let value = String::from_utf8_lossy(value);
            assert!(!shown.contains(value.as_ref()), "{check:?} shows a header");
        }
        assert!(!shown.contains(&secret), "{check:?} shows what is set");
    }
    assert_eq!(at(NOW) + TimeDelta::seconds(1), at(NOW + 1));
}
