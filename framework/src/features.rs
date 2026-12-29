//! Counts what the modules ask of feature flags: how often each feature is
//! asked for, and is on, before its flag is removed. A check counts even
//! when the caller is then refused, and only if it had an answer. Whether a
//! feature is on for everyone, its rollout says, not the count.

use std::sync::Arc;

use async_trait::async_trait;
use kernel::{Actor, AppError, Feature, FeatureFlags};
use opentelemetry::{
    KeyValue, global,
    metrics::{Counter, Meter},
};

/// A [`FeatureFlags`] that counts each check, by feature and answer: the
/// `features.checks` metric. Never who asked.
pub struct CountedFlags {
    inner: Arc<dyn FeatureFlags>,
    checks: Counter<u64>,
}

impl CountedFlags {
    pub fn new(inner: Arc<dyn FeatureFlags>) -> Self {
        Self::with_meter(inner, &global::meter(env!("CARGO_CRATE_NAME")))
    }

    fn with_meter(inner: Arc<dyn FeatureFlags>, meter: &Meter) -> Self {
        Self {
            inner,
            checks: meter
                .u64_counter("features.checks")
                .with_unit("{check}")
                .with_description(
                    "Times a use case or a job asked whether a feature is on, by feature and \
                     answer: on or off.",
                )
                .build(),
        }
    }

    fn count(&self, feature: Feature, on: bool) {
        // The names that OpenTelemetry gives a flag's evaluation.
        self.checks.add(
            1,
            &[
                KeyValue::new("feature_flag.key", feature.name()),
                KeyValue::new("feature_flag.result.variant", if on { "on" } else { "off" }),
            ],
        );
    }
}

#[async_trait]
impl FeatureFlags for CountedFlags {
    async fn is_on(&self, actor: &Actor, feature: Feature) -> bool {
        let on = self.inner.is_on(actor, feature).await;
        self.count(feature, on);
        on
    }

    async fn is_on_for_anyone(&self, feature: Feature) -> bool {
        let on = self.inner.is_on_for_anyone(feature).await;
        self.count(feature, on);
        on
    }

    async fn check(&self, actor: &Actor, feature: Feature) -> Result<bool, AppError> {
        let on = self.inner.check(actor, feature).await?;
        self.count(feature, on);
        Ok(on)
    }
}

#[cfg(test)]
mod tests {
    use kernel::{Clock as _, ErrorKind, Job, JobKind, SystemClock, testing::FakeFeatures};
    use opentelemetry::metrics::MeterProvider as _;
    use opentelemetry_sdk::metrics::{
        InMemoryMetricExporter, SdkMeterProvider,
        data::{AggregatedMetrics, MetricData},
    };
    use uuid::Uuid;

    use super::*;

    const REORDER: Feature = Feature::new("orders:Reorder", "Place an order again.");
    const REFUNDS: Feature = Feature::new("orders:Refunds", "Pay an order back.");

    #[tokio::test]
    async fn checks_are_counted_by_feature_and_answer_and_not_by_caller() {
        let exporter = InMemoryMetricExporter::default();
        let provider = SdkMeterProvider::builder()
            .with_periodic_exporter(exporter.clone())
            .build();
        let ada = Uuid::now_v7();
        let for_ada = Arc::new(FakeFeatures::on_for(ada, &[REORDER]));
        let flags = CountedFlags::with_meter(for_ada, &provider.meter("test"));

        assert!(flags.is_on(&Actor::user(ada), REORDER).await);
        assert!(flags.require(&Actor::user(ada), REORDER).await.is_ok());
        // Someone whom it then refuses.
        let other = Actor::user(Uuid::now_v7());
        assert!(flags.require(&other, REORDER).await.is_err());
        // Before anyone has signed in.
        assert!(flags.require_for_anyone(REORDER).await.is_ok());
        assert!(!flags.is_on_for_anyone(REFUNDS).await);
        // By work that is queued, and then by its job.
        assert!(!flags.may_be_on(&other, REFUNDS).await);
        let announce = JobKind::new("orders:Announce");
        let job = Job::new(Uuid::now_v7(), announce, "{}", 1, SystemClock.now());
        let still_on = flags.still_on(&Actor::user(ada), REORDER, &job).await;
        assert!(still_on.unwrap());
        // One that nobody can answer.
        let unreadable = CountedFlags::with_meter(
            Arc::new(FakeFeatures::unreadable()),
            &provider.meter("test"),
        );
        assert!(unreadable.check(&other, REFUNDS).await.is_err());

        provider.force_flush().unwrap();
        let mut points = Vec::new();
        for resource in exporter.get_finished_metrics().unwrap() {
            for metric in resource.scope_metrics().flat_map(|scope| scope.metrics()) {
                assert_eq!(metric.name(), "features.checks");
                assert_eq!(metric.unit(), "{check}");
                let AggregatedMetrics::U64(MetricData::Sum(sum)) = metric.data() else {
                    panic!("not a counter: {metric:?}");
                };
                for point in sum.data_points() {
                    let mut attributes: Vec<_> = point
                        .attributes()
                        .map(|kv| format!("{}={}", kv.key, kv.value))
                        .collect();
                    attributes.sort();
                    points.push((attributes.join(" "), point.value()));
                }
            }
        }
        points.sort();
        let of = |feature: Feature, answer| {
            format!("feature_flag.key={feature} feature_flag.result.variant={answer}")
        };
        assert_eq!(
            points,
            [
                (of(REFUNDS, "off"), 2),
                (of(REORDER, "off"), 1),
                (of(REORDER, "on"), 4),
            ]
        );
    }

    #[tokio::test]
    async fn it_answers_as_the_flags_it_counts() {
        let caller = Actor::user(Uuid::now_v7());
        let flags = CountedFlags::new(Arc::new(FakeFeatures::on(&[REORDER])));

        assert!(flags.is_on(&caller, REORDER).await);
        assert!(flags.require(&caller, REORDER).await.is_ok());
        assert!(flags.is_on_for_anyone(REORDER).await);
        assert!(flags.check(&caller, REORDER).await.unwrap());
        assert!(!flags.is_on(&caller, REFUNDS).await);
        assert!(!flags.is_on_for_anyone(REFUNDS).await);
        assert!(!flags.check(&caller, REFUNDS).await.unwrap());
        for refused in [
            flags.require(&caller, REFUNDS).await,
            flags.require_for_anyone(REFUNDS).await,
        ] {
            let refused = refused.unwrap_err();
            assert_eq!(refused.kind(), ErrorKind::NotFound);
            assert_eq!(refused.code(), "feature.unavailable");
        }
    }
}
