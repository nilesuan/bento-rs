//! The binary sends its telemetry where the standard OpenTelemetry
//! variables say, configured as a deployment would be: here, to a fake
//! OTLP collector that keeps what it receives.

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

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

/// A database of the test's own, next to `DATABASE_URL`'s and dropped
/// when the test ends: the server applies its migrations there, not to a
/// database that someone may be using.
struct Database {
    admin: String,
    name: String,
    url: String,
}

impl Database {
    fn create(admin: &str) -> Self {
        let name = format!("bento_telemetry_test_{}", std::process::id());
        let (base, query) = admin.split_once('?').unwrap_or((admin, ""));
        let (server, _) = base
            .rsplit_once('/')
            .expect("a database URL ends in its name");
        let url = match query {
            "" => format!("{server}/{name}"),
            query => format!("{server}/{name}?{query}"),
        };
        let database = Self {
            admin: admin.to_owned(),
            name,
            url,
        };
        database.execute(&format!("DROP DATABASE IF EXISTS {}", database.name));
        database.execute(&format!("CREATE DATABASE {}", database.name));
        database
    }

    fn execute(&self, statement: &str) {
        use sqlx::{Connection, Executor};
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a runtime")
            .block_on(async {
                let mut connection = sqlx::PgConnection::connect(&self.admin).await?;
                // Built from the test's own names, not from input.
                connection
                    .execute(sqlx::AssertSqlSafe(statement.to_owned()))
                    .await?;
                connection.close().await
            })
            .unwrap_or_else(|err| panic!("{statement}: {err}"));
    }
}

impl Drop for Database {
    fn drop(&mut self) {
        self.execute(&format!(
            "DROP DATABASE IF EXISTS {} WITH (FORCE)",
            self.name
        ));
    }
}

fn free_port() -> u16 {
    TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .and_then(|listener| listener.local_addr())
        .expect("a free port")
        .port()
}

/// `GET path` on the server: its status code, or `None` while it does not
/// answer before `deadline`. Reads only the status line, so that a server
/// that keeps the connection open cannot hold the test.
fn get(port: u16, path: &str, deadline: Instant) -> Option<u16> {
    let left = deadline.checked_duration_since(Instant::now())?;
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut stream = TcpStream::connect_timeout(&address, left).ok()?;
    let left = deadline.checked_duration_since(Instant::now())?;
    stream.set_read_timeout(Some(left)).ok()?;
    stream.set_write_timeout(Some(left)).ok()?;
    write!(
        stream,
        "GET {path} HTTP/1.1\r\nhost: localhost\r\nconnection: close\r\n\r\n"
    )
    .ok()?;
    let mut status_line = String::new();
    BufReader::new(stream).read_line(&mut status_line).ok()?;
    status_line.split_whitespace().nth(1)?.parse().ok()
}

fn contains(haystack: &[u8], needle: &str) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle.as_bytes())
}

#[test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
fn the_binary_exports_traces_metrics_and_logs_over_otlp() {
    let database = Database::create(&std::env::var("DATABASE_URL").expect("DATABASE_URL is set"));
    let collector = Collector::start();
    let port = free_port();
    let files = std::env::temp_dir().join(format!("bento-telemetry-test-{port}"));

    // Only these variables, and no .env: the working directory has none.
    let _server = Server(
        Command::new(env!("CARGO_BIN_EXE_bento"))
            .env_clear()
            .current_dir(std::env::temp_dir())
            .envs([
                ("DATABASE_URL", database.url.as_str()),
                ("APP_HOST", "127.0.0.1"),
                ("APP_PORT", &port.to_string()),
                ("AUTH_JWT_SECRET", "telemetry-test-only-0123456789abcdef"),
                ("MAIL_TRANSPORT", "log"),
                ("FILES_LOCAL_DIR", files.to_str().unwrap()),
                ("RUST_LOG", "info"),
                (
                    "OTEL_EXPORTER_OTLP_ENDPOINT",
                    &format!("http://{}", collector.addr),
                ),
                ("OTEL_EXPORTER_OTLP_HEADERS", "x-api-key=k3y"),
                ("OTEL_SERVICE_NAME", "telemetry-test"),
                // Send soon, rather than every few seconds.
                ("OTEL_BSP_SCHEDULE_DELAY", "100"),
                ("OTEL_BLRP_SCHEDULE_DELAY", "100"),
                ("OTEL_METRIC_EXPORT_INTERVAL", "200"),
            ])
            .stdout(Stdio::null())
            .spawn()
            .expect("the binary starts"),
    );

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
    }
    // The request's span, named after its route; it may come in a later
    // batch than the first.
    let deadline = Instant::now() + Duration::from_secs(10);
    while !collector
        .exports()
        .iter()
        .any(|export| export.path == "/v1/traces" && contains(&export.body, "GET /health/ready"))
    {
        assert!(Instant::now() < deadline, "the request's span never came");
        thread::sleep(Duration::from_millis(100));
    }
}
