//! The metrics of the database pools: how many connections each has, in use
//! and idle, and the most that it may have (ADR 0113). A process says them
//! of its own pools, as its metrics are exported.

use std::sync::Arc;

use opentelemetry::{KeyValue, global, metrics::Meter};
use platform::resources::{PoolUse, Resources};

/// Reports the pools of `resources` from now on, each time the metrics are
/// exported. Call it once, before [`report_backlogs`](crate::report_backlogs).
///
/// OpenTelemetry reads one metric after the other, in the order in which they
/// were made. The gauges of what waits are read with connections of these
/// pools, which would count as used, and where a pool is full, they wait for
/// one.
pub fn report_pools(resources: &Arc<Resources>) {
    report_to(&global::meter(env!("CARGO_CRATE_NAME")), resources);
}

/// The names, instruments and units are those of OpenTelemetry's semantic
/// conventions, which are still in development.
fn report_to(meter: &Meter, resources: &Arc<Resources>) {
    let counted = resources.clone();
    meter
        .i64_observable_up_down_counter("db.client.connection.count")
        .with_unit("{connection}")
        .with_description("Connections of a database pool, by state: used or idle.")
        .with_callback(move |count| {
            for pool in counted.pool_use() {
                let [name, system] = attributes(&pool);
                for (state, connections) in [("used", pool.used), ("idle", pool.idle)] {
                    let state = KeyValue::new("db.client.connection.state", state);
                    count.observe(connections.into(), &[name.clone(), system.clone(), state]);
                }
            }
        })
        .build();
    let limited = resources.clone();
    meter
        .i64_observable_up_down_counter("db.client.connection.limit")
        .with_unit("{connection}")
        .with_description("The most connections that a database pool may have.")
        .with_callback(move |limit| {
            for pool in limited.pool_use() {
                limit.observe(pool.limit.into(), &attributes(&pool));
            }
        })
        .build();
}

/// What both metrics say of a pool: the variable that names its URL, never
/// anything of the URL, which may hold a password, and that it is Postgres's.
fn attributes(pool: &PoolUse<'_>) -> [KeyValue; 2] {
    [
        KeyValue::new("db.client.connection.pool.name", pool.name.to_owned()),
        KeyValue::new("db.system.name", "postgresql"),
    ]
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeMap, sync::Mutex, time::Duration};

    use opentelemetry::metrics::MeterProvider as _;
    use opentelemetry_sdk::metrics::{
        InMemoryMetricExporter, SdkMeterProvider,
        data::{AggregatedMetrics, MetricData},
    };
    use platform::{
        config::Config,
        resources::Opening,
        testing::pooler::{Names, pooler},
    };
    use sqlx::{PgPool, Postgres, pool::PoolConnection};

    use super::*;

    /// The pools of a server with a replica, on metrics of the test's own that
    /// go out when it says so.
    struct Setup {
        /// Of 5 connections, to a database that answers.
        writer: PgPool,
        metrics: SdkMeterProvider,
        exported: InMemoryMetricExporter,
    }

    impl Setup {
        async fn new() -> Self {
            // Answers whoever connects, as Postgres would.
            let postgres = pooler(|client, _| client, Names::KeptApart).await;
            let config = Config::from_lookup("my-api", &["orders"], |name| match name {
                "DATABASE_URL" => Some(postgres.clone()),
                // Nothing connects to it.
                "DATABASE_READ_URL" => Some("postgres://bento:password@replica/app".to_owned()),
                "DATABASE_MAX_CONNECTIONS" => Some("5".to_owned()),
                "DATABASE_READ_MAX_CONNECTIONS" => Some("2".to_owned()),
                "AUTH_JWT_SECRET" => Some("a-secret-of-at-least-thirty-two-bytes".to_owned()),
                _ => None,
            })
            .unwrap();
            let resources = Arc::new(Resources::new(&config, Opening::OnFirstUse).unwrap());
            let exported = InMemoryMetricExporter::default();
            let metrics = SdkMeterProvider::builder()
                .with_periodic_exporter(exported.clone())
                .build();
            report_to(&metrics.meter("test"), &resources);
            let writer = resources
                .module("orders")
                .unwrap()
                .database
                .writer()
                .pool()
                .clone();
            Self {
                writer,
                metrics,
                exported,
            }
        }

        /// Opens `connections`, and leaves one of them idle.
        async fn hold_all_but_one_of(&self, connections: usize) -> Vec<PoolConnection<Postgres>> {
            let mut held = Vec::new();
            for _ in 0..connections {
                held.push(self.writer.acquire().await.unwrap());
            }
            // It goes back in a task.
            drop(held.pop());
            let back = async {
                while self.writer.num_idle() == 0 {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
            };
            tokio::time::timeout(Duration::from_secs(10), back)
                .await
                .expect("it is idle again");
            held
        }

        fn export(&self) -> BTreeMap<String, i64> {
            self.metrics.force_flush().unwrap();
            points(&self.exported)
        }
    }

    #[tokio::test]
    async fn each_pool_says_how_full_it_is_by_the_variable_that_names_it() {
        let setup = Setup::new().await;
        let _held = setup.hold_all_but_one_of(3).await;

        assert_eq!(
            setup.export(),
            [
                (
                    "db.client.connection.count pool.name=DATABASE_READ_URL state=idle",
                    0
                ),
                (
                    "db.client.connection.count pool.name=DATABASE_READ_URL state=used",
                    0
                ),
                (
                    "db.client.connection.count pool.name=DATABASE_URL state=idle",
                    1
                ),
                (
                    "db.client.connection.count pool.name=DATABASE_URL state=used",
                    2
                ),
                ("db.client.connection.limit pool.name=DATABASE_READ_URL", 2),
                ("db.client.connection.limit pool.name=DATABASE_URL", 5),
            ]
            .map(|(point, value)| (point.to_owned(), value))
            .into()
        );
    }

    /// As the gauges of what waits do.
    #[tokio::test]
    async fn a_connection_that_reads_a_metric_reported_after_the_pools_does_not_count() {
        let setup = Setup::new().await;
        setup.hold_all_but_one_of(1).await;
        let taken = Arc::new(Mutex::new(None));
        let (writer, takes) = (setup.writer.clone(), taken.clone());
        setup
            .metrics
            .meter("test")
            .u64_observable_gauge("read.with.a.connection")
            .with_callback(move |_| {
                takes
                    .lock()
                    .unwrap()
                    .get_or_insert_with(|| writer.try_acquire().expect("one is idle"));
            })
            .build();

        let used = "db.client.connection.count pool.name=DATABASE_URL state=used";
        assert_eq!(setup.export().get(used), Some(&0));
        assert_eq!(setup.export().get(used), Some(&1), "it still has it");
        let taken = taken.lock().unwrap().take();
        assert!(taken.is_some(), "that metric was read");
    }

    /// What was exported last: the value of each point, by its metric and the
    /// attributes that tell it from the others, without the prefix that these
    /// share.
    fn points(exported: &InMemoryMetricExporter) -> BTreeMap<String, i64> {
        let mut points = BTreeMap::new();
        for resource in exported.get_finished_metrics().unwrap() {
            for metric in resource.scope_metrics().flat_map(|scope| scope.metrics()) {
                let AggregatedMetrics::I64(MetricData::Sum(sum)) = metric.data() else {
                    panic!("neither goes up and down: {metric:?}");
                };
                assert!(!sum.is_monotonic(), "it only goes up: {metric:?}");
                assert_eq!(metric.unit(), "{connection}");
                for point in sum.data_points() {
                    let mut words = vec![metric.name().to_owned()];
                    let postgres = KeyValue::new("db.system.name", "postgresql");
                    let (system, others): (Vec<_>, Vec<_>) = point
                        .attributes()
                        .partition(|attribute| attribute.key == postgres.key);
                    assert_eq!(system, [&postgres]);
                    for attribute in others {
                        let key = attribute.key.as_str();
                        let key = key.strip_prefix("db.client.connection.").unwrap();
                        words.push(format!("{key}={}", attribute.value));
                    }
                    words[1..].sort();
                    points.insert(words.join(" "), point.value());
                }
            }
        }
        points
    }
}
