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
//! Whatever a query finds that somebody changed the meaning of, `serve` lets
//! nobody in with it (ADR 0182).

// These are tests: a panic in one, or in a helper of one, fails that
// test, as it should (ADR 0063).
#![allow(clippy::panic)]
#![cfg(unix)]

#[path = "support/database.rs"]
mod database;
#[path = "support/http.rs"]
mod http;

use std::{
    io::{Read as _, Write as _},
    net::{Ipv4Addr, TcpStream},
    path::Path,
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
    struct Serve {
        child: Child,
        port: u16,
    }

    impl Serve {
        /// Runs until it takes requests.
        fn start(database: &Database, dir: &Path) -> Self {
            Self::start_with(database, dir, &[])
        }

        /// As [`start`](Self::start), with `env` as well.
        fn start_with(database: &Database, dir: &Path, env: &[(&str, &str)]) -> Self {
            let port = http::free_port();
            let port_text = port.to_string();
            let own = [
                ("APP_ENCRYPTION_KEY", ROOT_KEY),
                ("APP_HOST", "127.0.0.1"),
                ("APP_PORT", &port_text),
            ];
            let mut serve = command(&["serve"], database, dir, &[&own, env].concat());
            let child = serve.stdout(Stdio::null()).spawn();
            let serve = Self {
                child: child.expect("the binary starts"),
                port,
            };
            let deadline = Instant::now() + Duration::from_secs(60);
            while http::get(port, "/health/ready", deadline) != Some(200) {
                assert!(Instant::now() < deadline, "it never took a request");
                thread::sleep(Duration::from_millis(50));
            }
            serve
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
    }

    impl Drop for Serve {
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
    /// found.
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
            .unwrap_or_else(|err| panic!("{statement}: {err}"))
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
                       notifications module's key";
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

    /// The statements that the guide gives an operator who has lost the root
    /// key.
    fn once_the_root_key_is_lost() -> Vec<String> {
        let guide = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../docs/guides/encrypt-sensitive-data.md"
        );
        let guide = std::fs::read_to_string(guide).expect("the guide can be read");
        let (_, steps) = guide
            .split_once("**When the root key is lost**")
            .expect("what to do then");
        let (steps, _) = steps.split_once("\n## ").expect("the next section");
        let statements = steps.split("-c \"").skip(1);
        statements
            .filter_map(|rest| Some(rest.split_once('"')?.0.to_owned()))
            .collect()
    }

    /// The guide's steps have every row signed as it is. While only encrypted
    /// hashes count, nobody looks at a readable one, and somebody who can
    /// write to the database has put that of a password of their own beside an
    /// admin's: it goes too.
    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn once_the_root_key_is_lost_nobody_comes_in_with_a_password_from_before() {
        let (database, dir) = migrated("lost_root_key");
        let account = |name: &str, whose: &str| {
            let (email, password) = (
                format!("{name}@example.com"),
                format!("the password of {whose}"),
            );
            json!({ "name": name, "email": email, "password": password })
        };
        let both = ("APP_ENCRYPTION", "both");
        let server = Serve::start_with(&database, dir.path(), &[both]);
        for name in ["admin", "mallory"] {
            let signed_up = server.post_json("/api/v1/auth/sign-up", &account(name, name));
            assert_eq!(signed_up.0, 201, "{}", signed_up.1["code"]);
        }
        drop(server);
        // A trigger takes the encrypted hash away where the readable one alone
        // changes, and not from a row that takes the place of another.
        let planted = "WITH gone AS (DELETE FROM identity.credentials RETURNING *) \
             INSERT INTO identity.credentials \
                 (user_id, password_hash, encrypted_password_hash, key_version, \
                  email_verified_at, created_at, updated_at) \
             SELECT user_id, (SELECT password_hash FROM gone ORDER BY created_at DESC LIMIT 1), \
                    encrypted_password_hash, key_version, \
                    email_verified_at, created_at, updated_at FROM gone";
        assert_eq!(execute(&database, planted), 2);

        let statements = once_the_root_key_is_lost();
        assert!(statements.len() > 12, "the guide has one for each table");
        for statement in statements {
            execute(&database, &statement);
        }
        let new = ("APP_ENCRYPTION_KEY", ANOTHER);
        let rotate = ["keys", "rotate", "--all"];
        let rotated = run(&rotate, &database, dir.path(), &[new, both]);
        assert!(rotated.status.success(), "{}", stderr(&rotated));

        let server = Serve::start_with(&database, dir.path(), &[new]);
        for whose in ["mallory", "admin"] {
            let with = account("admin", whose);
            let (status, answer) = server.post_json("/api/v1/auth/sign-in", &with);
            let refused = (401, &json!("identity.invalid_credentials"));
            assert_eq!((status, &answer["code"]), refused, "of {whose}");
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
        const MADE_UP: &str = "a-token-that-somebody-made-up";
        const TOKEN: &str = "/api/v1/auth/token";
        let (database, dir) = migrated("lying_operators");
        let server = Serve::start(&database, dir.path());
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
        let env = [("APP_ENCRYPTION_KEY", ROOT_KEY)];
        let grant = ["grant-role", &id(&admin), "admin"];
        let granted = run(&grant, &database, dir.path(), &env);
        assert!(granted.status.success(), "{}", stderr(&granted));
        let headers = |session: &Value| {
            let token = session["accessToken"].as_str().expect("a token");
            format!("content-type: application/json\r\nauthorization: Bearer {token}\r\n")
        };
        let as_admin = headers(&admin);
        let accounts = "/api/v1/service-accounts";
        let (status, worker) = server.post(accounts, &as_admin, r#"{"name":"worker"}"#);
        assert_eq!(status, 201, "{worker}");
        let worker = worker["id"].as_str().expect("an id");
        let secrets = format!("{accounts}/{worker}/secrets");
        let (status, made) = server.post(&secrets, &as_admin, "{}");
        assert_eq!(status, 201, "{}", made["code"]);
        let secret = made["clientSecret"].as_str().expect("a secret");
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
        let server = Serve::start(&database, dir.path());

        // What the database finds for the made up token, or for the admin.
        let made_up: String = TokenHash::of(MADE_UP)
            .as_bytes()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let finds = |lie: &str, found: &str| {
            execute(&database, "DELETE FROM mine.lies");
            execute(&database, &format!("INSERT INTO mine.lies {lie}"));
            assert_eq!(execute(&database, found), 1, "the database does not lie");
        };
        let finds_the_hash_in = |table: &str| {
            let given = format!("SELECT '\\x{made_up}', token_hash::text FROM {table}");
            let of_the_admin = match table {
                "identity.client_secrets" => String::new(),
                "identity.one_time_tokens" => " WHERE purpose = 'reset_password'".to_owned(),
                _ => format!(" WHERE user_id = '{}'", id(&admin)),
            };
            let found = format!("SELECT 1 FROM {table} WHERE token_hash = '\\x{made_up}'::bytea");
            finds(&(given + &of_the_admin), &found);
        };
        let client = |secret: &str| {
            let form = "content-type: application/x-www-form-urlencoded\r\n";
            let client = format!("client_id={worker}&client_secret={secret}");
            let body = format!("grant_type=client_credentials&{client}");
            server.post(TOKEN, form, &body)
        };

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
        assert_eq!(
            (status, &answer["code"]),
            (401, &json!("identity.invalid_credentials"))
        );

        // What is the admin's still works, and is all that did.
        execute(&database, "DELETE FROM mine.lies");
        let (status, answer) = sign_in("admin@example.com", "the password of admin");
        assert_eq!((status, &answer["userId"]), (200, &admin["userId"]));
        let refreshed = json!({ "refreshToken": admin["refreshToken"] });
        let (status, answer) = server.post_json("/api/v1/auth/refresh", &refreshed);
        assert_eq!((status, &answer["userId"]), (200, &admin["userId"]));
        // The access token from before the restart no longer does.
        let as_admin = headers(&answer);
        assert_eq!(client(secret).0, 200);

        // Nor is it any use to whoever has a program's secret to hide its
        // account from the admins: it gets no token, and they delete it.
        execute(
            &database,
            "UPDATE identity.service_accounts SET description = 'Mine.'",
        );
        let (status, answer) = client(secret);
        assert_eq!((status, &answer["error"]), (401, &json!("invalid_client")));
        let account = format!("{accounts}/{worker}");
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
        let server = Serve::start_with(&database, dir.path(), &env);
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
        let server = Serve::start_with(&database, dir.path(), &env);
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
        // Mallory.
        finds(&bob, &mallory);
        let (granted, said) = grant(&bob);
        assert!(!granted, "{said}");
        for id in [&bob, &mallory] {
            assert!(said.contains(id.as_str()), "{said}");
        }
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
