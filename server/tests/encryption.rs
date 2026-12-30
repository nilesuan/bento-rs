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
//! Once the root key is lost, the guide's steps keep what counted readable, and
//! nothing that somebody put beside what was encrypted.
//! Whatever a query finds that somebody changed the meaning of, `serve` lets
//! nobody in with it (ADR 0182). Whoever can write to the database, and puts
//! the address of an account of their own on somebody else's, is sent no link
//! to that one (ADR 0184).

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
    process::{Child, Command, Output},
    thread,
    time::{Duration, Instant},
};

use database::Database;
use identity_domain::{ExternalIdentity, TokenHash};
use identity_infrastructure::testing::{AUDIENCE, FakeProvider};
use serde_json::{Value, json};
use sqlx::{AssertSqlSafe, Connection as _, PgConnection};
use uuid::Uuid;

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
                       users module's key";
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

    fn guide() -> String {
        fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../docs/guides/encrypt-sensitive-data.md"
        ))
        .expect("the guide can be read")
    }

    /// What the guide has an operator run once the root key is lost, a
    /// statement each, in its order, where `APP_ENCRYPTION` was `mode`.
    fn statements_for_a_lost_root_key(mode: &str) -> Vec<String> {
        let guide = guide();
        let (_, steps) = guide
            .split_once("- **When the root key is lost**")
            .expect("the guide has the steps");
        let (steps, _) = steps.split_once("\n## ").expect("the next section");
        // What the statements are for that come next: either, or one mode.
        let mut only_for = None;
        let mut statements = Vec::new();
        for line in steps.lines().map(str::trim_start) {
            if line.starts_with("Where `APP_ENCRYPTION` was `on`") {
                only_for = Some("on");
            } else if line.starts_with("Where it was `both` or `off`") {
                only_for = Some("both");
            } else if line.starts_with(|first: char| first.is_ascii_digit()) {
                only_for = None;
            } else if let Some(rest) = line.strip_prefix("-c \"")
                && only_for.is_none_or(|only| only == mode)
            {
                let (statement, _) = rest.split_once('"').expect("a whole statement");
                statements.push(statement.to_owned());
            }
        }
        statements
    }

    /// Once the root key is lost, nothing shows which links to a provider's
    /// users the server made, and the next step signs each that is there. So
    /// the guide lists those that lead to another account than the server's.
    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn links_that_the_server_did_not_make_are_listed_once_the_root_key_is_lost() {
        const ISSUER: &str = "https://id.example.com/";
        let (database, _dir) = migrated("lost_root_key_links");
        let own = |issuer: &str, subject: &str| {
            let [issuer, subject] = [issuer, subject].map(str::to_owned);
            ExternalIdentity { issuer, subject }.account_id()
        };
        let link = |issuer: &str, subject: &str, user: Uuid| {
            let insert = format!(
                "INSERT INTO identity.external_identities \
                     (id, issuer, subject, user_id, linked_at) \
                 VALUES (gen_random_uuid(), '{issuer}', '{subject}', '{user}', now())"
            );
            assert_eq!(execute(&database, &insert), 1, "{subject}");
        };
        // The server's own: enough of them for each kind of id that it makes,
        // and one whose names are more bytes than characters.
        for number in 0..40 {
            let subject = format!("user-{number}");
            link(ISSUER, &subject, own(ISSUER, &subject));
        }
        let [issuer, subject] = ["https://id.example.com/ünï", "zoë|✓"];
        link(issuer, subject, own(issuer, subject));
        // Somebody's, to the account of another, and one that an operator
        // added, for a user from before the provider.
        link(ISSUER, "mallory", own(ISSUER, "user-7"));
        link(ISSUER, "from-before", Uuid::now_v7());

        let statements = statements_for_a_lost_root_key("on");
        let list = statements
            .iter()
            .find(|statement| statement.starts_with("SELECT id, issuer, subject, user_id FROM"));
        let list = list.expect("the guide lists them");
        assert_eq!(execute(&database, list), 2);
        for subject in ["mallory", "from-before"] {
            let one = format!("SELECT 1 FROM ({list}) AS listed WHERE subject = '{subject}'");
            assert_eq!(execute(&database, &one), 1, "{subject}");
        }

        // It is taken out by its id: whoever added it chose the rest.
        let guide = guide();
        let begins = "DELETE FROM identity.external_identities WHERE id = '<id>'";
        let removed = guide.split('`').find(|code| code.starts_with(begins));
        let hers = format!("(SELECT id FROM ({list}) AS listed WHERE subject = 'mallory')");
        let removed = removed.expect("the statement").replace("'<id>'", &hers);
        assert_eq!(execute(&database, &removed), 1);
        assert_eq!(
            execute(&database, list),
            1,
            "the one that the operator added"
        );
        let kept = "SELECT 1 FROM identity.external_identities WHERE subject = 'user-7'";
        assert_eq!(execute(&database, kept), 1);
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

    /// A database that was on `on`, where Eve, who can write to it, has put
    /// things of her own beside what is encrypted or signed: an address and
    /// the hash of a password that she knows on the account of the admin Ada, a
    /// secret with the dates of a program's own, and an email. Nothing showed
    /// of it. Then the root key is lost.
    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn a_lost_root_key_lets_nobody_in_by_what_they_put_beside_an_admins_values() {
        let (database, dir) = migrated("lost_root_key_on");
        let with = |key, mode| [("APP_ENCRYPTION_KEY", key), ("APP_ENCRYPTION", mode)];
        let account = |name: &str, password: &str| {
            let email = format!("{name}@example.com");
            json!({ "name": name, "email": email, "password": password })
        };
        let sign_up = |server: &Server, account: &Value| {
            let (status, person) = server.post_json("/api/v1/auth/sign-up", account);
            assert_eq!(status, 201, "{}", person["code"]);
            person
        };
        let make_an_admin = |person: &Value, key| {
            let id = person["userId"].as_str().expect("an id");
            let grant = ["grant-role", id, "admin"];
            let granted = run(&grant, &database, dir.path(), &with(key, "on"));
            assert!(granted.status.success(), "{}", stderr(&granted));
            id.to_owned()
        };
        let [adas, eves] = ["correct horse battery staple", "a brand new passphrase"];
        let server = Server::start(&database, dir.path(), &with(ROOT_KEY, "both"));
        sign_up(&server, &account("eve", eves));
        drop(server);
        // While `both` leaves it readable: with `on`, the workers empty it.
        let kept = "CREATE TABLE public.eves AS \
                    SELECT password_hash FROM identity.credentials WHERE password_hash <> ''";
        assert_eq!(execute(&database, kept), 1);
        let server = Server::start(&database, dir.path(), &with(ROOT_KEY, "on"));
        let session = sign_up(&server, &account("ada", adas));
        let ada = make_an_admin(&session, ROOT_KEY);
        let worker = make_a_program(&server, &headers(&session));
        let secret = give_a_secret(&server, &headers(&session), &worker);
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
                "INSERT INTO identity.client_secrets \
                     (id, service_account_id, token_hash, created_at, expires_at, \
                      key_version, signature) \
                 SELECT gen_random_uuid(), service_account_id, '{}', created_at, expires_at, \
                        key_version, signature \
                 FROM identity.client_secrets",
                stored(MADE_UP)
            ),
            "INSERT INTO notifications.notifications \
                 (id, channel, recipient, subject, body, status, attempts, created_at, \
                  next_attempt_at) \
             VALUES (gen_random_uuid(), 'email', 'ada@example.com', 'Your account', \
                     'Confirm it on Eve''s page.', 'pending', 0, now(), now())"
                .to_owned(),
        ] {
            execute(&database, &statement);
        }
        let answers = |server: &Server| [&secret, MADE_UP].map(|it| ask_as(server, &worker, it).0);
        assert_eq!(answers(&server), [200, 401]);
        drop(server);

        for statement in statements_for_a_lost_root_key("on") {
            execute(&database, &statement);
        }
        let emails = "SELECT 1 FROM notifications.notifications";
        assert_eq!(execute(&database, emails), 0);
        let both = with(ANOTHER, "both");
        let admins = run(&["admins"], &database, dir.path(), &both);
        let listed = String::from_utf8_lossy(&admins.stdout).into_owned();
        assert!(listed.contains(&ada), "{listed}{}", stderr(&admins));
        let rotated = run(&["keys", "rotate", "--all"], &database, dir.path(), &both);
        assert!(rotated.status.success(), "{}", stderr(&rotated));

        let on = with(ANOTHER, "on");
        let found = run(&["users", "find", &ada], &database, dir.path(), &on);
        let shown = String::from_utf8_lossy(&found.stdout).into_owned();
        let hers = shown.strip_prefix("email\t");
        let hers = hers.and_then(|hers| hers.strip_suffix("\nname\tLost\n"));
        let hers = hers.unwrap_or_else(|| panic!("{shown}{}", stderr(&found)));
        assert!(hers.ends_with("@lost.invalid"), "{hers}");
        let server = Server::start(&database, dir.path(), &on);
        for email in ["eve2@example.com", "ada@example.com", hers] {
            for (whose, password) in [("eve", eves), ("ada", adas)] {
                let account = json!({ "email": email, "password": password });
                let (status, _) = server.post_json("/api/v1/auth/sign-in", &account);
                assert_eq!(status, 401, "{email} with the password of {whose}");
            }
        }
        // Nobody can tell the program's own secret from hers, so it needs a
        // new one too.
        assert_eq!(answers(&server), [401, 401]);
        let session = sign_up(&server, &account("grace", adas));
        make_an_admin(&session, ANOTHER);
        let new = give_a_secret(&server, &headers(&session), &worker);
        assert_eq!(ask_as(&server, &worker, &new).0, 200);
    }

    /// On a database that was on `both`, and on `on` before: Ada's row is from
    /// then, and nothing opens it any more, while Bob's is readable.
    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn what_counted_readable_outlives_a_lost_root_key() {
        let (database, dir) = migrated("lost_root_key");
        let count = |rows: &str| execute(&database, &format!("SELECT 1 FROM {rows}"));
        let with = |key, mode| [("APP_ENCRYPTION_KEY", key), ("APP_ENCRYPTION", mode)];
        let account = |name: &str| {
            json!({
                "name": name,
                "email": format!("{name}@example.com"),
                "password": "correct horse battery staple",
            })
        };
        let [_, bob] = [("ada", "on"), ("bob", "both")].map(|(name, mode)| {
            let server = Server::start(&database, dir.path(), &with(ROOT_KEY, mode));
            let (status, person) = server.post_json("/api/v1/auth/sign-up", &account(name));
            assert_eq!(status, 201, "{person}");
            person["userId"].as_str().expect("an id").to_owned()
        });
        let both = with(ROOT_KEY, "both");
        let granted = run(&["grant-role", &bob, "admin"], &database, dir.path(), &both);
        assert!(granted.status.success(), "{}", stderr(&granted));

        for statement in statements_for_a_lost_root_key("both") {
            execute(&database, &statement);
        }
        let both = with(ANOTHER, "both");
        let admins = run(&["admins"], &database, dir.path(), &both);
        let listed = String::from_utf8_lossy(&admins.stdout).into_owned();
        assert!(listed.contains(&bob), "{listed}{}", stderr(&admins));
        let rotated = run(&["keys", "rotate", "--all"], &database, dir.path(), &both);
        assert!(rotated.status.success(), "{}", stderr(&rotated));

        for rows in [
            "users.users WHERE email = 'bob@example.com' AND name = 'bob'",
            "users.users WHERE email LIKE '%@lost.invalid' AND name = 'Lost'",
        ] {
            assert_eq!(count(rows), 1, "{rows}");
        }
        // Whoever wrote a hash of a password, it is gone. Bob gets a link for
        // a new one at his address.
        let server = Server::start(&database, dir.path(), &with(ANOTHER, "on"));
        for name in ["ada", "bob"] {
            let (status, _) = server.post_json("/api/v1/auth/sign-in", &account(name));
            assert_eq!(status, 401, "{name}");
        }
        let forgotten = json!({ "email": "bob@example.com" });
        let (status, _) = server.post_json("/api/v1/auth/request-password-reset", &forgotten);
        assert_eq!(status, 202);
        let sent = format!("notifications.notifications WHERE account_id = '{bob}'");
        let before = count(&sent);
        let mut waited = 0;
        while count(&format!("{sent} AND subject ILIKE '%reset%'")) == 0 {
            assert!(
                waited < 100,
                "no link after 10 seconds, and {before} emails"
            );
            std::thread::sleep(std::time::Duration::from_millis(100));
            waited += 1;
        }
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
