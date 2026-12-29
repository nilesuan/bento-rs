//! The binary sends its telemetry where the standard OpenTelemetry
//! variables say, configured as a deployment would be: here, to a fake
//! OTLP collector that keeps what it receives.

// These are tests: a panic in one, or in a helper of one, fails that
// test, as it should (ADR 0063).
#![allow(clippy::indexing_slicing, clippy::panic, clippy::string_slice)]

use std::{
    collections::BTreeSet,
    io::{BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

use uuid::Uuid;

#[path = "support/database.rs"]
mod database;
#[path = "support/http.rs"]
mod http;

use database::Database;
use http::{free_port, get};

// The tests are in a module named after the integration whose service
// they need, which CI selects them by (xtask/src/integrations.rs).
mod binary {
    use super::*;

    /// An export the collector received.
    #[derive(Debug, Clone)]
    struct Export {
        path: String,
        content_type: String,
        api_key: String,
        body: Vec<u8>,
    }

    /// Answers every OTLP/HTTP request with a 200, and keeps it.
    struct Collector {
        addr: SocketAddr,
        exports: Arc<Mutex<Vec<Export>>>,
    }

    impl Collector {
        fn start() -> Self {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("a free port");
            let addr = listener.local_addr().expect("a bound address");
            let exports = Arc::new(Mutex::new(Vec::new()));
            let kept = exports.clone();
            thread::spawn(move || {
                for stream in listener.incoming().flatten() {
                    let kept = kept.clone();
                    thread::spawn(move || serve(stream, &kept));
                }
            });
            Self { addr, exports }
        }

        fn exports(&self) -> Vec<Export> {
            self.exports.lock().expect("not poisoned").clone()
        }
    }

    /// Reads requests from one connection, which the exporters keep alive.
    fn serve(stream: TcpStream, exports: &Mutex<Vec<Export>>) {
        let mut reader = BufReader::new(stream.try_clone().expect("a second handle"));
        let mut stream = stream;
        loop {
            let mut request_line = String::new();
            if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
                return;
            }
            let path = request_line
                .split_whitespace()
                .nth(1)
                .unwrap_or_default()
                .to_owned();
            let (mut length, mut content_type, mut api_key) = (0, String::new(), String::new());
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).expect("a header");
                let line = line.trim_end();
                if line.is_empty() {
                    break;
                }
                let (name, value) = line.split_once(':').expect("a header's name and value");
                let value = value.trim().to_owned();
                match name.to_ascii_lowercase().as_str() {
                    "content-length" => length = value.parse().expect("a length"),
                    "content-type" => content_type = value,
                    "x-api-key" => api_key = value,
                    _ => {}
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).expect("the body");
            exports.lock().expect("not poisoned").push(Export {
                path,
                content_type,
                api_key,
                body,
            });
            stream
                .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n")
                .expect("the answer");
        }
    }

    /// The server, stopped when the test ends.
    struct Server(Child);

    impl Drop for Server {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn contains(haystack: &[u8], needle: &str) -> bool {
        after(haystack, needle).is_some()
    }

    /// What follows `needle` in `haystack`.
    fn after<'a>(haystack: &'a [u8], needle: &str) -> Option<&'a [u8]> {
        let start = haystack
            .windows(needle.len())
            .position(|window| window == needle.as_bytes())?;
        Some(&haystack[start + needle.len()..])
    }

    /// The text that an export's resource gives the attribute `key`. In
    /// protobuf, its value follows its key: field 2, a message whose field 1
    /// is the text, each after its length, which one byte holds here.
    fn resource_text(body: &[u8], key: &str) -> Option<String> {
        let [0x12, _, 0x0a, length, rest @ ..] = after(body, key)? else {
            return None;
        };
        String::from_utf8(rest.get(..usize::from(*length))?.to_vec()).ok()
    }

    /// Runs `bento <command>`, which exports to `collector`.
    fn start(command: &str, port: u16, database: &Database, collector: &Collector) -> Server {
        let files = std::env::temp_dir().join(format!("bento-telemetry-test-{port}"));

        // Only these variables, and no .env: the working directory has none.
        Server(
            Command::new(env!("CARGO_BIN_EXE_bento"))
                .arg(command)
                .env_clear()
                .current_dir(std::env::temp_dir())
                .envs([
                    ("DATABASE_URL", database.url.as_str()),
                    ("APP_HOST", "127.0.0.1"),
                    ("APP_PORT", &port.to_string()),
                    ("APP_GRAPHQL", "true"),
                    ("FILES_ENABLED", "true"),
                    ("AUTH_JWT_SECRET", "telemetry-test-only-0123456789abcdef"),
                    ("APP_ENCRYPTION_KEY", "telemetry-root-key-0123456789abcdef"),
                    ("MAIL_TRANSPORT", "log"),
                    ("FILES_LOCAL_DIR", files.to_str().expect("a path in UTF-8")),
                    ("RUST_LOG", "info"),
                    (
                        "OTEL_EXPORTER_OTLP_ENDPOINT",
                        &format!("http://{}", collector.addr),
                    ),
                    ("OTEL_EXPORTER_OTLP_HEADERS", "x-api-key=k3y"),
                    ("OTEL_SERVICE_NAME", "telemetry-test"),
                    ("OTEL_RESOURCE_ATTRIBUTES", "service.namespace=shop"),
                    // Send soon, rather than every few seconds.
                    ("OTEL_BSP_SCHEDULE_DELAY", "100"),
                    ("OTEL_BLRP_SCHEDULE_DELAY", "100"),
                    ("OTEL_METRIC_EXPORT_INTERVAL", "200"),
                ])
                .stdout(Stdio::null())
                .spawn()
                .expect("the binary starts"),
        )
    }

    /// Waits for metrics that say what waits, and how full the pool of
    /// `database` is, by its variable and never by anything of its URL.
    fn wait_for_gauges(collector: &Collector, database: &Database) {
        let names = [
            "jobs.due.count",
            "jobs.due.longest_wait",
            "jobs.dead.count",
            "notifications.pending.count",
            "notifications.pending.longest_wait",
            "db.client.connection.count",
            "db.client.connection.limit",
            "DATABASE_URL",
        ];
        let deadline = Instant::now() + Duration::from_secs(60);
        let export = loop {
            let exports = collector.exports();
            let complete = exports.iter().find(|export| {
                export.path == "/v1/metrics"
                    && names.iter().all(|name| contains(&export.body, name))
            });
            if let Some(export) = complete {
                break export.clone();
            }
            assert!(Instant::now() < deadline, "{names:?} never came together");
            thread::sleep(Duration::from_millis(100));
        };

        let (_, name) = database.url.rsplit_once('/').expect("a database's name");
        assert!(!contains(&export.body, name));
        // The pools come first, so they are read before the gauges, which
        // take connections of theirs.
        let rest = after(&export.body, "db.client.connection.limit").expect("it is there");
        assert!(contains(rest, "jobs.due.count"));
    }

    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn the_binary_exports_traces_metrics_and_logs_over_otlp() {
        let database = Database::create(
            "telemetry",
            &std::env::var("DATABASE_URL").expect("DATABASE_URL is set"),
        );
        let collector = Collector::start();
        let port = free_port();
        let _server = start("serve", port, &database, &collector);

        let deadline = Instant::now() + Duration::from_secs(60);
        while get(port, "/health/live", deadline) != Some(200) {
            assert!(Instant::now() < deadline, "the server never answered");
            thread::sleep(Duration::from_millis(100));
        }
        assert_eq!(get(port, "/health/ready", deadline), Some(200));

        let mut missing = vec!["/v1/traces", "/v1/metrics", "/v1/logs"];
        while !missing.is_empty() {
            assert!(
                Instant::now() < deadline,
                "nothing reached {missing:?}; got {:?}",
                collector
                    .exports()
                    .iter()
                    .map(|export| &export.path)
                    .collect::<Vec<_>>()
            );
            thread::sleep(Duration::from_millis(100));
            let exports = collector.exports();
            missing.retain(|path| !exports.iter().any(|export| export.path == *path));
        }

        let exports = collector.exports();
        for export in &exports {
            assert_eq!(export.content_type, "application/x-protobuf", "{export:?}");
            assert_eq!(export.api_key, "k3y", "the headers are sent: {export:?}");
            assert!(
                contains(&export.body, "telemetry-test"),
                "the service is named: {}",
                export.path
            );
            assert_eq!(
                resource_text(&export.body, "service.namespace").as_deref(),
                Some("shop"),
                "the environment's attributes are there: {}",
                export.path
            );
        }
        // The process, which every signal names alike.
        let instances: BTreeSet<_> = exports
            .iter()
            .map(|export| resource_text(&export.body, "service.instance.id"))
            .collect();
        assert_eq!(instances.len(), 1, "{instances:?}");
        let instance = instances.into_iter().flatten().next().expect("an id");
        assert!(Uuid::parse_str(&instance).is_ok(), "{instance}");
        // The request's span, named after its route; it may come in a later
        // batch than the first.
        let deadline = Instant::now() + Duration::from_secs(10);
        while !collector.exports().iter().any(|export| {
            export.path == "/v1/traces" && contains(&export.body, "GET /health/ready")
        }) {
            assert!(Instant::now() < deadline, "the request's span never came");
            thread::sleep(Duration::from_millis(100));
        }
        wait_for_gauges(&collector, &database);
    }

    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn a_process_that_only_runs_jobs_exports_the_gauges_too() {
        let database = Database::create(
            "telemetry_work",
            &std::env::var("DATABASE_URL").expect("DATABASE_URL is set"),
        );
        let collector = Collector::start();
        let _worker = start("work", free_port(), &database, &collector);

        wait_for_gauges(&collector, &database);
    }
}
