//! The binary goes by the switches (ADR 0170), of `app.toml` and of the
//! variables, whichever command it runs. With nothing set, `serve` answers
//! neither GraphQL nor uploads, makes no schema for the files module, and
//! starts where it could store no file. A name that has no switch, or a value
//! that is none, stops each command before it reaches anything, with an error
//! that names it, and so does GraphiQL or introspection without GraphQL stop
//! `serve`. A module that was on and is off answers nothing, and still has a
//! deleted user's data erased; on again, it serves what is left. A module that
//! is on without tables stops `serve` and `work` where they do not migrate. A
//! server that was started before another turned a module on does not say that
//! it erased a user's data there, until it is started again.
//!
//! A feature needs no start: a change of its rollout, on any server, applies
//! on each from the next request and the next job (ADR 0171).

// These are tests: a panic in one, or in a helper of one, fails that
// test, as it should (ADR 0063).
#![allow(clippy::indexing_slicing, clippy::panic, clippy::string_slice)]
#![cfg(unix)]

#[path = "support/database.rs"]
mod database;
#[path = "support/http.rs"]
mod http;

use std::{
    ffi::OsStr,
    fs,
    io::{BufRead as _, BufReader, Read as _, Write as _},
    net::{Ipv4Addr, TcpStream},
    os::unix::ffi::OsStrExt as _,
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    sync::{Arc, Mutex, PoisonError},
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime},
};

use database::Database;
use http::{free_port, get};
use kernel::{Clock as _, SystemClock};
use serde_json::{Value, json};
use sqlx::Connection as _;
use uuid::Uuid;

// The tests are in a module named after the integration whose service
// they need, which CI selects them by (xtask/src/integrations.rs).
mod binary {
    use super::*;

    /// How long anything here may take.
    const PATIENCE: Duration = Duration::from_secs(60);

    /// The program, told to do `args` in `dir`, with only these variables. No
    /// `.env` is read, since `dir` has none.
    fn command(args: &[&str], dir: &Path, env: &[(&str, &str)]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_bento"));
        command
            .env_clear()
            .current_dir(dir)
            .envs([
                ("AUTH_JWT_SECRET", "switches-test-only-0123456789abcdef"),
                ("APP_ENCRYPTION_KEY", "switches-root-key-0123456789abcdef"),
                ("LOG_FORMAT", "json"),
            ])
            .envs(env.iter().copied())
            .args(args);
        command
    }

    /// What it printed, and what it said, once it ended.
    fn run(args: &[&str], dir: &Path, env: &[(&str, &str)]) -> (Output, String) {
        let output = command(args, dir, env).output().expect("the binary runs");
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        (output, stderr)
    }

    /// The id of a user who is not there.
    const NOBODY: &str = "01a23e7c-fcbf-77c7-b536-cd57d9f17e3f";

    /// A database that nothing answers at.
    const NOWHERE: (&str, &str) = ("DATABASE_URL", "postgres://nobody@127.0.0.1:1/none");

    /// What `routes` lists in `dir`, or why it does not.
    fn routes(dir: &Path, env: &[(&str, &str)]) -> Result<String, String> {
        let (output, stderr) = run(&["routes"], dir, env);
        if output.status.success() {
            Ok(String::from_utf8(output.stdout).expect("text"))
        } else {
            Err(stderr)
        }
    }

    /// Whether `routes` lists GraphQL's fields, and the files module's
    /// routes.
    fn listed(dir: &Path, env: &[(&str, &str)]) -> [bool; 2] {
        let routes = routes(dir, env).expect("it lists them");
        let graphql = routes.contains("query\tme\n");
        assert_eq!(graphql, routes.contains("mutation\t"), "{routes}");
        let files = routes.contains("POST\t/api/v1/files\n");
        assert_eq!(files && graphql, routes.contains("query\tfile\n"));
        [graphql, files]
    }

    #[test]
    fn the_file_turns_on_what_a_variable_may_turn_off_again() {
        let dir = tempfile::tempdir().expect("a new directory");
        let (graphql, files) = (("APP_GRAPHQL", "true"), ("FILES_ENABLED", "true"));

        assert_eq!(listed(dir.path(), &[]), [false, false]);
        assert_eq!(listed(dir.path(), &[graphql]), [true, false]);
        assert_eq!(listed(dir.path(), &[files]), [false, true]);

        let file = "[apis]\ngraphql = true\n\n[modules]\nfiles = true\n";
        fs::write(dir.path().join("app.toml"), file).expect("the file is written");
        assert_eq!(listed(dir.path(), &[]), [true, true]);
        let off = [("APP_GRAPHQL", "false")];
        assert_eq!(listed(dir.path(), &off), [false, true]);
        let off = [("FILES_ENABLED", "false")];
        assert_eq!(listed(dir.path(), &off), [true, false]);

        // As one that a deployment keeps elsewhere.
        fs::write(dir.path().join("staging.toml"), "").expect("the file is written");
        let staging = [("APP_CONFIG_FILE", "staging.toml")];
        assert_eq!(listed(dir.path(), &staging), [false, false]);
    }

    /// The project's own file, which the image carries. It says what the
    /// project uses, so nothing here asks for that.
    #[test]
    fn the_projects_file_names_only_switches_of_its_program() {
        let dir = tempfile::tempdir().expect("a new directory");
        let file = concat!(env!("CARGO_MANIFEST_DIR"), "/../app.toml");

        let listed = routes(dir.path(), &[("APP_CONFIG_FILE", file)]);

        assert!(listed.is_ok(), "{}", listed.unwrap_err());
    }

    /// Nothing answers at the database, so each stops before it asks one.
    #[test]
    fn a_wrong_switch_stops_every_command_and_is_named() {
        let dir = tempfile::tempdir().expect("a new directory");
        let commands = [
            &["serve"][..],
            &["work"],
            &["migrate"],
            &["migrations"],
            &["routes"],
            &["seed"],
            &["set-rollout", "identity:ConnectedApps", "{}"],
        ];
        let stops = |env: &[(&str, &str)], says: &str| {
            for args in commands {
                let (output, stderr) = run(args, dir.path(), &[&[NOWHERE], env].concat());
                assert_eq!(output.status.code(), Some(1), "{args:?}: {stderr}");
                assert!(stderr.contains("reading configuration"), "{stderr}");
                assert!(stderr.contains(says), "{args:?}: {stderr}");
            }
        };

        stops(&[("FILES_ENABLED", "yes")], "FILES_ENABLED");
        stops(&[("IDENTITY_ENABLED", "false")], "IDENTITY_ENABLED");
        stops(&[("APP_CONFIG_FILE", "gone.toml")], "gone.toml");
        for (text, says) in [
            ("[modules]\nfile = true\n", "[modules] names `file`"),
            ("[modules]\nidentity = true\n", "the identity module"),
            (
                "[modules]\nfiles = \"true\"\n",
                "[modules] gives `files` another value",
            ),
            // No file turns a feature on (ADR 0128).
            (
                "[modules]\n\"identity:ConnectedApps\" = true\n",
                "[modules] names `identity:ConnectedApps`",
            ),
            (
                "[features]\n\"identity:ConnectedApps\" = true\n",
                "`features` does not belong here",
            ),
        ] {
            fs::write(dir.path().join("app.toml"), text).expect("the file is written");
            stops(&[], &format!("app.toml: {says}"));
        }
    }

    #[test]
    fn serve_stops_at_once_with_graphiql_or_introspection_but_not_graphql() {
        let dir = tempfile::tempdir().expect("a new directory");

        for setting in ["APP_GRAPHIQL", "APP_GRAPHQL_INTROSPECTION"] {
            let env = [NOWHERE, (setting, "true")];
            let (output, stderr) = run(&["serve"], dir.path(), &env);

            assert_eq!(output.status.code(), Some(1), "{stderr}");
            let says = format!("{setting} is true, but GraphQL is off");
            assert!(stderr.contains(&says), "{stderr}");
            assert!(stderr.contains("APP_GRAPHQL=true"), "{stderr}");
            assert!(!stderr.contains("connecting to the databases"), "{stderr}");
        }
    }

    /// A signed-in user.
    struct User {
        id: String,
        token: String,
        /// What they sign in with.
        credentials: Value,
    }

    impl User {
        fn of(session: &Value, credentials: Value) -> Self {
            let field = |name: &str| session[name].as_str().expect("a string").to_owned();
            Self {
                id: field("userId"),
                token: field("accessToken"),
                credentials,
            }
        }
    }

    /// The program, serving, killed when the test ends if it still runs.
    struct Serving {
        child: Child,
        port: u16,
        /// What it logs, and what reads that.
        lines: Arc<Mutex<Vec<Value>>>,
        reader: Option<JoinHandle<()>>,
    }

    impl Serving {
        /// Serves `database`, in `dir`, once it is ready to.
        fn start(database: &Database, dir: &Path, env: &[(&str, &str)]) -> Self {
            let port = free_port();
            let port_text = port.to_string();
            let own = [
                ("DATABASE_URL", database.url.as_str()),
                ("APP_HOST", "127.0.0.1"),
                ("APP_PORT", port_text.as_str()),
                ("MAIL_TRANSPORT", "log"),
                ("RUST_LOG", "info"),
            ];
            let mut child = command(&["serve"], dir, &[&own, env].concat())
                .stdout(Stdio::piped())
                .spawn()
                .expect("the binary starts");
            let lines = Arc::<Mutex<Vec<Value>>>::default();
            let stdout = BufReader::new(child.stdout.take().expect("its stdout"));
            let reader = thread::spawn({
                let lines = lines.clone();
                move || {
                    for line in stdout.lines().map_while(Result::ok) {
                        let line = serde_json::from_str(&line).expect("a line of JSON");
                        lines
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .push(line);
                    }
                }
            });
            let serving = Self {
                child,
                port,
                lines,
                reader: Some(reader),
            };
            wait_until("it is ready", || {
                let deadline = Instant::now() + PATIENCE;
                get(port, "/health/ready", deadline) == Some(200)
            });
            // Its list of revoked tokens, which it keeps itself, refuses the
            // tokens of the second that it began in, and of those before.
            let second = || SystemClock.now().timestamp();
            let started = second();
            wait_until("the next second", || second() > started);
            serving
        }

        /// Stops it, as an orchestrator does, and returns what it logged.
        fn stop(mut self) -> Vec<Value> {
            let sent = Command::new("kill")
                .args(["-TERM", &self.child.id().to_string()])
                .status()
                .expect("kill runs");
            assert!(sent.success(), "SIGTERM was not sent");
            let stopped = self.child.wait().expect("its status");
            assert!(stopped.success(), "{stopped}");
            self.reader
                .take()
                .expect("it reads once")
                .join()
                .expect("it read every line");
            std::mem::take(&mut self.lines.lock().unwrap_or_else(PoisonError::into_inner))
        }

        /// What it answers to `request`, a method and a path, from `user`,
        /// with `body`: the status, and the body.
        fn send(&self, request: &str, user: Option<&User>, body: &[u8]) -> (u16, Vec<u8>) {
            let address = (Ipv4Addr::LOCALHOST, self.port);
            let mut stream = TcpStream::connect(address).expect("it listens");
            stream.set_read_timeout(Some(PATIENCE)).expect("a timeout");
            let bearer = user.map_or_else(String::new, |user| {
                format!("authorization: Bearer {}\r\n", user.token)
            });
            write!(
                stream,
                "{request} HTTP/1.1\r\nhost: localhost\r\nconnection: close\r\n{bearer}\
                 content-type: application/json\r\ncontent-length: {}\r\n\r\n",
                body.len()
            )
            .expect("the head is sent");
            stream.write_all(body).expect("the body is sent");
            let mut answer = Vec::new();
            stream.read_to_end(&mut answer).expect("the whole answer");
            let end = answer.windows(4).position(|four| four == b"\r\n\r\n");
            let body = answer.split_off(end.expect("a head") + 4);
            let head = String::from_utf8(answer).expect("a head in ASCII");
            let status = head.split_whitespace().nth(1).expect("a status");
            (status.parse().expect("a number"), body)
        }

        /// The same, for an answer that is JSON.
        fn json(&self, request: &str, user: Option<&User>, body: &Value) -> (u16, Value) {
            let (status, body) = self.send(request, user, body.to_string().as_bytes());
            let body = match body.as_slice() {
                [] => Value::Null,
                body => serde_json::from_slice(body).expect("JSON"),
            };
            (status, body)
        }

        fn sign_up(&self, name: &str) -> User {
            let mut account = json!({
                "email": format!("{name}@example.com"),
                // Made up as it runs: a literal would be a password in the
                // code.
                "password": Uuid::now_v7().to_string(),
            });
            let credentials = account.clone();
            account["name"] = json!(name);
            let (status, session) = self.json("POST /api/v1/auth/sign-up", None, &account);
            assert_eq!(status, 201, "{session}");
            User::of(&session, credentials)
        }

        /// The same user, in a session that this server knows: it refuses the
        /// tokens of before it started.
        fn sign_in(&self, user: &User) -> User {
            let credentials = user.credentials.clone();
            let (status, session) = self.json("POST /api/v1/auth/sign-in", None, &credentials);
            assert_eq!(status, 200, "{session}");
            User::of(&session, credentials)
        }

        /// Uploads a file of `user`'s that holds `content`, and returns its
        /// path.
        fn upload(&self, user: &User, content: &str) -> String {
            let request = "POST /api/v1/files?name=notes.json";
            let (status, file) = self.send(request, Some(user), content.as_bytes());
            let file: Value = serde_json::from_slice(&file).expect("JSON");
            assert_eq!(status, 201, "{file}");
            format!("/api/v1/files/{}", file["id"].as_str().expect("an id"))
        }

        /// Checks that it answers `request` as it answers a path that no
        /// route has.
        fn assert_unknown(&self, request: &str, user: Option<&User>) {
            let (status, body) = self.json(request, user, &json!({}));
            assert_eq!(status, 404, "{request}: {body}");
            assert_eq!(body["code"], "request.unknown_route", "{request}");
        }
    }

    impl Drop for Serving {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    /// Waits until `holds`.
    fn wait_until(what: &str, holds: impl Fn() -> bool) {
        let deadline = Instant::now() + PATIENCE;
        while !holds() {
            assert!(Instant::now() < deadline, "not in a minute: {what}");
            thread::sleep(Duration::from_millis(50));
        }
    }

    /// What `sql` finds first in `database`, as text.
    fn first(database: &Database, sql: &'static str) -> Option<String> {
        let runtime = tokio::runtime::Runtime::new().expect("a runtime");
        runtime
            .block_on(async {
                let mut connection = sqlx::PgConnection::connect(&database.url).await?;
                sqlx::query_scalar(sql)
                    .fetch_optional(&mut connection)
                    .await
            })
            .unwrap_or_else(|err: sqlx::Error| panic!("{sql}: {err}"))
    }

    /// A database of the test's own.
    fn new_database(test: &str) -> Database {
        Database::create(
            test,
            &std::env::var("DATABASE_URL").expect("DATABASE_URL is set"),
        )
    }

    /// The message of a line of the log, and the line.
    fn logged<'a>(lines: &'a [Value], message: &str) -> &'a Value {
        let said = |line: &&Value| line["fields"]["message"].as_str() == Some(message);
        lines.iter().find(said).unwrap_or_else(|| {
            panic!("it never logged {message:?}: {lines:#?}");
        })
    }

    /// Gives `user` the admin's role.
    fn make_admin(database: &Database, dir: &Path, user: &User) {
        let env = [
            ("DATABASE_URL", database.url.as_str()),
            ("DATABASE_RUN_MIGRATIONS", "false"),
        ];
        let (output, stderr) = run(&["grant-role", &user.id, "admin"], dir, &env);
        assert!(output.status.success(), "{stderr}");
    }

    /// How many files' contents `dir` holds, where `serve` ran with no
    /// setting for them.
    fn contents(dir: &Path) -> usize {
        match fs::read_dir(dir.join("data/files")) {
            Ok(files) => files.count(),
            Err(_) => 0,
        }
    }

    /// What a start says is on, in what it logged. A project's own modules
    /// come last.
    fn on(lines: &[Value]) -> String {
        let said = "the APIs and modules that are on, beside those that always are";
        let on = logged(lines, said)["fields"]["on"].as_str();
        on.expect("what is on").to_owned()
    }

    /// Sets `feature`'s rollout on `serving`, as `admin`.
    fn set_rollout(serving: &Serving, admin: &User, feature: &str, rollout: &Value) {
        let put = format!("PUT /api/v1/features/{feature}");
        let (status, body) = serving.json(&put, Some(admin), rollout);
        assert_eq!(status, 200, "{body}");
    }

    /// Stores a content that no file record names in `dir`, where `serve` ran
    /// with no setting for them, as if three days ago.
    fn unused_content(dir: &Path) -> PathBuf {
        let unused = dir.join("data/files").join(NOBODY);
        let file = fs::File::create(&unused).expect("the file is made");
        let long_ago = SystemTime::now() - Duration::from_secs(3 * 24 * 60 * 60);
        file.set_modified(long_ago).expect("its time is set");
        unused
    }

    /// The feature by which the daily sweep removes such contents.
    const SWEEP: &str = "files:SweepUnusedContent";

    /// Finds a page of that sweep, while one is queued.
    const SWEEPING: &str = "SELECT kind FROM jobs.jobs WHERE kind = 'files:SweepUnusedContent'";

    /// Has the jobs that wait for their time run at once, as the sweep's pass,
    /// which waits for midnight, or one that failed.
    fn run_what_waits(database: &Database) {
        first(
            database,
            "UPDATE jobs.jobs SET run_at = now() RETURNING kind",
        );
    }

    /// Finds the schema of the files module, once it is there.
    const SCHEMA: &str = "SELECT nspname::text FROM pg_namespace WHERE nspname = 'files'";

    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn with_nothing_set_serve_has_neither_graphql_nor_files() {
        let database = new_database("nothing_set");
        let dir = tempfile::tempdir().expect("a new directory");
        // So no directory `data/files` can be made, and no file stored.
        fs::write(dir.path().join("data"), "").expect("the file is written");

        let serving = Serving::start(&database, dir.path(), &[]);
        let ada = serving.sign_up("ada");

        for request in ["POST /graphql", "GET /graphql", "GET /api/v1/files"] {
            serving.assert_unknown(request, Some(&ada));
        }
        serving.assert_unknown("POST /api/v1/files?name=notes.txt", Some(&ada));
        assert_eq!(first(&database, SCHEMA), None);
        let lines = serving.stop();
        let on = on(&lines);
        assert!(!on.contains("graphql") && !on.contains("files"), "{on}");
        // Which database it asked, for whoever has lost the module's own.
        let off = logged(
            &lines,
            "this module is off, and has no tables on the database that this variable names: \
             nothing of it runs",
        );
        assert_eq!(off["fields"]["module"], "files");
        assert_eq!(off["fields"]["variable"], "DATABASE_URL");
    }

    /// Everything of the module's that a user keeps.
    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn a_module_that_is_turned_off_still_has_a_deleted_users_data_erased() {
        let database = new_database("turned_off");
        let dir = tempfile::tempdir().expect("a new directory");
        let both = [("FILES_ENABLED", "true"), ("APP_GRAPHQL", "true")];
        let serving = Serving::start(&database, dir.path(), &both);
        let [ada, bob, admin] = ["ada", "bob", "admin"].map(|name| serving.sign_up(name));
        make_admin(&database, dir.path(), &admin);
        serving.upload(&ada, r#""of ada's""#);
        let kept = serving.upload(&bob, r#""of bob's""#);
        assert_eq!(contents(dir.path()), 2);
        let said = on(&serving.stop());
        assert!(
            said.starts_with("graphql (APP_GRAPHQL), files (FILES_ENABLED)"),
            "{said}"
        );

        let graphql = [("APP_GRAPHQL", "true")];
        let serving = Serving::start(&database, dir.path(), &graphql);
        let [bob, admin] = [&bob, &admin].map(|user| serving.sign_in(user));
        serving.assert_unknown(&format!("GET {kept}"), Some(&bob));
        let query = json!({ "query": "{ files { items { id } } }" });
        let (_, answer) = serving.json("POST /graphql", Some(&bob), &query);
        let said = answer["errors"][0]["message"].as_str().expect("an error");
        assert!(said.starts_with(r#"Unknown field "files""#), "{answer}");
        let delete = format!("DELETE /api/v1/users/{}", ada.id);
        let (status, body) = serving.json(&delete, Some(&admin), &Value::Null);
        assert_eq!(status, 204, "{body}");
        wait_until("her content is deleted", || contents(dir.path()) == 1);
        let lines = serving.stop();
        // Where the files are, for whoever forgot.
        let left = logged(
            &lines,
            "this module is off, and ran before: its data stays, its jobs still run, and a \
             deleted user's data is still erased from it",
        );
        assert_eq!(left["fields"]["module"], "files");
        assert_eq!(left["fields"]["storage"], "the directory data/files");

        let serving = Serving::start(&database, dir.path(), &both);
        let bob = serving.sign_in(&bob);
        let (status, content) = serving.send(&format!("GET {kept}/content"), Some(&bob), b"");
        assert_eq!((status, content.as_slice()), (200, &br#""of bob's""#[..]));
        let files = "SELECT count(*)::text FROM files.files";
        assert_eq!(first(&database, files).as_deref(), Some("1"));
        serving.stop();
    }

    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn a_module_that_is_on_without_tables_stops_what_does_not_make_them() {
        let database = new_database("not_migrated");
        let dir = tempfile::tempdir().expect("a new directory");
        let url = ("DATABASE_URL", database.url.as_str());
        let on = ("FILES_ENABLED", "true");
        let (migrated, stderr) = run(&["migrate"], dir.path(), &[url]);
        assert!(migrated.status.success(), "{stderr}");
        assert_eq!(first(&database, SCHEMA), None);

        for command in ["serve", "work"] {
            let env = [url, on, ("DATABASE_RUN_MIGRATIONS", "false")];
            let (output, stderr) = run(&[command], dir.path(), &env);
            assert_eq!(output.status.code(), Some(1), "{command}: {stderr}");
            assert!(
                stderr.contains(
                    "the database has no tables of files, and this command does not make them \
                     (DATABASE_RUN_MIGRATIONS=false): run `bento migrate` first"
                ),
                "{command}: {stderr}"
            );
        }

        // `migrations` lists what `migrate` would run, with the same switches.
        let pending = |env: &[(&str, &str)]| {
            let (output, stderr) = run(&["migrations"], dir.path(), env);
            assert!(output.status.success(), "{stderr}");
            let lines = String::from_utf8(output.stdout).expect("text");
            lines.lines().any(|line| line.starts_with("files\t"))
        };
        assert!(!pending(&[url]));
        assert!(pending(&[url, on]));
        let (migrated, stderr) = run(&["migrate"], dir.path(), &[url, on]);
        assert!(migrated.status.success(), "{stderr}");
        assert_eq!(first(&database, SCHEMA).as_deref(), Some("files"));
        // From now on it is migrated, on or off.
        assert!(pending(&[url]));
    }

    /// It still deletes the files of a user who is deleted, wherever they
    /// are, but takes no upload.
    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn a_module_that_is_off_and_ran_before_still_reads_its_settings() {
        let database = new_database("settings_left");
        let dir = tempfile::tempdir().expect("a new directory");
        let url = ("DATABASE_URL", database.url.as_str());
        let (migrated, stderr) = run(&["migrate"], dir.path(), &[url, ("FILES_ENABLED", "true")]);
        assert!(migrated.status.success(), "{stderr}");
        // No directory `data/files` can be made.
        fs::write(dir.path().join("data"), "").expect("the file is written");

        // As where a project that never took an upload leaves them off.
        Serving::start(&database, dir.path(), &[]).stop();
        let s3 = [url, ("FILES_STORAGE", "s3")];
        for command in [&["serve"][..], &["work"], &["grant-role", NOBODY, "admin"]] {
            let (output, stderr) = run(command, dir.path(), &s3);
            assert_eq!(output.status.code(), Some(1), "{command:?}: {stderr}");
            for says in [
                "the files module is off, but it ran before",
                "FILES_S3_BUCKET",
            ] {
                assert!(stderr.contains(says), "{command:?}: {stderr}");
            }
        }
        // One that is not UTF-8 is not taken for one that is not set.
        let output = command(&["grant-role", NOBODY, "admin"], dir.path(), &[url])
            .env("FILES_STORAGE", OsStr::from_bytes(b"\xff"))
            .output()
            .expect("the binary runs");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("for FILES_STORAGE"), "{stderr}");
        // Nothing but a build of the modules needs them.
        let (migrated, stderr) = run(&["migrate"], dir.path(), &s3);
        assert!(migrated.status.success(), "{stderr}");
    }

    /// Nobody could stop its removals: their feature is gone with the module.
    /// A pass that was queued while both were on only counts.
    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn the_daily_sweep_of_unused_contents_rests_while_the_files_module_is_off() {
        let database = new_database("sweep_rests");
        let dir = tempfile::tempdir().expect("a new directory");
        let serving = Serving::start(&database, dir.path(), &[("FILES_ENABLED", "true")]);
        let [ada, admin] = ["ada", "admin"].map(|name| serving.sign_up(name));
        make_admin(&database, dir.path(), &admin);
        serving.upload(&ada, r#""of ada's""#);
        set_rollout(&serving, &admin, SWEEP, &json!({ "everyone": true }));
        wait_until("a pass is queued", || first(&database, SWEEPING).is_some());
        serving.stop();
        let unused = unused_content(dir.path());

        run_what_waits(&database);
        let serving = Serving::start(&database, dir.path(), &[]);
        wait_until("the pass ends, and no other is queued", || {
            first(&database, SWEEPING).is_none()
        });
        let lines = serving.stop();
        let counted = logged(
            &lines,
            "the sweep of the contents that no file record names counted the store",
        );
        let fields = ["used", "unused", "removing"].map(|name| &counted["fields"][name]);
        assert_eq!(fields, [&json!(1), &json!(1), &json!(false)]);
        assert!(unused.exists());
        // Nothing takes the feature for one that was left out by mistake.
        let undeclared =
            "a feature that no module declares is off; list it in its module's FEATURES";
        assert!(
            lines
                .iter()
                .all(|line| line["fields"]["message"] != undeclared)
        );
    }

    /// No server keeps what it read of a rollout.
    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn a_feature_changes_on_every_server_from_the_next_request_and_the_next_job() {
        let database = new_database("flags_shared");
        let dir = tempfile::tempdir().expect("a new directory");
        let files = [("FILES_ENABLED", "true")];
        let [one, other] = [(); 2].map(|()| Serving::start(&database, dir.path(), &files));
        let admin = one.sign_up("admin");
        make_admin(&database, dir.path(), &admin);
        let enabled_on = |serving: &Serving| {
            let enabled = "GET /api/v1/features/enabled";
            let (status, body) = serving.json(enabled, None, &Value::Null);
            assert_eq!(status, 200, "{body}");
            body
        };
        let apps = "identity:ConnectedApps";

        set_rollout(&one, &admin, apps, &json!({ "everyone": true }));
        assert_eq!(enabled_on(&other), json!([apps]));
        set_rollout(&other, &admin, apps, &json!({}));
        assert_eq!(enabled_on(&one), json!([]));

        one.upload(&admin, r#""in use""#);
        let unused = unused_content(dir.path());
        wait_until("a pass is queued", || first(&database, SWEEPING).is_some());
        set_rollout(&one, &admin, SWEEP, &json!({ "everyone": true }));
        // So that the other runs the jobs.
        one.stop();
        run_what_waits(&database);
        wait_until("it is removed", || !unused.exists());
        assert_eq!(contents(dir.path()), 1, "the file's stays");
    }

    /// Nothing can tell whether the feature is on: the job neither goes on,
    /// nor takes it for off.
    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn a_job_whose_feature_cannot_be_read_is_tried_again_and_done_once_it_can() {
        let database = new_database("flag_unreadable");
        let dir = tempfile::tempdir().expect("a new directory");
        let serving = Serving::start(&database, dir.path(), &[("FILES_ENABLED", "true")]);
        let admin = serving.sign_up("admin");
        make_admin(&database, dir.path(), &admin);
        serving.upload(&admin, r#""in use""#);
        let unused = unused_content(dir.path());
        set_rollout(&serving, &admin, SWEEP, &json!({ "everyone": true }));
        wait_until("a pass is queued", || first(&database, SWEEPING).is_some());

        first(&database, "ALTER TABLE features.rollouts RENAME TO away");
        run_what_waits(&database);
        let failed = "SELECT kind FROM jobs.jobs \
                      WHERE encrypted_last_error IS NOT NULL AND lease IS NULL";
        wait_until("a page fails", || first(&database, failed).is_some());
        assert!(unused.exists());
        first(&database, "ALTER TABLE features.away RENAME TO rollouts");
        run_what_waits(&database);
        wait_until("it is removed", || !unused.exists());
        assert_eq!(contents(dir.path()), 1, "the file's stays");
        let dead = "SELECT kind FROM jobs.dead_jobs";
        assert_eq!(first(&database, dead), None);
    }

    /// Whoever turned the module off may have dropped its settings too.
    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn a_deleted_users_file_is_not_forgotten_where_no_setting_says_any_more_where_it_is() {
        let database = new_database("settings_lost");
        let dir = tempfile::tempdir().expect("a new directory");
        let serving = Serving::start(&database, dir.path(), &[("FILES_ENABLED", "true")]);
        let [ada, admin] = ["ada", "admin"].map(|name| serving.sign_up(name));
        make_admin(&database, dir.path(), &admin);
        serving.upload(&ada, r#""of ada's""#);
        serving.stop();

        let elsewhere = [("FILES_LOCAL_DIR", "elsewhere")];
        let serving = Serving::start(&database, dir.path(), &elsewhere);
        let delete = format!("DELETE /api/v1/users/{}", ada.id);
        let (status, body) = serving.json(&delete, Some(&serving.sign_in(&admin)), &Value::Null);
        assert_eq!(status, 204, "{body}");
        let failed = "SELECT kind FROM jobs.jobs \
                      WHERE kind = 'users:EraseUserData' AND encrypted_last_error IS NOT NULL";
        wait_until("the erasure fails", || first(&database, failed).is_some());
        let record = "SELECT blob_key FROM files.files";
        let key = first(&database, record).expect("its record stays too");
        assert_eq!(contents(dir.path()), 1);
        let lines = serving.stop();
        let why = logged(
            &lines,
            "could not erase a deleted user's data in a module; the job tries again",
        );
        assert_eq!(why["fields"]["module"], "files");
        let error = why["fields"]["error"].as_str().expect("a reason");
        let says = format!("nothing is stored under {key} where this server looks");
        assert!(error.contains(&says), "{error}");

        // Told again, it finds the file. The job is due later.
        let again = Serving::start(&database, dir.path(), &[]);
        first(
            &database,
            "UPDATE jobs.jobs SET run_at = now() RETURNING kind",
        );
        wait_until("her content is deleted", || contents(dir.path()) == 0);
        wait_until("so is its record", || first(&database, record).is_none());
        again.stop();
    }

    /// As where a worker lacks the switch that the server has.
    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn what_lacks_a_module_that_another_turned_on_does_not_say_that_a_user_is_erased() {
        let database = new_database("lacks_a_module");
        let dir = tempfile::tempdir().expect("a new directory");
        let without = Serving::start(&database, dir.path(), &[]);
        let [ada, admin] = ["ada", "admin"].map(|name| without.sign_up(name));
        make_admin(&database, dir.path(), &admin);
        let another = [("FILES_ENABLED", "true"), ("APP_RUN_WORKERS", "false")];
        let another = Serving::start(&database, dir.path(), &another);
        another.upload(&another.sign_in(&ada), r#""of ada's""#);
        another.stop();

        let delete = format!("DELETE /api/v1/users/{}", ada.id);
        let (status, body) = without.json(&delete, Some(&admin), &Value::Null);
        assert_eq!(status, 204, "{body}");

        let failed = "SELECT kind FROM jobs.jobs \
                      WHERE kind = 'users:EraseUserData' AND encrypted_last_error IS NOT NULL";
        wait_until("the erasure fails", || first(&database, failed).is_some());
        assert_eq!(contents(dir.path()), 1);
        let lines = without.stop();
        let why = logged(
            &lines,
            "could not erase a deleted user's data in a module; the job tries again",
        );
        assert_eq!(why["fields"]["module"], "files");
        let error = why["fields"]["error"].as_str().expect("a reason");
        let says = "the files module has run since this process started without it: start this \
                    process again, with FILES_ENABLED as the other processes have it";
        assert!(error.contains(says), "{error}");

        // Started again, it finds the module's tables. The job is due later.
        let again = Serving::start(&database, dir.path(), &[]);
        first(
            &database,
            "UPDATE jobs.jobs SET run_at = now() RETURNING kind",
        );
        wait_until("her content is deleted", || contents(dir.path()) == 0);
        again.stop();
    }
}
