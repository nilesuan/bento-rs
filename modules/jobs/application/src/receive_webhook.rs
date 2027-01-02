use std::sync::Arc;

use jobs_domain::{
    Deliveries, JobsError, Received, WEBHOOK_REFUSED, Webhook, WebhookCatalog, WebhookCounts,
    WebhookDelivery,
    authorization::{RECEIVE_WEBHOOK, incoming_webhook},
};
use kernel::{
    Actor, AppError, Authorizer, Clock, ErrorKind, Feature, FeatureFlags, LOG_EVERY, QuietPeriods,
    webhooks::{Delivery, Headers, IncomingWebhook, Refusal, UNREADABLE},
};

/// Takes a request that another system sends to a webhook which a module
/// declares ([`IncomingWebhook`]), and queues the job that the module gives
/// for it, once for each delivery.
#[derive(Clone)]
pub struct ReceiveWebhook {
    authorizer: Arc<dyn Authorizer>,
    features: Arc<dyn FeatureFlags>,
    webhooks: Arc<WebhookCatalog>,
    deliveries: Arc<dyn Deliveries>,
    counts: Arc<dyn WebhookCounts>,
    clock: Arc<dyn Clock>,
    /// Whoever sends decides how often a request is refused, or cannot be
    /// read, and must not decide how much is logged. Refusals are told apart
    /// by their reasons too: anybody can be refused, and must not hide why
    /// the sender is.
    refused: QuietPeriods<(&'static str, Refusal)>,
    unreadable: QuietPeriods,
}

impl ReceiveWebhook {
    /// `webhooks` holds every webhook that the modules declare, each with its
    /// secrets. `counts` is told what became of each request.
    pub fn new(
        authorizer: Arc<dyn Authorizer>,
        features: Arc<dyn FeatureFlags>,
        webhooks: WebhookCatalog,
        deliveries: Arc<dyn Deliveries>,
        counts: Arc<dyn WebhookCounts>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            authorizer,
            features,
            webhooks: Arc::new(webhooks),
            deliveries,
            counts,
            refused: QuietPeriods::new(clock.clone()),
            unreadable: QuietPeriods::new(clock.clone()),
            clock,
        }
    }

    /// The largest request that the webhook `name` takes, in bytes: what any
    /// route takes, if there is no such webhook.
    pub fn max_body(&self, name: &str) -> usize {
        self.webhooks
            .find(name)
            .map_or(IncomingWebhook::DEFAULT_MAX_BODY, |webhook| {
                webhook.declared().max_body()
            })
    }

    /// Whether the sender of the webhook `name` is answered without a text:
    /// see [`Check`](kernel::webhooks::Check::acts_on_the_answer).
    pub fn answers_without_a_text(&self, name: &str) -> bool {
        self.webhooks
            .find(name)
            .is_some_and(|webhook| webhook.declared().check().acts_on_the_answer())
    }

    /// The webhooks that are on, and take nothing for want of a secret: the
    /// server names them as it starts.
    pub async fn on_without_a_secret(&self) -> Vec<IncomingWebhook> {
        let mut webhooks = Vec::new();
        for webhook in self.webhooks.without_a_secret() {
            if self.features.is_on_for_anyone(webhook.feature()).await {
                webhooks.push(*webhook);
            }
        }
        webhooks
    }

    /// Takes the request with these `headers` to the webhook `name`. `body`
    /// is asked for its text only once the headers are found right, as far as
    /// they can be: a sender with another secret in a header, or a time that
    /// has passed, sends the rest to nobody.
    ///
    /// Fails with `feature.unavailable` where the webhook is off, has no
    /// secret or does not exist, each with the same words; with
    /// `jobs.webhook_refused` where nothing shows that the sender sent it;
    /// and with `jobs.webhook_unreadable` where the module cannot read it.
    /// Nothing is queued then. An internal error, as when the queue does not
    /// answer, or nothing can tell whether the webhook is on, asks the sender
    /// to send it again.
    pub async fn execute<B: AsRef<[u8]> + Send>(
        &self,
        actor: &Actor,
        name: &str,
        headers: &Headers<'_>,
        body: impl Future<Output = Result<B, AppError>> + Send,
    ) -> Result<Received, AppError> {
        let Some(webhook) = self.webhooks.find(name) else {
            return Err(Feature::unavailable());
        };
        let received = self.receive(actor, webhook, headers, body).await;
        self.counts
            .count(webhook.declared().name(), outcome(&received));
        received
    }

    async fn receive<B: AsRef<[u8]> + Send>(
        &self,
        actor: &Actor,
        webhook: &Webhook,
        headers: &Headers<'_>,
        body: impl Future<Output = Result<B, AppError>> + Send,
    ) -> Result<Received, AppError> {
        let declared = webhook.declared();
        // `check`, not `require`, which takes it for off where nothing can
        // tell: the sender would get a 404, and not send its news again.
        if webhook.secrets().is_empty() || !self.features.check(actor, declared.feature()).await? {
            return Err(Feature::unavailable());
        }
        let request = RECEIVE_WEBHOOK.on(incoming_webhook(declared.name()));
        self.authorizer.authorize(actor, &request).await?;

        let refused = |refusal| self.refuse(declared, refusal);
        let now = self.clock.now();
        let claim = declared
            .check()
            .claim(headers, webhook.secrets(), now)
            .map_err(refused)?;
        let body = body.await?;
        let name = claim.prove(body.as_ref()).map_err(refused)?;

        let job = declared
            .read(&Delivery::new(headers, body.as_ref()))
            .map_err(|err| self.not_readable(declared, err))?;
        let Some(job) = job else {
            return Ok(Received::Ignored);
        };
        let delivery = WebhookDelivery::new(declared, &name);
        if self.deliveries.queue_once(delivery, job).await? {
            Ok(Received::Accepted)
        } else {
            Ok(Received::Repeated)
        }
    }

    /// The error for a sender who does not show that they are the one, with
    /// the reason in the log alone.
    fn refuse(&self, webhook: &IncomingWebhook, refusal: Refusal) -> AppError {
        if self.refused.is_due((webhook.name(), refusal)) {
            tracing::warn!(
                webhook = webhook.name(),
                reason = %refusal,
                "a webhook's request was refused; those that this webhook refuses for this reason \
                 in the next {}s are not logged",
                LOG_EVERY.num_seconds()
            );
        }
        JobsError::WebhookRefused.into()
    }

    /// The error for a request that the sender signed and the module cannot
    /// read, because of `err`.
    fn not_readable(&self, webhook: &IncomingWebhook, err: AppError) -> AppError {
        if err.kind() == ErrorKind::Internal {
            return err;
        }
        if self.unreadable.is_due(webhook.name()) {
            // The module's own message may quote the request.
            tracing::warn!(
                webhook = webhook.name(),
                code = err.code(),
                "a webhook's sender signed a request that its module cannot read; those of this \
                 webhook in the next {}s are not logged",
                LOG_EVERY.num_seconds()
            );
        }
        if err.code() == UNREADABLE {
            return err;
        }
        let why = format!(
            "the module that takes this webhook refused it: {}",
            err.code()
        );
        JobsError::WebhookUnreadable(why).into()
    }
}

/// What the metric says became of a request.
fn outcome(received: &Result<Received, AppError>) -> &'static str {
    let err = match received {
        Ok(received) => return received.as_str(),
        Err(err) => err,
    };
    match err.kind() {
        ErrorKind::NotFound => "unavailable",
        ErrorKind::Unauthorized if err.code() == WEBHOOK_REFUSED => "refused",
        ErrorKind::Unauthorized | ErrorKind::Forbidden => "denied",
        ErrorKind::TooLarge => "too_large",
        ErrorKind::Validation => "unreadable",
        ErrorKind::Conflict | ErrorKind::TooManyRequests | ErrorKind::Internal => "failed",
    }
}

#[cfg(test)]
mod tests {
    use std::{
        error::Error as _,
        sync::{
            Mutex,
            atomic::{AtomicBool, Ordering},
        },
    };

    use async_trait::async_trait;
    use kernel::{
        FixedClock, NewJob, TimeDelta, Timestamp,
        testing::{FakeAuthorizer, FakeFeatures, webhook_headers},
        webhooks::{Check, Secret},
    };
    use uuid::Uuid;

    use super::*;
    use crate::{
        EnqueueOnce,
        testing::{DELETE_CONTENT, Jobs, Log, at, internal},
    };

    const PARCEL_NEWS: Feature = Feature::new("orders:ParcelNews", "Hears from the carrier.");
    const WEBHOOK: IncomingWebhook = IncomingWebhook::new(PARCEL_NEWS, Check::Slack, parcel_news)
        .with_max_body(IncomingWebhook::MOST_MAX_BODY);
    const NAME: &str = WEBHOOK.name();

    /// `delivered` queues a job for its parcel, and `scanned` none. The rest
    /// is what a module may do with what it cannot read.
    fn parcel_news(delivery: &Delivery<'_>) -> Result<Option<NewJob>, AppError> {
        let (event, parcel): (&str, &str) = delivery.json()?;
        match event {
            "delivered" => NewJob::new(DELETE_CONTENT, &parcel).map(Some),
            "scanned" => Ok(None),
            "down" => Err(internal("the module is at fault")),
            other => Err(AppError::conflict(
                "orders.no_such_event",
                format!("no such event: {other}"),
            )),
        }
    }

    /// The delivery of parcel 7.
    const DELIVERED: &str = r#"["delivered","parcel-7"]"#;

    /// A secret made anew, so that none is in the code.
    fn random() -> String {
        Uuid::now_v7().simple().to_string()
    }

    #[derive(Default)]
    struct Counts(Mutex<Vec<(&'static str, &'static str)>>);

    impl WebhookCounts for Counts {
        fn count(&self, webhook: &'static str, outcome: &'static str) {
            self.0.lock().unwrap().push((webhook, outcome));
        }
    }

    /// Queues at once, as `framework` does in a task of its own.
    struct Direct(EnqueueOnce);

    #[async_trait]
    impl Deliveries for Direct {
        async fn queue_once(
            &self,
            delivery: WebhookDelivery,
            job: NewJob,
        ) -> Result<bool, AppError> {
            self.0.execute(&delivery, job, None).await
        }
    }

    struct Down;

    #[async_trait]
    impl Deliveries for Down {
        async fn queue_once(&self, _: WebhookDelivery, _: NewJob) -> Result<bool, AppError> {
            Err(internal("the queue does not answer"))
        }
    }

    /// The webhook of `orders`, with the secret of its sender.
    struct Harness {
        jobs: Jobs,
        features: Arc<FakeFeatures>,
        counts: Arc<Counts>,
        secret: String,
        /// Those in the settings: the sender's, unless a test says otherwise.
        set: Vec<Secret>,
        deliveries: Option<Arc<dyn Deliveries>>,
    }

    /// How a request differs from what its sender signs at 0.
    struct Sent<'t> {
        to: &'t str,
        body: &'t str,
        /// Instead of what the sender signs.
        text: Option<&'t str>,
        at: Timestamp,
    }

    impl Default for Sent<'_> {
        fn default() -> Self {
            Self {
                to: NAME,
                body: DELIVERED,
                text: None,
                at: at(0),
            }
        }
    }

    impl Harness {
        fn new() -> Self {
            Self::with(
                FakeAuthorizer::allow_all(),
                FakeFeatures::on(&[WEBHOOK.feature()]),
            )
        }

        fn with(authorizer: FakeAuthorizer, features: FakeFeatures) -> Self {
            let secret = random();
            Self {
                jobs: Jobs::with(authorizer),
                features: Arc::new(features),
                counts: Arc::default(),
                set: vec![Check::Slack.secret(&secret).unwrap()],
                secret,
                deliveries: None,
            }
        }

        fn use_case(&self, now: Timestamp) -> ReceiveWebhook {
            let direct = || Arc::new(Direct(self.jobs.at(now).enqueue_once)) as _;
            let webhook = Webhook::new(WEBHOOK, self.set.clone());
            ReceiveWebhook::new(
                self.jobs.authorizer.clone(),
                self.features.clone(),
                WebhookCatalog::new([webhook]).unwrap(),
                self.deliveries.clone().unwrap_or_else(direct),
                self.counts.clone(),
                Arc::new(FixedClock(now)),
            )
        }

        /// What `use_case` says to `sent`, and whether it asked for the text.
        async fn send_to(
            &self,
            use_case: &ReceiveWebhook,
            sent: &Sent<'_>,
        ) -> (Result<Received, AppError>, bool) {
            let headers = webhook_headers(&Check::Slack, &self.secret, "", sent.at, sent.body);
            let headers = headers
                .iter()
                .map(|(name, value)| (*name, value.as_bytes()));
            let headers = Headers::new(headers);
            let asked = AtomicBool::new(false);
            let body = async {
                asked.store(true, Ordering::Relaxed);
                Ok(sent.text.unwrap_or(sent.body))
            };
            let actor = Actor::anonymous();
            let received = use_case.execute(&actor, sent.to, &headers, body).await;
            (received, asked.into_inner())
        }

        /// The same at 0.
        async fn send(&self, sent: Sent<'_>) -> (Result<Received, AppError>, bool) {
            self.send_to(&self.use_case(at(0)), &sent).await
        }

        /// What the jobs that were queued carry.
        async fn queued(&self) -> Vec<String> {
            let claims = self.jobs.at(at(0)).claim_jobs.execute(10).await.unwrap();
            let payload = |job: kernel::Job| job.payload::<String>().unwrap();
            claims.iter().map(|claim| payload(claim.job())).collect()
        }

        fn counted(&self) -> Vec<(&'static str, &'static str)> {
            self.counts.0.lock().unwrap().clone()
        }
    }

    fn says(body: &str) -> Sent<'_> {
        Sent {
            body,
            ..Sent::default()
        }
    }

    #[tokio::test]
    async fn what_the_sender_signed_queues_the_job_that_the_module_gives_for_it_once() {
        let here = Harness::new();

        let (first, _) = here.send(Sent::default()).await;
        let (again, _) = here.send(Sent::default()).await;
        let (another, _) = here.send(says(r#"["delivered","parcel-8"]"#)).await;

        assert_eq!(first.unwrap(), Received::Accepted);
        assert_eq!(again.unwrap(), Received::Repeated);
        assert_eq!(another.unwrap(), Received::Accepted);
        assert_eq!(here.queued().await, ["parcel-7", "parcel-8"]);
        let counted = [(NAME, "accepted"), (NAME, "repeated"), (NAME, "accepted")];
        assert_eq!(here.counted(), counted);
    }

    #[tokio::test]
    async fn news_that_the_module_does_not_need_queues_nothing() {
        let here = Harness::new();

        let (received, _) = here.send(says(r#"["scanned","parcel-7"]"#)).await;

        assert_eq!(received.unwrap(), Received::Ignored);
        assert!(here.queued().await.is_empty());
        assert_eq!(here.counted(), [(NAME, "ignored")]);
    }

    /// Whoever asks cannot tell one from the other.
    #[tokio::test]
    async fn a_webhook_that_is_off_has_no_secret_or_does_not_exist_takes_nothing() {
        let off = Harness::with(FakeAuthorizer::allow_all(), FakeFeatures::off());
        let mut without = Harness::new();
        without.set.clear();
        let other = Harness::new();
        for (here, to, counted) in [
            (off, NAME, vec![(NAME, "unavailable")]),
            (without, NAME, vec![(NAME, "unavailable")]),
            // Nothing that a caller made up gets into a metric.
            (other, "orders:Other", vec![]),
        ] {
            let sent = Sent {
                to,
                ..Sent::default()
            };

            let (received, asked) = here.send(sent).await;

            let err = received.unwrap_err();
            let expected = Feature::unavailable();
            assert_eq!(
                (err.kind(), err.code(), err.message()),
                (expected.kind(), "feature.unavailable", expected.message())
            );
            assert!(!asked, "its text is not read");
            assert!(here.queued().await.is_empty());
            assert!(here.jobs.authorizer.asked().is_empty());
            assert_eq!(here.counted(), counted);
        }
    }

    /// A sender that gets a 404 may never send its news again.
    #[tokio::test]
    async fn while_nobody_can_tell_whether_it_is_on_the_sender_is_asked_to_send_again() {
        let mut here = Harness::with(FakeAuthorizer::allow_all(), FakeFeatures::unreadable());

        let (received, asked) = here.send(Sent::default()).await;

        assert_eq!(received.unwrap_err().kind(), ErrorKind::Internal);
        assert!(!asked, "its text is not read");
        assert!(here.queued().await.is_empty());

        here.set.clear();
        let (received, _) = here.send(Sent::default()).await;

        let err = received.unwrap_err();
        assert_eq!(err.code(), "feature.unavailable", "without a secret");
        assert_eq!(here.counted(), [(NAME, "failed"), (NAME, "unavailable")]);
    }

    #[tokio::test]
    async fn a_policy_decides_who_may_send() {
        let denied = Harness::with(
            FakeAuthorizer::deny_all(),
            FakeFeatures::on(&[WEBHOOK.feature()]),
        );

        let (received, asked) = denied.send(Sent::default()).await;

        assert_eq!(received.unwrap_err().code(), "authentication.required");
        assert!(!asked, "its text is not read");
        assert!(denied.queued().await.is_empty());
        assert_eq!(denied.counted(), [(NAME, "denied")]);
        let [question] = &denied.jobs.authorizer.asked()[..] else {
            panic!("one question")
        };
        assert_eq!(question.action(), RECEIVE_WEBHOOK);
        assert_eq!(
            question.resource(),
            "urn:bento::jobs:incoming-webhook/orders:ParcelNews"
        );
    }

    #[tokio::test]
    async fn what_the_sender_did_not_sign_is_refused_and_not_told_why() {
        let here = Harness::new();
        let other_text = Sent {
            text: Some(r#"["delivered","parcel-8"]"#),
            ..Sent::default()
        };
        let late = Sent {
            at: at(-301),
            ..Sent::default()
        };
        for (sent, read) in [(other_text, true), (late, false)] {
            let (received, asked) = here.send(sent).await;

            let err = received.unwrap_err();
            assert_eq!(err.kind(), ErrorKind::Unauthorized);
            assert_eq!(err.code(), "jobs.webhook_refused");
            assert!(err.message().ends_with("the server's log says why"));
            assert_eq!(asked, read, "only what its headers do not tell");
        }
        assert!(here.queued().await.is_empty());
        assert_eq!(here.counted(), [(NAME, "refused"); 2]);
    }

    /// Whoever sends decides how often, and must not decide how much is
    /// logged. Nor does a stranger's request hide why the sender's is refused.
    #[tokio::test]
    async fn each_reason_to_refuse_is_logged_once_in_a_while_and_nothing_of_the_request() {
        let here = Harness::new();
        let use_case = here.use_case(at(0));
        let body = r#"["delivered","ada@example.com"]"#;
        let strangers = Sent {
            text: Some(r#"["delivered","eve@example.com"]"#),
            ..says(body)
        };
        let late = Sent {
            at: at(-301),
            ..says(body)
        };
        let log = Log::start();

        for _ in 0..3 {
            for sent in [&strangers, &late] {
                let (received, _) = here.send_to(&use_case, sent).await;
                assert!(received.is_err());
            }
        }

        let lines = log.lines();
        assert_eq!(lines.len(), 2, "{lines:?}");
        for (line, reason) in lines.iter().zip([
            "no signature is of this request with a secret that is set",
            "signed more than 5 minutes ago",
        ]) {
            for part in [
                "WARN",
                "refuses for this reason in the next 5s are not logged",
                "orders:ParcelNews",
                reason,
            ] {
                assert!(line.contains(part), "{line}");
            }
            assert!(!line.contains("@example.com"), "{line}");
        }
    }

    #[tokio::test]
    async fn what_the_module_cannot_read_is_told_and_logged_without_quoting_it() {
        let here = Harness::new();
        let use_case = here.use_case(at(0));
        let log = Log::start();
        for (body, why) in [
            (
                r#"["delivered",{"to":"ada@example.com"}]"#,
                "the request's JSON cannot be read: a value is missing, or of another type than \
                 expected, at line 1, column 13",
            ),
            (
                r#"["ada@example.com","parcel-7"]"#,
                "the module that takes this webhook refused it: orders.no_such_event",
            ),
        ] {
            let (received, _) = here.send_to(&use_case, &says(body)).await;

            let err = received.unwrap_err();
            assert_eq!(err.kind(), ErrorKind::Validation);
            assert_eq!(err.code(), "jobs.webhook_unreadable");
            assert_eq!(err.message(), why);
            assert!(!format!("{err:?}").contains("ada@"), "{err:?}");
        }

        let [line] = &log.lines()[..] else {
            panic!("one line: {:?}", log.lines())
        };
        assert!(line.contains("a request that its module cannot read"));
        assert!(!line.contains("ada@"), "{line}");
        assert!(here.queued().await.is_empty());
        assert_eq!(here.counted(), [(NAME, "unreadable"); 2]);
    }

    #[tokio::test]
    async fn a_fault_of_the_server_asks_the_sender_to_send_again() {
        let mut here = Harness::new();
        let (received, _) = here.send(says(r#"["down","parcel-7"]"#)).await;
        let err = received.unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Internal);
        let source = err.source().map(ToString::to_string);
        assert_eq!(source.as_deref(), Some("the module is at fault"));

        here.deliveries = Some(Arc::new(Down));
        let (received, _) = here.send(Sent::default()).await;
        assert_eq!(received.unwrap_err().kind(), ErrorKind::Internal);
        assert_eq!(here.counted(), [(NAME, "failed"); 2]);

        here.deliveries = None;
        let (received, _) = here.send(Sent::default()).await;
        assert_eq!(received.unwrap(), Received::Accepted);
    }

    #[tokio::test]
    async fn a_text_that_cannot_be_had_is_the_error_of_whoever_reads_it() {
        let here = Harness::new();
        let headers = webhook_headers(&Check::Slack, &here.secret, "", at(0), DELIVERED);
        let headers = headers
            .iter()
            .map(|(name, value)| (*name, value.as_bytes()));
        let too_large = async { Err::<&str, _>(AppError::too_large("request.too_large", "")) };

        let received = here
            .use_case(at(0))
            .execute(&Actor::anonymous(), NAME, &Headers::new(headers), too_large)
            .await;

        assert_eq!(received.unwrap_err().code(), "request.too_large");
        assert_eq!(here.counted(), [(NAME, "too_large")]);
    }

    /// The new one is added, changed at the sender, and then the old one is
    /// taken away.
    #[tokio::test]
    async fn while_two_secrets_are_set_the_sender_may_have_either() {
        let mut here = Harness::new();
        let new = Check::Slack.secret(&random()).unwrap();
        let old = here.set.clone();
        here.set = vec![new.clone(), old[0].clone()];

        let (received, _) = here.send(Sent::default()).await;
        assert_eq!(received.unwrap(), Received::Accepted);

        here.set = vec![new];
        let (received, _) = here.send(says(r#"["delivered","parcel-8"]"#)).await;
        assert_eq!(received.unwrap_err().code(), "jobs.webhook_refused");
    }

    #[test]
    fn a_webhook_takes_what_it_declares_and_one_that_is_not_there_what_any_route_takes() {
        let use_case = Harness::new().use_case(at(0) + TimeDelta::days(1));

        assert_eq!(use_case.max_body(NAME), 1024 * 1024);
        assert_eq!(use_case.max_body("orders:Other"), 64 * 1024);
    }
}
