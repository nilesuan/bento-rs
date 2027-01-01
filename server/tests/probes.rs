//! The binary's probes, as an orchestrator sees them: `serve`, told to
//! stop, answers readiness with 503 while it still serves, for
//! `APP_SHUTDOWN_DELAY_SECS`, then stops; `work` answers the probes on
//! `APP_HEALTH_PORT`, and its readiness fails while it cannot reach the job
//! queue. Past a limit on requests, `serve` still answers the probes, as it
//! does for a host that it refuses; and behind an identity provider it
//! counts requests in its memory, so that they need no cache server.

// These are tests: a panic in one, or in a helper of one, fails that
// test, as it should (ADR 0063).
#![allow(clippy::indexing_slicing, clippy::panic, clippy::string_slice)]
#![cfg(unix)]

#[path = "support/database.rs"]
mod database;
#[path = "support/http.rs"]
mod http;

use std::{
    io::Write as _,
    net::TcpStream,
    path::Path,
    process::{Child, Command, ExitStatus, Stdio},
    thread,
    time::{Duration, Instant},
};

use database::Database;
use http::{free_port, get, send};
use identity_infrastructure::testing::{AUDIENCE, FakeProvider};

// The tests are in a module named after the integration whose service
// they need, which CI selects them by (xtask/src/integrations.rs).
mod binary {
    use super::*;

    /// The binary, killed when the test ends if it still runs.
    struct Bento(Child);

    impl Bento {
        /// Runs `command` against `database`, in `dir`, with only these
        /// variables and `extra`: no `.env` is read, since `dir` has none.
        fn start(command: &str, database: &str, dir: &Path, extra: &[(&str, &str)]) -> Self {
            let files = dir.join("files");
            Self(
                Command::new(env!("CARGO_BIN_EXE_bento"))
                    .arg(command)
                    .env_clear()
                    .current_dir(dir)
                    .envs([
                        ("DATABASE_URL", database),
                        ("APP_HOST", "127.0.0.1"),
                        ("APP_GRAPHQL", "true"),
                        ("FILES_ENABLED", "true"),
                        ("AUTH_JWT_SECRET", "probes-test-only-0123456789abcdef"),
                        ("APP_ENCRYPTION_KEY", "probes-root-key-0123456789abcdef"),
                        ("MAIL_TRANSPORT", "log"),
                        ("FILES_STORAGE", "local"),
                        ("FILES_LOCAL_DIR", files.to_str().expect("a UTF-8 path")),
                        ("JOBS_QUEUE", "postgres"),
                        ("RUST_LOG", "info"),
                    ])
                    .envs(extra.iter().copied())
                    .stdout(Stdio::null())
                    .spawn()
                    .expect("the binary starts"),
            )
        }

        /// SIGTERM, as an orchestrator stops a container.
        fn terminate(&self) {
            let sent = Command::new("kill")
                .args(["-TERM", &self.0.id().to_string()])
                .status()
                .expect("kill runs");
            assert!(sent.success(), "SIGTERM was not sent");
        }

        /// How it exited, waiting until `deadline` at most.
        fn exit(&mut self, deadline: Instant) -> ExitStatus {
            loop {
                if let Some(status) = self.0.try_wait().expect("its status") {
                    return status;
                }
                assert!(Instant::now() < deadline, "it did not exit");
                thread::sleep(Duration::from_millis(20));
            }
        }
    }

    impl Drop for Bento {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    /// Waits until `GET path` answers `status`.
    fn wait_for(port: u16, path: &str, status: u16, deadline: Instant) {
        while get(port, path, deadline) != Some(status) {
            assert!(Instant::now() < deadline, "{path} never answered {status}");
            thread::sleep(Duration::from_millis(50));
        }
    }

    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn serve_answers_readiness_with_503_and_serves_until_the_delay_ends() {
        let database = Database::create(
            "drain",
            &std::env::var("DATABASE_URL").expect("DATABASE_URL is set"),
        );
        let dir = tempfile::tempdir().expect("a directory");
        let port = free_port();
        let delay = Duration::from_secs(2);
        let mut serve = Bento::start(
            "serve",
            &database.url,
            dir.path(),
            &[
                ("APP_PORT", &port.to_string()),
                ("APP_SHUTDOWN_DELAY_SECS", &delay.as_secs().to_string()),
            ],
        );
        let deadline = Instant::now() + Duration::from_secs(60);
        wait_for(port, "/health/ready", 200, deadline);

        // Before the signal, so that the time measured from it holds the whole
        // delay, which may begin before `terminate` returns.
        let told = Instant::now();
        serve.terminate();
        let deadline = told + Duration::from_secs(30);
        wait_for(port, "/health/ready", 503, deadline);

        // Within the delay, every other request is still served, on new
        // connections too. GraphiQL is off, as APP_GRAPHIQL is not set.
        assert_eq!(get(port, "/health/live", deadline), Some(200));
        assert_eq!(get(port, "/graphql", deadline), Some(405));
        assert_eq!(get(port, "/api/v1/users/me", deadline), Some(401));
        assert!(told.elapsed() < delay, "the checks took the whole delay");

        let status = serve.exit(deadline);
        assert!(status.success(), "{status}");
        assert!(
            told.elapsed() >= delay,
            "it stopped {:?} after",
            told.elapsed()
        );
        assert_eq!(get(port, "/health/live", Instant::now() + delay), None);
    }

    /// The limits on requests, as `serve` wires them from its settings
    /// (ADR 0084): with no cache server, counted in memory, by the TCP
    /// peer's address, under keys from `AUTH_JWT_SECRET`.
    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn serve_limits_requests_once_a_limit_is_set_and_never_the_probes() {
        let database = Database::create(
            "request_limits",
            &std::env::var("DATABASE_URL").expect("DATABASE_URL is set"),
        );
        let dir = tempfile::tempdir().expect("a directory");
        let port = free_port();
        let _serve = Bento::start(
            "serve",
            &database.url,
            dir.path(),
            &[
                ("APP_PORT", &port.to_string()),
                ("APP_RATE_LIMIT_PER_ADDRESS", "2"),
            ],
        );
        let deadline = Instant::now() + Duration::from_secs(60);
        wait_for(port, "/health/ready", 200, deadline);

        // Anonymous, from 127.0.0.1: two requests in the minute, then none.
        assert_eq!(get(port, "/api/v1/users/me", deadline), Some(401));
        assert_eq!(get(port, "/api/v1/users/me", deadline), Some(401));
        assert_eq!(get(port, "/api/v1/users/me", deadline), Some(429));
        assert_eq!(get(port, "/api/v1/features/enabled", deadline), Some(429));

        for probe in ["/health/live", "/health/ready"] {
            assert_eq!(get(port, probe, deadline), Some(200), "{probe}");
        }
    }

    /// The hosts that it answers for, as `serve` takes them from its settings
    /// (ADR 0242), and as a client names them on the wire: `get` and `send`
    /// send `host: localhost`. What it refuses counts against no limit.
    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn serve_refuses_other_hosts_once_a_list_is_set_and_never_the_probes() {
        let database = Database::create(
            "allowed_hosts",
            &std::env::var("DATABASE_URL").expect("DATABASE_URL is set"),
        );
        let dir = tempfile::tempdir().expect("a directory");
        let port = free_port();
        let _serve = Bento::start(
            "serve",
            &database.url,
            dir.path(),
            &[
                ("APP_PORT", &port.to_string()),
                ("APP_ALLOWED_HOSTS", "api.example.com, localhost"),
                ("APP_RATE_LIMIT_PER_ADDRESS", "1"),
            ],
        );
        let deadline = Instant::now() + Duration::from_secs(60);
        wait_for(port, "/health/ready", 200, deadline);
        let get_with = |target: &str, headers: &str| {
            send(port, &format!("GET {target}"), headers, "", deadline)
        };

        // A second `Host` line, whichever of the two counts.
        let second = "host: evil.example\r\n";
        for _ in 0..2 {
            let elsewhere = get_with("http://evil.example/api/v1/users/me", "");
            assert_eq!(elsewhere, Some(421));
            assert_eq!(get_with("/api/v1/users/me", second), Some(400));
        }
        // The one request that the limit allows is still to come.
        assert_eq!(get(port, "/api/v1/users/me", deadline), Some(401));
        assert_eq!(get(port, "/api/v1/users/me", deadline), Some(429));

        for probe in ["/health/live", "/health/ready"] {
            let elsewhere = format!("http://10.0.0.7:{port}{probe}");
            assert_eq!(get_with(&elsewhere, ""), Some(200), "{probe}");
            assert_eq!(get_with(probe, second), Some(200), "{probe}");
        }
    }

    /// Instances behind a provider share no secret to count under, so no
    /// cache server could hold a count for two of them, and one that does
    /// not answer fails none of their requests (ADR 0084).
    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn behind_an_identity_provider_serve_counts_requests_while_the_cache_server_is_down() {
        let database = Database::create(
            "request_limits_provider",
            &std::env::var("DATABASE_URL").expect("DATABASE_URL is set"),
        );
        let runtime = tokio::runtime::Runtime::new().expect("a runtime");
        let provider = runtime.block_on(FakeProvider::start());
        let dir = tempfile::tempdir().expect("a directory");
        let port = free_port();
        // A cache server where nothing listens.
        let nowhere = format!("redis://127.0.0.1:{}", free_port());
        let _serve = Bento::start(
            "serve",
            &database.url,
            dir.path(),
            &[
                ("APP_PORT", &port.to_string()),
                ("APP_RATE_LIMIT_PER_ADDRESS", "2"),
                ("AUTH_PROVIDER", "oidc"),
                ("AUTH_OIDC_ISSUER", provider.issuer()),
                ("AUTH_OIDC_AUDIENCE", AUDIENCE),
                ("IDENTITY_CACHE_URL", &nowhere),
            ],
        );
        let deadline = Instant::now() + Duration::from_secs(60);
        wait_for(port, "/health/ready", 200, deadline);

        assert_eq!(get(port, "/api/v1/users/me", deadline), Some(401));
        assert_eq!(get(port, "/api/v1/users/me", deadline), Some(401));
        assert_eq!(get(port, "/api/v1/users/me", deadline), Some(429));
    }

    /// The process ids of the clients' sessions, other than its own, that
    /// Postgres has open to the database at `url`, once `until` holds of
    /// them or `deadline` has passed: an autovacuum worker that visits the
    /// database is no client.
    fn sessions_until(url: &str, until: impl Fn(&[i32]) -> bool, deadline: Instant) -> Vec<i32> {
        let runtime = tokio::runtime::Runtime::new().expect("a runtime");
        runtime.block_on(async {
            use sqlx::Connection as _;
            let mut connection = sqlx::PgConnection::connect(url).await.expect("a session");
            loop {
                let open: Vec<i32> = sqlx::query_scalar(
                    "SELECT pid FROM pg_stat_activity \
                     WHERE datname = current_database() AND pid <> pg_backend_pid() \
                     AND backend_type = 'client backend' \
                     ORDER BY pid",
                )
                .fetch_all(&mut connection)
                .await
                .expect("the sessions");
                if until(&open) || Instant::now() >= deadline {
                    return open;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
    }

    /// Ends every client's session but its own to the database at `url`, as
    /// Postgres does when it restarts, or an administrator does.
    fn end_sessions(url: &str) {
        let runtime = tokio::runtime::Runtime::new().expect("a runtime");
        runtime.block_on(async {
            use sqlx::Connection as _;
            let mut connection = sqlx::PgConnection::connect(url).await.expect("a session");
            sqlx::query(
                "SELECT pg_terminate_backend(pid) FROM pg_stat_activity \
                 WHERE datname = current_database() AND pid <> pg_backend_pid() \
                 AND backend_type = 'client backend'",
            )
            .execute(&mut connection)
            .await
            .expect("the sessions end");
        });
    }

    /// A flood that keeps the cores busy leaves no time to open connections,
    /// so `serve` opens its pool's connections before readiness says yes,
    /// and opens them again soon after they end, before anyone asks for one
    /// (ADR 0136). By default it keeps the whole pool, of 10.
    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn serve_keeps_its_pools_connections_open_from_the_start_and_after_they_end() {
        let database = Database::create(
            "keeps_connections",
            &std::env::var("DATABASE_URL").expect("DATABASE_URL is set"),
        );
        let dir = tempfile::tempdir().expect("a directory");
        let port = free_port();
        let _serve = Bento::start(
            "serve",
            &database.url,
            dir.path(),
            &[
                ("APP_PORT", &port.to_string()),
                ("APP_RUN_WORKERS", "false"),
            ],
        );
        let deadline = Instant::now() + Duration::from_secs(60);
        wait_for(port, "/health/ready", 200, deadline);

        // At once: they were open before readiness said yes. Only a session
        // of the start's checks or migrations may still be ending.
        let first = sessions_until(&database.url, |open| open.len() <= 10, deadline);
        assert_eq!(first.len(), 10, "open as readiness says yes: {first:?}");

        end_sessions(&database.url);
        let ended = Instant::now();
        let again = sessions_until(
            &database.url,
            |open| open.len() >= 10 && !open.iter().any(|pid| first.contains(pid)),
            ended + Duration::from_secs(20),
        );
        assert!(
            again.len() == 10 && !again.iter().any(|pid| first.contains(pid)),
            "open again {:?} after Postgres ended {first:?}: {again:?}",
            ended.elapsed()
        );
    }

    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn work_answers_the_probes_on_its_own_port_and_nothing_else() {
        let database = Database::create(
            "work_probes",
            &std::env::var("DATABASE_URL").expect("DATABASE_URL is set"),
        );
        let dir = tempfile::tempdir().expect("a directory");
        let port = free_port();
        let mut work = Bento::start(
            "work",
            &database.url,
            dir.path(),
            &[("APP_HEALTH_PORT", &port.to_string())],
        );
        let deadline = Instant::now() + Duration::from_secs(60);
        wait_for(port, "/health/ready", 200, deadline);

        assert_eq!(get(port, "/health/live", deadline), Some(200));
        assert_eq!(get(port, "/api/v1/users/me", deadline), Some(404));
        assert_eq!(get(port, "/graphql", deadline), Some(404));

        // Nobody needs a probe's answer once the workers have ended, so half a
        // request holds up nothing, though its client has 30 seconds to send
        // the rest.
        let mut half = TcpStream::connect(("127.0.0.1", port)).expect("connects");
        half.write_all(b"GET /health/live HTTP/1.1\r\n")
            .expect("writes half a request");
        thread::sleep(Duration::from_millis(100));
        work.terminate();
        let status = work.exit(Instant::now() + Duration::from_secs(20));
        assert!(status.success(), "{status}");
    }

    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn work_is_not_ready_while_it_cannot_reach_the_job_queue() {
        let database = Database::create(
            "work_queue",
            &std::env::var("DATABASE_URL").expect("DATABASE_URL is set"),
        );
        let dir = tempfile::tempdir().expect("a directory");
        let port = free_port();
        // An SQS endpoint where nothing listens.
        let nowhere = format!("http://127.0.0.1:{}", free_port());
        let queue = format!("{nowhere}/000000000000/bento-jobs");
        let _work = Bento::start(
            "work",
            &database.url,
            dir.path(),
            &[
                ("APP_HEALTH_PORT", &port.to_string()),
                ("JOBS_QUEUE", "sqs"),
                ("JOBS_SQS_QUEUE_URL", &queue),
                ("AWS_ENDPOINT_URL_SQS", &nowhere),
                ("AWS_REGION", "us-east-1"),
                ("AWS_ACCESS_KEY_ID", "test"),
                ("AWS_SECRET_ACCESS_KEY", "test"),
            ],
        );
        let deadline = Instant::now() + Duration::from_secs(60);
        wait_for(port, "/health/live", 200, deadline);

        // Its databases answer, and the queue does not: readiness fails from
        // its first answer, while the first claim is still trying, and after.
        let checked_until = Instant::now() + Duration::from_secs(3);
        while Instant::now() < checked_until {
            assert_eq!(get(port, "/health/ready", deadline), Some(503));
            thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(get(port, "/health/live", deadline), Some(200));
    }
}
