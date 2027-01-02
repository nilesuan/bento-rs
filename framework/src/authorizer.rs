//! Counts what policies deny: how often callers ask for what they may not
//! do, by action and kind of caller, whatever they are told: a 401, a 403,
//! or the 404 of what someone else owns. What does not exist counts as that
//! does, since a use case asks the same about both, so that its caller
//! cannot tell them apart. Which caller it was, and what they acted on, no
//! metric says (ADR 0133).

use std::sync::Arc;

use async_trait::async_trait;
use kernel::{AccessRequest, Actor, AppError, Author, Authorizer, Decider, Decision};
use opentelemetry::{
    KeyValue, global,
    metrics::{Counter, Meter},
};

/// An [`Authorizer`] that counts each request denied, once: the
/// `access.denials` metric. Never who asked, nor about what resource.
pub struct CountedAuthorizer {
    inner: Arc<dyn Authorizer>,
    denials: Counter<u64>,
}

impl CountedAuthorizer {
    pub fn new(inner: Arc<dyn Authorizer>) -> Self {
        Self::with_meter(inner, &global::meter(env!("CARGO_CRATE_NAME")))
    }

    fn with_meter(inner: Arc<dyn Authorizer>, meter: &Meter) -> Self {
        Self {
            inner,
            denials: meter
                .u64_counter("access.denials")
                .with_unit("{denial}")
                .with_description(
                    "Requests that no policy allowed, or that one denied, by action and kind of \
                     caller: anonymous, user or service_account.",
                )
                .build(),
        }
    }
}

#[async_trait]
impl Authorizer for CountedAuthorizer {
    async fn decide(&self, actor: &Actor, request: &AccessRequest) -> Result<Decision, AppError> {
        self.inner.decide(actor, request).await
    }

    async fn first_denied<'a>(
        &self,
        actor: &Actor,
        requests: &'a [AccessRequest],
    ) -> Result<Option<(&'a AccessRequest, Decision)>, AppError> {
        self.inner.first_denied(actor, requests).await
    }

    async fn decider_for<'a>(
        &'a self,
        actor: &'a Actor,
    ) -> Result<Box<dyn Decider + 'a>, AppError> {
        self.inner.decider_for(actor).await
    }

    fn record_denial(&self, actor: &Actor, request: &AccessRequest) {
        self.inner.record_denial(actor, request);
        // A token that has expired makes its caller anonymous, so every
        // client is denied now and then: the kind of caller keeps those
        // apart from the denials of callers who are known.
        self.denials.add(
            1,
            &[
                KeyValue::new("access.action", request.action().name()),
                KeyValue::new("access.caller", Author::of(actor).kind()),
            ],
        );
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::BTreeMap,
        sync::atomic::{AtomicUsize, Ordering},
    };

    use access_application::PolicyAuthorizer;
    use access_domain::{
        CallerPolicies, Layers, Policy, PolicyDocument, PolicyName, PolicySource, RoleName,
    };
    use kernel::{Action, SystemClock, TenantId, testing::FakeAuthorizer};
    use opentelemetry::metrics::MeterProvider as _;
    use opentelemetry_sdk::metrics::{
        InMemoryMetricExporter, SdkMeterProvider,
        data::{AggregatedMetrics, MetricData},
    };
    use uuid::Uuid;

    use super::*;

    const GET_ORDER: Action = Action::new("orders:GetOrder");
    const CANCEL_ORDER: Action = Action::new("orders:CancelOrder");
    const DELETE_USER: Action = Action::new("users:DeleteUser");

    /// Counts what `inner` denies, apart from the process's own metrics.
    struct Counted {
        authorizer: CountedAuthorizer,
        exporter: InMemoryMetricExporter,
        provider: SdkMeterProvider,
    }

    impl Counted {
        fn over(inner: impl Authorizer + 'static) -> Self {
            let exporter = InMemoryMetricExporter::default();
            let provider = SdkMeterProvider::builder()
                .with_periodic_exporter(exporter.clone())
                .build();
            Self {
                authorizer: CountedAuthorizer::with_meter(Arc::new(inner), &provider.meter("test")),
                exporter,
                provider,
            }
        }

        /// How many denials there have been, by all the attributes that
        /// each is counted with.
        fn denials(&self) -> BTreeMap<String, u64> {
            self.exporter.reset();
            self.provider.force_flush().unwrap();
            let mut denials = BTreeMap::new();
            for resource in self.exporter.get_finished_metrics().unwrap() {
                for metric in resource.scope_metrics().flat_map(|scope| scope.metrics()) {
                    assert_eq!(metric.name(), "access.denials");
                    assert_eq!(metric.unit(), "{denial}");
                    let AggregatedMetrics::U64(MetricData::Sum(sum)) = metric.data() else {
                        panic!("not a counter: {metric:?}");
                    };
                    for point in sum.data_points() {
                        let mut attributes: Vec<_> = point
                            .attributes()
                            .map(|kv| format!("{}={}", kv.key, kv.value))
                            .collect();
                        attributes.sort();
                        denials.insert(attributes.join(" "), point.value());
                    }
                }
            }
            denials
        }
    }

    /// The error that hides what someone else owns.
    fn not_found() -> AppError {
        AppError::not_found("orders.not_found", "order not found")
    }

    /// Allows everyone to read orders, and nothing else.
    fn readers() -> FakeAuthorizer {
        FakeAuthorizer::allowing(|_, request| request.action() == GET_ORDER)
    }

    #[tokio::test]
    async fn denials_are_counted_by_action_and_kind_of_caller_and_by_nothing_else() {
        let counted = Counted::over(readers());
        let authorizer = &counted.authorizer;
        let (ada, bob) = (Actor::user(Uuid::now_v7()), Actor::user(Uuid::now_v7()));
        let robot = Actor::service_account(Uuid::now_v7());
        let order =
            |action: Action| action.on(format!("urn:bento::orders:order/{}", Uuid::now_v7()));

        for caller in [&ada, &bob, &robot, &Actor::anonymous(), &Actor::system()] {
            authorizer
                .authorize(caller, &order(GET_ORDER))
                .await
                .unwrap();
        }
        assert_eq!(counted.denials(), BTreeMap::new(), "each was allowed");
        for caller in [&ada, &bob, &robot, &Actor::anonymous()] {
            let denied = authorizer.authorize(caller, &order(CANCEL_ORDER)).await;
            assert!(denied.is_err());
        }
        let denied = authorizer.authorize(&ada, &order(DELETE_USER)).await;
        assert!(denied.is_err());

        assert_eq!(
            counted.denials(),
            [
                (
                    "access.action=orders:CancelOrder access.caller=anonymous",
                    1
                ),
                (
                    "access.action=orders:CancelOrder access.caller=service_account",
                    1
                ),
                ("access.action=orders:CancelOrder access.caller=user", 2),
                ("access.action=users:DeleteUser access.caller=user", 1),
            ]
            .map(|(attributes, denials)| (attributes.to_owned(), denials))
            .into()
        );
    }

    #[tokio::test]
    async fn a_denial_counts_once_whatever_the_caller_is_told() {
        let ada = Actor::user(Uuid::now_v7());
        let [read, cancel, delete] = [GET_ORDER, CANCEL_ORDER, DELETE_USER]
            .map(|action| action.on("urn:bento::orders:order/1"));
        let once: BTreeMap<_, _> = [(
            "access.action=orders:CancelOrder access.caller=user".to_owned(),
            1,
        )]
        .into();

        let page = Counted::over(readers());
        let refused = page
            .authorizer
            .authorize_each(&ada, &[read.clone(), cancel.clone(), delete.clone()])
            .await;
        assert_eq!(refused.unwrap_err().code(), "authorization.denied");
        assert_eq!(page.denials(), once, "the first of a page's");

        let list = Counted::over(readers());
        let refused = list.authorizer.authorize_first(&ada, &cancel).await;
        assert_eq!(refused.unwrap_err().code(), "authorization.denied");
        assert_eq!(list.denials(), once, "a list");

        let list = Counted::over(readers());
        let allowed = list.authorizer.authorize_first(&ada, &read).await;
        let refused = allowed
            .unwrap()
            .authorize_each(&[read.clone(), cancel.clone(), delete.clone()])
            .await;
        assert_eq!(refused.unwrap_err().code(), "authorization.denied");
        assert_eq!(list.denials(), once, "the first of its page's");

        let hidden = Counted::over(readers());
        let refused = hidden
            .authorizer
            .authorize_or_hide(&ada, &cancel, not_found())
            .await;
        assert_eq!(refused.unwrap_err().code(), "orders.not_found");
        assert_eq!(hidden.denials(), once, "a 404");

        for (may_read, code) in [
            (Some(&read), "authorization.denied"),
            (Some(&delete), "orders.not_found"),
            (None, "orders.not_found"),
        ] {
            let change = Counted::over(readers());
            let refused = change
                .authorizer
                .authorize_or_hide_unless_readable(&ada, &cancel, may_read, not_found())
                .await;
            assert_eq!(refused.unwrap_err().code(), code);
            assert_eq!(
                change.denials(),
                once,
                "{may_read:?} asked only what to say"
            );
        }
    }

    /// Gives every caller one policy, with which they may read orders, and
    /// counts how often it is read.
    #[derive(Default)]
    struct Readers {
        reads: AtomicUsize,
    }

    #[async_trait]
    impl PolicySource for Readers {
        async fn policies_for(
            &self,
            _: Option<Uuid>,
            _: &RoleName,
        ) -> Result<CallerPolicies, AppError> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            let document = serde_json::json!({ "Statement": {
                "Effect": "Allow",
                "Action": GET_ORDER.name(),
                "Resource": "*",
            } });
            let reads = Policy::create(
                PolicyName::parse("ReadOrders")?,
                "",
                PolicyDocument::from_value(&document)?,
                kernel::Timestamp::now(),
            )?;
            Ok(CallerPolicies {
                policies: vec![Arc::new(reads)],
                ..CallerPolicies::default()
            })
        }

        async fn policies_in(
            &self,
            _: TenantId,
            _: Uuid,
            _: &RoleName,
        ) -> Result<Layers, AppError> {
            Err(AppError::internal("nobody here is in a tenant"))
        }
    }

    #[tokio::test]
    async fn a_list_reads_its_callers_policies_once_and_each_refusal_counts_once() {
        let source = Arc::new(Readers::default());
        let policies = PolicyAuthorizer::new(source.clone(), Arc::new(SystemClock));
        let counted = Counted::over(policies);
        let ada = Actor::user(Uuid::now_v7());
        let [read, cancel] =
            [GET_ORDER, CANCEL_ORDER].map(|action| action.on("urn:bento::orders:order/*"));

        let first = counted.authorizer.authorize_first(&ada, &read).await;
        let permissions = first.unwrap();
        let page = vec![read.clone(); 40];
        permissions.authorize_each(&page).await.unwrap();

        assert_eq!(source.reads.load(Ordering::SeqCst), 1, "for 41 requests");
        assert_eq!(counted.denials(), BTreeMap::new());

        let refused = permissions.authorize_each(&[read, cancel]).await;

        assert_eq!(refused.unwrap_err().code(), "authorization.denied");
        assert_eq!(source.reads.load(Ordering::SeqCst), 1, "nor for a refusal");
        let denied = "access.action=orders:CancelOrder access.caller=user";
        assert_eq!(counted.denials(), [(denied.to_owned(), 1)].into());
    }

    /// Answers for a whole page at once, as the policies' authorizer does,
    /// and is told of denials, as another decorator would be.
    #[derive(Default)]
    struct AtOnce {
        told: Arc<std::sync::Mutex<Vec<Action>>>,
    }

    #[async_trait]
    impl Authorizer for AtOnce {
        async fn decide(&self, _: &Actor, _: &AccessRequest) -> Result<Decision, AppError> {
            Err(AppError::internal("the policies cannot be read"))
        }

        async fn first_denied<'a>(
            &self,
            _: &Actor,
            requests: &'a [AccessRequest],
        ) -> Result<Option<(&'a AccessRequest, Decision)>, AppError> {
            Ok(requests.last().map(|last| (last, Decision::ExplicitDeny)))
        }

        fn record_denial(&self, _: &Actor, request: &AccessRequest) {
            self.told.lock().unwrap().push(request.action());
        }
    }

    #[tokio::test]
    async fn it_answers_as_the_authorizer_it_counts_and_counts_no_failure() {
        let ada = Actor::user(Uuid::now_v7());
        let [read, cancel] =
            [GET_ORDER, CANCEL_ORDER].map(|action| action.on("urn:bento::orders:order/1"));
        let told = Arc::default();
        let counted = Counted::over(AtOnce {
            told: Arc::clone(&told),
        });

        for decision in [
            counted.authorizer.decide(&ada, &read).await.map(drop),
            counted.authorizer.authorize(&ada, &read).await,
        ] {
            assert_eq!(decision.unwrap_err().code(), "internal");
        }
        assert_eq!(counted.denials(), BTreeMap::new());
        let page = [read, cancel];
        let refused = counted.authorizer.authorize_each(&ada, &page).await;

        let message = refused.unwrap_err().message().to_owned();
        assert!(message.contains("a policy denies it"), "{message}");
        assert_eq!(counted.denials().len(), 1);
        assert_eq!(*told.lock().unwrap(), [CANCEL_ORDER]);
    }
}
