//! A server on a database of its own, the people who use it, and whoever
//! writes to the database behind its back.

use std::{
    cell::RefCell,
    collections::BTreeMap,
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
pub const PATIENCE: Duration = Duration::from_secs(60);

/// How the commands begin that are there to show an operator whom something
/// is about. What another prints, anyone may keep.
const SHOWS_PEOPLE: [&[&str]; 3] = [
    &["dead-jobs", "show"],
    &["emails", "list"],
    &["users", "find"],
];

/// The types that show all that they hold once Postgres writes them as text:
/// bytes as hexadecimal digits, a transaction's number (`xid`) as decimal
/// ones. An array shows what it holds, and a domain what it is of. Others do
/// not: a `tsvector` keeps the stem of each word, and an `oid` may name a
/// large object, which is in no table.
const SHOWS_ALL: [&str; 17] = [
    "bigint",
    "boolean",
    "bytea",
    "character varying",
    "date",
    "double precision",
    "inet",
    "integer",
    "interval",
    "jsonb",
    "json",
    "numeric",
    "smallint",
    "text",
    "timestamp with time zone",
    "uuid",
    "xid",
];

pub struct World {
    pub database: Database,
    dir: TempDir,
    /// What each process runs with, but for its port.
    env: Vec<(String, String)>,
    server: Option<Server>,
    worker: Option<Worker>,
    /// How many of either have started.
    started: usize,
    /// What the commands have said that ran to their end.
    said: RefCell<String>,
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

/// `bento work`, until it is dropped.
struct Worker(Child);

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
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
            worker: None,
            started: 0,
            said: RefCell::default(),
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
        let mut command = self.command(&["serve"]);
        command.env("APP_PORT", port.to_string());
        let (process, log) = self.keep_running("serve", command);
        let mut server = Server { process, port, log };
        let deadline = Instant::now() + PATIENCE;
        while get(port, "/health/ready", deadline) != Some(200) {
            let ended = server.process.try_wait().expect("its status");
            assert!(
                ended.is_none() && Instant::now() < deadline,
                "it did not start: {}",
                self.logged()
            );
            thread::sleep(Duration::from_millis(20));
        }
        self.server = Some(server);
    }

    pub fn stop(&mut self) {
        if let Some(mut server) = self.server.take() {
            self.end(&mut server.process);
        }
    }

    /// Tells `process` to stop, as a platform does, and waits until it has.
    /// Each job that it had claimed is done by then, or back in the queue.
    /// Killed, it would keep them until their lease runs out, for longer than
    /// a test waits.
    fn end(&self, process: &mut Child) {
        let told = Command::new("kill")
            .args(["-TERM", &process.id().to_string()])
            .status();
        assert!(told.expect("kill runs").success(), "SIGTERM was not sent");
        let deadline = Instant::now() + PATIENCE;
        while process.try_wait().expect("its status").is_none() {
            assert!(
                Instant::now() < deadline,
                "it did not stop: {}",
                self.logged()
            );
            thread::sleep(Duration::from_millis(20));
        }
    }

    /// Runs the jobs in a process of their own, in place of the one that ran:
    /// the server leaves them alone where `APP_RUN_WORKERS` says so.
    pub fn start_worker(&mut self) {
        if let Some(mut worker) = self.worker.take() {
            self.end(&mut worker.0);
        }
        let command = self.command(&["work"]);
        let (process, _) = self.keep_running("work", command);
        self.worker = Some(Worker(process));
    }

    /// Starts `command`, which goes on, and has it write what it logs to the
    /// file that this returns, and what it says on standard error, such as
    /// why it panicked, to another beside it. No two get the same.
    fn keep_running(&mut self, name: &str, mut command: Command) -> (Child, PathBuf) {
        self.started += 1;
        let [log, errors] = ["log", "err.log"].map(|end| {
            let file = format!("{name}-{}.{end}", self.started);
            self.dir.path().join(file)
        });
        let process = command
            .stdout(File::create(&log).expect("a log"))
            .stderr(File::create(errors).expect("a log"))
            .spawn();
        (process.expect("the binary starts"), log)
    }

    /// All that each server and each worker has said, and each command that
    /// has run to its end, but for the answers of those that
    /// [show people](SHOWS_PEOPLE).
    pub fn logged(&self) -> String {
        let files = fs::read_dir(self.dir.path()).expect("the directory");
        let files = files.map(|file| file.expect("a file").path());
        let logs = files.filter(|file| file.extension().is_some_and(|end| end == "log"));
        let logs = logs.map(|log| fs::read_to_string(log).expect("a log"));
        logs.chain([self.said.borrow().clone()]).collect()
    }

    /// Runs a command to its end, with the server's settings.
    pub fn run(&self, args: &[&str]) -> Output {
        let output = self.command(args).output().expect("the binary runs");
        self.keep(args, &output);
        output
    }

    /// Keeps what a command said, for [`logged`](Self::logged).
    fn keep(&self, args: &[&str], output: &Output) {
        let mut said = self.said.borrow_mut();
        said.push_str(&String::from_utf8_lossy(&output.stderr));
        if !SHOWS_PEOPLE.iter().any(|shows| args.starts_with(shows)) {
            said.push_str(&String::from_utf8_lossy(&output.stdout));
        }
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

    /// As [`done`](Self::done), for a command that reads `typed`. All that it
    /// printed and logged.
    pub fn typed(&self, args: &[&str], typed: &str) -> String {
        let mut command = self.command(args);
        let command = command.stdin(Stdio::piped()).stdout(Stdio::piped());
        let mut child = command.stderr(Stdio::piped()).spawn().expect("it starts");
        let mut input = child.stdin.take().expect("its input");
        writeln!(input, "{typed}").expect("it reads");
        drop(input);
        let output = child.wait_with_output().expect("it ends");
        self.keep(args, &output);
        printed(args, &output) + &String::from_utf8_lossy(&output.stderr)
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

    /// In which columns the database holds each of `words`, in any letter
    /// case, as text or as bytes: every column of every table of every schema
    /// that is not Postgres's own. A column of a type that
    /// [does not show](SHOWS_ALL) what it holds fails the test, since a word
    /// in it would not be found.
    pub fn columns_with<'w>(&self, words: &[&'w str]) -> BTreeMap<&'w str, Vec<String>> {
        // Each column with its type, or, of an array or a domain, with the
        // one that it is made of in the end.
        let columns = self.read(
            "WITH RECURSIVE made AS ( \
                 SELECT format('%I.%I|%I', space.nspname, held.relname, kept.attname) AS name, \
                        row_number() OVER (ORDER BY space.nspname, held.relname, kept.attnum), \
                        kept.atttypid AS type \
                 FROM pg_attribute AS kept \
                 JOIN pg_class AS held ON held.oid = kept.attrelid \
                 JOIN pg_namespace AS space ON space.oid = held.relnamespace \
                 WHERE held.relkind IN ('r', 'p', 'm') AND kept.attnum > 0 \
                   AND NOT kept.attisdropped AND left(space.nspname, 3) <> 'pg_' \
                   AND space.nspname <> 'information_schema' \
                 UNION ALL \
                 SELECT name, row_number, CASE typtype WHEN 'd' THEN typbasetype ELSE typelem END \
                 FROM made JOIN pg_type ON oid = type \
                 WHERE typtype = 'd' OR typcategory = 'A' \
             ) \
             SELECT string_agg(name || '|' || format_type(type, NULL), E'\n' ORDER BY row_number) \
             FROM made JOIN pg_type ON oid = type \
             WHERE NOT (typtype = 'd' OR typcategory = 'A')",
        );
        let bytes: Vec<_> = words.iter().map(|word| in_digits(word)).collect();
        let mut found: BTreeMap<_, _> = words.iter().map(|word| (*word, Vec::new())).collect();
        for column in columns.lines() {
            let [table, name, type_] = column.split('|').collect::<Vec<_>>()[..] else {
                panic!("a column: {column}");
            };
            assert!(
                SHOWS_ALL.contains(&type_),
                "{table}.{name} holds {type_}, which may not show all that it holds: look at how \
                 Postgres writes it, and list it in SHOWS_ALL, or look into it here"
            );
            let held = self.read(&format!(
                "SELECT string_agg(word, '|') \
                 FROM unnest(string_to_array('{}', '|'), string_to_array('{}', ' ')) \
                     AS given (word, bytes) \
                 WHERE EXISTS (SELECT 1 FROM {table} WHERE {name}::text ILIKE '%' || word || '%' \
                     OR {name}::text ~* bytes)",
                words.join("|"),
                bytes.join(" ")
            ));
            for (word, columns) in &mut found {
                if held.split('|').any(|held| held == *word) {
                    columns.push(format!("{table}.{name}"));
                }
            }
        }
        found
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

/// A pattern that finds the bytes of `word` where they are written as
/// hexadecimal digits, each of its letters in either case.
fn in_digits(word: &str) -> String {
    let digits = |letter: String| -> String {
        let digits = letter.bytes().map(|byte| format!("{byte:02x}"));
        digits.collect()
    };
    word.chars()
        .map(|c| {
            let (lower, upper) = (c.to_lowercase(), c.to_uppercase());
            let (lower, upper) = (digits(lower.collect()), digits(upper.collect()));
            format!("({lower}|{upper})")
        })
        .collect()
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
