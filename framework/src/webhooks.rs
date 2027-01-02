//! The webhooks that the modules take from other systems (ADR 0227): which
//! setting holds the secrets of each, and how many requests come for it.

use jobs_domain::{Webhook, WebhookCatalog, WebhookCounts};
use kernel::webhooks::{IncomingWebhook, Secret};
use opentelemetry::{
    KeyValue, global,
    metrics::{Counter, Meter},
};
use platform::environment::{Environment, SettingError};

use crate::{Modules, Program, switches::OffModules};

/// How many secrets of a webhook may count at once: the one that its sender
/// uses, and the one that it is about to use.
const MOST_SECRETS: usize = 2;

/// What the name of each webhook's setting ends in.
const SECRETS: &str = "WEBHOOK_SECRETS";

impl Program {
    /// Every webhook of the modules that are on, each with the secrets that
    /// `environment` holds for it. The error of a secret that cannot be one
    /// names the setting, and never what is in it.
    pub(crate) fn webhook_catalog(
        &self,
        off: &OffModules,
        environment: &Environment,
    ) -> anyhow::Result<WebhookCatalog> {
        let manifests = self.manifests().into_iter();
        let declared = manifests
            .filter(|manifest| off.is_on(manifest.name))
            .flat_map(|manifest| manifest.incoming_webhooks);
        let webhooks = declared
            .map(|webhook| Ok(Webhook::new(webhook, secrets(&webhook, environment)?)))
            .collect::<Result<Vec<_>, SettingError>>()?;
        WebhookCatalog::new(webhooks).map_err(anyhow::Error::msg)
    }
}

/// The setting that holds the secrets of `webhook`: that of
/// `orders:ParcelNews` is `ORDERS_PARCEL_NEWS_WEBHOOK_SECRETS`.
pub(crate) fn variable(webhook: &IncomingWebhook) -> String {
    format!("{}_{SECRETS}", in_capitals(webhook.name()))
}

/// `orders:ParcelNews` as `ORDERS_PARCEL_NEWS`, and `tax:VATNews2` as
/// `TAX_VAT_NEWS2`.
fn in_capitals(name: &str) -> String {
    let mut capitals = String::with_capacity(name.len() + 4);
    let mut before = ':';
    let mut letters = name.chars().peekable();
    while let Some(letter) = letters.next() {
        let ends_a_word = before.is_ascii_lowercase() || before.is_ascii_digit();
        let begins_a_word = letters.peek().is_some_and(char::is_ascii_lowercase);
        if letter.is_ascii_uppercase()
            && (ends_a_word || (before.is_ascii_uppercase() && begins_a_word))
        {
            capitals.push('_');
        }
        capitals.push(match letter {
            ':' => '_',
            letter => letter.to_ascii_uppercase(),
        });
        before = letter;
    }
    capitals
}

/// The secrets that `environment` holds for `webhook`, which are separated by
/// a comma: none where its setting is unset or blank.
fn secrets(
    webhook: &IncomingWebhook,
    environment: &Environment,
) -> Result<Vec<Secret>, SettingError> {
    let settings = environment.settings(&in_capitals(webhook.name()));
    let listed: String = settings.optional(SECRETS)?.unwrap_or_default();
    let listed: Vec<&str> = listed
        .split(',')
        .map(str::trim)
        .filter(|secret| !secret.is_empty())
        .collect();
    let invalid = |reason| SettingError::Invalid {
        name: variable(webhook),
        reason,
    };
    if listed.len() > MOST_SECRETS {
        return Err(invalid(format!(
            "it holds {} secrets. A webhook has one, or two while its sender changes from one to \
             the other",
            listed.len()
        )));
    }
    let secrets = listed.iter().zip(1..).map(|(secret, place)| {
        let read = webhook.check().secret(secret);
        read.map_err(|err| invalid(format!("number {place} on the list cannot be one: {err}")))
    });
    secrets.collect()
}

/// Logs each webhook that is on and has no secret, as `serve` starts: it
/// looks on to an admin, and takes nothing.
pub(crate) async fn report_those_without_a_secret(modules: &Modules) {
    for webhook in modules.receive_webhook.on_without_a_secret().await {
        tracing::warn!(
            webhook = webhook.name(),
            variable = variable(&webhook),
            "a webhook is on, and has no secret, so every request to it is answered with 404: put \
             the secret that its sender signs with in this variable, and start again"
        );
    }
}

/// Counts the requests that come for each webhook, by what became of them:
/// the `jobs.webhook.requests` metric.
pub(crate) struct CountedWebhooks(Counter<u64>);

impl CountedWebhooks {
    pub fn new() -> Self {
        Self::with_meter(&global::meter(env!("CARGO_CRATE_NAME")))
    }

    fn with_meter(meter: &Meter) -> Self {
        let requests = meter
            .u64_counter("jobs.webhook.requests")
            .with_unit("{request}")
            .with_description(
                "Requests that other systems sent to a webhook, by webhook and what became of \
                 them.",
            );
        Self(requests.build())
    }
}

impl WebhookCounts for CountedWebhooks {
    fn count(&self, webhook: &'static str, outcome: &'static str) {
        self.0.add(
            1,
            &[
                KeyValue::new("webhook.name", webhook),
                KeyValue::new("webhook.outcome", outcome),
            ],
        );
    }
}

#[cfg(test)]
mod tests {
    use features_application::UpdateFeatureInput;
    use jobs_domain::Received;
    use kernel::{
        Actor, AppError, Feature, NewJob,
        webhooks::{Check, Delivery},
    };
    use opentelemetry::metrics::MeterProvider as _;
    use opentelemetry_sdk::metrics::{
        InMemoryMetricExporter, SdkMeterProvider,
        data::{AggregatedMetrics, MetricData},
    };
    use utoipa_axum::router::OpenApiRouter;
    use uuid::Uuid;

    use super::*;
    use crate::{
        Host, InMemory, Manifest, Module, NoFields, Parts, Settings,
        testing::{logged, program},
    };

    fn nothing(_: &Delivery<'_>) -> Result<Option<NewJob>, AppError> {
        Ok(None)
    }

    const fn webhook(name: &'static str) -> IncomingWebhook {
        IncomingWebhook::new(Feature::new(name, "Hears news."), Check::GitHub, nothing)
    }

    const WEBHOOKS: &[IncomingWebhook] = &[
        webhook("books:Ready"),
        webhook("books:Forgotten"),
        webhook("books:Off"),
    ];

    /// A module that only hears news.
    struct Hears;

    impl Module for Hears {
        type Query = NoFields;
        type Mutation = NoFields;

        fn manifest(&self) -> Manifest {
            Manifest::new("books").incoming_webhooks(WEBHOOKS)
        }

        async fn build(&self, _: Host) -> anyhow::Result<Parts<NoFields, NoFields>> {
            Ok(Parts::new(OpenApiRouter::new(), NoFields(), NoFields()))
        }
    }

    #[test]
    fn the_setting_of_a_webhook_is_its_name_in_capitals() {
        for (name, expected) in [
            ("orders:ParcelNews", "ORDERS_PARCEL_NEWS"),
            ("orders:News", "ORDERS_NEWS"),
            ("tax:VATNews2", "TAX_VAT_NEWS2"),
            ("billing_2:X2Payments", "BILLING_2_X2_PAYMENTS"),
        ] {
            let variable = variable(&webhook(name));
            assert_eq!(variable, format!("{expected}_WEBHOOK_SECRETS"), "{name}");
        }
    }

    #[tokio::test]
    async fn a_start_names_each_webhook_that_is_on_and_has_no_secret() {
        let secret = Uuid::now_v7().to_string();
        let settings = Settings {
            environment: Environment::of([("BOOKS_READY_WEBHOOK_SECRETS", secret)]),
            ..Settings::for_tests()
        };
        let with = InMemory {
            settings,
            ..InMemory::default()
        };
        let program = program().module(Hears).build();
        let modules = program.in_memory(with).await.expect("it starts");
        for name in ["books:Ready", "books:Forgotten"] {
            let on = UpdateFeatureInput {
                everyone: true,
                ..UpdateFeatureInput::default()
            };
            let update = &modules.features.update_feature;
            let updated = update.execute(&Actor::system(), name, on).await;
            updated.expect("an admin may");
        }

        let (log, _guard) = logged();
        report_those_without_a_secret(&modules).await;

        let said = log.text();
        assert_eq!(said.lines().count(), 1, "{said}");
        for part in [
            "WARN",
            "a webhook is on, and has no secret",
            "books:Forgotten",
            "BOOKS_FORGOTTEN_WEBHOOK_SECRETS",
        ] {
            assert!(said.contains(part), "no {part}: {said}");
        }
    }

    #[test]
    fn requests_are_counted_by_webhook_and_what_became_of_them() {
        let exporter = InMemoryMetricExporter::default();
        let provider = SdkMeterProvider::builder()
            .with_periodic_exporter(exporter.clone())
            .build();
        let counts = CountedWebhooks::with_meter(&provider.meter("test"));

        for outcome in [Received::Accepted, Received::Repeated, Received::Accepted] {
            counts.count("books:Ready", outcome.as_str());
        }
        counts.count("books:Off", "unavailable");

        provider.force_flush().unwrap();
        let mut points = Vec::new();
        for resource in exporter.get_finished_metrics().unwrap() {
            for metric in resource.scope_metrics().flat_map(|scope| scope.metrics()) {
                assert_eq!(metric.name(), "jobs.webhook.requests");
                assert_eq!(metric.unit(), "{request}");
                let AggregatedMetrics::U64(MetricData::Sum(sum)) = metric.data() else {
                    panic!("not a counter: {metric:?}");
                };
                points.extend(sum.data_points().map(|point| {
                    let mut attributes: Vec<_> = point
                        .attributes()
                        .map(|attribute| format!("{}={}", attribute.key, attribute.value))
                        .collect();
                    attributes.sort();
                    (attributes.join(" "), point.value())
                }));
            }
        }
        points.sort();
        let of = |name, outcome| format!("webhook.name={name} webhook.outcome={outcome}");
        assert_eq!(
            points,
            [
                (of("books:Off", "unavailable"), 1),
                (of("books:Ready", "accepted"), 2),
                (of("books:Ready", "repeated"), 1),
            ]
        );
    }
}
