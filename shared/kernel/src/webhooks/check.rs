//! How each kind of sender shows that a request is its own.

use std::fmt;

use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use super::{
    Delivery, Headers, Secret, SecretError,
    reading::{Timing, timing, values_of},
};
use crate::Timestamp;

/// An HMAC-SHA256.
pub(super) type Signature = [u8; 32];

/// How a sender shows that a request is its own, and what names a delivery,
/// so that the same one counts once.
///
/// Where a sender signs the time as well, a request counts for five minutes
/// before and after it. A header that is there twice counts as none.
#[derive(Clone, Copy)]
pub enum Check {
    /// [Standard Webhooks](https://www.standardwebhooks.com), as GitLab sends
    /// them from 19.1 on, with a signing token: a signature over the id, the
    /// time and the text, and the header `webhook-id` as the delivery's name.
    /// Only its symmetric signatures count, `v1`.
    StandardWebhooks,
    /// GitHub: a signature over the text alone, in `X-Hub-Signature-256`. The
    /// text and `X-GitHub-Delivery` name the delivery together, since two
    /// pieces of news can have the same text, as when somebody joins a team,
    /// leaves it and joins it again. GitHub signs neither that header nor a
    /// time, so whoever has recorded a request can have it taken again, until
    /// the secret is changed.
    GitHub,
    /// Stripe: a signature over the time and the text, in `Stripe-Signature`,
    /// and the event's `id`, in the text, as the delivery's name.
    Stripe,
    /// Slack: a signature over the time and the text, in `X-Slack-Signature`,
    /// and `event_id`, in the text, as the delivery's name. It
    /// [acts on the answer](Self::acts_on_the_answer).
    Slack,
    /// The secret itself, in the header `header`, and nothing signed: whoever
    /// reads one request can write others. The header `delivery` names the
    /// delivery, and has to be there. Both are in lower case.
    SecretIn {
        header: &'static str,
        delivery: &'static str,
    },
    /// A check of the project's own, for a sender that signs in yet another
    /// way.
    Own(&'static dyn OwnCheck),
}

impl Check {
    /// GitLab's secret token, its older way. Where GitLab is 19.1 or later,
    /// give it a signing token instead, and use
    /// [`StandardWebhooks`](Self::StandardWebhooks).
    pub const GITLAB_TOKEN: Self = Self::SecretIn {
        header: "x-gitlab-token",
        delivery: "idempotency-key",
    };

    /// Whether this sender acts on the text of an answer, and so is answered
    /// without one. Slack does: it shows the text to whoever gave a command,
    /// and has a window that somebody filled in do what the text says.
    pub const fn acts_on_the_answer(&self) -> bool {
        matches!(self, Self::Slack)
    }

    /// The secret that `text`, a setting, is for this sender.
    pub fn secret(&self, text: &str) -> Result<Secret, SecretError> {
        match self {
            Self::StandardWebhooks => Secret::standard(text),
            Self::Own(check) => check.secret(text),
            _ => Secret::new(text),
        }
    }

    /// What the headers of a request claim, before anything else of it is
    /// read. Refuses what cannot be from this sender whatever follows: a
    /// signature that is missing, a time that does not count, a secret that
    /// is none of `secrets`.
    ///
    /// Nothing is proved until [`Claim::prove`] has the rest.
    pub fn claim<'r>(
        &'r self,
        headers: &'r Headers<'r>,
        secrets: &'r [Secret],
        now: Timestamp,
    ) -> Result<Claim<'r>, Refusal> {
        let how = match *self {
            Self::StandardWebhooks => {
                let id = header(headers, "webhook-id")?;
                // The id is signed with a full stop after it. One in it could
                // move what the time is.
                if id.is_empty() || id.contains('.') {
                    return Err(Refusal::because("the header webhook-id is not an id"));
                }
                let at = header(headers, "webhook-timestamp")?;
                in_time(at, now)?;
                let given = header(headers, "webhook-signature")?;
                How::Signed {
                    before: format!("{id}.{at}.").into_bytes(),
                    signatures: signatures(given, b' ', "v1,", unbase64)?,
                    name: Name::Is(id),
                }
            }
            Self::GitHub => How::Signed {
                before: Vec::new(),
                signatures: signatures(
                    header(headers, "x-hub-signature-256")?,
                    b',',
                    "sha256=",
                    unhex,
                )?,
                name: Name::TextAnd(headers.get("x-github-delivery").unwrap_or_default()),
            },
            Self::Stripe => {
                let given = header(headers, "stripe-signature")?;
                let times = values(given, b',', "t=");
                let [at] = times[..] else {
                    return Err(Refusal::because(
                        "the header stripe-signature does not hold one time",
                    ));
                };
                in_time(at, now)?;
                How::Signed {
                    before: format!("{at}.").into_bytes(),
                    signatures: signatures(given, b',', "v1=", unhex)?,
                    name: Name::Field(Field::Id),
                }
            }
            Self::Slack => {
                let at = header(headers, "x-slack-request-timestamp")?;
                in_time(at, now)?;
                let given = header(headers, "x-slack-signature")?;
                How::Signed {
                    before: format!("v0:{at}:").into_bytes(),
                    signatures: signatures(given, b',', "v0=", unhex)?,
                    name: Name::Field(Field::EventId),
                }
            }
            Self::SecretIn {
                header: secret,
                delivery,
            } => {
                let given = header(headers, secret)?;
                if !secrets.iter().any(|secret| secret.is(given)) {
                    return Err(Refusal::because("the secret in its header is another"));
                }
                match headers.get(delivery) {
                    Some(id) if !id.is_empty() => How::Shown(id),
                    _ => {
                        return Err(Refusal::because(
                            "the header that names the delivery is missing",
                        ));
                    }
                }
            }
            Self::Own(check) => {
                check.head(headers, now)?;
                How::Own(check, now)
            }
        };
        Ok(Claim {
            how,
            headers,
            secrets,
        })
    }
}

impl fmt::Debug for Check {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::StandardWebhooks => f.write_str("StandardWebhooks"),
            Self::GitHub => f.write_str("GitHub"),
            Self::Stripe => f.write_str("Stripe"),
            Self::Slack => f.write_str("Slack"),
            Self::SecretIn { header, .. } => write!(f, "SecretIn({header})"),
            Self::Own(_) => f.write_str("Own"),
        }
    }
}

/// How a project checks a sender that none of [`Check`]'s others fits.
///
/// Compare a signature with [`Secret::signed`], and a secret with
/// [`Secret::is`], never with `==`, whose time tells how much of it fits.
/// Where the sender signs a time, refuse one that is minutes away, or whoever
/// has recorded a request can send it again for good.
///
/// ```
/// use base64::{Engine, engine::general_purpose::STANDARD};
/// use kernel::{
///     Timestamp,
///     webhooks::{Check, Delivery, OwnCheck, Refusal, Secret},
/// };
///
/// /// The carrier signs its number of the delivery, a new line and the text,
/// /// and writes the signature in base64.
/// struct Carrier;
///
/// pub const CARRIER: Check = Check::Own(&Carrier);
///
/// impl OwnCheck for Carrier {
///     fn whole(
///         &self,
///         delivery: &Delivery<'_>,
///         secret: &Secret,
///         _: Timestamp,
///     ) -> Result<String, Refusal> {
///         let header = |name| {
///             delivery.header(name).ok_or(Refusal::because("one of its headers is missing"))
///         };
///         let number = header("x-carrier-delivery")?;
///         let signature = STANDARD.decode(header("x-carrier-signature")?).unwrap_or_default();
///         if !secret.signed(&[number.as_bytes(), b"\n", delivery.bytes()], &signature) {
///             return Err(Refusal::because("its signature is not of this request"));
///         }
///         Ok(number.to_owned())
///     }
/// }
/// ```
pub trait OwnCheck: Send + Sync {
    /// The secret that `text`, a setting, is: the text itself, unless the
    /// sender writes the secret in another way, such as base64
    /// ([`Secret::of_bytes`]).
    fn secret(&self, text: &str) -> Result<Secret, SecretError> {
        Secret::new(text)
    }

    /// Refuses, before the text of a request is read, what cannot be the
    /// sender's whatever follows, such as a time that is long past. Nothing,
    /// unless a check says otherwise.
    fn head(&self, headers: &Headers<'_>, now: Timestamp) -> Result<(), Refusal> {
        let _ = (headers, now);
        Ok(())
    }

    /// Whether `delivery` is from who has `secret`. Returns what names it:
    /// the same each time that the sender sends it again, another for every
    /// other delivery, and taken from what is signed. If that is empty, the
    /// text names it.
    fn whole(
        &self,
        delivery: &Delivery<'_>,
        secret: &Secret,
        now: Timestamp,
    ) -> Result<String, Refusal>;
}

/// What a request's headers claim ([`Check::claim`]), to prove once all of it
/// is here.
pub struct Claim<'r> {
    how: How<'r>,
    headers: &'r Headers<'r>,
    secrets: &'r [Secret],
}

enum How<'r> {
    /// The sender signed `before`, and then the text. One of `signatures` has
    /// to fit.
    Signed {
        before: Vec<u8>,
        signatures: Vec<Signature>,
        name: Name<'r>,
    },
    /// The sender showed the secret, and calls the delivery this.
    Shown(&'r str),
    Own(&'static dyn OwnCheck, Timestamp),
}

/// What names a delivery.
enum Name<'r> {
    Is(&'r str),
    /// A field of the text, or the text where it has none.
    Field(Field),
    /// The text, and an id beside it that is not signed. The id alone would
    /// let whoever has recorded a request give it the id of another delivery,
    /// which would then count as taken.
    TextAnd(&'r str),
}

#[derive(Clone, Copy)]
enum Field {
    Id,
    EventId,
}

impl Claim<'_> {
    /// Whether the sender signed `body`, the text exactly as it came. Returns
    /// what names the delivery: the same whichever of the secrets fits.
    pub fn prove(&self, body: &[u8]) -> Result<String, Refusal> {
        match &self.how {
            How::Signed {
                before,
                signatures,
                name,
            } => {
                let signed = |secret: &Secret| secret.signed_one_of(&[before, body], signatures);
                if !self.secrets.iter().any(signed) {
                    return Err(Refusal::because(
                        "no signature is of this request with a secret that is set",
                    ));
                }
                Ok(name.of(body))
            }
            How::Shown(id) => Ok((*id).to_owned()),
            How::Own(check, now) => {
                let delivery = Delivery::new(self.headers, body);
                let mut refused = Refusal::because("no secret is set");
                for secret in self.secrets {
                    match check.whole(&delivery, secret, *now) {
                        Ok(name) => return Ok(name_or_hash(name, body)),
                        Err(refusal) => refused = refusal,
                    }
                }
                Err(refused)
            }
        }
    }
}

/// By hand: it holds what came with a request.
impl fmt::Debug for Claim<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Claim(<redacted>)")
    }
}

impl Name<'_> {
    /// The name of the delivery that `body` is the text of, now that its
    /// signature fits.
    fn of(&self, body: &[u8]) -> String {
        match self {
            Self::Is(id) => (*id).to_owned(),
            Self::Field(field) => name_or_hash(field.of(body).unwrap_or_default(), body),
            Self::TextAnd(id) => format!("{}:{id}", hash(body)),
        }
    }
}

/// `name`, unless it is empty, as it would be for every delivery that has
/// none: they would all count as one.
fn name_or_hash(name: String, body: &[u8]) -> String {
    if name.is_empty() { hash(body) } else { name }
}

/// Names a text. Its signature would not do, which is another for each
/// secret.
fn hash(body: &[u8]) -> String {
    hex(&Sha256::digest(body))
}

impl Field {
    /// Its value in `body`, if that is JSON and has it.
    fn of(self, body: &[u8]) -> Option<String> {
        #[derive(Deserialize)]
        struct WithId {
            id: String,
        }
        #[derive(Deserialize)]
        struct WithEventId {
            event_id: String,
        }

        match self {
            Self::Id => serde_json::from_slice(body).ok().map(|WithId { id }| id),
            Self::EventId => serde_json::from_slice(body)
                .ok()
                .map(|WithEventId { event_id }| event_id),
        }
    }
}

/// Why a request is not taken: for the log, never for whoever sent it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Refusal(&'static str);

impl Refusal {
    /// `why` is a sentence's part, such as `the header x-signature is
    /// missing`. It is fixed, so that nothing of a request gets into a log.
    pub const fn because(why: &'static str) -> Self {
        Self(why)
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for Refusal {}

fn header<'r>(headers: &Headers<'r>, name: &'static str) -> Result<&'r str, Refusal> {
    headers.get(name).ok_or(Refusal::because(
        "a header that the sender signs with is missing, or is there twice",
    ))
}

fn in_time(at: &str, now: Timestamp) -> Result<(), Refusal> {
    match timing(at.as_bytes(), now.timestamp()) {
        Timing::InTime => Ok(()),
        Timing::Unreadable => Err(Refusal::because("its time cannot be read")),
        Timing::Early => Err(Refusal::because(
            "it was signed more than 5 minutes from now: compare this server's clock",
        )),
        Timing::Late => Err(Refusal::because(
            "it was signed more than 5 minutes ago: somebody sends it again, or this server's \
             clock is ahead",
        )),
    }
}

/// The values of `prefix` in the header `given`, whose parts have `separator`
/// between them.
fn values<'h>(given: &'h str, separator: u8, prefix: &str) -> Vec<&'h str> {
    values_of(given.as_bytes(), separator, prefix.as_bytes())
        .into_iter()
        .filter_map(|(from, to)| given.get(from..to))
        .collect()
}

/// The same, as the signatures that `decode` reads: one at least.
fn signatures(
    given: &str,
    separator: u8,
    prefix: &str,
    decode: fn(&str) -> Option<Signature>,
) -> Result<Vec<Signature>, Refusal> {
    let signatures: Vec<Signature> = values(given, separator, prefix)
        .into_iter()
        .filter_map(decode)
        .collect();
    if signatures.is_empty() {
        return Err(Refusal::because(
            "its header holds no signature of the kind that this webhook takes",
        ));
    }
    Ok(signatures)
}

/// The signature that `text` writes in base64.
fn unbase64(text: &str) -> Option<Signature> {
    STANDARD.decode(text).ok()?.try_into().ok()
}

/// The signature that `text` writes in lower-case hexadecimal digits, as
/// every sender here does.
fn unhex(text: &str) -> Option<Signature> {
    let digit = |byte: u8| match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    };
    let (pairs, rest) = text.as_bytes().as_chunks::<2>();
    if !rest.is_empty() {
        return None;
    }
    let bytes: Option<Vec<u8>> = pairs
        .iter()
        .map(|&[high, low]| Some(digit(high)? << 4 | digit(low)?))
        .collect();
    bytes?.try_into().ok()
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    use fmt::Write as _;

    bytes.iter().fold(String::new(), |mut text, byte| {
        // Writing to a `String` cannot fail.
        let _ = write!(text, "{byte:02x}");
        text
    })
}
