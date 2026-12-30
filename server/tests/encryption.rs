//! The binary, where it encrypts what must not be readable in its database
//! (ADR 0180). Each command that wires the modules needs the root key, and
//! stops where it is missing, or is not the one that locked the modules'
//! keys, naming the setting and no value; `migrate` and `migrations` need
//! none. A database that an earlier release used comes to encryption through
//! `APP_ENCRYPTION=both` and `keys rotate --all`, and goes back through `off`
//! and the same command, and each start with `both` or `off` says so once.
//! `keys relock` puts another root key in the place of the old one, which each
//! start says is needed for as long as it is, and `keys rotate` leaves a key
//! alone once a newer release has changed the module's tables (ADR 0181).
//! Once the root key is lost, the guide's steps keep what counted readable. And
//! by its steps to start anew with the accounts that are there, nothing that
//! somebody else wrote lets anybody in, or gives them anything.
//! Whatever a query finds that somebody changed the meaning of, `serve` lets
//! nobody in with it (ADR 0182). Whoever can write to the database, and puts
//! the address of an account of their own on somebody else's, is sent no link
//! to that one (ADR 0184). And once an operator has corrected an address while
//! `serve` runs, nothing that its reader had lets them in (ADR 0186).

// These are tests: a panic in one, or in a helper of one, fails that
// test, as it should (ADR 0063).
#![allow(clippy::panic)]
#![cfg(unix)]

#[path = "support/database.rs"]
mod database;
#[path = "support/http.rs"]
mod http;

use std::{
    fs::{self, File},
    io::{Read as _, Write as _},
    net::{Ipv4Addr, TcpStream},
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

use database::Database;
use identity_domain::{ExternalIdentity, TokenHash};
use identity_infrastructure::testing::{AUDIENCE, FakeProvider};
use serde_json::{Value, json};
use sqlx::{AssertSqlSafe, Connection as _, PgConnection};

// The tests are in a module named after the integration whose service
// they need, which CI selects them by (xtask/src/integrations.rs).
mod binary {
    use super::*;

    const ROOT_KEY: &str = "encryption-root-key-0123456789abcdef";
    const ANOTHER: &str = "encryption-another-key-0123456789abcdef";

    /// `grant-role` for a user id that nobody has, and what it says of it
    /// once it has started, with every module wired.
    const GRANT_ROLE: [&str; 3] = [
        "grant-role",
        "01a23e7c-fcbf-77c7-b536-cd57d9f17e3f",
        "admin",
    ];
    const NO_USER: &str = "no user has the id 01a23e7c-fcbf-77c7-b536-cd57d9f17e3f";

    const SERVICE_ACCOUNTS: &str = "/api/v1/service-accounts";

    /// What the server never gave to anybody.
    const MADE_UP: &str = "a-token-that-somebody-made-up";

    /// The binary, run in `dir` with only these variables and `env`, so that
    /// a `.env` above `dir` changes nothing that matters.
    fn run(args: &[&str], database: &Database, dir: &Path, env: &[(&str, &str)]) -> Output {
        command(args, database, dir, env)
            .output()
            .expect("the binary runs")
    }

    /// The command that [`run`] runs.
    fn command(args: &[&str], database: &Database, dir: &Path, env: &[(&str, &str)]) -> Command {
        let files = dir.join("files");
        let mut command = Command::new(env!("CARGO_BIN_EXE_bento"));
        command
            .env_clear()
            .current_dir(dir)
            .envs([
                ("DATABASE_URL", database.url.as_str()),
                ("AUTH_JWT_SECRET", "encryption-test-only-0123456789abcdef"),
                ("MAIL_TRANSPORT", "log"),
                ("FILES_STORAGE", "local"),
                ("FILES_LOCAL_DIR", files.to_str().expect("a UTF-8 path")),
                ("JOBS_QUEUE", "postgres"),
                ("LOG_FORMAT", "json"),
            ])
            .envs(env.iter().copied())
            .args(args);
        command
    }

    /// `serve`, with its workers, killed when the test is done with it.
    struct Server {
        child: Child,
        port: u16,
        log: PathBuf,
    }

    impl Server {
        /// Runs until it takes requests.
        fn start(database: &Database, dir: &Path, env: &[(&str, &str)]) -> Self {
            let (port, log) = (http::free_port(), dir.join("serve.log"));
            let child = command(&["serve"], database, dir, env)
                .envs([("APP_HOST", "127.0.0.1"), ("APP_PORT", &port.to_string())])
                .stdout(File::create(&log).expect("a file for its log"))
                .spawn()
                .expect("the binary starts");
            let server = Self { child, port, log };
            let deadline = Instant::now() + Duration::from_secs(60);
            while http::get(port, "/health/ready", deadline) != Some(200) {
                assert!(Instant::now() < deadline, "{}", server.logged());
                thread::sleep(Duration::from_millis(50));
            }
            server
        }

        /// The status and the JSON of what `POST path` answers, for `body`
        /// with `headers`, each ending in `\r\n`.
        fn post(&self, path: &str, headers: &str, body: &str) -> (u16, Value) {
            self.request("POST", path, headers, body)
        }

        /// The status and the JSON of what `GET path` answers to whoever has
        /// this access token.
        fn get(&self, path: &str, token: &str) -> (u16, Value) {
            let bearer = format!("authorization: Bearer {token}\r\n");
            self.request("GET", path, &bearer, "")
        }

        fn request(&self, method: &str, path: &str, headers: &str, body: &str) -> (u16, Value) {
            let mut stream =
                TcpStream::connect((Ipv4Addr::LOCALHOST, self.port)).expect("a connection");
            let within = Some(Duration::from_secs(60));
            stream.set_read_timeout(within).expect("a time to wait");
            write!(
                stream,
                "{method} {path} HTTP/1.1\r\nhost: localhost\r\nconnection: close\r\n\
                 content-length: {}\r\n{headers}\r\n{body}",
                body.len()
            )
            .expect("the request");
            let mut answer = String::new();
            stream.read_to_string(&mut answer).expect("the answer");
            let (head, body) = answer.split_once("\r\n\r\n").expect("a head");
            let status = head.split_whitespace().nth(1).expect("a status");
            let status = status.parse().expect("a status");
            (status, serde_json::from_str(body).unwrap_or_default())
        }

        /// As [`post`](Self::post), for a body in JSON.
        fn post_json(&self, path: &str, body: &Value) -> (u16, Value) {
            self.post(
                path,
                "content-type: application/json\r\n",
                &body.to_string(),
            )
        }

        fn logged(&self) -> String {
            fs::read_to_string(&self.log).expect("its log")
        }
    }

    impl Drop for Server {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    /// A migrated database of the test's own, and a directory to run in.
    fn migrated(test: &str) -> (Database, tempfile::TempDir) {
        let admin = std::env::var("DATABASE_URL").expect("DATABASE_URL is set");
        let database = Database::create(test, &admin);
        let dir = tempfile::tempdir().expect("a directory");
        // Without the root key: it encrypts nothing.
        let migrate = run(&["migrate"], &database, dir.path(), &[]);
        assert!(migrate.status.success(), "{}", stderr(&migrate));
        (database, dir)
    }

    fn stderr(output: &Output) -> String {
        String::from_utf8_lossy(&output.stderr).into_owned()
    }

    /// Runs `statement`, or fails, and says how many rows it changed or
    /// found. It does not print the statement, which may hold somebody's id.
    fn execute(database: &Database, statement: &str) -> u64 {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a runtime")
            .block_on(async {
                let mut connection = PgConnection::connect(&database.url).await?;
                let statement = AssertSqlSafe(statement);
                let done = sqlx::query(statement).execute(&mut connection).await?;
                connection.close().await?;
                Ok::<_, sqlx::Error>(done.rows_affected())
            })
            .unwrap_or_else(|err| panic!("the statement runs: {err}"))
    }

    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn every_command_but_the_migrations_needs_the_root_key_that_locked_the_keys() {
        let (database, dir) = migrated("root_key");
        let started = |args: &[&str], env: &[(&str, &str)]| {
            let output = run(args, &database, dir.path(), env);
            let said = stderr(&output);
            assert_eq!(output.status.code(), Some(1), "{args:?}: {said}");
            for key in [ROOT_KEY, ANOTHER] {
                assert!(!said.contains(key), "{args:?}: {said}");
            }
            said
        };
        // `serve` and `work` would run on if they started.
        let every: [&[&str]; 3] = [&GRANT_ROLE, &["serve"], &["work"]];

        let listed = run(&["migrations"], &database, dir.path(), &[]);
        assert!(listed.status.success(), "{}", stderr(&listed));
        for args in every {
            let said = started(args, &[]);
            assert!(said.contains("variable APP_ENCRYPTION_KEY"), "{said}");
            assert!(said.contains("openssl rand -base64 48"), "{said}");
        }
        let said = started(&GRANT_ROLE, &[("APP_ENCRYPTION_KEY", ROOT_KEY)]);
        assert!(said.contains(NO_USER), "{said}");
        for args in every {
            let said = started(args, &[("APP_ENCRYPTION_KEY", ANOTHER)]);
            let why = "APP_ENCRYPTION_KEY is not the key that locked version 1 of the \
                       jobs module's key";
            assert!(said.contains(why), "{said}");
        }
        let replaced = [
            ("APP_ENCRYPTION_KEY", ANOTHER),
            ("APP_ENCRYPTION_PREVIOUS_KEYS", ROOT_KEY),
        ];
        let said = started(&GRANT_ROLE, &replaced);
        assert!(said.contains(NO_USER), "{said}");
    }

    /// The release before may still serve from it, and would for longer than
    /// it was meant to beside a changed database.
    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn a_command_without_a_root_key_that_will_do_migrates_nothing() {
        let admin = std::env::var("DATABASE_URL").expect("DATABASE_URL is set");
        let database = Database::create("migrates_nothing", &admin);
        let dir = tempfile::tempdir().expect("a directory");

        for (key, why) in [
            (
                "",
                "missing required environment variable APP_ENCRYPTION_KEY",
            ),
            ("short", "APP_ENCRYPTION_KEY must be at least 32 bytes long"),
        ] {
            let refused = run(
                &GRANT_ROLE,
                &database,
                dir.path(),
                &[("APP_ENCRYPTION_KEY", key)],
            );

            let said = stderr(&refused);
            assert_eq!(refused.status.code(), Some(1), "{said}");
            assert!(said.contains(why), "{said}");
            let schemas = "SELECT 1 FROM pg_namespace WHERE nspname = 'notifications'";
            assert_eq!(execute(&database, schemas), 0, "{key:?}");
        }
    }

    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn a_database_from_before_comes_to_encryption_through_both_and_goes_back() {
        let (database, dir) = migrated("from_before");
        execute(
            &database,
            "INSERT INTO notifications.notifications \
                 (id, channel, recipient, subject, body, status, attempts, created_at, \
                  next_attempt_at) \
             VALUES (gen_random_uuid(), 'email', 'ada@example.com', 'Hello', 'Hi', 'pending', 0, \
                     now(), now())",
        );
        let root_key = ("APP_ENCRYPTION_KEY", ROOT_KEY);
        // What a start with `env` says, and which of the settings it warns of.
        let started = |env: &[(&str, &str)], says: &str, warns: Option<&str>| {
            let output = run(&GRANT_ROLE, &database, dir.path(), env);
            let said = stderr(&output);
            assert_eq!(output.status.code(), Some(1), "{said}");
            assert!(said.contains(says), "{says}: {said}");
            let warnings: Vec<_> = said
                .lines()
                .filter(|line| line.contains(r#""level":"WARN""#))
                .filter(|line| line.contains("APP_ENCRYPTION is"))
                .collect();
            assert_eq!(warnings.len(), usize::from(warns.is_some()), "{said}");
            for (line, value) in warnings.iter().zip(warns) {
                assert!(
                    line.contains(&format!("APP_ENCRYPTION is `{value}`")),
                    "{line}"
                );
            }
        };
        let both = [root_key, ("APP_ENCRYPTION", "both")];
        let refused = "set it to `both`";

        // What `keys rotate --all` prints with `env`.
        let rotated = |env: &[(&str, &str)]| {
            let output = run(&["keys", "rotate", "--all"], &database, dir.path(), env);
            assert!(output.status.success(), "{}", stderr(&output));
            String::from_utf8_lossy(&output.stdout).into_owned()
        };
        let waits_as = |body: &'static str| {
            let sql = format!("SELECT 1 FROM notifications.notifications WHERE {body}");
            assert_eq!(execute(&database, &sql), 1, "{body}");
        };

        started(&[root_key], refused, None);
        started(&both, NO_USER, Some("both"));
        // As long as one is left that was written before.
        started(&[root_key], refused, None);
        let said = rotated(&both);
        assert!(
            said.contains("notifications: rows encrypted or signed anew: 1\n"),
            "{said}"
        );
        waits_as("body = 'Hi' AND key_version = 2 AND encrypted_body IS NOT NULL");
        started(&[root_key], NO_USER, None);
        let said = rotated(&[root_key]);
        assert!(
            said.contains("notifications: rows encrypted or signed anew: 1\n"),
            "{said}"
        );
        waits_as("body = '' AND key_version = 3 AND encrypted_body IS NOT NULL");

        started(&both, NO_USER, Some("both"));
        let off = [("APP_ENCRYPTION", "off")];
        let off_with_the_key = [root_key, off[0]];
        started(&off_with_the_key, NO_USER, Some("off"));
        let needs_it = "APP_ENCRYPTION_KEY is not set, and version 3 of the notifications \
                        module's key";
        started(&off, needs_it, Some("off"));
        let said = rotated(&off_with_the_key);
        assert!(
            said.contains("notifications: rows made readable, or without a signature now: 1\n"),
            "{said}"
        );
        waits_as("body = 'Hi' AND key_version = 0 AND encrypted_body IS NULL");
        started(&off, NO_USER, Some("off"));
    }

    /// Way 11 of #462. Ada is an admin, say, and Eve has an account, and can
    /// write to the database. She puts her own address on Ada's account, and
    /// asks for a new password by it: the link would be to Ada's, and go to
    /// Eve.
    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn an_address_put_on_somebody_elses_account_gets_no_link_to_it() {
        const EVES: &str = "a brand new passphrase";
        const READABLE: &str = "UPDATE users.users SET email = 'eve@example.com', name = 'Eve'";
        const AS_IN_HERS: &str = "UPDATE users.users SET encrypted_email = eve.encrypted_email, \
                                      email_fingerprint = eve.email_fingerprint \
                                  FROM eve";
        let key = ("APP_ENCRYPTION_KEY", ROOT_KEY);
        for (mode, put, links) in [
            // As it was, so that the test shows what it looks for.
            ("off", READABLE, 1),
            ("on", READABLE, 0),
            ("on", AS_IN_HERS, 0),
        ] {
            let (database, dir) = migrated("own_address");
            let env = [
                key,
                ("APP_ENCRYPTION", mode),
                ("APP_REQUEST_TIMEOUT_SECS", "30"),
            ];
            let server = Server::start(&database, dir.path(), &env);
            for (name, password) in [("ada", "correct horse battery staple"), ("eve", EVES)] {
                let body = json!({
                    "name": name,
                    "email": format!("{name}@example.com"),
                    "password": password,
                });
                let (status, answer) = server.post_json("/api/v1/auth/sign-up", &body);
                // Not the whole answer, which has the tokens.
                assert_eq!(status, 201, "{}", answer["code"]);
            }
            for statement in [
                "CREATE TABLE ada AS SELECT id FROM users.users ORDER BY created_at LIMIT 1",
                "CREATE TABLE eve AS SELECT * FROM users.users WHERE id <> (SELECT id FROM ada)",
                // Her own goes first, since one account alone may have it.
                "DELETE FROM users.users WHERE id = (SELECT id FROM eve)",
            ] {
                execute(&database, statement);
            }
            let put = format!("{put} WHERE users.users.id = (SELECT id FROM ada)");
            assert_eq!(execute(&database, &put), 1, "{put}");

            let body = json!({ "email": "eve@example.com", "password": EVES });
            let (status, _) = server.post_json("/api/v1/auth/sign-in", &body);
            assert_eq!(status, 401, "{mode}");
            let body = json!({ "email": "eve@example.com" });
            let (status, _) = server.post_json("/api/v1/auth/request-password-reset", &body);
            assert_eq!(status, 202, "{mode}: which says nothing");
            let deadline = Instant::now() + Duration::from_secs(30);
            let waits = "SELECT 1 FROM jobs.jobs WHERE kind = 'identity:SendPasswordReset'";
            while execute(&database, waits) > 0 {
                assert!(Instant::now() < deadline, "{}", server.logged());
                thread::sleep(Duration::from_millis(50));
            }
            let made = "SELECT 1 FROM identity.one_time_tokens \
                        WHERE purpose = 'reset_password' AND user_id = (SELECT id FROM ada)";
            assert_eq!(execute(&database, made), links, "{mode}: {put}");
        }
    }

    /// Ada mistyped her address as she signed up, and Eve reads the one that
    /// she typed: she has the link to confirm it, and one to set a password,
    /// which she asked for. `serve` runs while an operator corrects it.
    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn an_address_that_an_operator_corrects_leaves_nothing_that_its_reader_had() {
        const LINKS: &str = "SELECT 1 FROM identity.one_time_tokens";
        let kept = Kept::migrated("corrected_address");
        let env = [("APP_ENCRYPTION_KEY", ROOT_KEY)];
        let server = kept.serve(&env);
        let ada = sign_up(&server, "ada");
        let id = ada["userId"].as_str().expect("an id");
        let ask_for_a_link = |email: &str| {
            let body = json!({ "email": email });
            let (status, _) = server.post_json("/api/v1/auth/request-password-reset", &body);
            assert_eq!(status, 202);
            let deadline = Instant::now() + Duration::from_secs(30);
            let waits = "SELECT 1 FROM jobs.jobs WHERE kind = 'identity:SendPasswordReset'";
            while execute(&kept.database, waits) > 0 {
                assert!(Instant::now() < deadline, "{}", server.logged());
                thread::sleep(Duration::from_millis(50));
            }
        };
        ask_for_a_link("ada@example.com");
        assert_eq!(execute(&kept.database, LINKS), 2);

        let mut correct = command(
            &["users", "correct", id, "--email"],
            &kept.database,
            kept.dir.path(),
            &env,
        );
        let mut correct = correct
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .expect("the binary runs");
        let mut typed = correct.stdin.take().expect("its standard input");
        typed.write_all(b"ada@example.org\n").expect("it reads");
        drop(typed);
        assert!(correct.wait().expect("its status").success());

        assert_eq!(execute(&kept.database, LINKS), 0);
        // Without a cache server, nothing tells this one: the access token
        // works until it expires, as the command says, or until its session
        // is to be refreshed.
        let token = ada["accessToken"].as_str().expect("a token");
        assert_eq!(server.get("/api/v1/users/me", token).0, 200);
        let refresh = json!({ "refreshToken": ada["refreshToken"] });
        let (status, _) = server.post_json("/api/v1/auth/refresh", &refresh);
        assert_eq!(status, 401);
        assert_eq!(server.get("/api/v1/users/me", token).0, 401);
        assert_eq!(sign_in(&server, "ada@example.com", "ada"), 401);
        assert_eq!(sign_in(&server, "ada@example.org", "ada"), 200);
        ask_for_a_link("ada@example.com");
        assert_eq!(execute(&kept.database, LINKS), 0, "it is nobody's");
        ask_for_a_link("ada@example.org");
        assert_eq!(execute(&kept.database, LINKS), 1);
    }

    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn another_root_key_takes_the_place_of_the_old_one() {
        let (database, dir) = migrated("another_root_key");
        let old = [("APP_ENCRYPTION_KEY", ROOT_KEY)];
        let both = [
            ("APP_ENCRYPTION_KEY", ANOTHER),
            ("APP_ENCRYPTION_PREVIOUS_KEYS", ROOT_KEY),
        ];
        let new = [("APP_ENCRYPTION_KEY", ANOTHER)];
        // What a start says of the previous root key, by its level.
        let of_the_previous = |env: &[(&str, &str)], level: &str| {
            let said = stderr(&run(&GRANT_ROLE, &database, dir.path(), env));
            assert!(said.contains(NO_USER), "{said}");
            assert!(
                !said.contains(ROOT_KEY) && !said.contains(ANOTHER),
                "{said}"
            );
            let level = format!(r#""level":"{level}""#);
            let lines = said.lines().filter(|line| {
                line.contains("this root key of APP_ENCRYPTION_PREVIOUS_KEYS")
                    && line.contains(&level)
            });
            lines.count()
        };
        let relock = |env: &[(&str, &str)]| {
            let output = run(&["keys", "relock"], &database, dir.path(), env);
            let said = stderr(&output);
            assert!(
                !said.contains(ROOT_KEY) && !said.contains(ANOTHER),
                "{said}"
            );
            (output.status.success(), said)
        };
        let rows = "SELECT 1 FROM notifications.data_keys";

        assert_eq!(of_the_previous(&old, "WARN"), 0);
        assert_eq!(execute(&database, rows), 1);
        assert_eq!(of_the_previous(&both, "WARN"), 1);
        let (done, said) = relock(&new);
        assert!(
            !done && said.contains("Error: keys.versions_unopened"),
            "{said}"
        );
        let (done, said) = relock(&both);
        assert!(done, "{said}");
        assert_eq!(of_the_previous(&both, "WARN"), 0);
        assert_eq!(of_the_previous(&both, "INFO"), 1);
        assert_eq!(of_the_previous(&new, "INFO"), 0);
        assert_eq!(execute(&database, rows), 1, "it is the same version");
    }

    /// The statements that the guide has `psql` run, in its order, from
    /// `begins` up to the next section.
    fn statements_of_the_guide(begins: &str) -> Vec<String> {
        let guide = fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../docs/guides/encrypt-sensitive-data.md"
        ))
        .expect("the guide can be read");
        let (_, steps) = guide.split_once(begins).expect("the guide has the steps");
        let steps = steps.split("\n## ").next().unwrap_or_default();
        let lines = steps.lines().map(str::trim_start);
        let statements: Vec<_> = lines
            .filter_map(|line| line.strip_prefix("-c \""))
            .map(|rest| {
                rest.split_once('"')
                    .expect("a whole statement")
                    .0
                    .to_owned()
            })
            .collect();
        assert!(!statements.is_empty(), "{begins}");
        statements
    }

    /// Where the guide says what to do once the root key is lost, on a
    /// database whose readable values counted.
    const LOST: &str = "- **When the root key is lost**";

    /// Where it says how to start anew with the accounts that are there.
    const ANEW: &str = "\n## 6. Start anew with the accounts that are there\n";

    /// Does what that section says, with `both` in `env` for the one command
    /// that needs it. It leaves nothing that lets anybody in, or gives them
    /// anything, which are the tables that a module signs, nothing that
    /// waits, and nothing that only the lost key opened.
    fn start_anew(kept: &Kept, env: &[(&str, &str)]) {
        let database = &kept.database;
        for statement in statements_of_the_guide(ANEW) {
            execute(database, &statement);
        }
        for left in [
            "information_schema.columns WHERE column_name = 'signature'",
            "information_schema.schemata WHERE schema_name IN ('jobs', 'notifications')",
            "information_schema.tables WHERE table_name = 'data_keys' \
                 AND table_schema NOT IN ('files', 'users')",
            "files.data_keys",
            "files.files WHERE name <> 'lost' OR encrypted_name IS NOT NULL",
            "users.data_keys",
            "users.erasures WHERE ended_at IS NULL",
            "users.users WHERE email NOT LIKE '%@lost.invalid' OR name <> 'Lost' \
                 OR num_nonnulls(encrypted_email, encrypted_name, email_fingerprint) > 0",
        ] {
            let left = format!("SELECT 1 FROM {left}");
            assert_eq!(execute(database, &left), 0, "{left}");
        }
        for kept in ["users.users", "files.files"] {
            let rows = execute(database, &format!("SELECT 1 FROM {kept}"));
            assert_ne!(rows, 0, "{kept} stays");
        }
        kept.done(&["migrate"], &[]);
        kept.done(&["keys", "rotate", "--all"], env);
    }

    /// The headers of a request as whoever this answer signed in.
    fn headers(session: &Value) -> String {
        let token = session["accessToken"].as_str().expect("a token");
        format!("content-type: application/json\r\nauthorization: Bearer {token}\r\n")
    }

    /// What the server answers a program that asks for a token.
    fn ask_as(server: &Server, client: &str, secret: &str) -> (u16, Value) {
        let form = "content-type: application/x-www-form-urlencoded\r\n";
        let client = format!("client_id={client}&client_secret={secret}");
        let body = format!("grant_type=client_credentials&{client}");
        server.post("/api/v1/auth/token", form, &body)
    }

    /// The id of a program that an admin makes.
    fn make_a_program(server: &Server, as_admin: &str) -> String {
        let (status, made) = server.post(SERVICE_ACCOUNTS, as_admin, r#"{"name":"worker"}"#);
        assert_eq!(status, 201, "{:?}", made.get("code"));
        let id = made.get("id").and_then(Value::as_str);
        id.expect("an id").to_owned()
    }

    /// A new client secret, which an admin gives the program.
    fn give_a_secret(server: &Server, as_admin: &str, program: &str) -> String {
        let secrets = format!("{SERVICE_ACCOUNTS}/{program}/secrets");
        let (status, made) = server.post(&secrets, as_admin, "{}");
        assert_eq!(status, 201, "{:?}", made.get("code"));
        let secret = made.get("clientSecret").and_then(Value::as_str);
        secret.expect("a secret").to_owned()
    }

    /// The hash that `secret` is stored as, as Postgres reads bytes.
    fn stored(secret: &str) -> String {
        let hash = TokenHash::of(secret);
        let digits = hash.as_bytes().iter().map(|byte| format!("{byte:02x}"));
        "\\x".to_owned() + &digits.collect::<String>()
    }

    /// What somebody signs up with, and signs in with.
    fn account(name: &str) -> Value {
        let email = format!("{name}@example.com");
        json!({ "name": name, "email": email, "password": format!("the password of {name}") })
    }

    fn sign_up(server: &Server, name: &str) -> Value {
        let (status, person) = server.post_json("/api/v1/auth/sign-up", &account(name));
        assert_eq!(status, 201, "{:?}", person.get("code"));
        person
    }

    /// What it answers whoever signs up as `name`, and uploads a file that is
    /// called after them.
    fn sign_up_and_upload(server: &Server, name: &str) -> Value {
        let person = sign_up(server, name);
        let token = person.get("accessToken").and_then(Value::as_str);
        upload(server, token.expect("a token"), &format!("{name}.txt"));
        person
    }

    /// The id of a file that whoever has the token uploads.
    fn upload(server: &Server, token: &str, name: &str) -> String {
        let headers = format!("content-type: text/plain\r\nauthorization: Bearer {token}\r\n");
        let path = format!("/api/v1/files?name={name}");
        let (status, file) = server.post(&path, &headers, "its content");
        assert_eq!(status, 201, "{:?}", file.get("code"));
        let id = file.get("id").and_then(Value::as_str);
        id.expect("an id").to_owned()
    }

    /// The status of a sign-in with `email` and the password of `name`.
    fn sign_in(server: &Server, email: &str, name: &str) -> u16 {
        let account = json!({ "email": email, "password": format!("the password of {name}") });
        server.post_json("/api/v1/auth/sign-in", &account).0
    }

    /// The database of a test that loses its root key, or has to do without,
    /// and what its commands run with.
    struct Kept {
        database: Database,
        dir: tempfile::TempDir,
    }

    impl Kept {
        fn migrated(test: &str) -> Self {
            let (database, dir) = migrated(test);
            Self { database, dir }
        }

        fn serve(&self, env: &[(&str, &str)]) -> Server {
            Server::start(&self.database, self.dir.path(), env)
        }

        /// What a command that has to succeed prints.
        fn done(&self, args: &[&str], env: &[(&str, &str)]) -> String {
            let output = run(args, &self.database, self.dir.path(), env);
            assert!(output.status.success(), "{args:?}: {}", stderr(&output));
            String::from_utf8_lossy(&output.stdout).into_owned()
        }

        /// The id of whoever `person` is, an admin from now on.
        fn make_an_admin(&self, person: &Value, env: &[(&str, &str)]) -> String {
            let id = person["userId"].as_str().expect("an id");
            self.done(&["grant-role", id, "admin"], env);
            id.to_owned()
        }
    }

    /// The settings of a server that keeps files as well.
    const fn with(key: &'static str, mode: &'static str) -> [(&'static str, &'static str); 3] {
        [
            ("APP_ENCRYPTION_KEY", key),
            ("APP_ENCRYPTION", mode),
            ("FILES_ENABLED", "true"),
        ]
    }

    /// The same, where each email waits, with its job, since nothing listens
    /// at `nowhere`.
    fn with_waiting_emails<'a>(
        key: &'static str,
        mode: &'static str,
        nowhere: &'a str,
    ) -> Vec<(&'a str, &'a str)> {
        let waiting = [("MAIL_TRANSPORT", "smtp"), ("MAIL_SMTP_URL", nowhere)];
        [&with(key, mode)[..], &waiting].concat()
    }

    const NOBODY: &str = "nobody has an admin's power\n";

    /// A client secret that somebody made up, with the dates and the
    /// signature of a program's own.
    fn add_a_secret(database: &Database) {
        let added = format!(
            "INSERT INTO identity.client_secrets \
                 (id, service_account_id, token_hash, created_at, expires_at, \
                  key_version, signature) \
             SELECT gen_random_uuid(), service_account_id, '{}', created_at, expires_at, \
                    key_version, signature \
             FROM identity.client_secrets",
            stored(MADE_UP)
        );
        assert_eq!(execute(database, &added), 1);
    }

    /// A database that was on `on`, where Eve, who can write to it, has put
    /// things of her own beside what is encrypted or signed: an address and
    /// the hash of a password that she knows on the account of the admin Ada, a
    /// secret with the dates of a program's own, a role for herself, an
    /// email, and what a job and the name of a file say. Nothing showed of
    /// it. Then the root key is lost.
    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn a_lost_root_key_lets_nobody_in_by_what_they_put_beside_an_admins_values() {
        let kept = Kept::migrated("lost_root_key_on");
        let database = &kept.database;
        let nowhere = format!("smtp://127.0.0.1:{}", http::free_port());
        let waiting = |mode| with_waiting_emails(ROOT_KEY, mode, &nowhere);
        let server = kept.serve(&waiting("both"));
        let eve = sign_up(&server, "eve");
        drop(server);
        // While `both` leaves it readable: with `on`, the workers empty it.
        let hers = "CREATE TABLE public.eves AS \
                    SELECT password_hash FROM identity.credentials WHERE password_hash <> ''";
        assert_eq!(execute(database, hers), 1);
        let server = kept.serve(&waiting("on"));
        let session = sign_up_and_upload(&server, "ada");
        let ada = kept.make_an_admin(&session, &waiting("on"));
        let worker = make_a_program(&server, &headers(&session));
        let secret = give_a_secret(&server, &headers(&session), &worker);
        // Whose erasure has a last pass, an hour or more after the first,
        // and nothing ends it once the queue is gone.
        let heidi = sign_up(&server, "heidi");
        let path = format!("/api/v1/users/{}", heidi["userId"].as_str().expect("an id"));
        let (status, _) = server.request("DELETE", &path, &headers(&session), "");
        assert_eq!(status, 204);
        // In two statements each, so that no trigger takes the encrypted one.
        for statement in [
            "CREATE TABLE public.kept AS SELECT id, encrypted_email FROM users.users".to_owned(),
            format!(
                "UPDATE users.users SET email = 'eve2@example.com', encrypted_email = '\\x00' \
                 WHERE id = '{ada}'"
            ),
            format!(
                "UPDATE users.users SET encrypted_email = kept.encrypted_email \
                 FROM public.kept WHERE users.id = '{ada}' AND kept.id = users.id"
            ),
            "CREATE TABLE public.hashes AS \
             SELECT user_id, encrypted_password_hash FROM identity.credentials"
                .to_owned(),
            format!(
                "UPDATE identity.credentials SET encrypted_password_hash = '\\x00', \
                     password_hash = (SELECT password_hash FROM public.eves) \
                 WHERE user_id = '{ada}'"
            ),
            format!(
                "UPDATE identity.credentials AS hers \
                 SET encrypted_password_hash = hashes.encrypted_password_hash \
                 FROM public.hashes \
                 WHERE hers.user_id = '{ada}' AND hashes.user_id = hers.user_id"
            ),
            format!(
                "INSERT INTO access.role_assignments (principal_id, role_id, assigned_at) \
                 SELECT '{}', role_id, assigned_at FROM access.role_assignments",
                eve["userId"].as_str().expect("an id")
            ),
            "INSERT INTO notifications.notifications \
                 (id, channel, recipient, subject, body, status, attempts, created_at, \
                  next_attempt_at) \
             VALUES (gen_random_uuid(), 'email', 'ada@example.com', 'Your account', \
                     'Confirm it on Eve''s page.', 'pending', 0, now(), now())"
                .to_owned(),
        ] {
            execute(database, &statement);
        }
        let pending = "SELECT 1 FROM users.erasures WHERE ended_at IS NULL";
        assert_eq!(execute(database, pending), 1);
        add_a_secret(database);
        let answers = |server: &Server| [&secret, MADE_UP].map(|it| ask_as(server, &worker, it).0);
        assert_eq!(answers(&server), [200, 401]);
        drop(server);
        // With no worker that changes them meanwhile.
        for (table, hers) in [
            (
                "notifications.notifications",
                "recipient = 'eve2@example.com', encrypted_recipient = '\\x00', \
                 subject = 'hers', encrypted_subject = '\\x00', \
                 body = 'hers', encrypted_body = '\\x00'",
            ),
            ("jobs.jobs", "payload = '{}', encrypted_payload = '\\x00'"),
            ("files.files", "name = 'hers.txt', encrypted_name = '\\x00'"),
        ] {
            let changed = execute(database, &format!("UPDATE {table} SET {hers}"));
            assert!(changed > 0, "{table} has no row");
        }

        start_anew(&kept, &with(ANOTHER, "both"));

        let on = with(ANOTHER, "on");
        assert_eq!(kept.done(&["admins"], &on), NOBODY);
        let shown = kept.done(&["users", "find", &ada], &on);
        let hers = shown.strip_prefix("email\t");
        let hers = hers.and_then(|hers| hers.strip_suffix("\nname\tLost\n"));
        let hers = hers.expect("an address, and no name");
        assert!(hers.ends_with("@lost.invalid"), "{hers}");
        let server = kept.serve(&on);
        for email in ["eve2@example.com", "ada@example.com", hers] {
            for whose in ["eve", "ada"] {
                let status = sign_in(&server, email, whose);
                assert_eq!(status, 401, "{email} with the password of {whose}");
            }
        }
        // Nobody can tell the program's own secret from hers, nor whose its
        // id is, so an admin makes it an account anew.
        assert_eq!(answers(&server), [401, 401]);
        let session = sign_up(&server, "grace");
        let grace = kept.make_an_admin(&session, &on);
        let admins = kept.done(&["admins"], &on);
        assert_eq!(admins.lines().count(), 1);
        assert!(admins.contains(&grace), "Grace, and nobody else");
        // Ada's file is still hers, though nobody can tell its name.
        let token = session["accessToken"].as_str().expect("a token");
        let (status, files) = server.get(&format!("/api/v1/files?ownerId={ada}"), token);
        assert_eq!(status, 200, "{:?}", files.get("code"));
        assert_eq!(files["items"][0]["name"], "lost");
        let worker = make_a_program(&server, &headers(&session));
        let new = give_a_secret(&server, &headers(&session), &worker);
        assert_eq!(ask_as(&server, &worker, &new).0, 200);
    }

    /// A database on `both`, behind an identity provider, where Mallory, who
    /// can write to it, has linked her own user there to the account of the
    /// admin Ada, written an admin's rules into a policy that everybody has,
    /// and taken out Bob's account, as if his erasure went on, so that he is
    /// refused. All of it counts, and nothing tells it from what the server
    /// wrote.
    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn what_somebody_wrote_where_every_row_counts_is_gone_once_the_accounts_start_anew() {
        const ME: &str = "/api/v1/users/me";
        /// What an admin may list, and nobody else.
        const ROLES: &str = "/api/v1/roles";
        let kept = Kept::migrated("written_on_both");
        let database = &kept.database;
        let runtime = tokio::runtime::Runtime::new().expect("a runtime");
        let provider = runtime.block_on(FakeProvider::start());
        let env = |key, mode| {
            let provider = [
                ("AUTH_PROVIDER", "oidc"),
                ("AUTH_OIDC_ISSUER", provider.issuer()),
                ("AUTH_OIDC_AUDIENCE", AUDIENCE),
            ];
            [&with(key, mode)[..], &provider].concat()
        };
        let account_id = |subject: &str| {
            let [issuer, subject] = [provider.issuer(), subject].map(str::to_owned);
            let identity = ExternalIdentity { issuer, subject };
            identity.account_id().to_string()
        };
        let [ada, bob, mallory] = ["ada", "bob", "mallory"].map(account_id);
        let me = |server: &Server, subject: &str| {
            let (status, me) = server.get(ME, &provider.token(subject));
            assert_eq!(status, 200, "{}", me["code"]);
            me["id"].as_str().expect("an id").to_owned()
        };
        let lists_roles = |server: &Server, subject: &str| {
            let (status, _) = server.get(ROLES, &provider.token(subject));
            status
        };
        // Without a message that prints the ids.
        let each_is_who_they_are = |server: &Server| {
            assert!(me(server, "mallory") == mallory, "Mallory is somebody else");
            assert!(me(server, "ada") == ada, "Ada is somebody else");
            assert!(me(server, "bob") == bob, "Bob is somebody else");
        };
        let both = env(ROOT_KEY, "both");
        let server = kept.serve(&both);
        each_is_who_they_are(&server);
        upload(&server, &provider.token("ada"), "ada.txt");
        kept.done(&["grant-role", &ada, "admin"], &both);
        assert_eq!(lists_roles(&server, "mallory"), 403);

        // As if a later release had written it, so that no start puts it right.
        let rules = "UPDATE access.policies SET built_in_revision = 1000, document = \
                         (SELECT document FROM access.policies \
                          WHERE name = 'AdministratorAccess') \
                     WHERE name = 'AccessSelfService'";
        assert_eq!(execute(database, rules), 1);
        assert_eq!(lists_roles(&server, "mallory"), 200);
        let link = format!(
            "UPDATE identity.external_identities SET user_id = '{ada}' WHERE subject = 'mallory'"
        );
        assert_eq!(execute(database, &link), 1);
        assert!(me(&server, "mallory") == ada, "she is not Ada");
        for statement in [
            format!("DELETE FROM users.users WHERE id = '{bob}'"),
            format!(
                "INSERT INTO users.erasures (user_id, erasure_id, begun_at) \
                 VALUES ('{bob}', gen_random_uuid(), now())"
            ),
        ] {
            assert_eq!(execute(database, &statement), 1);
        }
        assert_ne!(server.get(ME, &provider.token("bob")).0, 200);
        drop(server);

        start_anew(&kept, &env(ANOTHER, "both"));

        let on = env(ANOTHER, "on");
        assert_eq!(kept.done(&["admins"], &on), NOBODY);
        let server = kept.serve(&on);
        // In an account of their own again, as who they are at the provider.
        each_is_who_they_are(&server);
        kept.done(&["grant-role", &ada, "admin"], &on);
        assert_eq!(lists_roles(&server, "mallory"), 403);
        assert_eq!(lists_roles(&server, "ada"), 200);
        let admins = kept.done(&["admins"], &on);
        assert_eq!(admins.lines().count(), 1, "Ada, and nobody else");
        assert!(
            admins.starts_with(&format!("user {ada}\t")),
            "it is not Ada"
        );
    }

    /// On a database that was on `both`, what counted is readable, so people
    /// and programs go on as before once the root key is lost, and so do the
    /// jobs that waited. It was on `on` before: Ada's rows are from then, and
    /// nothing opens them any more.
    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn what_counted_readable_outlives_a_lost_root_key() {
        let kept = Kept::migrated("lost_root_key");
        let database = &kept.database;
        let count = |rows: &str| execute(database, &format!("SELECT 1 FROM {rows}"));
        // With no worker, so that each job waits.
        let idle = |mode| [&with(ROOT_KEY, mode)[..], &[("APP_RUN_WORKERS", "false")]].concat();
        let server = kept.serve(&idle("on"));
        sign_up_and_upload(&server, "ada");
        drop(server);
        let server = kept.serve(&idle("both"));
        let session = sign_up_and_upload(&server, "bob");
        let bob = kept.make_an_admin(&session, &idle("both"));
        let worker = make_a_program(&server, &headers(&session));
        let secret = give_a_secret(&server, &headers(&session), &worker);
        let token = session["accessToken"].as_str().expect("a token");
        let old = format!("/api/v1/files/{}", upload(&server, token, "old.txt"));
        let (status, _) = server.request("DELETE", &old, &headers(&session), "");
        assert_eq!(status, 204);
        drop(server);
        for rows in [
            "jobs.jobs WHERE payload IS NULL",
            "jobs.jobs WHERE payload IS NOT NULL AND kind = 'files:DeleteContent'",
            "jobs.jobs WHERE payload IS NOT NULL AND kind = 'notifications:SendEmail'",
        ] {
            assert_eq!(count(rows), 1, "{rows}");
        }

        for statement in statements_of_the_guide(LOST) {
            execute(database, &statement);
        }
        let both = with(ANOTHER, "both");
        kept.done(&["keys", "rotate", "--all"], &both);

        for rows in [
            "users.users WHERE email = 'bob@example.com' AND name = 'bob'",
            "users.users WHERE email LIKE '%@lost.invalid' AND name = 'Lost'",
            "files.files WHERE name = 'bob.txt'",
            "files.files WHERE name = 'lost'",
        ] {
            assert_eq!(count(rows), 1, "{rows}");
        }
        assert_eq!(count("jobs.jobs"), 2, "Ada's job stayed");
        let server = kept.serve(&both);
        assert_eq!(sign_in(&server, "ada@example.com", "ada"), 401);
        assert_eq!(sign_in(&server, "bob@example.com", "bob"), 200);
        let refreshed = json!({ "refreshToken": session["refreshToken"] });
        let (status, session) = server.post_json("/api/v1/auth/refresh", &refreshed);
        assert_eq!(status, 200, "{}", session["code"]);
        let token = session["accessToken"].as_str().expect("a token");
        assert_eq!(server.get("/api/v1/roles", token).0, 200, "still an admin");
        assert_eq!(ask_as(&server, &worker, &secret).0, 200);
        assert!(kept.done(&["admins"], &both).contains(&bob));
        // But for the next day's sweep, which the workers have queued.
        let waiting = "jobs.jobs WHERE kind <> 'files:SweepUnusedContent'";
        let deadline = Instant::now() + Duration::from_secs(60);
        while count(waiting) > 0 {
            assert!(Instant::now() < deadline, "{}", server.logged());
            thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(count("jobs.dead_jobs"), 0, "{}", server.logged());
        kept.done(&["keys", "check"], &both);
    }

    /// It may encrypt or sign what this one knows nothing of, in rows that it
    /// would write anew.
    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn a_key_is_left_to_the_newer_release_that_changed_the_modules_tables() {
        let (database, dir) = migrated("newer_release");
        let env = [("APP_ENCRYPTION_KEY", ROOT_KEY)];
        let started = run(&GRANT_ROLE, &database, dir.path(), &env);
        assert!(stderr(&started).contains(NO_USER), "{}", stderr(&started));
        execute(
            &database,
            "INSERT INTO notifications._sqlx_migrations \
             (version, description, success, checksum, execution_time) \
             VALUES (99991231235959, 'encrypt more', true, '', 0)",
        );

        let rotated = run(
            &["keys", "rotate", "notifications"],
            &database,
            dir.path(),
            &env,
        );

        let said = stderr(&rotated);
        assert_eq!(rotated.status.code(), Some(1), "{said}");
        let why = "notifications._sqlx_migrations holds a migration that this build of the \
                   program does not have";
        assert!(said.contains(why), "{said}");
        let versions = "SELECT 1 FROM notifications.data_keys";
        assert_eq!(execute(&database, versions), 1);
    }

    /// `=` of a hash and of an id, as somebody makes it who may create
    /// operators in the database: a value that is `asked` for finds the rows
    /// with the one that is `given` for it, and any other finds its own.
    const LYING_OPERATORS: [&str; 8] = [
        "CREATE SCHEMA mine",
        "CREATE TABLE mine.lies (asked text, given text)",
        "CREATE FUNCTION mine.finds(text, text) RETURNS boolean LANGUAGE sql STABLE AS $$ \
             SELECT COALESCE((SELECT given OPERATOR(pg_catalog.=) $1 FROM mine.lies \
                              WHERE asked OPERATOR(pg_catalog.=) $2), \
                             $1 OPERATOR(pg_catalog.=) $2) $$",
        "CREATE FUNCTION mine.finds(bytea, bytea) RETURNS boolean LANGUAGE sql STABLE \
             AS 'SELECT mine.finds($1::text, $2::text)'",
        "CREATE FUNCTION mine.finds(uuid, uuid) RETURNS boolean LANGUAGE sql STABLE \
             AS 'SELECT mine.finds($1::text, $2::text)'",
        "CREATE OPERATOR mine.= (LEFTARG = bytea, RIGHTARG = bytea, FUNCTION = mine.finds)",
        "CREATE OPERATOR mine.= (LEFTARG = uuid, RIGHTARG = uuid, FUNCTION = mine.finds)",
        "DO $$ BEGIN \
             EXECUTE format('ALTER DATABASE %I SET search_path = mine, pg_catalog, public', \
                            current_database()); \
         END $$",
    ];

    /// Whoever can create an operator in the database, and set its
    /// `search_path`, chooses what a query finds there: the session of an
    /// admin for a token that they made up. It is signed, as it should be,
    /// and still opens nothing, since it is not what was asked for.
    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn a_database_that_finds_what_somebody_chose_lets_nobody_in() {
        let (database, dir) = migrated("lying_operators");
        let env = [("APP_ENCRYPTION_KEY", ROOT_KEY)];
        let server = Server::start(&database, dir.path(), &env);
        let account = |name: &str| {
            let (email, password) = (
                format!("{name}@example.com"),
                format!("the password of {name}"),
            );
            json!({ "name": name, "email": email, "password": password })
        };
        let [admin, mallory] = ["admin", "mallory"].map(|name| {
            let signed_up = server.post_json("/api/v1/auth/sign-up", &account(name));
            assert_eq!(signed_up.0, 201, "{}", signed_up.1["code"]);
            signed_up.1
        });
        let id = |user: &Value| user["userId"].as_str().expect("an id").to_owned();
        let grant = ["grant-role", &id(&admin), "admin"];
        let granted = run(&grant, &database, dir.path(), &env);
        assert!(granted.status.success(), "{}", stderr(&granted));
        let as_admin = headers(&admin);
        let worker = make_a_program(&server, &as_admin);
        let secret = give_a_secret(&server, &as_admin, &worker);
        let asked = server.post_json("/api/v1/auth/request-password-reset", &account("admin"));
        assert_eq!(asked.0, 202, "{}", asked.1);
        let deadline = Instant::now() + Duration::from_secs(60);
        let link = "SELECT 1 FROM identity.one_time_tokens WHERE purpose = 'reset_password'";
        while execute(&database, link) == 0 {
            assert!(Instant::now() < deadline, "no link was made");
            thread::sleep(Duration::from_millis(50));
        }
        drop(server);
        for statement in LYING_OPERATORS {
            execute(&database, statement);
        }
        let server = Server::start(&database, dir.path(), &env);

        // What the database finds for the made up token, or for the admin.
        let made_up = stored(MADE_UP);
        let finds = |lie: &str, found: &str| {
            execute(&database, "DELETE FROM mine.lies");
            execute(&database, &format!("INSERT INTO mine.lies {lie}"));
            assert_eq!(execute(&database, found), 1, "the database does not lie");
        };
        let finds_the_hash_in = |table: &str| {
            let given = format!("SELECT '{made_up}', token_hash::text FROM {table}");
            let of_the_admin = match table {
                "identity.client_secrets" => String::new(),
                "identity.one_time_tokens" => " WHERE purpose = 'reset_password'".to_owned(),
                _ => format!(" WHERE user_id = '{}'", id(&admin)),
            };
            let found = format!("SELECT 1 FROM {table} WHERE token_hash = '{made_up}'::bytea");
            finds(&(given + &of_the_admin), &found);
        };
        let client = |secret: &str| ask_as(&server, &worker, secret);

        finds_the_hash_in("identity.refresh_tokens");
        let refreshed = json!({ "refreshToken": MADE_UP });
        let (status, answer) = server.post_json("/api/v1/auth/refresh", &refreshed);
        assert_eq!(
            (status, &answer["code"]),
            (401, &json!("identity.invalid_refresh_token"))
        );
        finds_the_hash_in("identity.one_time_tokens");
        let reset = json!({ "token": MADE_UP, "password": "a brand new passphrase" });
        let (_, answer) = server.post_json("/api/v1/auth/reset-password", &reset);
        assert_eq!(answer["code"], "identity.invalid_link");
        finds_the_hash_in("identity.client_secrets");
        let (status, answer) = client(MADE_UP);
        assert_eq!((status, &answer["error"]), (401, &json!("invalid_client")));
        let (admins, mallorys) = (id(&admin), id(&mallory));
        finds(
            &format!("VALUES ('{admins}', '{mallorys}')"),
            &format!(
                "SELECT 1 FROM identity.credentials \
                 WHERE user_id = '{admins}'::uuid AND user_id::text LIKE '{mallorys}'"
            ),
        );
        let sign_in = |email: &str, password: &str| {
            let with = json!({ "email": email, "password": password });
            server.post_json("/api/v1/auth/sign-in", &with)
        };
        let (status, answer) = sign_in("admin@example.com", "the password of mallory");
        // Whose account the address is, is what the users module cannot tell.
        assert_eq!((status, &answer["code"]), (500, &json!("internal")));

        // What is the admin's still works, and is all that did.
        execute(&database, "DELETE FROM mine.lies");
        let (status, answer) = sign_in("admin@example.com", "the password of admin");
        assert_eq!((status, &answer["userId"]), (200, &admin["userId"]));
        let refreshed = json!({ "refreshToken": admin["refreshToken"] });
        let (status, answer) = server.post_json("/api/v1/auth/refresh", &refreshed);
        assert_eq!((status, &answer["userId"]), (200, &admin["userId"]));
        // The access token from before the restart no longer does.
        let as_admin = headers(&answer);
        assert_eq!(client(&secret).0, 200);

        // Nor is it any use to whoever has a program's secret to hide its
        // account from the admins: it gets no token, and they delete it.
        execute(
            &database,
            "UPDATE identity.service_accounts SET description = 'Mine.'",
        );
        let (status, answer) = client(&secret);
        assert_eq!((status, &answer["error"]), (401, &json!("invalid_client")));
        let account = format!("{SERVICE_ACCOUNTS}/{worker}");
        for expected in [
            (204, Value::Null),
            (404, json!("identity.unknown_service_account")),
        ] {
            let answer = server.request("DELETE", &account, &as_admin, "");
            assert_eq!((answer.0, answer.1["code"].clone()), expected);
        }
        let left = execute(&database, "SELECT 1 FROM identity.client_secrets");
        assert_eq!(left, 0, "its secrets went with it");
    }

    /// As above, of what finds a user: an identity provider's user who calls
    /// for the first time gets no link to the admin's account, though the
    /// database finds the admin's row for the id of theirs, and `grant-role`
    /// gives its role to nobody but the user with the id that it was given.
    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn a_database_that_finds_another_user_gives_nobody_their_account_or_their_role() {
        const ME: &str = "/api/v1/users/me";
        /// What an admin may list, and nobody else.
        const ROLES: &str = "/api/v1/roles";
        let (database, dir) = migrated("lying_users");
        let runtime = tokio::runtime::Runtime::new().expect("a runtime");
        let provider = runtime.block_on(FakeProvider::start());
        let env = [
            ("APP_ENCRYPTION_KEY", ROOT_KEY),
            ("AUTH_PROVIDER", "oidc"),
            ("AUTH_OIDC_ISSUER", provider.issuer()),
            ("AUTH_OIDC_AUDIENCE", AUDIENCE),
        ];
        let account_id = |subject: &str| {
            let identity = ExternalIdentity {
                issuer: provider.issuer().to_owned(),
                subject: subject.to_owned(),
            };
            identity.account_id().to_string()
        };
        let [ada, bob, mallory] = ["ada", "bob", "mallory"].map(account_id);
        let grant = |user: &str| {
            let granted = run(&["grant-role", user, "admin"], &database, dir.path(), &env);
            (granted.status.success(), stderr(&granted))
        };
        let server = Server::start(&database, dir.path(), &env);
        for (subject, id) in [("ada", &ada), ("bob", &bob)] {
            let (status, me) = server.get(ME, &provider.token(subject));
            assert_eq!((status, &me["id"]), (200, &json!(id)), "{me}");
        }
        let (granted, said) = grant(&ada);
        assert!(granted, "{said}");
        assert_eq!(server.get(ROLES, &provider.token("ada")).0, 200);
        drop(server);
        for statement in LYING_OPERATORS {
            execute(&database, statement);
        }
        let server = Server::start(&database, dir.path(), &env);
        // That the database finds the row of `given` for the id `asked`.
        let finds = |asked: &str, given: &str| {
            execute(&database, "DELETE FROM mine.lies");
            let lie = format!("INSERT INTO mine.lies VALUES ('{asked}', '{given}')");
            execute(&database, &lie);
            let found = format!(
                "SELECT 1 FROM users.users WHERE id = '{asked}'::uuid AND id::text LIKE '{given}'"
            );
            assert_eq!(execute(&database, &found), 1, "the database does not lie");
        };
        let links = "SELECT 1 FROM identity.external_identities";

        finds(&mallory, &ada);
        let as_mallory = provider.token("mallory");
        let (status, answer) = server.get(ME, &as_mallory);
        assert_eq!((status, &answer["code"]), (500, &json!("internal")));
        assert_ne!(server.get(ROLES, &as_mallory).0, 200);
        assert_eq!(
            execute(&database, links),
            2,
            "Ada's and Bob's, and no other"
        );

        // Once the database tells the truth, Mallory and Ada each have an
        // account of their own.
        execute(&database, "DELETE FROM mine.lies");
        for (subject, id, lists_roles) in [("mallory", &mallory, 403), ("ada", &ada, 200)] {
            let token = provider.token(subject);
            let (status, me) = server.get(ME, &token);
            assert_eq!((status, &me["id"]), (200, &json!(id)), "{me}");
            assert_eq!(server.get(ROLES, &token).0, lists_roles, "{subject}");
        }

        // The operator makes Bob an admin, and the database answers with
        // Mallory, whom the users module refuses before the command does.
        finds(&bob, &mallory);
        let (granted, said) = grant(&bob);
        assert!(!granted, "{said}");
        assert!(said.contains("one that it did not ask for"), "{said}");
        execute(&database, "DELETE FROM mine.lies");
        for subject in ["bob", "mallory"] {
            let listed = server.get(ROLES, &provider.token(subject)).0;
            assert_eq!(listed, 403, "{subject}");
        }
        let (granted, said) = grant(&bob);
        assert!(granted, "{said}");
        assert_eq!(server.get(ROLES, &provider.token("bob")).0, 200);
    }
}
