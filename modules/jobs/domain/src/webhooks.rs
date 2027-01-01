//! The webhooks that the modules take from other systems (ADR 0227), and
//! what the jobs module remembers of each delivery.

use std::fmt;

use kernel::{
    TimeDelta,
    webhooks::{IncomingWebhook, Secret},
};

use crate::UniqueKey;

/// A webhook that a module declares, with the secrets that the settings give
/// it: whoever has one of them may send to it.
#[derive(Debug, Clone)]
pub struct Webhook {
    declared: IncomingWebhook,
    secrets: Vec<Secret>,
}

impl Webhook {
    /// Without a secret, `declared` takes nothing, on or off.
    pub fn new(declared: IncomingWebhook, secrets: Vec<Secret>) -> Self {
        Self { declared, secrets }
    }

    pub fn declared(&self) -> &IncomingWebhook {
        &self.declared
    }

    pub fn secrets(&self) -> &[Secret] {
        &self.secrets
    }
}

/// Every webhook that the modules declare, by name.
#[derive(Debug, Clone, Default)]
pub struct WebhookCatalog(Vec<Webhook>);

impl WebhookCatalog {
    /// Fails when two have one name: the caller's name says which is meant.
    pub fn new(webhooks: impl IntoIterator<Item = Webhook>) -> Result<Self, String> {
        let mut webhooks: Vec<Webhook> = webhooks.into_iter().collect();
        webhooks.sort_by_key(|webhook| webhook.declared.name());
        let twice = webhooks
            .windows(2)
            .find(|pair| matches!(pair, [a, b] if a.declared.name() == b.declared.name()));
        if let Some([webhook, _]) = twice {
            return Err(format!(
                "the webhook {} is declared twice",
                webhook.declared.name()
            ));
        }
        Ok(Self(webhooks))
    }

    /// The webhook named exactly `name`.
    pub fn find(&self, name: &str) -> Option<&Webhook> {
        self.0
            .binary_search_by(|webhook| webhook.declared.name().cmp(name))
            .ok()
            .and_then(|index| self.0.get(index))
    }

    /// Those that the settings give no secret.
    pub fn without_a_secret(&self) -> impl Iterator<Item = &IncomingWebhook> {
        let without = self.0.iter().filter(|webhook| webhook.secrets.is_empty());
        without.map(Webhook::declared)
    }
}

/// One delivery of a webhook, to take once: its sender may send it again,
/// because it got no answer, or because a person there asked it to.
#[derive(Clone, PartialEq, Eq)]
pub struct WebhookDelivery {
    webhook: &'static str,
    key: UniqueKey,
    remembered: TimeDelta,
}

impl WebhookDelivery {
    /// The one that `webhook` calls `name`, which is kept as the key of a
    /// unique job is: by its hash, or a code of that ([`UniqueKey`]).
    pub fn new(webhook: &IncomingWebhook, name: &str) -> Self {
        Self {
            webhook: webhook.name(),
            key: UniqueKey::of(name),
            remembered: webhook.remembered(),
        }
    }

    /// Under what [`UniqueKeys`](crate::UniqueKeys) keeps it, which holds
    /// the keys of each kind of job apart. No kind of job has a `/` in its
    /// name, so no job's key is ever a delivery's.
    pub fn kind(&self) -> String {
        format!("incoming-webhook/{}", self.webhook)
    }

    pub fn key(&self) -> UniqueKey {
        self.key
    }

    /// For how long the same one queues nothing again.
    pub fn remembered(&self) -> TimeDelta {
        self.remembered
    }
}

impl fmt::Debug for WebhookDelivery {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebhookDelivery")
            .field("webhook", &self.webhook)
            .finish_non_exhaustive()
    }
}

/// What became of a request that a webhook's sender signed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Received {
    /// Its job is queued, or one that does the same work already was.
    Accepted,
    /// The same delivery came before, and its job was queued then.
    Repeated,
    /// Its module needs nothing of it.
    Ignored,
}

impl Received {
    /// `accepted`, `repeated` or `ignored`: for the sender and for metrics.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Accepted => "accepted",
            Self::Repeated => "repeated",
            Self::Ignored => "ignored",
        }
    }
}

#[cfg(test)]
mod tests {
    use kernel::{
        AppError, Feature, NewJob,
        webhooks::{Check, Delivery},
    };

    use super::*;
    use crate::JobId;

    fn nothing(_: &Delivery<'_>) -> Result<Option<NewJob>, AppError> {
        Ok(None)
    }

    const PARCELS: IncomingWebhook = IncomingWebhook::new(
        Feature::new("orders:ParcelNews", "Hears from the carrier."),
        Check::GitHub,
        nothing,
    );
    const PAYMENTS: IncomingWebhook = IncomingWebhook::new(
        Feature::new("billing:PaymentNews", "Hears of payments."),
        Check::Stripe,
        nothing,
    )
    .with_max_body(200_000)
    .remembered_for_days(30);

    fn of(webhooks: &[IncomingWebhook]) -> Result<WebhookCatalog, String> {
        WebhookCatalog::new(webhooks.iter().map(|one| Webhook::new(*one, Vec::new())))
    }

    #[test]
    fn finds_a_webhook_by_its_exact_name() {
        let catalog = of(&[PARCELS, PAYMENTS]).unwrap();
        let find = |name| catalog.find(name).map(|webhook| webhook.declared().name());

        assert_eq!(find("orders:ParcelNews"), Some("orders:ParcelNews"));
        assert_eq!(find("billing:PaymentNews"), Some("billing:PaymentNews"));
        for none in ["orders:parcelnews", "orders:ParcelNew", "", "orders"] {
            assert_eq!(find(none), None, "{none}");
        }
    }

    #[test]
    fn tells_which_webhooks_have_no_secret() {
        // Made anew each time, so that none is in the code.
        let text = JobId::generate().to_string();
        let secret = PARCELS.check().secret(&text).unwrap();
        let catalog = WebhookCatalog::new([
            Webhook::new(PARCELS, vec![secret]),
            Webhook::new(PAYMENTS, Vec::new()),
        ])
        .unwrap();

        let without = catalog.without_a_secret().map(IncomingWebhook::name);

        assert_eq!(without.collect::<Vec<_>>(), ["billing:PaymentNews"]);
    }

    #[test]
    fn refuses_a_name_that_is_there_twice() {
        assert_eq!(
            of(&[PARCELS, PAYMENTS, PARCELS]).unwrap_err(),
            "the webhook orders:ParcelNews is declared twice"
        );
    }

    #[test]
    fn a_delivery_is_kept_by_its_webhook_and_a_hash_of_its_name() {
        let delivery = WebhookDelivery::new(&PARCELS, "msg_1");

        assert_eq!(delivery, WebhookDelivery::new(&PARCELS, "msg_1"));
        assert_ne!(delivery, WebhookDelivery::new(&PARCELS, "msg_2"));
        assert_ne!(delivery, WebhookDelivery::new(&PAYMENTS, "msg_1"));
        assert_eq!(delivery.kind(), "incoming-webhook/orders:ParcelNews");
        assert_eq!(delivery.key(), UniqueKey::of("msg_1"));
        assert_eq!(delivery.remembered(), TimeDelta::days(7));
        assert_eq!(
            WebhookDelivery::new(&PAYMENTS, "msg_1").remembered(),
            TimeDelta::days(30)
        );
        assert!(!format!("{delivery:?}").contains("msg_1"));
    }
}
