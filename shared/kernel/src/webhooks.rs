//! Webhooks that other systems send here: what a module declares to hear
//! their news, and how a request shows whom it is from.
//!
//! A module declares each as an [`IncomingWebhook`], beside its features and
//! its jobs: the feature that turns it on, how its sender signs
//! ([`Check`]), and a function that reads a request ([`Delivery`]) and says
//! which job to queue for it. The jobs module does the rest (ADR 0227): it
//! has the route, checks each request with the secrets in the settings, and
//! queues each delivery's job once.
//!
//! ```
//! use kernel::{
//!     AppError, Feature, JobKind, NewJob,
//!     webhooks::{Check, Delivery, IncomingWebhook},
//! };
//! use serde::{Deserialize, Serialize};
//!
//! pub const REFRESH_PARCEL: JobKind = JobKind::new("orders:RefreshParcel");
//!
//! pub const PARCEL_NEWS: Feature =
//!     Feature::new("orders:ParcelNews", "Hears from the carrier when a parcel arrives.");
//!
//! pub const WEBHOOKS: &[IncomingWebhook] =
//!     &[IncomingWebhook::new(PARCEL_NEWS, Check::StandardWebhooks, parcel_news)];
//!
//! /// What a refresh needs to know: which parcel. The job reads the rest from
//! /// the carrier.
//! #[derive(Serialize, Deserialize)]
//! pub struct RefreshParcel {
//!     pub parcel_id: u64,
//! }
//!
//! #[derive(Deserialize)]
//! #[serde(tag = "event")]
//! enum News {
//!     #[serde(rename = "parcel.delivered")]
//!     Delivered { parcel_id: u64 },
//!     #[serde(other)]
//!     Other,
//! }
//!
//! /// The job to queue for what the carrier sent, or none.
//! fn parcel_news(delivery: &Delivery<'_>) -> Result<Option<NewJob>, AppError> {
//!     match delivery.json()? {
//!         News::Delivered { parcel_id } => {
//!             NewJob::new(REFRESH_PARCEL, &RefreshParcel { parcel_id }).map(Some)
//!         }
//!         News::Other => Ok(None),
//!     }
//! }
//! ```

mod check;
mod reading;
mod secret;

use std::fmt;

use serde::Deserialize;
use serde_json::error::Category;

#[cfg(feature = "testing")]
pub(crate) use check::hex;
pub use check::{Check, Claim, OwnCheck, Refusal};
pub use secret::{Secret, SecretError};

use crate::{AppError, Feature, NewJob, TimeDelta};

/// The code of a request that its sender signed, and that the module it is
/// for cannot read.
pub const UNREADABLE: &str = "jobs.webhook_unreadable";

/// The job to queue for a delivery, or `None` for news that the module does
/// not need. It only reads: whatever takes longer is the job's.
///
/// An error says that the request cannot be read: its sender gets
/// [`UNREADABLE`] (422), and as a rule sends the same again to no avail. An
/// internal error is this server's own fault: the sender gets a 500, and may
/// try again.
pub type Read = fn(&Delivery<'_>) -> Result<Option<NewJob>, AppError>;

/// A webhook that a module takes from another system, named as the feature
/// that turns it on: `orders:ParcelNews`. Its module lists it in `WEBHOOKS`,
/// in `domain/src/webhooks.rs`, and its feature nowhere else: the feature is
/// lasting, and on for everyone or for no one, whatever its declaration says.
///
/// It takes requests of 64 KiB at most, and remembers each delivery for 7
/// days, in which the same one queues nothing again:
///
/// ```
/// # use kernel::{AppError, Feature, NewJob};
/// # use kernel::webhooks::{Check, Delivery, IncomingWebhook};
/// # const SCANS: Feature = Feature::new("orders:Scans", "Hears of each scan of a parcel.");
/// # fn scans(_: &Delivery<'_>) -> Result<Option<NewJob>, AppError> { Ok(None) }
/// const WEBHOOK: IncomingWebhook = IncomingWebhook::new(SCANS, Check::GitHub, scans)
///     .with_max_body(256 * 1024)
///     .remembered_for_days(30);
/// ```
#[derive(Clone, Copy)]
pub struct IncomingWebhook {
    feature: Feature,
    check: Check,
    read: Read,
    max_body: usize,
    days: u16,
}

impl IncomingWebhook {
    /// The largest request it takes, in bytes, unless its declaration says
    /// otherwise: what every route takes.
    pub const DEFAULT_MAX_BODY: usize = 64 * 1024;
    /// The most that a declaration may ask for: a signature can only be
    /// checked once all of a request is in memory.
    pub const MOST_MAX_BODY: usize = 1024 * 1024;
    /// How long a delivery is remembered, in days, unless its declaration
    /// says otherwise.
    pub const DEFAULT_DAYS: u16 = 7;

    pub const fn new(feature: Feature, check: Check, read: Read) -> Self {
        Self {
            feature: feature.lasting().all_or_nothing(),
            check,
            read,
            max_body: Self::DEFAULT_MAX_BODY,
            days: Self::DEFAULT_DAYS,
        }
    }

    /// The same, for a sender whose requests may take up to `bytes`: from 1
    /// to [`MOST_MAX_BODY`](Self::MOST_MAX_BODY). In a `const`, as every
    /// declaration is, any other number does not build.
    #[must_use]
    pub const fn with_max_body(self, bytes: usize) -> Self {
        assert!(
            bytes > 0 && bytes <= Self::MOST_MAX_BODY,
            "a webhook takes requests of up to 1 MiB"
        );
        Self {
            max_body: bytes,
            ..self
        }
    }

    /// The same, whose deliveries are remembered for `days`, from 1 to 365,
    /// for a sender that tries again, or lets a person send again, for longer
    /// than 7.
    #[must_use]
    pub const fn remembered_for_days(self, days: u16) -> Self {
        assert!(
            days > 0 && days <= 365,
            "a webhook's deliveries are remembered for 1 to 365 days"
        );
        Self { days, ..self }
    }

    /// Its name, which is its feature's, such as `orders:ParcelNews`.
    pub const fn name(&self) -> &'static str {
        self.feature.name()
    }

    /// The feature that turns it on, which is lasting, and all or nothing.
    pub const fn feature(&self) -> Feature {
        self.feature
    }

    pub const fn check(&self) -> &Check {
        &self.check
    }

    /// The job to queue for `delivery`, as the module says.
    pub fn read(&self, delivery: &Delivery<'_>) -> Result<Option<NewJob>, AppError> {
        (self.read)(delivery)
    }

    /// The largest request it takes, in bytes.
    pub const fn max_body(&self) -> usize {
        self.max_body
    }

    /// How long a delivery is remembered.
    pub const fn remembered(&self) -> TimeDelta {
        TimeDelta::days(self.days as i64)
    }
}

impl fmt::Debug for IncomingWebhook {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IncomingWebhook")
            .field("feature", &self.feature.name())
            .field("check", &self.check)
            .field("max_body", &self.max_body)
            .field("days", &self.days)
            .finish_non_exhaustive()
    }
}

/// The headers of a request, as they came.
#[derive(Clone)]
pub struct Headers<'r>(Vec<(&'r str, &'r [u8])>);

impl<'r> Headers<'r> {
    /// Of each header's name and value, in any order, a name that is there
    /// twice included.
    pub fn new(headers: impl IntoIterator<Item = (&'r str, &'r [u8])>) -> Self {
        Self(headers.into_iter().collect())
    }

    /// The value of the header `name`, whose case does not count. `None`
    /// where it is missing, where it is there more than once, since nothing
    /// tells which of them counts, or where it is not UTF-8.
    pub fn get(&self, name: &str) -> Option<&'r str> {
        let mut values = self
            .0
            .iter()
            .filter(|(given, _)| given.eq_ignore_ascii_case(name));
        let (Some((_, value)), None) = (values.next(), values.next()) else {
            return None;
        };
        std::str::from_utf8(value).ok()
    }
}

/// By hand: a value may be a secret or a signature.
impl fmt::Debug for Headers<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Headers(<redacted>)")
    }
}

/// A request that its sender signed, for the module to read. Bento keeps
/// nothing of it but what the module puts in a job.
///
/// Take the ids out of it, and have the job read the rest from the sender,
/// at an address that the module knows: whoever may write to the sender may
/// have written what is in here, an address included.
#[derive(Clone, Copy)]
pub struct Delivery<'r> {
    headers: &'r Headers<'r>,
    body: &'r [u8],
}

impl<'r> Delivery<'r> {
    pub fn new(headers: &'r Headers<'r>, body: &'r [u8]) -> Self {
        Self { headers, body }
    }

    /// The text, read as JSON. The error says where it is not what `T`
    /// expects, and nothing of what is there.
    pub fn json<T: Deserialize<'r>>(&self) -> Result<T, AppError> {
        serde_json::from_slice(self.body).map_err(|err| {
            // serde's own message may quote the value.
            let what = match err.classify() {
                Category::Data => "a value is missing, or of another type than expected",
                Category::Eof => "it ends too early",
                Category::Syntax | Category::Io => "it is not JSON",
            };
            unreadable(format!(
                "the request's JSON cannot be read: {what}, at line {}, column {}",
                err.line(),
                err.column()
            ))
        })
    }

    pub fn text(&self) -> Result<&'r str, AppError> {
        std::str::from_utf8(self.body)
            .map_err(|_| unreadable("the request's text is not UTF-8".to_owned()))
    }

    /// The text, exactly as it was signed.
    pub fn bytes(&self) -> &'r [u8] {
        self.body
    }

    /// The value of the header `name`, such as GitHub's `X-GitHub-Event`, if
    /// it is there once. No sender signs it: use it to tell apart what the
    /// text does not, never to decide what may be done.
    pub fn header(&self, name: &str) -> Option<&'r str> {
        self.headers.get(name)
    }
}

/// By hand: it may name people, and hold anything else.
impl fmt::Debug for Delivery<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Delivery(<redacted>)")
    }
}

fn unreadable(why: String) -> AppError {
    AppError::validation(UNREADABLE, why)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ErrorKind, JobKind};

    const PARCEL_NEWS: Feature = Feature::new("orders:ParcelNews", "Hears from the carrier.");
    const REFRESH: JobKind = JobKind::new("orders:RefreshParcel");

    #[derive(Debug, Deserialize)]
    struct News<'t> {
        event: &'t str,
        parcel: u32,
    }

    fn parcel_news(delivery: &Delivery<'_>) -> Result<Option<NewJob>, AppError> {
        let news: News<'_> = delivery.json()?;
        if news.event != "delivered" {
            return Ok(None);
        }
        NewJob::new(REFRESH, &news.parcel).map(Some)
    }

    const WEBHOOK: IncomingWebhook =
        IncomingWebhook::new(PARCEL_NEWS, Check::StandardWebhooks, parcel_news);

    #[test]
    fn a_webhook_has_the_name_of_its_feature_which_lasts_and_is_on_for_all_or_none() {
        assert_eq!(WEBHOOK.name(), "orders:ParcelNews");
        assert_eq!(WEBHOOK.feature().description(), PARCEL_NEWS.description());
        assert!(!PARCEL_NEWS.is_lasting() && !PARCEL_NEWS.is_all_or_nothing());
        assert!(WEBHOOK.feature().is_lasting() && WEBHOOK.feature().is_all_or_nothing());
    }

    #[test]
    fn a_webhook_takes_64_kib_and_remembers_a_week_unless_its_declaration_says_otherwise() {
        const LARGE: IncomingWebhook = WEBHOOK
            .with_max_body(IncomingWebhook::MOST_MAX_BODY)
            .remembered_for_days(30);

        let says = |webhook: IncomingWebhook| (webhook.max_body(), webhook.remembered().num_days());

        assert_eq!(says(WEBHOOK), (65_536, 7));
        assert_eq!(says(LARGE), (1_048_576, 30));
        assert_eq!(LARGE.name(), WEBHOOK.name());
    }

    #[test]
    #[should_panic(expected = "up to 1 MiB")]
    fn a_webhook_takes_no_more_than_1_mib() {
        let _ = WEBHOOK.with_max_body(IncomingWebhook::MOST_MAX_BODY + 1);
    }

    #[test]
    #[should_panic(expected = "1 to 365 days")]
    fn a_webhook_remembers_each_delivery_for_a_while() {
        let _ = WEBHOOK.remembered_for_days(0);
    }

    #[test]
    fn a_header_counts_if_it_is_there_once() {
        let headers = Headers::new([
            ("x-one", "1".as_bytes()),
            ("X-Twice", b"a"),
            ("x-twice", b"b"),
            ("x-bytes", b"\xff"),
            ("x-empty", b""),
        ]);

        assert_eq!(headers.get("X-One"), Some("1"));
        assert_eq!(headers.get("x-empty"), Some(""));
        for none in ["x-twice", "x-bytes", "x-none"] {
            assert_eq!(headers.get(none), None, "{none}");
        }
    }

    #[test]
    fn a_module_gives_a_job_or_none_for_what_it_reads() {
        let headers = Headers::new([]);
        let read = |body: &str| WEBHOOK.read(&Delivery::new(&headers, body.as_bytes()));

        let job = read(r#"{"event":"delivered","parcel":7}"#)
            .unwrap()
            .unwrap();
        assert_eq!((job.kind(), job.payload()), (REFRESH, "7"));
        assert_eq!(read(r#"{"event":"scanned","parcel":7}"#).unwrap(), None);
    }

    /// What does not fit may be an address, or anything else that no log or
    /// answer may hold.
    #[test]
    fn what_cannot_be_read_is_told_by_its_place_and_never_quoted() {
        let headers = Headers::new([("x-signature", b"sesame".as_slice())]);
        for (body, why) in [
            (
                &br#"{"event":"delivered","parcel":"ada@example.com"}"#[..],
                "a value is missing, or of another type than expected, at line 1, column 47",
            ),
            (
                b"{\"event\":\"ada@example.com\"}",
                "a value is missing, or of another type than expected, at line 1, column 27",
            ),
            (
                b"{\"event\":\n\"ada@example.com\"",
                "it ends too early, at line 2, column 17",
            ),
            (b"ada@example.com", "it is not JSON, at line 1, column 1"),
        ] {
            let delivery = Delivery::new(&headers, body);

            let err = delivery.json::<News<'_>>().unwrap_err();

            assert_eq!(
                (err.kind(), err.code()),
                (ErrorKind::Validation, UNREADABLE)
            );
            assert!(err.message().ends_with(why), "{err}");
            for shown in [format!("{err:?}"), format!("{delivery:?} {headers:?}")] {
                assert!(
                    !shown.contains("ada@") && !shown.contains("sesame"),
                    "{shown}"
                );
            }
        }
        let bytes = Delivery::new(&headers, b"\xff\xfe");
        assert_eq!(bytes.text().unwrap_err().code(), UNREADABLE);
        assert_eq!(bytes.bytes(), b"\xff\xfe");
        assert_eq!(bytes.header("X-Signature"), Some("sesame"));
    }
}
