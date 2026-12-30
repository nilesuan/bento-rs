//! A server on a database of its own, the people who use it, and whoever
//! writes to the database behind its back.

use std::{
    cell::RefCell,
    fs::{self, File},
    io::{Read as _, Write as _},
    net::{Ipv4Addr, TcpStream},
    path::PathBuf,
    process::{Child, Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

use serde_json::{Value, json};
use sqlx::{AssertSqlSafe, Connection as _, PgConnection};
use tempfile::TempDir;
use tokio::runtime::Runtime;

use crate::{
    database::Database,
    http::{free_port, get},
};

/// What locks the modules' keys, unless a test changes it.
pub const ROOT_KEY: &str = "forged-rows-root-key-0123456789abcdef";

/// How long anything may take that a test waits for.
const PATIENCE: Duration = Duration::from_secs(60);

pub struct World {
    pub database: Database,
    dir: TempDir,
    /// What each process runs with, but for its port.
    env: Vec<(String, String)>,
    server: Option<Server>,
    runtime: Runtime,
    /// The one of whoever writes to the database.
    connection: RefCell<PgConnection>,
}

struct Server {
    process: Child,
    port: u16,
    log: PathBuf,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

/// Somebody with an account, and what signing in gave them.
#[derive(Debug, Clone)]
pub struct Person {
    pub id: String,
    pub email: String,
    pub password: String,
    pub token: String,
    pub refresh_token: String,
}

/// What the server answered.
#[derive(Debug, Clone)]
pub struct Answer {
    pub status: u16,
    pub body: Value,
}

impl Answer {
    /// The text `name` of the body, or an empty one.
    pub fn text(&self, name: &str) -> String {
        self.body[name].as_str().unwrap_or_default().to_owned()
    }

    /// The same, of an answer that has to have this `status`.
    pub fn ok(self, status: u16) -> Self {
        assert_eq!(self.status, status, "{}", self.body);
        self
    }
}

impl World {
    /// A server with `APP_ENCRYPTION` set to `mode`, on a new database that
    /// `test` names. Its emails wait: nothing listens where it sends them.
    pub fn new(test: &str, mode: &str) -> Self {
        let admin = std::env::var("DATABASE_URL").expect("DATABASE_URL is set");
        let database = Database::create(test, &admin);
        let dir = tempfile::tempdir().expect("a directory");
        let files = dir.path().join("files");
        let nowhere = format!("smtp://127.0.0.1:{}", free_port());
        let env = [
            ("DATABASE_URL", database.url.as_str()),
            ("APP_HOST", "127.0.0.1"),
            ("APP_ENCRYPTION", mode),
            ("APP_ENCRYPTION_KEY", ROOT_KEY),
            ("AUTH_JWT_SECRET", "forged-rows-test-only-0123456789abcdef"),
            ("AUTH_LIMIT_SIGN_UP_PER_ADDRESS", "0"),
            ("AUTH_LIMIT_SIGN_IN_PER_ADDRESS", "0"),
            ("AUTH_LIMIT_SIGN_IN_PER_EMAIL", "0"),
            ("AUTH_LIMIT_PASSWORD_RESET_PER_ADDRESS", "0"),
            ("FILES_ENABLED", "true"),
            ("FILES_STORAGE", "local"),
            ("FILES_LOCAL_DIR", files.to_str().expect("a UTF-8 path")),
            ("JOBS_QUEUE", "postgres"),
            ("LOG_FORMAT", "json"),
            ("MAIL_SMTP_URL", nowhere.as_str()),
            ("RUST_LOG", "info"),
        ];
        let env = env.map(|(name, value)| (name.to_owned(), value.to_owned()));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a runtime");
        let connection = runtime.block_on(PgConnection::connect(&database.url));
        let mut world = Self {
            dir,
            env: env.into(),
            server: None,
            runtime,
            connection: RefCell::new(connection.expect("the new database")),
            database,
        };
        world.start();
        world
    }

    /// Sets a variable of each process that starts from now on, or takes it
    /// away.
    pub fn set(&mut self, name: &str, value: Option<&str>) {
        self.env.retain(|(set, _)| set != name);
        let set = value.map(|value| (name.to_owned(), value.to_owned()));
        self.env.extend(set);
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_bento"));
        command
            .args(args)
            .env_clear()
            .envs(self.env.iter().map(|(name, value)| (name, value)))
            .current_dir(self.dir.path());
        command
    }

    /// Starts the server, in place of the one that ran, and waits until it
    /// is ready.
    pub fn start(&mut self) {
        self.stop();
        let port = free_port();
        let log = self.dir.path().join(format!("{port}.log"));
        let process = self
            .command(&["serve"])
            .env("APP_PORT", port.to_string())
            .stdout(File::create(&log).expect("a log"))
            .stderr(Stdio::null())
            .spawn()
            .expect("the binary starts");
        let mut server = Server { process, port, log };
        let deadline = Instant::now() + PATIENCE;
        while get(port, "/health/ready", deadline) != Some(200) {
            let ended = server.process.try_wait().expect("its status");
            assert!(
                ended.is_none() && Instant::now() < deadline,
                "it did not start: {}",
                fs::read_to_string(&server.log).unwrap_or_default()
            );
            thread::sleep(Duration::from_millis(20));
        }
        // It takes no token of a second before it began: another may have
        // revoked it, and kept that in its memory.
        thread::sleep(Duration::from_millis(1100));
        self.server = Some(server);
    }

    pub fn stop(&mut self) {
        self.server = None;
    }

    /// Runs a command to its end, with the server's settings.
    pub fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().expect("the binary runs")
    }

    /// Starts a command, for a test that does something else meanwhile.
    pub fn spawn(&self, args: &[&str]) -> Child {
        let mut command = self.command(args);
        let command = command.stdout(Stdio::piped()).stderr(Stdio::piped());
        command.spawn().expect("the binary starts")
    }

    /// Runs a command that has to end well. What it printed.
    pub fn done(&self, args: &[&str]) -> String {
        printed(args, &self.run(args))
    }

    /// Where to send requests, from any thread.
    pub fn api(&self) -> Api {
        Api {
            port: self.server.as_ref().expect("a server runs").port,
        }
    }

    /// Runs `sql`, as whoever has a login would: one statement or several,
    /// in one transaction.
    pub fn sql(&self, sql: &str) {
        let mut connection = self.connection.borrow_mut();
        let done = sqlx::raw_sql(AssertSqlSafe(sql.to_owned())).execute(&mut *connection);
        let done = self.runtime.block_on(done);
        done.unwrap_or_else(|err| panic!("{sql}: {err}"));
    }

    /// The one text that `sql` selects.
    pub fn read(&self, sql: &str) -> String {
        let mut connection = self.connection.borrow_mut();
        let read = sqlx::query_scalar(AssertSqlSafe(sql.to_owned())).fetch_one(&mut *connection);
        let read: sqlx::Result<Option<String>> = self.runtime.block_on(read);
        read.unwrap_or_else(|err| panic!("{sql}: {err}"))
            .unwrap_or_default()
    }

    /// Waits until `sql` selects `true`.
    pub fn wait_until(&self, sql: &str) {
        let deadline = Instant::now() + PATIENCE;
        while self.read(&format!("SELECT ({sql})::text")) != "true" {
            assert!(Instant::now() < deadline, "it never was: {sql}");
            thread::sleep(Duration::from_millis(20));
        }
    }

    /// Runs `future`, which uses the database from this process.
    pub fn block_on<T>(&self, future: impl Future<Output = T>) -> T {
        self.runtime.block_on(future)
    }

    /// The first errors that the server has logged, each a line, but for
    /// those of `before`, a number that this gave earlier.
    pub fn errors(&self, before: usize) -> Vec<String> {
        let log = &self.server.as_ref().expect("a server runs").log;
        let log = fs::read_to_string(log).expect("its log");
        let errors = log
            .lines()
            .filter(|line| line.contains(r#""level":"ERROR""#));
        errors.skip(before).map(ToOwned::to_owned).collect()
    }

    /// Whether anything in the database holds `text` where whoever reads it
    /// finds it: in which tables.
    pub fn tables_with(&self, text: &str) -> Vec<String> {
        let tables = self.read(
            "SELECT string_agg(format('%I.%I', schemaname, tablename), ' ' ORDER BY 1) \
             FROM pg_tables WHERE schemaname NOT IN ('pg_catalog', 'information_schema')",
        );
        let hex: String = text.bytes().map(|byte| format!("{byte:02x}")).collect();
        let holds = |table: &&str| {
            let found = format!(
                "SELECT EXISTS (SELECT 1 FROM {table} AS stored \
                 WHERE stored::text LIKE '%{text}%' OR stored::text LIKE '%{hex}%')::text"
            );
            self.read(&found) == "true"
        };
        let tables = tables.split(' ').filter(holds);
        tables.map(ToOwned::to_owned).collect()
    }

    /// Signs up each of `names`, and signs each in.
    pub fn people<const N: usize>(&self, names: [&str; N]) -> [Person; N] {
        let api = self.api();
        thread::scope(|scope| {
            names
                .map(|name| scope.spawn(move || api.sign_up(name)))
                .map(|signed_up| signed_up.join().expect("signed up"))
        })
    }

    /// Makes `person` an admin, with the command.
    pub fn grant_admin(&self, person: &Person) {
        self.done(&["grant-role", &person.id, "admin"]);
    }
}

/// What a command printed that has to have ended well.
pub fn printed(args: &[&str], output: &Output) -> String {
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{args:?}: {said}");
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// A server that answers requests.
#[derive(Debug, Clone, Copy)]
pub struct Api {
    port: u16,
}

impl Api {
    /// Sends one request, and reads all of the answer.
    pub fn call(
        self,
        request: &str,
        token: Option<&str>,
        content_type: &str,
        body: &str,
    ) -> Answer {
        let answer = self.exchange(request, token, content_type, body);
        let answer = answer.expect("the server answers");
        let (head, body) = answer.split_once("\r\n\r\n").expect("a head and a body");
        let status = head
            .split(' ')
            .nth(1)
            .and_then(|status| status.parse().ok());
        Answer {
            status: status.expect("a status"),
            body: serde_json::from_str(body).unwrap_or_default(),
        }
    }

    fn exchange(
        self,
        request: &str,
        token: Option<&str>,
        content_type: &str,
        body: &str,
    ) -> std::io::Result<String> {
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, self.port))?;
        stream.set_read_timeout(Some(PATIENCE))?;
        let token = token.map(|token| format!("authorization: Bearer {token}\r\n"));
        write!(
            stream,
            "{request} HTTP/1.1\r\nhost: localhost\r\nconnection: close\r\n\
             content-type: {content_type}\r\ncontent-length: {}\r\n{}\r\n{body}",
            body.len(),
            token.unwrap_or_default()
        )?;
        let mut answer = String::new();
        stream.read_to_string(&mut answer)?;
        Ok(answer)
    }

    pub fn get(self, path: &str, token: &str) -> Answer {
        self.call(&format!("GET /api/v1{path}"), Some(token), "text/plain", "")
    }

    pub fn put(self, path: &str, token: &str, body: &Value) -> Answer {
        let request = format!("PUT /api/v1{path}");
        self.call(&request, Some(token), "application/json", &body.to_string())
    }

    pub fn delete(self, path: &str, token: &str) -> Answer {
        let request = format!("DELETE /api/v1{path}");
        self.call(&request, Some(token), "text/plain", "")
    }

    pub fn post(self, path: &str, token: Option<&str>, body: &Value) -> Answer {
        let request = format!("POST /api/v1{path}");
        self.call(&request, token, "application/json", &body.to_string())
    }

    pub fn sign_up(self, name: &str) -> Person {
        let email = format!("{name}@example.com");
        let password = format!("{name}-correct-horse-battery");
        let account = json!({ "email": email, "name": name, "password": password });
        self.post("/auth/sign-up", None, &account).ok(201);
        let session = self.sign_in(&email, &password).ok(200);
        Person {
            id: session.text("userId"),
            email,
            password,
            token: session.text("accessToken"),
            refresh_token: session.text("refreshToken"),
        }
    }

    pub fn sign_in(self, email: &str, password: &str) -> Answer {
        let account = json!({ "email": email, "password": password });
        self.post("/auth/sign-in", None, &account)
    }

    pub fn refresh(self, refresh_token: &str) -> Answer {
        let body = json!({ "refreshToken": refresh_token });
        self.post("/auth/refresh", None, &body)
    }

    /// What `token` gets of the two things that only an admin may read: the
    /// records of every change, and everybody's address. The first status
    /// that is not 200, or 200.
    pub fn as_admin(self, token: &str) -> u16 {
        let paths = ["/audit/changes", "/users"].iter();
        let mut statuses = paths.map(|path| self.get(path, token).status);
        statuses.find(|status| *status != 200).unwrap_or(200)
    }
}
