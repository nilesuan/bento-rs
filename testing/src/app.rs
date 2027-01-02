//! A program started in this process: its real modules, workers and router,
//! with no network or port, and its stores in memory, or in Postgres for a
//! test of what it asks of its database.

use std::{
    num::{NonZeroU32, NonZeroUsize},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicUsize, Ordering::SeqCst},
    },
    time::{Duration, Instant},
};

use axum::{
    Router,
    body::Bytes,
    http::{HeaderName, HeaderValue},
};
use files_domain::jobs::SWEEP_UNUSED_CONTENT;
use files_infrastructure::InMemoryBlobStore;
use framework::{
    App, ClientIp, Health, InMemory, Modules, Program, RequestLimits, Scheduler, SetRollout,
    Settings, Sweeper, Swept, Worker,
    files::{BlobKey, BlobStore, Content, FileLimits, Pieces, StoredBlob},
    notifications::{DeliveryError, Email, EmailSender},
};
use identity_domain::{AppDocuments, RevokedTokens};
use identity_infrastructure::{InMemoryAppDocuments, InMemoryRevokedTokens};
use jobs_infrastructure::PgJobQueue;
use kernel::{AppError, Clock, JobKind, NewJob, SystemClock, TimeDelta, Timestamp};
use notifications_domain::jobs::SEND_EMAIL;
use notifications_infrastructure::InMemoryMailbox;
use platform::{
    config::Config,
    crypto::ModuleKeys,
    database::{self, ReadYourWrites},
    hosts::AllowedHost,
    resources::{Opening, Resources},
};
use tokio::sync::watch;
use uuid::Uuid;

/// Where the test app reads the caller's address, as it would behind a
/// proxy: requests sent in-process have no TCP peer.
pub const CLIENT_IP_HEADER: &str = "x-forwarded-for";

/// The largest upload the test app accepts, kept small so that a test can
/// go over it cheaply, but over the limit for other bodies, 64 KiB, which
/// must not apply to uploads.
pub const MAX_UPLOAD_BYTES: usize = 128 * 1024;

/// How many uploads the test app carries at once, and one caller a quarter of
/// them.
pub const MAX_UPLOADS: NonZeroUsize = NonZeroUsize::new(8).expect("it is not 0");

/// How many downloads, in the same way: another number, so that a test fails
/// where one takes the other's place.
pub const MAX_DOWNLOADS: NonZeroUsize = NonZeroUsize::new(4).expect("it is not 0");

/// What a [`TestApp`] is started with. By default, as a deployment that turns
/// GraphQL and every module on, and sets none of the rest: no CORS, no list
/// of hosts, no GraphiQL, no introspection, no OpenAPI document and no limit
/// on requests; and as one without a replica, which keeps no window of
/// read-your-writes.
pub struct Options {
    /// [`Settings::for_tests`]. For a program that leaves a module off, such
    /// as `files`, take the module out with [`Settings::without`].
    pub settings: Settings,
    /// `APP_CORS_ALLOWED_ORIGINS`.
    pub cors_allowed_origins: Vec<HeaderValue>,
    /// `APP_ALLOWED_HOSTS`. The requests that tests send name no host, so
    /// with one here, each has to.
    pub allowed_hosts: Vec<AllowedHost>,
    /// `APP_GRAPHQL`.
    pub graphql: bool,
    /// `APP_GRAPHIQL`.
    pub graphiql: bool,
    /// `APP_GRAPHQL_INTROSPECTION`.
    pub introspection: bool,
    /// `APP_OPENAPI`.
    pub openapi: bool,
    /// `APP_RATE_LIMIT_*`, with the program's own for some of its routes.
    pub request_limits: RequestLimits,
    /// Where callers' windows of read-your-writes are kept, as when a module
    /// reads a replica. The app's stores have none, so a window changes no
    /// answer: ask what is given here which are open.
    pub read_your_writes: Option<ReadYourWrites>,
    /// The list of revoked access tokens, which a test may make fail.
    pub revoked_tokens: Arc<dyn RevokedTokens>,
    /// What the apps that people connect say of themselves.
    pub app_documents: Arc<dyn AppDocuments>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            settings: Settings::for_tests(),
            cors_allowed_origins: Vec::new(),
            allowed_hosts: Vec::new(),
            graphql: true,
            graphiql: false,
            introspection: false,
            openapi: false,
            request_limits: RequestLimits::off(),
            read_your_writes: None,
            revoked_tokens: Arc::new(InMemoryRevokedTokens::default()),
            app_documents: Arc::new(InMemoryAppDocuments::default()),
        }
    }
}

/// A program, driven in-process: [`send_unread`](Self::send_unread) hands
/// each request to its router.
pub struct TestApp {
    pub(crate) router: Router,
    modules: Modules,
    /// What queues the jobs that run on a schedule, as the process keeps it.
    scheduler: tokio::sync::Mutex<Scheduler>,
    /// What the probes answer, as the process keeps it.
    health: Health,
    mail_server: Arc<MailServer>,
    /// Every email delivered so far, oldest first.
    sent: Mutex<Vec<Email>>,
    clock: Arc<TestClock>,
    blobs: CountedBlobs,
}

/// What the modules reach that is neither a store nor the job queue.
struct Outside {
    mail_server: Arc<MailServer>,
    clock: Arc<TestClock>,
    blobs: CountedBlobs,
}

impl Default for Outside {
    fn default() -> Self {
        let clock = Arc::new(TestClock::default());
        Self {
            mail_server: Arc::default(),
            blobs: CountedBlobs {
                memory: InMemoryBlobStore::with_clock(clock.clone()),
                read: Arc::default(),
            },
            clock,
        }
    }
}

/// Where the app's emails go: a mailbox, but while a test has the mail
/// server refuse them ([`TestApp::refuse_emails`]).
#[derive(Default)]
struct MailServer {
    mailbox: InMemoryMailbox,
    refusal: Mutex<Option<Refusal>>,
}

/// Makes a [`DeliveryError`] of a mail server's reply:
/// `DeliveryError::temporary`, `DeliveryError::permanent`, or a function
/// that makes a `DeliveryError::sender_refused`.
type Refusal = fn(String) -> DeliveryError;

#[async_trait::async_trait]
impl EmailSender for MailServer {
    async fn send(&self, email: &Email, deadline: Instant) -> Result<(), DeliveryError> {
        let refusal = *self.refusal.lock().unwrap_or_else(PoisonError::into_inner);
        match refusal {
            // As a mail server's reply does, it repeats the address.
            Some(refusal) => Err(refusal(format!("no mail for {} now", email.to().as_str()))),
            None => self.mailbox.send(email, deadline).await,
        }
    }
}

/// Where the app's files go: memory, which takes each content at the app's
/// time, and it counts what is read of them ([`TestApp::file_bytes_read`]).
#[derive(Clone)]
struct CountedBlobs {
    memory: InMemoryBlobStore,
    read: Arc<AtomicUsize>,
}

#[async_trait::async_trait]
impl BlobStore for CountedBlobs {
    async fn put(&self, key: &BlobKey, content: Content) -> Result<(), AppError> {
        self.memory.put(key, content).await
    }

    async fn get(&self, key: &BlobKey) -> Result<Option<Content>, AppError> {
        let content = self.memory.get(key).await?;
        let read = self.read.clone();
        Ok(content.map(|content| Content::new(content.size(), Counted { content, read })))
    }

    async fn delete(&self, key: &BlobKey) -> Result<(), AppError> {
        self.memory.delete(key).await
    }

    async fn list(&self, after: Option<&BlobKey>, limit: u32) -> Result<Vec<StoredBlob>, AppError> {
        self.memory.list(after, limit).await
    }
}

struct Counted {
    content: Content,
    read: Arc<AtomicUsize>,
}

#[async_trait::async_trait]
impl Pieces for Counted {
    async fn next(&mut self) -> Result<Option<Bytes>, AppError> {
        let piece = self.content.next().await?;
        self.read
            .fetch_add(piece.as_ref().map_or(0, Bytes::len), SeqCst);
        Ok(piece)
    }
}

/// The app's clock: the real time, moved forward as far as a test asks
/// ([`TestApp::advance`]).
#[derive(Debug, Default)]
struct TestClock(Mutex<TimeDelta>);

impl Clock for TestClock {
    fn now(&self) -> Timestamp {
        SystemClock.now() + *self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The modules of `program`, for what is made from them without a request.
pub(crate) async fn modules(program: &Program) -> Modules {
    let modules = program.in_memory(InMemory::default()).await;
    modules.expect("the modules start")
}

impl TestApp {
    /// `program`, started with the [`Options`] of a deployment that sets
    /// none.
    pub async fn of(program: &Program) -> Self {
        Self::with(program, Options::default()).await
    }

    /// `program`, started with `options`. Its requests time out after their
    /// `settings.request_timeout`, as the erasure of a deleted user's data
    /// expects.
    pub async fn with(program: &Program, options: Options) -> Self {
        let outside = Outside::default();
        let modules = program
            .in_memory(InMemory {
                settings: options.settings.clone(),
                email: outside.mail_server.clone(),
                blobs: Arc::new(outside.blobs.clone()),
                clock: outside.clock.clone(),
                revoked_tokens: options.revoked_tokens.clone(),
                app_documents: options.app_documents.clone(),
            })
            .await
            .expect("the modules start");
        Self::serving(modules, outside, options).await
    }

    /// `program`, with its modules' stores, and its job queue, in the
    /// Postgres database at `url`, whose tables it makes first: what each
    /// request asks of it is what it asks of a deployment's
    /// ([`queries`](crate::queries)). The emails and the files' contents stay
    /// in memory. Of `options`, it ignores the list of revoked tokens and
    /// what apps say of themselves, which it has as a server would.
    pub async fn on_postgres(program: &Program, url: &str, options: Options) -> Self {
        let outside = Outside::default();
        let config = Config::from_lookup("tests", &program.module_names(), |name| match name {
            "DATABASE_URL" => Some(url.to_owned()),
            // For one test, which sends its requests one by one.
            "DATABASE_MAX_CONNECTIONS" => Some("4".to_owned()),
            _ => None,
        })
        .expect("a valid configuration");
        // It runs the migrations next.
        let migrates = true;
        let resources = Resources::connect(&config, migrates, Opening::OnFirstUse)
            .await
            .expect("the database");
        for (module, migrator) in program.migrations() {
            let module = resources.module(module).expect("a module");
            database::migrate(module.database.writer().pool(), &[migrator])
                .await
                .expect("the module's tables");
        }
        let jobs = resources.module("jobs").expect("a module").database;
        let keys = ModuleKeys::start(
            "jobs",
            jobs.clone(),
            jobs_infrastructure::ENCRYPTED,
            &options.settings.encryption,
        );
        let queue = PgJobQueue::new(jobs, keys.await.expect("the module's key"));
        let modules = program
            .postgres(
                &resources,
                outside.mail_server.clone(),
                Some(Arc::new(outside.blobs.clone())),
                Arc::new(queue),
                &options.settings,
                outside.clock.clone(),
            )
            .await
            .expect("the modules start");
        Self::serving(modules, outside, options).await
    }

    /// The app, which answers with `modules`.
    async fn serving(modules: Modules, outside: Outside, options: Options) -> Self {
        let health = Health::default();
        let router = App {
            modules: modules.clone(),
            health: health.clone(),
            request_timeout: options.settings.request_timeout,
            client_ip: ClientIp::Header(HeaderName::from_static(CLIENT_IP_HEADER)),
            files: modules.files.is_some().then_some(FileLimits {
                max_bytes: MAX_UPLOAD_BYTES,
                max_uploads: MAX_UPLOADS,
                max_downloads: MAX_DOWNLOADS,
            }),
            cors_allowed_origins: options.cors_allowed_origins,
            allowed_hosts: options.allowed_hosts,
            graphql: options.graphql,
            graphiql: options.graphiql,
            introspection: options.introspection,
            openapi: options.openapi,
            request_limits: options.request_limits,
            read_your_writes: options.read_your_writes,
        }
        .router();
        // As the workers do when a server starts: each schedule begins now.
        let mut scheduler = Scheduler::new(&modules);
        scheduler.look().await;
        let Outside {
            mail_server,
            clock,
            blobs,
        } = outside;
        Self {
            router,
            modules,
            scheduler: scheduler.into(),
            health,
            mail_server,
            sent: Mutex::default(),
            clock,
            blobs,
        }
    }

    /// The modules, to do what a request that is still running would, past
    /// the checks it made when it began.
    pub fn modules(&self) -> &Modules {
        &self.modules
    }

    /// Begins to stop, as `serve` does on SIGTERM, for as long as the test
    /// runs: `APP_SHUTDOWN_DELAY_SECS` is the time between this and when the
    /// server stops accepting connections.
    pub fn begin_stopping(&self) {
        self.health.stop();
    }

    /// Turns `feature` on for everyone, as the `set-rollout` command does.
    /// It applies from the next request. Every feature is off until then.
    pub async fn turn_on(&self, feature: &str) {
        let command = [feature, r#"{"everyone": true}"#].map(str::to_owned);
        SetRollout::from_args("bento", command)
            .expect("a call that it knows")
            .run(&self.modules.features, Duration::from_secs(30))
            .await
            .expect("the feature is turned on");
    }

    /// Moves the app's clock `by` further into the future, as time passing
    /// would: jobs that wait until then are due. Access tokens issued
    /// before may expire: sign in again.
    pub fn advance(&self, by: TimeDelta) {
        *self.clock.0.lock().unwrap_or_else(PoisonError::into_inner) += by;
    }

    /// The time on the app's clock, as far as [`advance`](Self::advance)
    /// moved it.
    pub fn now(&self) -> Timestamp {
        self.clock.now()
    }

    /// How many files' contents are stored.
    pub fn file_contents(&self) -> usize {
        self.blobs.memory.len()
    }

    /// Stores `content` under `key`, with no file record that names it, as
    /// an upload that failed may leave it.
    pub async fn store_content(&self, key: &str, content: &[u8]) {
        let key = BlobKey::parse(key).expect("a key");
        let content = Content::from(content.to_vec());
        self.blobs.memory.put(&key, content).await.expect("stored");
    }

    /// How many bytes of files' contents have been read, all in all.
    pub fn file_bytes_read(&self) -> usize {
        self.blobs.read.load(SeqCst)
    }

    /// Deletes what is kept past its retention period, as the server's
    /// sweeper does every hour, and returns what it deleted.
    pub async fn sweep(&self) -> Swept {
        let (_running, shutdown) = watch::channel(false);
        Sweeper::new(&self.modules).sweep(&shutdown).await
    }

    /// Queues a job for each email that no job has sent though it was due a
    /// while ago, as the server's sweeper does every minute, and returns how
    /// many there were.
    pub async fn requeue_emails(&self) -> u32 {
        let (_running, shutdown) = watch::channel(false);
        Sweeper::new(&self.modules).requeue_emails(&shutdown).await
    }

    /// Queues the job of each schedule of which a time has come since the
    /// last look, or since the app started, as the server does every second,
    /// and returns the kinds of those jobs. [`run_jobs`](Self::run_jobs) then
    /// runs them. A schedule that a feature turns on queues nothing until the
    /// test has turned that on ([`turn_on`](Self::turn_on)), and
    /// [`advance`](Self::advance) has its times come.
    pub async fn queue_scheduled_jobs(&self) -> Vec<JobKind> {
        self.scheduler.lock().await.look().await
    }

    /// Queues `job` as a module would, and returns its id.
    pub async fn enqueue(&self, job: NewJob) -> Uuid {
        self.modules
            .jobs
            .enqueue_job
            .execute(job, None)
            .await
            .expect("queuing the job")
    }

    /// Runs the jobs that are due, and any that they queue, as the server's
    /// worker does. Returns how many tries ran, leaving out those of emails,
    /// since every user who signs up is sent one, and those of the daily
    /// sweep of unused contents, whose pass each [`sweep`](Self::sweep)
    /// queues for the next 00:00 UTC.
    pub async fn run_jobs(&self) -> usize {
        let worker = Worker::new(
            &self.modules.jobs,
            self.modules.job_handlers.clone(),
            NonZeroU32::new(16).expect("not zero"),
        );
        let mut ran = 0;
        loop {
            // The jobs of emails, which no request waits for.
            self.modules.queue.settled().await;
            let tries = worker.run_due().await;
            if tries.is_empty() {
                return ran;
            }
            ran += tries
                .iter()
                .filter(|kind| ![SEND_EMAIL, SWEEP_UNUSED_CONTENT].contains(kind))
                .count();
        }
    }

    /// Runs the jobs that are due, which send the queued emails, and returns
    /// every email delivered so far.
    pub async fn emails(&self) -> Vec<Email> {
        self.run_jobs().await;
        let mut sent = self.sent.lock().expect("not poisoned");
        sent.extend(self.mail_server.mailbox.take());
        sent.clone()
    }

    /// Has the mail server refuse every email from now on, for good
    /// (`DeliveryError::permanent`), for now (`DeliveryError::temporary`) or
    /// because of who sends it (`DeliveryError::sender_refused`), with a
    /// reply that repeats the address.
    pub fn refuse_emails(&self, refusal: Refusal) {
        self.set_refusal(Some(refusal));
    }

    /// Has the mail server take every email again.
    pub fn accept_emails(&self) {
        self.set_refusal(None);
    }

    fn set_refusal(&self, refusal: Option<Refusal>) {
        *self
            .mail_server
            .refusal
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = refusal;
    }

    /// The token in the last `page` link (`verify-email`, `reset-password`)
    /// emailed to `to`.
    pub async fn emailed_token(&self, to: &str, page: &str) -> String {
        let marker = format!("/{page}#token=");
        self.emails()
            .await
            .iter()
            .rev()
            .filter(|email| email.to().as_str() == to)
            .find_map(|email| {
                let start = email.body().find(&marker)? + marker.len();
                email.body()[start..]
                    .split_whitespace()
                    .next()
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| panic!("no {page} link was emailed to {to}"))
    }
}

#[cfg(test)]
mod tests {
    use async_trait::async_trait;
    use axum::http::{Method, StatusCode};
    use framework::{Bento, Host, Manifest, Module, NoFields, Off, Parts, Service};
    use kernel::{Feature, Job, JobHandler, Schedule, When};
    use utoipa_axum::router::OpenApiRouter;

    use super::*;

    const SERVICE: Service = Service {
        name: "library",
        version: "1.2.3",
        commit: None,
    };

    /// Whether an app started with `options` serves GraphQL, and files.
    async fn served(options: Options) -> [bool; 2] {
        let app = TestApp::with(&Bento::new(SERVICE).build(), options).await;
        let mut served = [true; 2];
        for (path, served) in ["/graphql", "/api/v1/files"].iter().zip(&mut served) {
            let answer = app.send(Method::POST, path, None, None).await;
            let unknown = answer.body["code"] == "request.unknown_route";
            assert_eq!(unknown, answer.status == StatusCode::NOT_FOUND);
            *served = !unknown;
        }
        served
    }

    #[tokio::test]
    async fn an_app_has_every_api_and_module_until_a_test_turns_one_off() {
        assert_eq!(served(Options::default()).await, [true, true]);

        let without_graphql = Options {
            graphql: false,
            ..Options::default()
        };
        assert_eq!(served(without_graphql).await, [false, true]);

        for off in [Off::NeverRan, Off::RanBefore] {
            let without_files = Options {
                settings: Settings::for_tests().without("files", off),
                ..Options::default()
            };
            assert_eq!(served(without_files).await, [true, false], "{off:?}");
        }
    }

    const REMINDERS: Feature =
        Feature::new("loans:Reminders", "Remind whoever has a book for too long.").all_or_nothing();
    const REMIND: JobKind = JobKind::new("loans:Remind");
    const COUNT: JobKind = JobKind::new("loans:Count");

    /// A module with something to do each morning, and something each hour.
    struct Loans;

    impl Module for Loans {
        type Query = NoFields;
        type Mutation = NoFields;

        fn manifest(&self) -> Manifest {
            const SCHEDULES: &[Schedule] = &[
                Schedule::behind(REMINDERS, REMIND, When::daily_at(6, 30)),
                Schedule::always(COUNT, When::every_minutes(60)),
            ];
            Manifest::new("loans")
                .features(&[REMINDERS])
                .jobs(&[REMIND, COUNT])
                .schedules(SCHEDULES)
        }

        async fn build(&self, _: Host) -> anyhow::Result<Parts<NoFields, NoFields>> {
            let parts = Parts::new(OpenApiRouter::new(), NoFields(), NoFields());
            let handlers = [REMIND, COUNT].map(|kind| (kind, Arc::new(Loans) as _));
            Ok(parts.job_handlers(handlers))
        }
    }

    #[async_trait]
    impl JobHandler for Loans {
        async fn handle(&self, _: &Job) -> Result<(), AppError> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn an_app_runs_what_is_on_a_schedule_as_its_times_come() {
        let app = TestApp::of(&Bento::new(SERVICE).module(Loans).build()).await;
        let day = TimeDelta::days(1);
        app.advance(day);
        assert_eq!(app.queue_scheduled_jobs().await, [COUNT]);
        assert_eq!(app.run_jobs().await, 1);

        app.turn_on("loans:Reminders").await;
        app.advance(day);

        assert_eq!(app.queue_scheduled_jobs().await, [REMIND, COUNT]);
        assert!(app.queue_scheduled_jobs().await.is_empty());
        assert_eq!(app.run_jobs().await, 2);
    }
}
