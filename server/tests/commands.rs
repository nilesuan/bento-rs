//! The binary's commands where what they do not use is missing. Where files
//! cannot be written, as in a read-only container without a volume, `serve`
//! and `work` refuse to start, and say why, while the one-off commands, which
//! store no files, still run. While the identity provider or RabbitMQ is
//! down, `serve`, which checks tokens and queues jobs, refuses to start, and
//! so does `work` without RabbitMQ, while `work` without the provider, and the
//! commands that repair access without either, still run. Where SES's
//! settings name no region, `work`, and `serve` while it runs the workers,
//! which send email, refuse to start, while `serve` without them, and the
//! other commands, which read none of those settings, still run. A pool of
//! no connections is refused as every command starts, with an error rather
//! than a panic. GraphiQL without introspection stops `serve`, the one
//! command that serves GraphQL, before it reaches anything, while `migrate`
//! still runs. Processes that migrate a database at once take turns: three
//! `migrate` started together all succeed and leave no index invalid, and
//! one that waits for its turn says so once.

// These are tests: a panic in one, or in a helper of one, fails that
// test, as it should (ADR 0063).
#![allow(clippy::indexing_slicing, clippy::panic, clippy::string_slice)]
#![cfg(unix)]

#[path = "support/database.rs"]
mod database;

use std::{
    fs,
    io::{BufRead, BufReader},
    net::{Ipv4Addr, TcpListener},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use database::Database;
use platform::database::MIGRATION_LOCK;
use sqlx::{Connection as _, PgConnection};

// The tests are in a module named after the integration whose service
// they need, which CI selects them by (xtask/src/integrations.rs).
mod binary {
    use super::*;

    const JWT_SECRET: (&str, &str) = ("AUTH_JWT_SECRET", "commands-test-only-0123456789abcdef");

    /// The binary, run in `dir` with only these variables. The settings that
    /// choose a backend are given, so that a `.env` above `dir`, which the
    /// binary would read for what is not set, changes nothing that matters.
    fn bento(args: &[&str], database: &str, dir: &Path, files: &Path) -> Output {
        bento_with(args, database, dir, files, &[JWT_SECRET])
    }

    /// As [`bento`], with `env` instead of its `AUTH_JWT_SECRET`. `env` may
    /// set again what [`bento`] sets.
    fn bento_with(
        args: &[&str],
        database: &str,
        dir: &Path,
        files: &Path,
        env: &[(&str, &str)],
    ) -> Output {
        command(args, database, dir, files, env)
            .output()
            .expect("the binary runs")
    }

    /// The command that [`bento_with`] runs.
    fn command(
        args: &[&str],
        database: &str,
        dir: &Path,
        files: &Path,
        env: &[(&str, &str)],
    ) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_bento"));
        command
            .env_clear()
            .current_dir(dir)
            .envs([
                ("DATABASE_URL", database),
                ("MAIL_TRANSPORT", "log"),
                ("FILES_STORAGE", "local"),
                ("FILES_LOCAL_DIR", files.to_str().expect("a UTF-8 path")),
                ("JOBS_QUEUE", "postgres"),
            ])
            .envs(env.iter().copied())
            .args(args);
        command
    }

    /// A new directory of the test's own, that this process cannot write, and
    /// that is removed when dropped.
    struct ReadOnly(tempfile::TempDir);

    impl ReadOnly {
        /// `None` where the process writes whatever the mode says, as root
        /// does: there, nothing can be shown.
        fn new() -> Option<Self> {
            let dir = tempfile::Builder::new()
                .prefix("bento-commands-")
                .tempdir()
                .expect("a new directory");
            fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o555))
                .expect("make it read-only");
            let dir = Self(dir);
            fs::File::create(dir.path().join("root"))
                .is_err()
                .then_some(dir)
        }

        fn path(&self) -> &Path {
            self.0.path()
        }

        /// A directory in this one, which cannot be made.
        fn absent(&self) -> PathBuf {
            self.path().join("files")
        }
    }

    impl Drop for ReadOnly {
        /// Writable again, so that the directory can be removed after this.
        fn drop(&mut self) {
            let _ = fs::set_permissions(self.path(), fs::Permissions::from_mode(0o755));
        }
    }

    #[test]
    fn serve_and_work_stop_at_once_when_files_cannot_be_written() {
        let Some(dir) = ReadOnly::new() else {
            return;
        };
        // Nothing answers there: the check comes before the database.
        let nowhere = "postgres://nobody@127.0.0.1:1/none";

        // A directory that cannot be written, and one that cannot be made.
        for files in [dir.path().to_owned(), dir.absent()] {
            for command in ["serve", "work"] {
                let output = bento(&[command], nowhere, dir.path(), &files);
                let stderr = String::from_utf8_lossy(&output.stderr);
                assert!(!output.status.success(), "{command} started: {stderr}");
                let expected = format!("FILES_LOCAL_DIR {} cannot be written", files.display());
                assert!(
                    stderr.contains(&expected) && stderr.contains("FILES_STORAGE=s3"),
                    "{command}: {stderr}"
                );
            }
        }
    }

    #[test]
    fn a_pool_of_no_connections_stops_a_command_with_an_error() {
        let dir = tempfile::tempdir().expect("a new directory");
        // Nothing answers there: the setting is read before anything connects.
        let nowhere = "postgres://nobody@127.0.0.1:1/none";

        let output = bento_with(
            &["migrate"],
            nowhere,
            dir.path(),
            dir.path(),
            &[JWT_SECRET, ("DATABASE_MAX_CONNECTIONS", "0")],
        );
        let stderr = String::from_utf8_lossy(&output.stderr);

        assert_eq!(output.status.code(), Some(1), "{stderr}");
        assert!(
            stderr.contains("invalid value \"0\" for DATABASE_MAX_CONNECTIONS"),
            "{stderr}"
        );
        assert!(!stderr.contains("panicked"), "{stderr}");
    }

    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn one_off_commands_run_where_files_cannot_be_written() {
        let database = Database::create(
            "commands",
            &std::env::var("DATABASE_URL").expect("DATABASE_URL is set"),
        );
        let Some(dir) = ReadOnly::new() else {
            return;
        };
        // Missing, and it cannot be made: the commands neither make it nor
        // write in it.
        let files = dir.absent();

        let migrate = bento(&["migrate"], &database.url, dir.path(), &files);
        let stderr = String::from_utf8_lossy(&migrate.stderr);
        assert!(migrate.status.success(), "{stderr}");

        // It gets through startup, with every module wired, to its own error.
        // attach-policy and detach-policy start the same way.
        let email = format!("nobody-{}@example.com", std::process::id());
        let grant = bento(
            &["grant-role", &email, "admin"],
            &database.url,
            dir.path(),
            &files,
        );
        let stderr = String::from_utf8_lossy(&grant.stderr);
        assert!(
            stderr.contains(&format!("no user has the email {email:?}")),
            "{stderr}"
        );
        assert!(!stderr.contains("FILES_LOCAL_DIR"), "{stderr}");
        assert!(!files.exists(), "the commands made FILES_LOCAL_DIR");
    }

    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn migrate_needs_no_jwt_secret_and_the_other_commands_do() {
        let database = Database::create(
            "secret",
            &std::env::var("DATABASE_URL").expect("DATABASE_URL is set"),
        );
        let dir = tempfile::tempdir().expect("a directory");
        let files = dir.path().join("files");

        let migrate = bento_with(&["migrate"], &database.url, dir.path(), &files, &[]);
        let stderr = String::from_utf8_lossy(&migrate.stderr);
        assert!(migrate.status.success(), "{stderr}");

        let grant = bento_with(
            &["grant-role", "nobody@example.com", "admin"],
            &database.url,
            dir.path(),
            &files,
            &[],
        );
        let stderr = String::from_utf8_lossy(&grant.stderr);
        assert!(!grant.status.success(), "{stderr}");
        assert!(stderr.contains("AUTH_JWT_SECRET"), "{stderr}");
    }

    /// Whether `stderr` names both of GraphiQL's settings.
    fn names_graphiqls_settings(stderr: &str) -> bool {
        stderr.contains("APP_GRAPHIQL") && stderr.contains("APP_GRAPHQL_INTROSPECTION")
    }

    #[test]
    fn serve_stops_at_once_with_graphiql_but_not_introspection() {
        let dir = tempfile::tempdir().expect("a new directory");
        // Nothing answers there: the check comes before the database.
        let nowhere = "postgres://nobody@127.0.0.1:1/none";
        let port = free_port();

        for introspection in ["", "false"] {
            let mut env = vec![
                JWT_SECRET,
                ("APP_GRAPHIQL", "true"),
                ("APP_PORT", port.as_str()),
            ];
            if !introspection.is_empty() {
                env.push(("APP_GRAPHQL_INTROSPECTION", introspection));
            }
            let (started, stderr) =
                run_to_the_end(command(&["serve"], nowhere, dir.path(), dir.path(), &env));

            assert!(!started, "serve started");
            assert!(names_graphiqls_settings(&stderr), "{stderr}");
            assert!(!stderr.contains("connecting to the databases"), "{stderr}");
        }
    }

    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn migrate_runs_with_graphiql_alone_and_serve_does_not_start() {
        let database = Database::create(
            "graphiql",
            &std::env::var("DATABASE_URL").expect("DATABASE_URL is set"),
        );
        let dir = tempfile::tempdir().expect("a directory");
        let files = dir.path().join("files");
        let port = free_port();
        let env = [
            JWT_SECRET,
            ("APP_GRAPHIQL", "true"),
            ("APP_PORT", port.as_str()),
        ];

        // It serves no GraphQL, so GraphiQL's settings do not stop it.
        let migrate = bento_with(&["migrate"], &database.url, dir.path(), &files, &env);
        let stderr = String::from_utf8_lossy(&migrate.stderr);
        assert!(migrate.status.success(), "{stderr}");
        assert!(!names_graphiqls_settings(&stderr), "{stderr}");

        // GraphiQL reads the schema by introspection, which is off.
        let (started, stderr) =
            run_to_the_end(command(&["serve"], &database.url, dir.path(), &files, &env));
        assert!(!started, "serve started");
        assert!(names_graphiqls_settings(&stderr), "{stderr}");
    }

    /// `host:port` on this machine, where nothing listens: a connection to it
    /// is refused at once.
    fn refused() -> String {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("a free port");
        let address = listener.local_addr().expect("a bound address");
        drop(listener);
        address.to_string()
    }

    /// A free port on this machine, so that a `serve` that started by mistake
    /// would not take another's.
    fn free_port() -> String {
        refused().rsplit(':').next().expect("a port").to_owned()
    }

    /// An identity provider and a RabbitMQ that refuse every connection.
    struct Down {
        issuer: String,
        broker: String,
    }

    impl Down {
        fn new() -> Self {
            Self {
                issuer: format!("http://{}", refused()),
                broker: format!("amqp://{}", refused()),
            }
        }

        /// The provider keeps the accounts.
        fn provider(&self) -> [(&str, &str); 3] {
            [
                ("AUTH_PROVIDER", "oidc"),
                ("AUTH_OIDC_ISSUER", &self.issuer),
                ("AUTH_OIDC_AUDIENCE", "bento"),
            ]
        }

        /// Jobs wait in RabbitMQ.
        fn broker(&self) -> [(&str, &str); 2] {
            [
                ("JOBS_QUEUE", "rabbitmq"),
                ("JOBS_RABBITMQ_URL", &self.broker),
            ]
        }
    }

    /// Whether `child` succeeded, and what it wrote on stderr, once it ends,
    /// within a minute. Killed if it is still running then.
    fn ended(mut child: Child) -> (bool, String) {
        let deadline = Instant::now() + Duration::from_secs(60);
        while child.try_wait().expect("its status").is_none() {
            if Instant::now() > deadline {
                let _ = child.kill();
                panic!("it is still running after a minute");
            }
            thread::sleep(Duration::from_millis(50));
        }
        let output = child.wait_with_output().expect("its output");
        (
            output.status.success(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    }

    /// Runs `command` until it logs a line that holds `said`, within a minute,
    /// then stops it with SIGTERM, and checks that it stops cleanly. It must
    /// listen for SIGTERM by the time it logs that.
    fn runs_until_told_to_stop(mut command: Command, said: &str) {
        let mut child = command
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("the binary runs");
        let (lines, read) = mpsc::channel();
        let stdout = child.stdout.take().expect("its stdout");
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if lines.send(line).is_err() {
                    return;
                }
            }
        });
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            match read.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(line) if line.contains(said) => break,
                Ok(_) => {}
                Err(_) => {
                    let _ = child.kill();
                    let (_, stderr) = ended(child);
                    panic!("it never logged {said:?}: {stderr}");
                }
            }
        }
        let killed = Command::new("kill")
            .args(["-TERM", &child.id().to_string()])
            .status()
            .expect("kill runs");
        assert!(killed.success());
        let (stopped, stderr) = ended(child);
        assert!(stopped, "it did not stop cleanly: {stderr}");
    }

    /// `command` run until it ends, with only its stderr kept.
    fn run_to_the_end(mut command: Command) -> (bool, String) {
        ended(
            command
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()
                .expect("the binary runs"),
        )
    }

    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn the_commands_that_repair_access_run_while_the_provider_and_rabbitmq_are_down() {
        let database = Database::create(
            "outage",
            &std::env::var("DATABASE_URL").expect("DATABASE_URL is set"),
        );
        let dir = tempfile::tempdir().expect("a directory");
        let files = dir.path().join("files");
        let down = Down::new();
        let env: Vec<_> = down.provider().into_iter().chain(down.broker()).collect();
        let run = |args: &[&str]| bento_with(args, &database.url, dir.path(), &files, &env);

        let migrate = run(&["migrate"]);
        let stderr = String::from_utf8_lossy(&migrate.stderr);
        assert!(migrate.status.success(), "{stderr}");

        // Admins locked out, and back in.
        for (args, said) in [
            (
                ["detach-policy", "admin", "AdministratorAccess"],
                "AdministratorAccess is detached from admin",
            ),
            (
                ["attach-policy", "admin", "AdministratorAccess"],
                "AdministratorAccess is attached to admin",
            ),
        ] {
            let output = run(&args);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success(), "{args:?}: {stderr}");
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(stdout.contains(said), "{args:?}: {stdout}");
        }

        // Through startup to its own error: nobody has signed up.
        let grant = run(&["grant-role", "nobody@example.com", "admin"]);
        let stderr = String::from_utf8_lossy(&grant.stderr);
        assert!(
            stderr.contains(r#"no user has the email "nobody@example.com""#),
            "{stderr}"
        );
    }

    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn work_runs_while_the_provider_is_down_and_serve_does_not_start() {
        let database = Database::create(
            "outage_work",
            &std::env::var("DATABASE_URL").expect("DATABASE_URL is set"),
        );
        let dir = tempfile::tempdir().expect("a directory");
        let files = dir.path().join("files");
        let down = Down::new();
        let port = free_port();
        let mut env = vec![("LOG_FORMAT", "json"), ("APP_PORT", port.as_str())];
        env.extend(down.provider());

        // It checks tokens: no instance takes requests without the keys.
        let (started, stderr) =
            run_to_the_end(command(&["serve"], &database.url, dir.path(), &files, &env));
        assert!(!started, "serve started");
        assert!(
            stderr.contains("setting up the identity provider"),
            "{stderr}"
        );

        // `work` listens for SIGTERM before it starts its workers, and so
        // before it logs this: a SIGTERM from then on stops it cleanly.
        runs_until_told_to_stop(
            command(&["work"], &database.url, dir.path(), &files, &env),
            "running background jobs",
        );
    }

    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn serve_and_work_do_not_start_while_rabbitmq_is_down() {
        let database = Database::create(
            "outage_queue",
            &std::env::var("DATABASE_URL").expect("DATABASE_URL is set"),
        );
        let dir = tempfile::tempdir().expect("a directory");
        let files = dir.path().join("files");
        let down = Down::new();
        let port = free_port();
        let mut env = vec![JWT_SECRET, ("APP_PORT", port.as_str())];
        env.extend(down.broker());

        for args in ["serve", "work"] {
            let (started, stderr) =
                run_to_the_end(command(&[args], &database.url, dir.path(), &files, &env));
            assert!(!started, "{args} started");
            assert!(stderr.contains("JOBS_RABBITMQ_URL"), "{args}: {stderr}");
        }
    }

    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn only_the_commands_that_send_email_need_ses_settings() {
        let database = Database::create(
            "ses_settings",
            &std::env::var("DATABASE_URL").expect("DATABASE_URL is set"),
        );
        let dir = tempfile::tempdir().expect("a directory");
        let files = dir.path().join("files");
        let missing = |name: &str| {
            dir.path()
                .join(name)
                .to_str()
                .expect("a UTF-8 path")
                .to_owned()
        };
        let (config, credentials) = (missing("aws-config"), missing("aws-credentials"));
        let port = free_port();
        // No region anywhere: none set, no profile, and no instance metadata.
        let env = [
            JWT_SECRET,
            ("APP_PORT", port.as_str()),
            ("MAIL_TRANSPORT", "ses"),
            ("AWS_CONFIG_FILE", config.as_str()),
            ("AWS_SHARED_CREDENTIALS_FILE", credentials.as_str()),
            ("AWS_EC2_METADATA_DISABLED", "true"),
        ];
        let run = |args: &[&str]| bento_with(args, &database.url, dir.path(), &files, &env);

        let migrate = run(&["migrate"]);
        let stderr = String::from_utf8_lossy(&migrate.stderr);
        assert!(migrate.status.success(), "{stderr}");
        for args in [
            ["detach-policy", "admin", "AdministratorAccess"],
            ["attach-policy", "admin", "AdministratorAccess"],
        ] {
            let output = run(&args);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success(), "{args:?}: {stderr}");
        }
        // Through startup to its own error: nobody has signed up.
        let grant = run(&["grant-role", "nobody@example.com", "admin"]);
        let stderr = String::from_utf8_lossy(&grant.stderr);
        assert!(
            stderr.contains(r#"no user has the email "nobody@example.com""#),
            "{stderr}"
        );

        for args in ["serve", "work"] {
            let (started, stderr) =
                run_to_the_end(command(&[args], &database.url, dir.path(), &files, &env));
            assert!(!started, "{args} started");
            assert!(stderr.contains("MAIL_SES_REGION"), "{args}: {stderr}");
        }

        // Without its workers, `serve` sends no email either. It listens for
        // SIGTERM before it logs this.
        let mut env = env.to_vec();
        env.extend([("APP_RUN_WORKERS", "false"), ("LOG_FORMAT", "json")]);
        runs_until_told_to_stop(
            command(&["serve"], &database.url, dir.path(), &files, &env),
            "background workers off",
        );
    }

    /// The number that `sql` reads in `database`.
    fn count(database: &Database, sql: &'static str) -> i64 {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a runtime")
            .block_on(async {
                let mut connection = PgConnection::connect(&database.url).await?;
                let count = sqlx::query_scalar(sql).fetch_one(&mut connection).await?;
                connection.close().await?;
                Ok::<_, sqlx::Error>(count)
            })
            .unwrap_or_else(|err| panic!("{sql}: {err}"))
    }

    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn processes_that_migrate_at_once_take_turns() {
        let admin = std::env::var("DATABASE_URL").expect("DATABASE_URL is set");
        let dir = tempfile::tempdir().expect("a directory");
        let files = dir.path().join("files");

        // Each time on an empty database, where every migration is pending,
        // five of them building an index concurrently.
        for run in 1..=5 {
            let database = Database::create(&format!("migrate_at_once_{run}"), &admin);
            let processes: Vec<Child> = (0..3)
                .map(|_| {
                    command(
                        &["migrate"],
                        &database.url,
                        dir.path(),
                        &files,
                        &[JWT_SECRET],
                    )
                    .stdout(Stdio::null())
                    .stderr(Stdio::piped())
                    .spawn()
                    .expect("the binary runs")
                })
                .collect();
            for process in processes {
                let (migrated, stderr) = ended(process);
                assert!(migrated, "run {run}: {stderr}");
            }
            assert_eq!(
                count(
                    &database,
                    "SELECT count(*) FROM pg_index WHERE NOT indisvalid"
                ),
                0,
                "run {run}: an index was left invalid"
            );
        }
    }

    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn a_migrate_that_waits_its_turn_says_so_once() {
        const WAITING: &str =
            "another process is migrating this database; waiting for it to finish";
        let database = Database::create(
            "migrate_waits",
            &std::env::var("DATABASE_URL").expect("DATABASE_URL is set"),
        );
        let dir = tempfile::tempdir().expect("a directory");
        let files = dir.path().join("files");
        // Another process is migrating.
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a runtime");
        let mut other = runtime
            .block_on(PgConnection::connect(&database.url))
            .expect("a connection");
        runtime
            .block_on(
                sqlx::query("SELECT pg_advisory_lock($1)")
                    .bind(MIGRATION_LOCK)
                    .execute(&mut other),
            )
            .expect("the lock");

        let mut child = command(
            &["migrate"],
            &database.url,
            dir.path(),
            &files,
            &[JWT_SECRET, ("LOG_FORMAT", "json")],
        )
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the binary runs");
        let (lines, read) = mpsc::channel();
        let stdout = child.stdout.take().expect("its stdout");
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if lines.send(line).is_err() {
                    return;
                }
            }
        });
        let mut logged = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(60);
        while !logged.iter().any(|line: &String| line.contains(WAITING)) {
            match read.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(line) => logged.push(line),
                Err(_) => {
                    let _ = child.kill();
                    let (_, stderr) = ended(child);
                    panic!("it never said that it waits: {logged:?} {stderr}");
                }
            }
        }
        // It waits for as long as the other process migrates.
        thread::sleep(Duration::from_millis(500));
        assert!(
            child.try_wait().expect("its status").is_none(),
            "it stopped waiting: {logged:?}"
        );

        runtime
            .block_on(other.close())
            .expect("the other process ends");
        let (migrated, stderr) = ended(child);
        assert!(migrated, "{stderr}");
        logged.extend(read.iter());
        let waiting = logged.iter().filter(|line| line.contains(WAITING)).count();
        assert_eq!(waiting, 1, "{logged:?}");
        assert!(
            logged
                .iter()
                .any(|line| line.contains("migrations applied")),
            "{logged:?}"
        );
    }
}
