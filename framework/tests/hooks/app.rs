//! The program that the tests call: a project's, in memory, with the modules
//! of `library.rs`.

use std::{
    num::{NonZeroU32, NonZeroUsize},
    sync::{Arc, Mutex, PoisonError},
};

use access_application::Principal;
use axum::{
    Router,
    body::Body,
    http::{HeaderMap, HeaderName, Method, Request, StatusCode, header},
};
use files_infrastructure::InMemoryBlobStore;
use framework::{
    App, Bento, ClientIp, Health, InMemory, Modules, Off, OffModules, Program, RequestCounters,
    RequestLimits, Scheduler, Service, Settings, Sweeper, Swept, Worker, files::FileLimits,
};
use http_body_util::BodyExt;
use jobs_infrastructure::PgJobQueue;
use kernel::{Actor, Clock, NewJob, SystemClock, TimeDelta, Timestamp};
use notifications_domain::Email;
use notifications_infrastructure::InMemoryMailbox;
use platform::{
    config::{Config, RequestLimitsConfig},
    crypto::ModuleKeys,
    database,
    environment::Environment,
    resources::{Opening, Resources},
};
use serde_json::{Value, json};
use sqlx::{ConnectOptions as _, PgPool};
use tokio::sync::watch;
use tower::ServiceExt;
use uuid::Uuid;

/// The program, before it is given modules and hooks.
pub fn a_program() -> Bento {
    Bento::new(Service {
        name: "my-library",
        version: "1.2.3",
        commit: None,
    })
}

/// The program, running in this process.
pub struct Running {
    router: Router,
    pub modules: Modules,
    mailbox: InMemoryMailbox,
    clock: Arc<TestClock>,
}

/// The real time, moved forward as far as a test asks.
#[derive(Default)]
struct TestClock(Mutex<TimeDelta>);

impl Clock for TestClock {
    fn now(&self) -> Timestamp {
        SystemClock.now() + *self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub struct Answer {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Value,
}

/// A signed-in user.
pub struct User {
    pub id: Uuid,
    access_token: String,
}

/// Starts `program` with `variables` set. Fails as its commands do.
pub async fn try_start(program: &Program, variables: &[(&str, &str)]) -> anyhow::Result<Running> {
    try_start_without(program, OffModules::default(), variables).await
}

/// As [`try_start`], with these modules off.
pub async fn try_start_without(
    program: &Program,
    off: OffModules,
    variables: &[(&str, &str)],
) -> anyhow::Result<Running> {
    let mailbox = InMemoryMailbox::default();
    let clock = Arc::new(TestClock::default());
    let settings = Settings {
        environment: Environment::of(variables.iter().copied()),
        off,
        ..Settings::for_tests()
    };
    let modules = program
        .in_memory(InMemory {
            settings: settings.clone(),
            email: Arc::new(mailbox.clone()),
            clock: clock.clone(),
            ..InMemory::default()
        })
        .await?;
    serve(program, modules, &settings, mailbox, clock)
}

/// Starts `program` on `pool`'s database, where its jobs wait too, as one of
/// the servers that share it.
pub async fn start_on(
    pool: &PgPool,
    program: &Program,
    variables: &[(&str, &str)],
) -> anyhow::Result<Running> {
    let url = pool.connect_options().to_url_lossy().to_string();
    let config = Config::from_lookup("tests", &program.module_names(), |name| {
        (name == "DATABASE_URL").then(|| url.clone())
    })?;
    let resources = Resources::connect(&config, true, Opening::OnFirstUse).await?;
    let migrations = program.migrations().into_iter();
    let migrators: Vec<_> = migrations.map(|(_, migrator)| migrator).collect();
    database::migrate(pool, &migrators).await?;
    let settings = Settings {
        environment: Environment::of(variables.iter().copied()),
        ..Settings::for_tests()
    };
    let database = resources.module("jobs")?.database;
    let encrypted = jobs_infrastructure::ENCRYPTED;
    let keys = ModuleKeys::start("jobs", database.clone(), encrypted, &settings.encryption);
    let queue = PgJobQueue::new(database, keys.await?);
    let mailbox = InMemoryMailbox::default();
    let clock = Arc::new(TestClock::default());
    let modules = program
        .postgres(
            &resources,
            Arc::new(mailbox.clone()),
            Some(Arc::new(InMemoryBlobStore::default())),
            Arc::new(queue),
            &settings,
            clock.clone(),
        )
        .await?;
    serve(program, modules, &settings, mailbox, clock)
}

fn serve(
    program: &Program,
    modules: Modules,
    settings: &Settings,
    mailbox: InMemoryMailbox,
    clock: Arc<TestClock>,
) -> anyhow::Result<Running> {
    let keys = settings.attempt_keys().expect("the tests' keys").clone();
    let request_limits = RequestLimits::new(
        &RequestLimitsConfig::default(),
        keys,
        RequestCounters::in_memory(),
    )?
    .with_routes(program.route_limits().iter().cloned())?;
    let router = App {
        modules: modules.clone(),
        health: Health::default(),
        request_timeout: settings.request_timeout,
        client_ip: ClientIp::Header(HeaderName::from_static("x-forwarded-for")),
        files: Some(FileLimits {
            max_bytes: 1024,
            max_uploads: NonZeroUsize::MIN,
            max_downloads: NonZeroUsize::MIN,
        }),
        cors_allowed_origins: Vec::new(),
        allowed_hosts: Vec::new(),
        graphql: true,
        graphiql: false,
        introspection: false,
        openapi: true,
        request_limits,
        read_your_writes: None,
    }
    .router();
    Ok(Running {
        router,
        modules,
        mailbox,
        clock,
    })
}

/// Starts `program`, whose modules find none of their settings set.
pub async fn start(program: &Program) -> Running {
    try_start(program, &[]).await.expect("it starts")
}

/// As [`start`], with `module` off.
pub async fn start_without(program: &Program, module: &'static str, off: Off) -> Running {
    let off = OffModules::default().and(module, off);
    let started = try_start_without(program, off, &[]).await;
    started.expect("it starts")
}

impl Running {
    /// Signs `<name>@example.com` up.
    pub async fn sign_up(&self, name: &str) -> User {
        let answer = self
            .send(
                Method::POST,
                "/api/v1/auth/sign-up",
                None,
                Some(json!({
                    "email": format!("{name}@example.com"),
                    "name": name,
                    "password": "correct horse battery staple",
                })),
            )
            .await;
        assert_eq!(answer.status, StatusCode::CREATED, "{}", answer.body);
        let field = |name: &str| answer.body[name].as_str().expect("a string").to_owned();
        User {
            id: field("userId").parse().expect("a UUID"),
            access_token: field("accessToken"),
        }
    }

    /// Signs up an admin.
    pub async fn admin(&self) -> User {
        let admin = self.sign_up("admin").await;
        self.modules
            .access
            .assign_role
            .execute(&Actor::system(), Principal::User(admin.id), "admin")
            .await
            .expect("granting the role");
        admin
    }

    /// Fills the empty database as `seed` does, and returns the addresses
    /// that it prints.
    pub async fn seed(&self) -> String {
        // Made up as it runs: CodeQL takes a literal that reaches the hasher
        // for a password in the code.
        let password = Uuid::now_v7().to_string();
        framework::seed(&self.modules, &password)
            .await
            .expect("it seeds")
    }

    pub async fn borrow_book(&self, user: Option<&User>, title: &str) -> Answer {
        let uri = format!("/api/v1/loans/{title}");
        self.send(Method::POST, &uri, user, None).await
    }

    pub async fn get(&self, uri: &str, user: Option<&User>) -> Answer {
        self.send(Method::GET, uri, user, None).await
    }

    /// The `data` of a GraphQL operation, which has to succeed.
    pub async fn graphql(&self, user: Option<&User>, query: &str) -> Value {
        let answer = self.graphql_answer(user, query).await;
        assert!(answer.get("errors").is_none(), "{answer}");
        answer["data"].clone()
    }

    /// The whole answer to a GraphQL operation, whose `errors` say why it
    /// failed.
    pub async fn graphql_answer(&self, user: Option<&User>, query: &str) -> Value {
        let body = json!({ "query": query });
        let answer = self.send(Method::POST, "/graphql", user, Some(body)).await;
        answer.body
    }

    pub async fn send(
        &self,
        method: Method,
        uri: &str,
        user: Option<&User>,
        body: Option<Value>,
    ) -> Answer {
        let mut request = Request::builder().method(method).uri(uri);
        if let Some(user) = user {
            let bearer = format!("Bearer {}", user.access_token);
            request = request.header(header::AUTHORIZATION, bearer);
        }
        let body = match body {
            Some(body) => {
                request = request.header(header::CONTENT_TYPE, "application/json");
                Body::from(body.to_string())
            }
            None => Body::empty(),
        };
        self.answer(request.body(body).expect("a request")).await
    }

    /// Sends `body` as it is, with `headers`, as another system does.
    pub async fn send_raw(
        &self,
        method: Method,
        uri: &str,
        headers: &[(&'static str, String)],
        body: Body,
    ) -> Answer {
        let mut request = Request::builder().method(method).uri(uri);
        for (name, value) in headers {
            request = request.header(*name, value);
        }
        self.answer(request.body(body).expect("a request")).await
    }

    async fn answer(&self, request: Request<Body>) -> Answer {
        let response = self.router.clone().oneshot(request).await;
        let (parts, body) = response.expect("the router never fails").into_parts();
        let body = body.collect().await.expect("a body").to_bytes();
        Answer {
            status: parts.status,
            headers: parts.headers,
            body: serde_json::from_slice(&body)
                .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&body).into_owned())),
        }
    }

    /// The time on the app's clock.
    pub fn now(&self) -> Timestamp {
        self.clock.now()
    }

    /// Lets `by` pass.
    pub fn advance(&self, by: TimeDelta) {
        *self.clock.0.lock().unwrap_or_else(PoisonError::into_inner) += by;
    }

    /// A scheduler, as one more process that runs the workers has: a test
    /// has it look.
    pub fn scheduler(&self) -> Scheduler {
        Scheduler::new(&self.modules)
    }

    pub async fn enqueue(&self, job: NewJob) {
        let queued = self.modules.jobs.enqueue_job.execute(job, None).await;
        queued.expect("the queue is in memory");
    }

    /// Runs the jobs that are due, and those that they queue, and returns
    /// the emails that they sent.
    pub async fn run_jobs(&self) -> Vec<Email> {
        let worker = Worker::new(
            &self.modules.jobs,
            self.modules.job_handlers.clone(),
            NonZeroU32::new(16).expect("not zero"),
        );
        loop {
            self.modules.queue.settled().await;
            if worker.run_due().await.is_empty() {
                return self.mailbox.take();
            }
        }
    }

    pub async fn sweep(&self) -> Swept {
        let (_running, shutdown) = watch::channel(false);
        Sweeper::new(&self.modules).sweep(&shutdown).await
    }
}
