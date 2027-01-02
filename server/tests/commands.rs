//! The binary's commands where what they do not use is missing. Where files
//! cannot be written, as in a read-only container without a volume, `serve`
//! and `work` refuse to start, and say why, while the one-off commands, which
//! store no files, still run. While the identity provider or RabbitMQ is
//! down, `serve`, which checks tokens and queues jobs, refuses to start, and
//! so does `work` without RabbitMQ, while `work` without the provider, and the
//! commands that repair access without either, still run: `attach-policy` also
//! makes a built-in role again that somebody deleted. Where SES's
//! settings name no region, or the configured sender refuses the SMTP URL,
//! the sender's address or a provider's API URL, `work`, and `serve` while
//! it runs the workers, which send email, refuse to start, and say what was
//! refused, while `serve` without them, and the other commands, which read
//! none of those settings, still run. `work`, and `serve` while it runs the
//! workers, warn once as they start with `MAIL_TRANSPORT=log` that no email
//! is sent, and `serve` without them, which sends none, does not. Three
//! `serve` started together on a new database all start, and create each
//! built-in role and policy once. A pool of no connections, or of two sizes,
//! is refused as every command starts, with an error rather
//! than a panic. Behind a connection pooler that lends its connections for
//! one transaction at a time, each command that would migrate, as most do
//! unless told not to, stops before it takes a lock there. While
//! `AUTH_JWT_PREVIOUS_SECRETS` lists a secret, each
//! start that wires the modules warns so, once. With a cache server for the
//! identity module, `serve` and `work`, which use its list of revoked
//! tokens, warn once as they start when the server may evict keys, or does
//! not say whether it does, as ElastiCache and MemoryDB, which refuse
//! `CONFIG`, do not, and stop when it refuses the list's script, as a server
//! whose ACL does not let its user run scripts does, or what reads the list,
//! as one whose ACL does not let its user run `INFO`, or whose `INFO` names
//! no `run_id`, does, or the script that counts attempts, as one whose ACL
//! does not let its user reach the counts' keys does, naming the variable
//! and never its password. Without one, the list and the counts are in the
//! module's database, and they stop when their role may not read or write
//! either, naming the table. Behind an identity provider, which keeps the
//! accounts, nothing reads the list; there, or with every `AUTH_LIMIT_*`
//! count at 0, nothing counts attempts, and they do not run that script; the
//! other commands neither ask it nor run either script, and still run where
//! it refuses both. GraphiQL without introspection stops `serve`, the one
//! command that serves GraphQL, before it reaches anything, while `migrate`
//! still runs. With a limit on requests set, `serve`, the one command that
//! counts them, stops before its workers start when the window is out of
//! range, and when that cache server refuses the script on the requests'
//! keys, with every limit on attempts off too; `work`, `serve` without a
//! limit, and `serve` behind an identity provider, which counts requests in
//! its memory, do not run it there. `serve` counts attempts, and the
//! requests of each kind of caller, over connections to that server that
//! nothing else uses. It answers a request for a password reset without the
//! tables that only an address with an account needs, and queues a job for
//! any other address too. Processes that migrate a database at once take turns:
//! three `migrate` started together all succeed and leave no index invalid,
//! and one that waits for its turn says so once. `grant-role` gives the role
//! to the user with the id it is given, and names their address; it refuses
//! an address, which anyone may have signed up with, before it reaches
//! anything, and does not print what it refuses. `migrations` lists every
//! module's migrations, and which have run, whatever `DATABASE_RUN_MIGRATIONS`
//! says, runs none, needs no JWT secret, and fails where `migrate` would.
//! `routes` runs with no configuration at all. So do `--version` and `--help`,
//! which lists the commands, and after any of them says how to use that one
//! and starts nothing. A command that takes no argument refuses one before it
//! reaches anything. `dead-jobs` never migrates, whatever
//! `DATABASE_RUN_MIGRATIONS` says, and runs while the identity provider and
//! RabbitMQ are down, but for `retry`, which queues a job and says that it
//! cannot. Its errors start with their code, and a call that is not whole gets
//! its usage before it reaches anything. `set-rollout` never migrates either,
//! runs while both are down, prints the rollout that it set, gives up once a
//! request would while another session keeps the rollout locked, and refuses
//! a rollout that is not one, with its usage, before it reaches anything.
//! `keys` never migrates either, and runs while both are down; a call that is
//! not whole gets its usage before it reaches anything. So it is with `users`,
//! which reads an address or a name from standard input alone, and prints and
//! logs neither, but for whom it is asked to show. Once it has corrected an
//! address, the sessions and the links of before have ended, and where they
//! cannot all be ended at once, it fails and says so. `admins` never
//! migrates either, and runs while both are down. `seed` fills a new
//! database once, even where a replica has yet to hear of it, prints the
//! addresses that it made, and nowhere the password, and ends once each of its
//! emails has a job; without `SEED_PASSWORD` it stops before it reaches
//! anything. It fills one too while RabbitMQ is down, when its emails wait,
//! and where the identity module's cache server refuses what reads the list;
//! behind an identity provider, down or not, it makes no user. Where the
//! database, or the role in it, runs transactions at another isolation level
//! than `read committed`, every command that connects to it stops, and says
//! so. `serve` reaches its database too where the program's first thread has
//! little stack, as on Windows.

// These are tests: a panic in one, or in a helper of one, fails that
// test, as it should (ADR 0063).
#![allow(clippy::indexing_slicing, clippy::panic, clippy::string_slice)]
#![cfg(unix)]

#[path = "support/database.rs"]
mod database;
#[path = "support/http.rs"]
mod http;

use std::{
    collections::BTreeSet,
    ffi::OsStr,
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    os::unix::{
        ffi::OsStrExt as _,
        fs::{PermissionsExt, symlink},
    },
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

use database::Database;
use identity_domain::{AccessClaims, AccessTokens as _, Subject};
use identity_infrastructure::{
    JwtAccessTokens,
    testing::{AUDIENCE, FakeProvider},
};
use kernel::{TimeDelta, Timestamp};
use platform::{
    database::MIGRATION_LOCK,
    testing::pooler::{Lend, Names, pooler},
};
use serde_json::json;
use sqlx::{AssertSqlSafe, Connection as _, PgConnection};
use uuid::Uuid;

// The tests are in a module named after the integration whose service
// they need, which CI selects them by (xtask/src/integrations.rs).
mod binary {
    use super::*;

    const JWT_SECRET: (&str, &str) = ("AUTH_JWT_SECRET", "commands-test-only-0123456789abcdef");
    const ROOT_KEY: (&str, &str) = ("APP_ENCRYPTION_KEY", "commands-root-key-0123456789abcdef");

    /// A user id that nobody has, and what `grant-role` says of it.
    const NOBODY: &str = "01a23e7c-fcbf-77c7-b536-cd57d9f17e3f";
    const NO_USER: &str = "no user has the id 01a23e7c-fcbf-77c7-b536-cd57d9f17e3f";

    /// The binary, run in `dir` with only these variables. The settings that
    /// choose a backend are given, so that a `.env` above `dir`, which the
    /// binary would read for what is not set, changes nothing that matters.
    fn run_binary(args: &[&str], database: &str, dir: &Path, files: &Path) -> Output {
        run_binary_with(args, database, dir, files, &[JWT_SECRET])
    }

    /// As [`run_binary`], with `env` instead of its `AUTH_JWT_SECRET`.
    /// `env` may set again what [`run_binary`] sets.
    fn run_binary_with(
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

    /// The command that [`run_binary_with`] runs.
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
                ROOT_KEY,
                ("APP_GRAPHQL", "true"),
                ("FILES_ENABLED", "true"),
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
                let output = run_binary(&[command], nowhere, dir.path(), &files);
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
        let stderr = refuses_settings(&[("DATABASE_MAX_CONNECTIONS", "0")]);

        assert!(
            stderr.contains("invalid value \"0\" for DATABASE_MAX_CONNECTIONS"),
            "{stderr}"
        );
    }

    #[test]
    fn a_pool_of_two_sizes_stops_a_command_with_an_error() {
        let own = "postgres://nobody@127.0.0.1:1/own";

        let stderr = refuses_settings(&[
            ("IDENTITY_DATABASE_URL", own),
            ("USERS_DATABASE_URL", own),
            ("USERS_DATABASE_MAX_CONNECTIONS", "20"),
        ]);

        let sizes = "10 (DATABASE_MAX_CONNECTIONS) and 20 (USERS_DATABASE_MAX_CONNECTIONS)";
        assert!(stderr.contains(sizes), "{stderr}");
        assert!(!stderr.contains(own), "{stderr}");
    }

    /// For most settings blank means not set. Here that would let in everyone
    /// whom the setting was to keep out (ADR 0230).
    #[test]
    fn a_required_claim_that_is_blank_or_half_a_one_stops_a_command_with_an_error() {
        for half in ["", " ", "tenant", "tenant=", "=employees"] {
            let stderr = refuses_settings(&[
                ("AUTH_PROVIDER", "oidc"),
                ("AUTH_OIDC_ISSUER", "https://login.example.com"),
                ("AUTH_OIDC_AUDIENCE", "https://api.example.com"),
                ("AUTH_OIDC_REQUIRED_CLAIM", half),
            ]);

            let why = format!("invalid value {half:?} for AUTH_OIDC_REQUIRED_CLAIM");
            assert!(stderr.contains(&why), "{half:?}: {stderr}");
        }
    }

    /// What a command says as it stops at the settings in `env`.
    fn refuses_settings(env: &[(&str, &str)]) -> String {
        let dir = tempfile::tempdir().expect("a new directory");
        // Nothing answers there: the settings are read before anything
        // connects.
        let nowhere = "postgres://nobody@127.0.0.1:1/none";
        let env = [&[JWT_SECRET], env].concat();

        let output = run_binary_with(&["migrate"], nowhere, dir.path(), dir.path(), &env);

        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(1), "{stderr}");
        assert!(!stderr.contains("panicked"), "{stderr}");
        stderr.into_owned()
    }

    /// Or what the line sets, and all after it, would count as unset, and
    /// nothing would say so: the server would answer for any host.
    #[test]
    fn a_line_of_the_env_file_that_cannot_be_read_stops_every_command() {
        let dir = tempfile::tempdir().expect("a new directory");
        // As the program names it: macOS has this one behind a link.
        let dir_path = dir.path().canonicalize().expect("its path");
        // The nearest above the directory that the program starts in: one in
        // between is a directory, as a virtual environment of Python's may be.
        let started_in = dir_path.join("server/src");
        fs::create_dir_all(&started_in).expect("a directory");
        fs::create_dir(dir_path.join("server/.env")).expect("a directory");
        let file = dir_path.join(".env");
        let stops = |command: &str, env: &[(&str, &str)]| {
            let nowhere = "postgres://nobody@127.0.0.1:1/none";
            let env = [&[JWT_SECRET], env].concat();
            let output = run_binary_with(&[command], nowhere, &started_in, dir.path(), &env);
            let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
            assert_eq!(output.status.code(), Some(1), "{command}: {stderr}");
            stderr
        };

        for (text, number) in [
            ("APP_PORT=80\nAPP_ALLOWED_HOSTS=localhost, 10.0.0.7\n", 2),
            ("APP_ALLOWED_HOSTS=10.0.0.7\0", 1),
            // dotenvy reads these, and leaves out what it takes for a comment,
            // and the backslash.
            ("APP_PORT=80\nAPP_ALLOWED_HOSTS=#10.0.0.7", 2),
            ("APP_ALLOWED_HOSTS=10.0.0.7\\\r\nAPP_PORT=80", 1),
            // Quotes that nothing closes, before others in the lines below.
            (
                "APP_PORT=80  # Ada's\nAPP_ALLOWED_HOSTS=*\n# what's next",
                1,
            ),
            ("\nAPP_HOST='::1\nAPP_ALLOWED_HOSTS=*\n# the hosts'", 2),
        ] {
            fs::write(&file, text).expect("write .env");
            let line = format!("line {number} of {} cannot be read", file.display());
            for command in ["serve", "migrate", "routes"] {
                let stderr = stops(command, &[]);

                assert!(stderr.contains(&line), "{command}, {text:?}: {stderr}");
                assert!(!stderr.contains("10.0.0.7"), "it repeats the value");
            }
        }

        // One that can be read counts to its end, but for what the
        // environment sets. Two files in one have two marks at a line's start.
        let text = "\u{feff}# What's first\r\nAPP_PORT=none # it's open \\\r\n\
                    APP_HOST=#10.0.0.7\r\n\u{feff}APP_ALLOWED_HOSTS='localhost, *' ";
        fs::write(&file, text).expect("write .env");
        let set = ("APP_HOST", "127.0.0.1");
        let stderr = stops("migrate", &[set, ("APP_PORT", "80")]);
        assert!(stderr.contains("for APP_ALLOWED_HOSTS"), "{stderr}");
        let stderr = stops("migrate", &[set, ("APP_ALLOWED_HOSTS", "localhost")]);
        assert!(stderr.contains("for APP_PORT"), "{stderr}");

        // No file above takes the place of one that cannot be read.
        fs::write(&file, "").expect("write .env");
        let nearer = started_in.join(".env");
        let reading = format!("reading {}", nearer.display());
        for leads_to in [".env", "nowhere"] {
            symlink(leads_to, &nearer).expect("a link");
            let stderr = stops("routes", &[]);
            assert!(stderr.contains(&reading), "{leads_to}: {stderr}");
            fs::remove_file(&nearer).expect("the link goes");
        }
        fs::write(&nearer, b"APP_PORT=\xff").expect("write .env");
        let stderr = stops("routes", &[]);
        assert!(stderr.contains(&reading), "{stderr}");

        // Nor is it read beside one that can.
        fs::write(&file, "no name, and no value").expect("write .env");
        fs::write(&nearer, "").expect("write .env");
        let routes = || run_binary_with(&["routes"], "", &started_in, dir.path(), &[]);
        let output = routes();
        assert!(output.status.success(), "{output:?}");

        // The device that hides one from a container sets nothing.
        fs::remove_file(&file).expect("the file goes");
        fs::remove_file(&nearer).expect("the file goes");
        symlink("/dev/null", &nearer).expect("a link");
        let output = routes();
        assert!(output.status.success(), "{output:?}");
    }

    /// Or the first would count, such as one that is blank and lets the server
    /// answer for any host, and nothing would say so.
    #[test]
    fn a_name_to_which_the_env_file_gives_two_values_stops_every_command() {
        let two = "APP_ALLOWED_HOSTS=\n# Ours:\nexport APP_ALLOWED_HOSTS=10.0.0.7\n";
        for name in ["serve", "migrate", "routes"] {
            let (code, stderr) = run_beside(two, name, &[]);

            assert_eq!(code, Some(1), "{name}: {stderr}");
            let says = "gives APP_ALLOWED_HOSTS another value than line 1";
            assert!(stderr.contains("line 3 of "), "{name}: {stderr}");
            assert!(stderr.contains(says), "{name}: {stderr}");
            assert!(!stderr.contains("10.0.0.7"), "it repeats the value");
        }

        // The same value twice stops nothing, nor do two where the
        // environment sets the name, if to nothing.
        let (_, stderr) = run_beside("APP_PORT=none\nAPP_PORT='none'", "migrate", &[]);
        assert!(stderr.contains("for APP_PORT"), "{stderr}");
        let env: [(&str, &[u8]); 1] = [("APP_ALLOWED_HOSTS", b"")];
        let (_, stderr) = run_beside(&format!("{two}APP_PORT=none"), "migrate", &env);
        assert!(stderr.contains("for APP_PORT"), "{stderr}");
    }

    /// Or nothing would take its place, and nothing would say so: a secret
    /// would be shorter than it looks, and a list of hosts blank.
    #[test]
    fn a_dollar_sign_in_the_env_file_that_stands_for_nothing_stops_every_command() {
        for (file, number) in [
            ("APP_ALLOWED_HOSTS=se$cret", 1),
            // Only a later line sets it.
            ("APP_PORT=80\nAPP_ALLOWED_HOSTS=${SECRET}\nSECRET=secret", 2),
            // Nor does it count that the value is the same without it.
            ("APP_ALLOWED_HOSTS=se\nAPP_ALLOWED_HOSTS=se$cret", 2),
        ] {
            for name in ["serve", "migrate", "routes"] {
                let (code, stderr) = run_beside(file, name, &[]);

                assert_eq!(code, Some(1), "{name}, {file:?}: {stderr}");
                let line = format!("line {number} of ");
                let says = "a dollar sign in the value of APP_ALLOWED_HOSTS stands for a variable";
                assert!(stderr.contains(&line), "{name}, {file:?}: {stderr}");
                assert!(stderr.contains(says), "{name}, {file:?}: {stderr}");
                let repeats = stderr.contains("cret") || stderr.contains("SECRET");
                assert!(!repeats, "it repeats the value: {stderr}");
            }
        }

        // One that stands for what a line above sets, if to nothing, and one
        // in a value that the environment wins over.
        let file = "NONE=none\nBLANK=\nAPP_HOST=$HOST\nAPP_PORT=$BLANK${NONE}";
        let (_, stderr) = run_beside(file, "migrate", &[("APP_HOST", b"127.0.0.1")]);
        assert!(stderr.contains(r#""none" for APP_PORT"#), "{stderr}");
    }

    /// What `times` commands say that start at once where the `.env` is a
    /// named pipe, as some secret managers make, so that no secret is on the
    /// disk. The lines of `text` are written to it one by one, and again for
    /// whoever opens it next: a moment later, or `late`, when each command
    /// says that it waits.
    fn say_at_a_pipe(times: usize, text: &str, late: bool) -> Vec<String> {
        let dir = tempfile::tempdir().expect("a new directory");
        // A terminal would obey what is in this name.
        let started_in = dir.path().join("\u{1b}[7m");
        fs::create_dir(&started_in).expect("a directory");
        let pipe = started_in.join(".env");
        let made = Command::new("mkfifo").arg(&pipe).status();
        assert!(made.expect("mkfifo runs").success());

        let names = (0..times).map(|number| dir.path().join(format!("stderr-{number}")));
        let said: Vec<PathBuf> = names.collect();
        let start = |said: &PathBuf| {
            let nowhere = "postgres://nobody@127.0.0.1:1/none";
            command(
                &["migrate"],
                nowhere,
                &started_in,
                dir.path(),
                &[JWT_SECRET],
            )
            .stderr(fs::File::create(said).expect("a file"))
            .spawn()
            .expect("the binary runs")
        };
        let commands: Vec<Child> = said.iter().map(start).collect();

        let (files, text) = (said.clone(), text.to_owned());
        // Nobody waits for this thread: it opens the pipe once a command
        // does, which a broken one may never do.
        thread::spawn(move || {
            let waits = |said: &PathBuf| {
                fs::read_to_string(said).is_ok_and(|said| said.contains("waiting for"))
            };
            let deadline = Instant::now() + Duration::from_secs(30);
            thread::sleep(Duration::from_millis(300));
            while late && !files.iter().all(waits) && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(50));
            }
            let open = || fs::OpenOptions::new().write(true).open(&pipe);
            while let Ok(mut pipe) = open() {
                for line in text.split_inclusive('\n') {
                    // Nobody may read it any more.
                    let _ = pipe.write_all(line.as_bytes());
                }
                drop(pipe);
                thread::sleep(Duration::from_millis(10));
            }
        });
        for command in commands {
            let (succeeded, _) = ended(command);
            assert!(!succeeded, "nothing stopped it");
        }
        let says = said.iter().map(fs::read_to_string);
        says.map(|says| says.expect("what it says")).collect()
    }

    #[test]
    fn an_env_file_that_is_a_named_pipe_counts_once_something_has_written_to_it() {
        let hosts = "APP_ALLOWED_HOSTS='localhost, *'\n";
        let waits = r"/\u{1b}[7m/.env, which is a named pipe: something has to write to it";

        let said = say_at_a_pipe(1, hosts, true).concat();
        assert!(said.contains(waits), "{said}");
        assert!(said.contains("for APP_ALLOWED_HOSTS"), "{said}");

        // No word of a wait that is only a moment. A slow machine may make it
        // a long one, but not each time.
        let said = [(); 3].map(|()| say_at_a_pipe(1, hosts, false).concat());
        for said in &said {
            assert!(said.contains("for APP_ALLOWED_HOSTS"), "{said}");
        }
        assert!(said.iter().any(|said| !said.contains(waits)), "{said:?}");

        // Nor does it harm that it came twice before the command saw the end,
        // though the last line has none.
        let twice = "APP_ALLOWED_HOSTS=localhost\nAPP_PORT=none".repeat(2);
        let said = say_at_a_pipe(1, &twice, false).concat();
        assert!(said.contains(r#""none" for APP_PORT"#), "{said}");
    }

    /// As where somebody did not let the secret manager write to it. Or the
    /// command would go on with no setting from there, and not say so.
    #[test]
    fn an_env_file_that_is_a_named_pipe_and_gives_nothing_stops_a_command() {
        let said = say_at_a_pipe(1, "", false).concat();

        assert!(
            said.contains("it is a named pipe, and gave nothing"),
            "{said}"
        );
    }

    /// Or each could go on with a part of its settings, and some would find
    /// nothing there, and stop. Not on macOS, which has no lock for a pipe.
    #[cfg(target_os = "linux")]
    #[test]
    fn commands_that_read_one_named_pipe_at_once_each_get_all_of_it() {
        let more: String = (0..500).map(|n| format!("SETTING_{n}=none\n")).collect();

        let hosts = "APP_ALLOWED_HOSTS='localhost, *'\n";

        // A long text, for which the others wait, and a short one, for which
        // some come too late.
        for (times, text) in [(3, more + hosts), (8, hosts.to_owned())] {
            for said in say_at_a_pipe(times, &text, true) {
                assert!(said.contains("for APP_ALLOWED_HOSTS"), "{said}");
            }
        }
    }

    /// Or it would count as unset, and nothing would say so: the server would
    /// answer for any host, and let in everyone with a good token.
    #[test]
    fn a_setting_that_is_not_utf_8_stops_each_command_that_reads_it() {
        for (name, variable) in [
            ("serve", "APP_ALLOWED_HOSTS"),
            ("migrate", "APP_ALLOWED_HOSTS"),
            ("migrate", "AUTH_OIDC_REQUIRED_CLAIM"),
            // Of a module that is on.
            ("migrate", "FILES_STORAGE"),
            // A switch, and the file that holds the others.
            ("routes", "FILES_ENABLED"),
            ("routes", "APP_CONFIG_FILE"),
        ] {
            stops_at_latin_1(name, variable, "");
        }

        // One that the command does not read, and one that Bento never does,
        // which a shell sets in a directory with such a name.
        let (code, stderr) = run_with_latin_1("routes", "APP_ALLOWED_HOSTS", "");
        assert_eq!(code, Some(0), "{stderr}");
        let (_, stderr) = run_with_latin_1("migrate", "OLDPWD", "APP_PORT=none");
        assert!(stderr.contains("for APP_PORT"), "{stderr}");
    }

    /// The file sets what the environment does not, and so not this, wherever
    /// a byte order mark stands, and whether the name is a setting's or only
    /// another line uses it.
    #[test]
    fn what_is_not_utf_8_stops_every_command_where_the_env_file_sets_or_uses_it() {
        for (variable, file, number) in [
            ("APP_ALLOWED_HOSTS", "APP_ALLOWED_HOSTS=localhost", 1),
            (
                "APP_ALLOWED_HOSTS",
                "\u{feff}APP_ALLOWED_HOSTS=localhost",
                1,
            ),
            (
                "AUTH_OIDC_REQUIRED_CLAIM",
                "# Two files\r\n\u{feff}export AUTH_OIDC_REQUIRED_CLAIM='groups=all'\r\n",
                2,
            ),
            ("HOSTS", "HOSTS=localhost\nAPP_ALLOWED_HOSTS=$HOSTS\n", 1),
            ("HOSTS", "# Ours:\nAPP_ALLOWED_HOSTS=$HOSTS", 2),
        ] {
            for name in ["migrate", "routes"] {
                let stderr = stops_at_latin_1(name, variable, file);
                let line = format!("line {number} of ");
                assert!(stderr.contains(&line), "{name}, {file:?}: {stderr}");
            }
        }

        // One that the file neither sets nor uses stops nothing.
        let (code, stderr) = run_with_latin_1("routes", "HOSTS", "# HOSTS\nMY_HOSTS=HOSTS\n");
        assert_eq!(code, Some(0), "{stderr}");
    }

    /// What the command `name` says as it stops where [`run_with_latin_1`]
    /// runs it: at which variable, and not at what value.
    fn stops_at_latin_1(name: &str, variable: &str, file: &str) -> String {
        let (code, stderr) = run_with_latin_1(name, variable, file);

        assert_eq!(code, Some(1), "{name}, {file:?}: {stderr}");
        let wrong = format!("invalid value for {variable}");
        assert!(stderr.contains(&wrong), "{name}, {file:?}: {stderr}");
        assert!(stderr.contains("it is not UTF-8"), "{name}: {stderr}");
        assert!(!stderr.contains("cher.example"), "it repeats the value");
        stderr
    }

    /// As [`run_beside`], where the environment holds `variable` in Latin-1.
    fn run_with_latin_1(name: &str, variable: &str, file: &str) -> (Option<i32>, String) {
        // "bücher.example".
        run_beside(file, name, &[(variable, b"b\xfccher.example")])
    }

    /// The exit code of the command `name`, and what it says, beside a `.env`
    /// with `file` in it, where the environment holds `more` too.
    fn run_beside(file: &str, name: &str, more: &[(&str, &[u8])]) -> (Option<i32>, String) {
        let dir = tempfile::tempdir().expect("a new directory");
        fs::write(dir.path().join(".env"), file).expect("write .env");
        let nowhere = "postgres://nobody@127.0.0.1:1/none";
        let env = [
            JWT_SECRET,
            ("AUTH_PROVIDER", "oidc"),
            ("AUTH_OIDC_ISSUER", "https://login.example.com"),
            ("AUTH_OIDC_AUDIENCE", "https://api.example.com"),
        ];
        let more = more
            .iter()
            .map(|(name, value)| (name, OsStr::from_bytes(value)));
        let output = command(&[name], nowhere, dir.path(), dir.path(), &env)
            .envs(more)
            .output()
            .expect("the binary runs");
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        (output.status.code(), stderr)
    }

    #[test]
    fn an_argument_that_is_not_utf_8_is_an_error_and_no_panic() {
        let output = Command::new(env!("CARGO_BIN_EXE_bento"))
            .arg("migrate")
            .arg(OsStr::from_bytes(b"b\xfccher"))
            .env_clear()
            .output()
            .expect("the binary runs");

        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(stderr.trim(), "Error: argument 2 is not UTF-8");
        assert_eq!(output.status.code(), Some(1));
    }

    /// As the directory that the image starts in is to every user but the
    /// image's own. To root none is closed, so that this shows nothing there.
    #[test]
    fn a_command_runs_in_a_directory_that_is_closed_to_it() {
        let dir = tempfile::tempdir().expect("a new directory");

        let output = Command::new("/bin/sh")
            .args(["-c", r#"chmod 600 . && exec "$0" routes"#])
            .arg(env!("CARGO_BIN_EXE_bento"))
            .current_dir(dir.path())
            .env_clear()
            // Or it looks for an app.toml there. The image names its own.
            .env("APP_CONFIG_FILE", "/dev/null")
            .output()
            .expect("the shell runs");

        assert!(output.status.success(), "{output:?}");
    }

    #[test]
    fn a_command_that_would_migrate_through_a_pooler_stops() {
        let runtime = tokio::runtime::Runtime::new().expect("a runtime");
        let one_for_all: Lend = |_, _| 0;
        let pooler = runtime.block_on(pooler(one_for_all, Names::KeptApart));
        let dir = tempfile::tempdir().expect("a new directory");
        let not_to = ("DATABASE_RUN_MIGRATIONS", "false");

        for (command, env, stops) in [
            ("migrate", &[JWT_SECRET, not_to][..], true),
            // As most commands do by default.
            ("serve", &[JWT_SECRET], true),
            // These stop later: the pooler answers none of their queries.
            ("serve", &[JWT_SECRET, not_to], false),
            ("migrations", &[JWT_SECRET], false),
        ] {
            let output = run_binary_with(&[command], &pooler, dir.path(), dir.path(), env);
            let stderr = String::from_utf8_lossy(&output.stderr);

            assert_eq!(output.status.code(), Some(1), "{stderr}");
            let refused = stderr.contains("DATABASE_URL names a connection pooler that lends");
            assert_eq!(refused, stops, "{command}: {stderr}");
        }
    }

    /// Windows gives that thread 1 MiB, an eighth of what Linux and macOS do.
    /// It gets half of that here, since `serve` took no more than 1.2 MiB to
    /// get this far while it ran on that thread.
    #[test]
    fn serve_reaches_its_database_where_the_first_thread_has_little_stack() {
        let runtime = tokio::runtime::Runtime::new().expect("a runtime");
        let one_for_all: Lend = |_, _| 0;
        let pooler = runtime.block_on(pooler(one_for_all, Names::KeptApart));
        let dir = tempfile::tempdir().expect("a new directory");
        let serve = command(&["serve"], &pooler, dir.path(), dir.path(), &[JWT_SECRET]);
        let env = serve.get_envs();

        let output = Command::new("/bin/sh")
            .args(["-c", r#"ulimit -s 512 && exec "$0" "$@""#])
            .arg(serve.get_program())
            .args(serve.get_args())
            .current_dir(dir.path())
            .env_clear()
            .envs(env.filter_map(|(name, value)| Some((name, value?))))
            .output()
            .expect("the shell runs");
        let stderr = String::from_utf8_lossy(&output.stderr);

        // Not killed: it asked the database, and stops for its answer.
        assert_eq!(output.status.code(), Some(1), "{stderr}");
        assert!(stderr.contains("names a connection pooler"), "{stderr}");
    }

    #[test]
    fn grant_role_refuses_an_address_before_it_reaches_anything() {
        let dir = tempfile::tempdir().expect("a new directory");
        // Nothing answers there: the id is read before anything connects.
        let nowhere = "postgres://nobody@127.0.0.1:1/none";

        // Stands for an access token, given by mistake.
        let token = "header.payload.signature";
        // What to give instead.
        let an_id = "The person reads their id with their own token, from GET /api/v1/users/me";
        let a_role = "role names are 1 to 63 lower-case letters";
        for (user, role, refused, says) in [
            ("ada@example.com", "admin", "ada@example.com", an_id),
            (token, "admin", token, an_id),
            (NOBODY, token, token, a_role),
        ] {
            let output = run_binary(&["grant-role", user, role], nowhere, dir.path(), dir.path());
            let stderr = String::from_utf8_lossy(&output.stderr);

            assert_eq!(output.status.code(), Some(1), "{stderr}");
            assert!(stderr.contains(says), "{stderr}");
            // Not what it refused, which a log may keep.
            assert!(!stderr.contains(refused), "{stderr}");
            assert!(output.stdout.is_empty(), "nothing is printed");
            assert!(!stderr.contains("connecting to the databases"), "{stderr}");
        }
    }

    #[test]
    fn a_command_that_takes_no_argument_refuses_one_before_it_reaches_anything() {
        let dir = tempfile::tempdir().expect("a new directory");
        // Nothing answers there: arguments are read before anything connects.
        let nowhere = "postgres://nobody@127.0.0.1:1/none";

        // `migrate --status` is what Laravel calls `migrations`: it must
        // not migrate. Nor may a server start on a port that nobody chose.
        for args in [
            &["serve", "--port", "9000"][..],
            &["work", "--status"],
            &["migrate", "--status"],
            &["migrations", "--status"],
            &["routes", "--status"],
            &["admins", "--status"],
            &["seed", "--status"],
        ] {
            let output = run_binary(args, nowhere, dir.path(), dir.path());
            let stderr = String::from_utf8_lossy(&output.stderr);

            assert_eq!(output.status.code(), Some(1), "{args:?}: {stderr}");
            let usage = format!("Error: usage: bento {}", args[0]);
            assert!(stderr.starts_with(&usage), "{args:?}: {stderr}");
            assert!(output.stdout.is_empty(), "{args:?} printed something");
        }
    }

    /// What the binary prints for `args`, in an empty directory and with no
    /// setting at all: it succeeds, and says nothing else.
    fn says(args: &[&str]) -> Vec<String> {
        let dir = tempfile::tempdir().expect("a new directory");
        let output = Command::new(env!("CARGO_BIN_EXE_bento"))
            .env_clear()
            .current_dir(dir.path())
            .args(args)
            .output()
            .expect("the binary runs");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(0), "{args:?}: {stderr}");
        assert_eq!(stderr, "", "{args:?}");
        stdout_lines(&output)
    }

    #[test]
    fn help_lists_every_command_and_version_names_the_build() {
        let help = says(&["--help"]);
        assert_eq!(help[0], "usage: bento [<command>]");
        // Below the program's name, which a project chooses.
        assert!(help[1..].iter().all(|line| line.len() <= 80), "{help:#?}");
        assert_eq!(says(&["-h"]), help);
        assert_eq!(says(&["help"]), help);

        let service = server::program().service();
        let version = says(&["--version"]);
        assert_eq!(version.len(), 1, "{version:?}");
        let build = format!("{} {} (commit ", service.name, service.version);
        assert!(version[0].starts_with(&build), "{version:?}");
        assert_eq!(says(&["-V"]), version);
        assert_eq!(says(&["version"]), version);
    }

    /// `serve --help` used to start the server, which migrated its database.
    #[test]
    fn help_after_a_command_says_how_it_is_used_and_starts_nothing() {
        let dir = tempfile::tempdir().expect("a new directory");
        // Nothing answers there, so a command that starts fails.
        let nowhere = "postgres://nobody@127.0.0.1:1/none";
        let help = says(&["--help"]);
        let commands: Vec<&str> = help
            .iter()
            .skip_while(|line| *line != "commands:")
            .skip(1)
            .map_while(|line| line.split_whitespace().next())
            .collect();
        assert!(
            commands.starts_with(&["serve", "work", "migrate"]),
            "{help:#?}"
        );

        for command in commands {
            let used = says(&[command, "--help"]);
            assert!(
                used[0].starts_with(&format!("usage: bento {command}")),
                "{command}: {used:?}"
            );
            // Nor with all that it needs to start, or after another word.
            for args in [&[command, "--help"][..], &[command, "--status", "-h"]] {
                let output = run_binary(args, nowhere, dir.path(), dir.path());
                let stderr = String::from_utf8_lossy(&output.stderr);
                assert!(output.status.success(), "{args:?}: {stderr}");
                assert_eq!(stdout_lines(&output), used, "{args:?}");
                assert_eq!(stderr, "", "{args:?}");
            }
        }
    }

    /// As where an image calls it something else.
    #[test]
    fn a_message_that_names_a_command_calls_the_program_what_it_was_started_by() {
        let dir = tempfile::tempdir().expect("a new directory");
        let shop = dir.path().join("shop");
        symlink(env!("CARGO_BIN_EXE_bento"), &shop).expect("a link to the binary");

        let output = Command::new(&shop)
            .env_clear()
            .current_dir(dir.path())
            .args(["migrate", "--status"])
            .output()
            .expect("the binary runs");
        let stderr = String::from_utf8_lossy(&output.stderr);

        assert_eq!(output.status.code(), Some(1), "{stderr}");
        let usage = "usage: shop migrate (to list the migrations instead: shop migrations)";
        assert!(stderr.contains(usage), "{stderr}");
    }

    #[test]
    fn routes_runs_with_no_configuration_but_the_switches() {
        let dir = tempfile::tempdir().expect("a new directory");

        let output = Command::new(env!("CARGO_BIN_EXE_bento"))
            .env_clear()
            .current_dir(dir.path())
            .env("APP_GRAPHQL", "true")
            .arg("routes")
            .output()
            .expect("the binary runs");
        let stderr = String::from_utf8_lossy(&output.stderr);

        assert!(output.status.success(), "{stderr}");
        // The list alone: it does not even log that it starts.
        let lines = stdout_lines(&output);
        for line in ["GET\t/api/v1/users/me", "query\tme", "mutation\tsignUp"] {
            assert!(lines.iter().any(|listed| listed == line), "{lines:#?}");
        }
        assert!(
            lines.iter().all(|line| line.split('\t').count() == 2),
            "{lines:#?}"
        );
    }

    /// How many schemas a database holds beyond Postgres's own: none before
    /// it is migrated.
    const SCHEMAS: &str = "SELECT count(*) FROM pg_namespace
         WHERE nspname NOT LIKE 'pg\\_%' AND nspname NOT IN ('public', 'information_schema')";

    /// The migrations that `output` lists, each as its module, its version,
    /// where it stands and what it does, and nothing else beside them.
    fn listed(output: &Output) -> Vec<[String; 4]> {
        stdout_lines(output)
            .iter()
            .map(|line| {
                let columns: Vec<String> = line.split('\t').map(str::to_owned).collect();
                columns.try_into().expect("four columns")
            })
            .collect()
    }

    /// Every module's migrations, as `migrations` lists them where all of
    /// them stand at `state`.
    fn all_at(state: &str) -> Vec<[String; 4]> {
        server::program()
            .migrations()
            .iter()
            .flat_map(|(module, migrator)| {
                migrator.iter().map(|migration| {
                    [
                        (*module).to_owned(),
                        migration.version.to_string(),
                        state.to_owned(),
                        migration.description.to_string(),
                    ]
                })
            })
            .collect()
    }

    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn every_command_stops_at_a_database_with_another_isolation_level() {
        let database = Database::create(
            "isolation",
            &std::env::var("DATABASE_URL").expect("DATABASE_URL is set"),
        );
        let dir = tempfile::tempdir().expect("a directory");
        let files = dir.path().join("files");
        let run = |args: &[&str]| {
            let env = [JWT_SECRET, SEED_PASSWORD];
            run_to_the_end(command(args, &database.url, dir.path(), &files, &env))
        };
        let assert_stops = |args: &[&str], level: &str| {
            let (succeeded, stderr) = run(args);
            assert!(!succeeded, "{args:?}: {stderr}");
            let says = format!("DATABASE_URL names a database that runs transactions at {level:?}");
            assert!(stderr.contains(&says), "{args:?}: {stderr}");
            assert!(!stderr.contains(&database.url), "{args:?}: {stderr}");
        };

        execute(
            &database,
            "DO $$ BEGIN EXECUTE format('ALTER DATABASE %I SET \
             default_transaction_isolation = \"repeatable read\"', current_database()); END $$",
        );
        for args in [
            &["migrate"][..],
            &["migrations"],
            &["grant-role", NOBODY, "admin"],
            &["attach-policy", "member", "OrdersSelfService"],
            &["detach-policy", "member", "OrdersSelfService"],
            &["dead-jobs", "list"],
            &["set-rollout", "orders:Reorder", "{}"],
            &["keys", "list"],
            &["users", "find", NOBODY],
            &["emails", "list", NOBODY],
            &["seed"],
            &["serve"],
            &["work"],
        ] {
            assert_stops(args, "repeatable read");
        }

        // What the role has there counts before what the database has.
        execute(
            &database,
            "DO $$ BEGIN EXECUTE format('ALTER ROLE CURRENT_USER IN DATABASE %I SET \
             default_transaction_isolation = serializable', current_database()); END $$",
        );
        assert_stops(&["migrate"], "serializable");
        execute(
            &database,
            "DO $$ BEGIN EXECUTE format('ALTER ROLE CURRENT_USER IN DATABASE %I SET \
             default_transaction_isolation = \"read committed\"', current_database()); END $$",
        );
        let (migrated, stderr) = run(&["migrate"]);
        assert!(migrated, "{stderr}");
    }

    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn migrations_lists_which_have_run_and_runs_none() {
        let database = Database::create(
            "migrations",
            &std::env::var("DATABASE_URL").expect("DATABASE_URL is set"),
        );
        let dir = tempfile::tempdir().expect("a directory");
        let files = dir.path().join("files");
        // No AUTH_JWT_SECRET, as for `migrate`.
        let env = [("DATABASE_RUN_MIGRATIONS", "true")];
        let run = |args: &[&str]| run_binary_with(args, &database.url, dir.path(), &files, &env);

        let new = run(&["migrations"]);
        let stderr = String::from_utf8_lossy(&new.stderr);
        assert!(new.status.success(), "{stderr}");
        assert_eq!(listed(&new), all_at("pending"));
        assert_eq!(count(&database, SCHEMAS), 0, "it made a schema");

        let migrate = run(&["migrate"]);
        let stderr = String::from_utf8_lossy(&migrate.stderr);
        assert!(migrate.status.success(), "{stderr}");
        let migrated = run(&["migrations"]);
        let stderr = String::from_utf8_lossy(&migrated.stderr);
        assert!(migrated.status.success(), "{stderr}");
        assert_eq!(listed(&migrated), all_at("applied"));

        // As the build before an upgrade finds it: `access` holds a
        // migration of a later one.
        execute(
            &database,
            "INSERT INTO access._sqlx_migrations
                 (version, description, success, checksum, execution_time)
             VALUES (99990101000000, 'of a later build', true, 'a checksum', 1)",
        );
        let upgraded = run(&["migrations"]);
        let stderr = String::from_utf8_lossy(&upgraded.stderr);
        assert_eq!(upgraded.status.code(), Some(1), "{stderr}");
        assert!(
            stderr.contains("`bento migrate` would refuse the migrations of access:"),
            "{stderr}"
        );
        // It lists every module's all the same.
        let lists = listed(&upgraded);
        assert_eq!(lists.len(), all_at("applied").len() + 1);
        let later = ["access", "99990101000000", "not in this build", ""].map(str::to_owned);
        assert!(lists.contains(&later), "{lists:#?}");
        // And `migrate` does refuse them.
        let migrate = run(&["migrate"]);
        let stderr = String::from_utf8_lossy(&migrate.stderr);
        assert_eq!(migrate.status.code(), Some(1), "{stderr}");
        assert!(
            stderr.contains("the access module's migrations"),
            "{stderr}"
        );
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

        let migrate = run_binary(&["migrate"], &database.url, dir.path(), &files);
        let stderr = String::from_utf8_lossy(&migrate.stderr);
        assert!(migrate.status.success(), "{stderr}");

        // It gets through startup, with every module wired, to its own error.
        // attach-policy and detach-policy start the same way.
        let grant = run_binary(
            &["grant-role", NOBODY, "admin"],
            &database.url,
            dir.path(),
            &files,
        );
        let stderr = String::from_utf8_lossy(&grant.stderr);
        assert!(stderr.contains(NO_USER), "{stderr}");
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

        let migrate = run_binary_with(&["migrate"], &database.url, dir.path(), &files, &[]);
        let stderr = String::from_utf8_lossy(&migrate.stderr);
        assert!(migrate.status.success(), "{stderr}");

        let grant = run_binary_with(
            &["grant-role", NOBODY, "admin"],
            &database.url,
            dir.path(),
            &files,
            &[],
        );
        let stderr = String::from_utf8_lossy(&grant.stderr);
        assert!(!grant.status.success(), "{stderr}");
        assert!(stderr.contains("AUTH_JWT_SECRET"), "{stderr}");
    }

    /// ADR 0085: whoever knows a secret that `AUTH_JWT_PREVIOUS_SECRETS`
    /// lists can sign a token for anyone, so each start that accepts some
    /// says how many, once, and never which. `migrate` accepts none, and
    /// runs whatever the list holds.
    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn each_start_but_migrate_warns_once_while_previous_jwt_secrets_are_listed() {
        let database = Database::create(
            "previous_secrets",
            &std::env::var("DATABASE_URL").expect("DATABASE_URL is set"),
        );
        let dir = tempfile::tempdir().expect("a directory");
        let files = dir.path().join("files");
        let run = |args: &[&str], previous: &str| {
            let env = [
                JWT_SECRET,
                ("AUTH_JWT_PREVIOUS_SECRETS", previous),
                ("LOG_FORMAT", "json"),
            ];
            run_binary_with(args, &database.url, dir.path(), &files, &env)
        };
        let grant_role = ["grant-role", NOBODY, "admin"];
        let one = "hunter2".repeat(5);
        let two = format!("{one},{}", "secret".repeat(6));
        let says = "AUTH_JWT_PREVIOUS_SECRETS is set";

        let migrate = run(&["migrate"], "hunter2");
        let stderr = String::from_utf8_lossy(&migrate.stderr);
        assert!(migrate.status.success(), "{stderr}");
        assert_eq!(warnings(&stderr_lines(&migrate), says), 0);

        // Through startup, with every module wired, to its own error.
        for (previous, listed) in [(one.as_str(), 1), (two.as_str(), 2), ("", 0)] {
            let grant = run(&grant_role, previous);
            let stderr = String::from_utf8_lossy(&grant.stderr);
            assert!(stderr.contains(NO_USER), "{stderr}");
            let lines = stderr_lines(&grant);
            let warned = usize::from(listed > 0);
            assert_eq!(warnings(&lines, says), warned, "{lines:#?}");
            let how_many = format!(r#""listed":{listed}"#);
            assert_eq!(warnings(&lines, &how_many), warned, "{lines:#?}");
            let shown = lines.iter().any(|line| line.contains("hunter2"));
            assert!(!shown, "never the secret");
        }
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
        let migrate = run_binary_with(&["migrate"], &database.url, dir.path(), &files, &env);
        let stderr = String::from_utf8_lossy(&migrate.stderr);
        assert!(migrate.status.success(), "{stderr}");
        assert!(!names_graphiqls_settings(&stderr), "{stderr}");

        // GraphiQL reads the schema by introspection, which is off.
        let (started, stderr) =
            run_to_the_end(command(&["serve"], &database.url, dir.path(), &files, &env));
        assert!(!started, "serve started");
        assert!(names_graphiqls_settings(&stderr), "{stderr}");
    }

    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn serve_stops_before_its_workers_start_with_a_window_out_of_range() {
        let database = Database::create(
            "request_window",
            &std::env::var("DATABASE_URL").expect("DATABASE_URL is set"),
        );
        let dir = tempfile::tempdir().expect("a directory");
        let files = dir.path().join("files");
        let port = free_port();

        for window in ["0", "86401"] {
            let env = [
                JWT_SECRET,
                ("APP_PORT", port.as_str()),
                ("APP_RATE_LIMIT_PER_ADDRESS", "100"),
                ("APP_RATE_LIMIT_WINDOW_SECS", window),
                // The workers log as they start, on stdout.
                ("RUST_LOG", "info"),
            ];
            let output = output_once_ended(
                command(&["serve"], &database.url, dir.path(), &files, &env)
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .expect("the binary runs"),
            );
            let stderr = String::from_utf8_lossy(&output.stderr);
            let logs = String::from_utf8_lossy(&output.stdout);

            assert!(
                !output.status.success(),
                "serve started with a window of {window} seconds"
            );
            assert!(stderr.contains("APP_RATE_LIMIT_WINDOW_SECS"), "{stderr}");
            assert!(
                !logs.contains("running background jobs"),
                "the workers started: {logs}"
            );
        }
    }

    /// `host:port` on this machine, where nothing listens: a connection to it
    /// is refused at once.
    fn refused() -> String {
        format!("{}:{}", Ipv4Addr::LOCALHOST, http::free_port())
    }

    /// A free port on this machine, so that a `serve` that started by mistake
    /// would not take another's.
    fn free_port() -> String {
        http::free_port().to_string()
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
    fn ended(child: Child) -> (bool, String) {
        let output = output_once_ended(child);
        (
            output.status.success(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    }

    /// What `child` wrote, once it ends, within a minute. Killed if it is
    /// still running then. What it writes is read meanwhile: a pipe holds 64
    /// KiB, less than a command logs at the debug level, and a child with
    /// more to write waits until somebody has read it.
    fn output_once_ended(mut child: Child) -> Output {
        let stdout = child.stdout.take().map(read_to_the_end);
        let stderr = child.stderr.take().map(read_to_the_end);
        let deadline = Instant::now() + Duration::from_secs(60);
        let status = loop {
            if let Some(status) = child.try_wait().expect("its status") {
                break status;
            }
            if Instant::now() > deadline {
                let _ = child.kill();
                panic!("it is still running after a minute");
            }
            thread::sleep(Duration::from_millis(50));
        };
        let written = |pipe: Option<thread::JoinHandle<Vec<u8>>>| {
            pipe.map_or_else(Vec::new, |pipe| pipe.join().expect("its output"))
        };
        Output {
            status,
            stdout: written(stdout),
            stderr: written(stderr),
        }
    }

    /// As [`output_once_ended`], of `command` with `typed` on its standard
    /// input.
    fn output_once_typed(mut command: Command, typed: &str) -> Output {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("the binary runs");
        let mut stdin = child.stdin.take().expect("its stdin");
        stdin.write_all(typed.as_bytes()).expect("it reads");
        drop(stdin);
        output_once_ended(child)
    }

    /// Reads `pipe` on a thread of its own, until whoever writes to it ends.
    fn read_to_the_end(mut pipe: impl Read + Send + 'static) -> thread::JoinHandle<Vec<u8>> {
        thread::spawn(move || {
            let mut written = Vec::new();
            pipe.read_to_end(&mut written).expect("it can be read");
            written
        })
    }

    /// Runs `command` until it logs a line that holds `said`, within a minute,
    /// then stops it with SIGTERM, and checks that it stops cleanly. It must
    /// listen for SIGTERM by the time it logs that. Returns the lines it
    /// logged, to the last.
    fn runs_until_told_to_stop(command: Command, said: &str) -> Vec<String> {
        runs_until_told_to_stop_after(command, said, || ())
    }

    /// As [`runs_until_told_to_stop`], but once it has logged that, `act`
    /// runs before it is stopped.
    fn runs_until_told_to_stop_after(
        mut command: Command,
        said: &str,
        act: impl FnOnce(),
    ) -> Vec<String> {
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
        let mut logged = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            match read.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(line) if line.contains(said) => {
                    logged.push(line);
                    break;
                }
                Ok(line) => logged.push(line),
                Err(_) => {
                    let _ = child.kill();
                    let (_, stderr) = ended(child);
                    panic!("it never logged {said:?}: {stderr}");
                }
            }
        }
        act();
        let killed = Command::new("kill")
            .args(["-TERM", &child.id().to_string()])
            .status()
            .expect("kill runs");
        assert!(killed.success());
        let (stopped, stderr) = ended(child);
        assert!(stopped, "it did not stop cleanly: {stderr}");
        logged.extend(read);
        logged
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
        let run = |args: &[&str]| run_binary_with(args, &database.url, dir.path(), &files, &env);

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
        let grant = run(&["grant-role", NOBODY, "admin"]);
        let stderr = String::from_utf8_lossy(&grant.stderr);
        assert!(stderr.contains(NO_USER), "{stderr}");
    }

    /// A server that starts does not make `admin` again, since nobody can tell
    /// what it held. The command does, and it needs that server neither to run
    /// nor to have an admin.
    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn an_operator_puts_back_a_built_in_role_that_somebody_deleted() {
        let database = Database::create(
            "role_put_back",
            &std::env::var("DATABASE_URL").expect("DATABASE_URL is set"),
        );
        let dir = tempfile::tempdir().expect("a directory");
        let files = dir.path().join("files");
        let run = |args: &[&str]| run_binary(args, &database.url, dir.path(), &files);
        // What it says, and the errors in its log.
        let attach = |role: &str, policy: &str| {
            let output = run(&["attach-policy", role, policy]);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success(), "{role}, {policy}: {stderr}");
            let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
            let errors = stderr.lines().filter(|line| line.contains("ERROR"));
            (stdout, errors.collect::<Vec<_>>().join("\n"))
        };

        let migrate = run(&["migrate"]);
        let stderr = String::from_utf8_lossy(&migrate.stderr);
        assert!(migrate.status.success(), "{stderr}");
        let (said, errors) = attach("admin", "AdministratorAccess");
        assert!(said.contains("is attached to admin"), "{said}");
        assert_eq!(errors, "");
        execute(&database, "DELETE FROM access.roles WHERE name = 'admin'");

        // Another command starts as a server does, and says what to do.
        let (_, errors) = attach("support", "OrdersFullAccess");
        assert!(
            errors.contains("urn:bento::access:role/admin")
                && errors.contains("attach-policy <role> <policy>"),
            "{errors}"
        );
        let admins = "SELECT count(*) FROM access.roles WHERE name = 'admin'";
        assert_eq!(count(&database, admins), 0);

        let (said, _) = attach("admin", "AdministratorAccess");
        assert!(
            said.contains("is back with AdministratorAccess alone"),
            "{said}"
        );
        let (said, errors) = attach("admin", "AccessReadOnlyAccess");
        assert!(said.contains("is attached to admin"), "{said}");
        assert_eq!(errors, "");
        assert_eq!(count(&database, admins), 1);
    }

    #[test]
    fn dead_jobs_prints_its_usage_for_a_call_that_is_not_whole() {
        let dir = tempfile::tempdir().expect("a new directory");
        // Nothing answers there: arguments are read before anything connects.
        let nowhere = "postgres://nobody@127.0.0.1:1/none";

        for args in [
            &["dead-jobs"][..],
            &["dead-jobs", "retry"],
            &["dead-jobs", "retry", NOBODY, NOBODY],
        ] {
            let output = run_binary(args, nowhere, dir.path(), dir.path());
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert_eq!(output.status.code(), Some(1), "{args:?}: {stderr}");
            assert!(
                stderr.contains("usage: bento dead-jobs list"),
                "{args:?}: {stderr}"
            );
        }
    }

    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn dead_jobs_never_migrates_and_needs_the_job_queue_only_to_retry() {
        let database = Database::create(
            "dead_jobs",
            &std::env::var("DATABASE_URL").expect("DATABASE_URL is set"),
        );
        let dir = tempfile::tempdir().expect("a directory");
        let files = dir.path().join("files");
        let down = Down::new();
        let outage: Vec<_> = down
            .provider()
            .into_iter()
            .chain(down.broker())
            .chain([("DATABASE_RUN_MIGRATIONS", "true")])
            .collect();
        let run = |args: &[&str], env: &[(&str, &str)]| {
            run_binary_with(args, &database.url, dir.path(), &files, env)
        };

        // On a new database it has nothing to read, and makes nothing.
        let new = run(&["dead-jobs", "list"], &outage);
        assert_eq!(new.status.code(), Some(1));
        assert_eq!(count(&database, SCHEMAS), 0, "it migrated");

        let migrate = run(&["migrate"], &outage);
        let stderr = String::from_utf8_lossy(&migrate.stderr);
        assert!(migrate.status.success(), "{stderr}");
        assert!(stderr.contains("migrations applied"), "{stderr}");
        execute(
            &database,
            "INSERT INTO jobs.dead_jobs
                 (id, kind, payload, attempts, enqueued_at, died_at, error)
             VALUES ('01a23e7c-fcbf-77c7-b536-cd57d9f17e3f', 'notifications:SendEmail',
                 '{}', 1, now(), '2026-12-09T09:48:11Z',
                 'job.invalid_payload: the payload of this notifications:SendEmail job \
                  cannot be read: missing field `notification` at line 1 column 2')",
        );
        // As one of a release that encrypted no job (ADR 0184). With `both`,
        // such a job counts, whoever wrote it. But whoever can change the
        // table cannot have it write a line of its own.
        let both = [outage.as_slice(), &[("APP_ENCRYPTION", "both")]].concat();
        execute(
            &database,
            "UPDATE jobs.dead_jobs SET kind = E'a\\nb',
                 error = E'x\\x1b[2J\\ny: \\u009b' || error",
        );
        let forged = stdout_lines(&run(&["dead-jobs", "list"], &both));
        assert_eq!(
            forged,
            [format!(
                "{NOBODY}\ta\\nb\t1\t2026-12-09T09:48:11Z\tx\\u{{1b}}[2J\\ny"
            )]
        );
        let shown = run(&["dead-jobs", "show", NOBODY], &both);
        let shown = String::from_utf8_lossy(&shown.stdout).into_owned();
        assert!(shown.contains(r"x\u001b[2J\ny: \u009b"), "{shown}");
        let obeyed = shown.chars().find(|c| c.is_control() && *c != '\n');
        assert_eq!(obeyed, None, "{shown:?}");
        execute(
            &database,
            "UPDATE jobs.dead_jobs SET kind = 'notifications:SendEmail',
                 error = substr(error, strpos(error, ': ') + 3)",
        );

        let encrypted = run(&["keys", "rotate", "jobs"], &both);
        let stderr = String::from_utf8_lossy(&encrypted.stderr);
        assert!(encrypted.status.success(), "{stderr}");

        let list = run(&["dead-jobs", "list"], &outage);
        let stderr = String::from_utf8_lossy(&list.stderr);
        assert!(list.status.success(), "{stderr}");
        assert!(!stderr.contains("migrations applied"), "{stderr}");
        // A script reads the answer alone, and the log is beside it.
        assert!(stderr.contains("starting"), "{stderr}");
        assert_eq!(
            stdout_lines(&list),
            [format!(
                "{NOBODY}\tnotifications:SendEmail\t1\t2026-12-09T09:48:11Z\tjob.invalid_payload"
            )]
        );

        let retry = run(&["dead-jobs", "retry", NOBODY], &outage);
        let stderr = String::from_utf8_lossy(&retry.stderr);
        assert_eq!(retry.status.code(), Some(1), "{stderr}");
        assert!(stderr.contains("Error: internal: "), "{stderr}");
        assert!(stderr.contains("Connection refused"), "{stderr}");
        let dead = "SELECT count(*) FROM jobs.dead_jobs";
        assert_eq!(count(&database, dead), 1, "still dead");

        // Where jobs wait in Postgres, and this server keeps the accounts.
        let here = [JWT_SECRET, ("DATABASE_RUN_MIGRATIONS", "false")];
        let retry = run(&["dead-jobs", "retry", NOBODY], &here);
        let stderr = String::from_utf8_lossy(&retry.stderr);
        assert!(retry.status.success(), "{stderr}");
        assert_eq!(count(&database, dead), 0, "queued again");
        assert_eq!(count(&database, "SELECT count(*) FROM jobs.jobs"), 1);

        // It is no longer dead.
        for call in ["show", "retry", "delete"] {
            let gone = run(&["dead-jobs", call, NOBODY], &here);
            let stderr = String::from_utf8_lossy(&gone.stderr);
            assert_eq!(gone.status.code(), Some(1), "{call}: {stderr}");
            assert!(
                stderr.contains("Error: jobs.not_found: no dead job has that id"),
                "{call}: {stderr}"
            );
        }
    }

    #[test]
    fn keys_prints_its_usage_for_a_call_that_is_not_whole() {
        let dir = tempfile::tempdir().expect("a new directory");
        // Nothing answers there: arguments are read before anything connects.
        let nowhere = "postgres://nobody@127.0.0.1:1/none";

        for args in [
            &["keys"][..],
            &["keys", "rotate"],
            &["keys", "rotate", "notifications", "--all"],
            &["keys", "relock", "notifications"],
        ] {
            let output = run_binary(args, nowhere, dir.path(), dir.path());
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert_eq!(output.status.code(), Some(1), "{args:?}: {stderr}");
            assert!(
                stderr.contains("usage: bento keys list, or bento keys rotate <module>"),
                "{args:?}: {stderr}"
            );
        }
    }

    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn keys_and_clear_grants_never_migrate_and_run_while_the_provider_and_rabbitmq_are_down() {
        let database = Database::create(
            "keys",
            &std::env::var("DATABASE_URL").expect("DATABASE_URL is set"),
        );
        let dir = tempfile::tempdir().expect("a directory");
        let files = dir.path().join("files");
        let down = Down::new();
        let outage: Vec<_> = down
            .provider()
            .into_iter()
            .chain(down.broker())
            .chain([("DATABASE_RUN_MIGRATIONS", "true")])
            .collect();
        let run = |args: &[&str]| run_binary_with(args, &database.url, dir.path(), &files, &outage);

        let nobody = Uuid::nil().to_string();
        let clear_grants = ["clear-grants", "access.principals", nobody.as_str()];

        // On a new database they have nothing to read, and make nothing.
        for args in [
            &["keys", "list"][..],
            &["keys", "rotate", "--all"],
            &["keys", "relock"],
            &["keys", "check"],
            &clear_grants,
        ] {
            let new = run(args);
            let stderr = String::from_utf8_lossy(&new.stderr);
            assert_eq!(new.status.code(), Some(1), "{args:?}: {stderr}");
            assert!(stderr.contains("module has no table"), "{args:?}: {stderr}");
        }
        assert_eq!(count(&database, SCHEMAS), 0, "it migrated");

        let migrate = run(&["migrate"]);
        let stderr = String::from_utf8_lossy(&migrate.stderr);
        assert!(migrate.status.success(), "{stderr}");
        // No instance has made a key yet.
        let rotated = run(&["keys", "rotate", "notifications"]);
        let stderr = String::from_utf8_lossy(&rotated.stderr);
        assert!(rotated.status.success(), "{stderr}");
        assert!(!stderr.contains("migrations applied"), "{stderr}");
        // A script reads the answer alone, and the log is beside it.
        assert!(stderr.contains("starting"), "{stderr}");
        assert_eq!(
            stdout_lines(&rotated),
            [
                "notifications: version 1 of its key is in use",
                "notifications: rows encrypted or signed anew: 0",
            ]
        );
        let unknown = run(&["keys", "rotate", "orders"]);
        let stderr = String::from_utf8_lossy(&unknown.stderr);
        assert_eq!(unknown.status.code(), Some(1), "{stderr}");
        assert!(
            stderr.contains("Error: keys.no_such_module: no module of that name"),
            "{stderr}"
        );
        // Nor has any built in anything that would be signed.
        let checked = run(&["keys", "check", "access"]);
        let stderr = String::from_utf8_lossy(&checked.stderr);
        assert!(checked.status.success(), "{stderr}");
        let none = "access: rows looked at: 0, and that do not count: 0";
        assert_eq!(stdout_lines(&checked), [none]);
        let rotated = run(&["keys", "rotate", "access"]);
        assert!(rotated.status.success(), "{rotated:?}");
        let cleared = run(&clear_grants);
        let stderr = String::from_utf8_lossy(&cleared.stderr);
        assert_eq!(cleared.status.code(), Some(1), "{stderr}");
        assert!(stderr.contains("Error: access.no_such_row: "), "{stderr}");
        assert!(stdout_lines(&cleared).is_empty(), "{cleared:?}");
    }

    #[test]
    fn users_prints_its_usage_for_a_call_that_is_not_whole() {
        let dir = tempfile::tempdir().expect("a new directory");
        // Nothing answers there: arguments are read before anything connects.
        let nowhere = "postgres://nobody@127.0.0.1:1/none";

        for args in [
            &["users"][..],
            &["users", "find", "ada@example.com"],
            &["users", "correct", NOBODY],
            &["users", "correct", NOBODY, "--email", "ada@example.com"],
            &["users", "correct", NOBODY, "--is-a-person"],
        ] {
            let output = run_binary(args, nowhere, dir.path(), dir.path());
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert_eq!(output.status.code(), Some(1), "{args:?}: {stderr}");
            assert!(
                stderr.contains("usage: bento users find, or bento users find <id>"),
                "{args:?}: {stderr}"
            );
            assert!(!stderr.contains("ada@example.com"), "{args:?}: {stderr}");
        }
    }

    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn users_finds_and_corrects_someone_while_the_provider_and_rabbitmq_are_down() {
        const MISTYPED: &str = "alice@example.com";
        const RIGHT: &str = "alice.martin@example.org";
        // Each has both since they signed up.
        const WITH_A_SESSION: &str = "SELECT count(DISTINCT user_id) \
                                      FROM identity.refresh_tokens WHERE revoked_at IS NULL";
        const WITH_A_LINK: &str = "SELECT count(DISTINCT user_id) FROM identity.one_time_tokens";
        let database = Database::create(
            "users",
            &std::env::var("DATABASE_URL").expect("DATABASE_URL is set"),
        );
        let dir = tempfile::tempdir().expect("a directory");
        let files = dir.path().join("files");
        let down = Down::new();
        let outage: Vec<_> = down
            .provider()
            .into_iter()
            .chain(down.broker())
            .chain([("DATABASE_RUN_MIGRATIONS", "true"), ("RUST_LOG", "debug")])
            .collect();
        let run = |args: &[&str], typed: &str| {
            let command = command(args, &database.url, dir.path(), &files, &outage);
            output_once_typed(command, typed)
        };
        let fails = |args: &[&str], typed: &str, code: &str| {
            let output = run(args, typed);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert_eq!(output.status.code(), Some(1), "{args:?}: {stderr}");
            assert!(stderr.contains(code), "{args:?}: {stderr}");
            assert!(output.stdout.is_empty(), "{args:?}");
        };

        // On a new database it has nobody to find, and makes nothing.
        fails(&["users", "find"], MISTYPED, "module has no table");
        assert_eq!(count(&database, SCHEMAS), 0, "it migrated");
        let seeded = run_binary_with(
            &["seed"],
            &database.url,
            dir.path(),
            &files,
            &[JWT_SECRET, SEED_PASSWORD],
        );
        let stderr = String::from_utf8_lossy(&seeded.stderr);
        assert!(seeded.status.success(), "{stderr}");

        let succeeds = |args: &[&str], typed: &str| {
            let output = run(args, typed);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success(), "{args:?}: {stderr}");
            assert!(!stderr.contains("migrations applied"), "{stderr}");
            // A script reads the answer alone, and the log is beside it.
            assert!(stderr.contains("starting"), "{stderr}");
            for value in [MISTYPED, RIGHT, "Alice"] {
                assert!(!stderr.contains(value), "{args:?} logs {value}");
            }
            String::from_utf8(output.stdout).expect("text")
        };
        let found = succeeds(&["users", "find"], "Alice@Example.com\n");
        let (id, made) = found.trim_end().split_once('\t').expect("two fields");
        assert!(made.parse::<Timestamp>().is_ok(), "{made}");
        assert_eq!(
            succeeds(&["users", "find", id], ""),
            format!("email\t{MISTYPED}\nname\tAlice Martin\n")
        );

        // Another address ends the sessions that she has here, from before the
        // provider kept the accounts, and the links in her emails.
        for (field, typed, others) in [("--name", "Alice Costa", 6), ("--email", RIGHT, 5)] {
            let said = succeeds(&["users", "correct", id, field], typed);
            assert_eq!(
                said.contains("Their sessions go on, since they are the identity provider's"),
                field == "--email",
                "{said}"
            );
            assert!(said.starts_with(id), "{said}");
            assert!(
                !said.contains(RIGHT) && !said.contains("Costa"),
                "it prints neither: {said}"
            );
            let left = [WITH_A_SESSION, WITH_A_LINK].map(|sql| count(&database, sql));
            assert_eq!(left, [others; 2], "{field}");
        }
        assert_eq!(
            succeeds(&["users", "find", id], ""),
            format!("email\t{RIGHT}\nname\tAlice Costa\n")
        );
        fails(&["users", "find"], MISTYPED, "Error: users.not_found: ");
        let corrected = "SELECT count(*) FROM users.changes \
                         WHERE action = 'users:CorrectUser' AND actor_kind = 'system'";
        assert_eq!(count(&database, corrected), 2);

        let correct = ["users", "correct", id, "--email"];
        fails(&correct, "bruno@example.com", "Error: users.email_taken: ");
        fails(&correct, "bruno", "Error: users.invalid_email: ");
        fails(&correct, "", "it is empty");
        fails(&correct, "a@example.com\nb@example.com\n", "more than one");
        let nobody = ["users", "correct", NOBODY, "--name"];
        fails(&nobody, "Alice", "Error: users.not_found: ");
        assert_eq!(count(&database, corrected), 2, "none of these");
    }

    /// The access tokens of the sessions that it ends stop at once where a
    /// cache server keeps the list of revoked ones (ADR 0186). Where that
    /// server refuses, or the database keeps it waiting, they work on, and
    /// whoever runs it hears so, though the address is there: it is done again
    /// once both answer.
    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn users_correct_lists_the_sessions_that_it_ends_and_says_when_it_cannot() {
        const TO_LIST: &str =
            "SELECT count(*) FROM jobs.jobs WHERE kind = 'identity:ListRevokedTokens'";
        const RIGHT: &str = "alice.martin@example.org";
        let database = Database::create(
            "users_revoked",
            &std::env::var("DATABASE_URL").expect("DATABASE_URL is set"),
        );
        let dir = tempfile::tempdir().expect("a directory");
        let files = dir.path().join("files");
        let run_within = |secs: &str, cache: &FakeCache, args: &[&str], typed: &str| {
            let cache = ("IDENTITY_CACHE_URL", cache.url.as_str());
            let limit = ("APP_REQUEST_TIMEOUT_SECS", secs);
            let env = [JWT_SECRET, SEED_PASSWORD, cache, limit];
            let command = command(args, &database.url, dir.path(), &files, &env);
            output_once_typed(command, typed)
        };
        let run =
            |cache: &FakeCache, args: &[&str], typed: &str| run_within("30", cache, args, typed);
        let refuses = FakeCache::answering(None, Some(NOPERM));
        let seeded = run(&refuses, &["seed"], "");
        let stderr = String::from_utf8_lossy(&seeded.stderr);
        assert!(seeded.status.success(), "{stderr}");
        let found = run(&refuses, &["users", "find"], "alice@example.com");
        let found = String::from_utf8(found.stdout).expect("text");
        let (id, _) = found.split_once('\t').expect("two fields");
        let correct = ["users", "correct", id, "--email"];

        let corrected = run(&refuses, &correct, RIGHT);
        let stderr = String::from_utf8_lossy(&corrected.stderr);
        assert_eq!(corrected.status.code(), Some(1), "{stderr}");
        assert!(corrected.stdout.is_empty(), "{corrected:?}");
        assert!(
            stderr.contains("the address is corrected, but the sessions and the links"),
            "{stderr}"
        );
        assert_eq!(count(&database, TO_LIST), 1, "once the server answers");
        let shown = run(&refuses, &["users", "find", id], "");
        let shown = String::from_utf8(shown.stdout).expect("text");
        assert!(shown.starts_with(&format!("email\t{RIGHT}\n")), "{shown}");

        // A transaction that someone left open.
        let answers = FakeCache::new(None);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a runtime");
        let mut other = runtime
            .block_on(PgConnection::connect(&database.url))
            .expect("a connection");
        for sql in [
            "BEGIN",
            "LOCK TABLE identity.one_time_tokens IN EXCLUSIVE MODE",
        ] {
            runtime
                .block_on(sqlx::query(sql).execute(&mut other))
                .expect("the lock");
        }
        let stopped = run_within("2", &answers, &correct, "alice.costa@example.org");
        runtime.block_on(other.close()).expect("the lock is free");
        let stderr = String::from_utf8_lossy(&stopped.stderr);
        assert_eq!(stopped.status.code(), Some(1), "{stderr}");
        assert!(
            stderr.contains(
                "Error: request.timeout: it took longer than 2 seconds, and was stopped; the \
                 address may be corrected, but the sessions and the links"
            ),
            "{stderr}"
        );
        let shown = run(&answers, &["users", "find", id], "");
        let shown = String::from_utf8(shown.stdout).expect("text");
        assert!(shown.starts_with("email\talice.costa@"), "{shown}");

        let corrected = run(&answers, &correct, RIGHT);
        let stderr = String::from_utf8_lossy(&corrected.stderr);
        assert!(corrected.status.success(), "{stderr}");
        assert_eq!(answers.count("EVAL"), 1, "{:?}", answers.names());
        assert_eq!(answers.connections_of("identity:revoked:").len(), 1);
        assert_eq!(count(&database, TO_LIST), 1, "no other job");
    }

    /// RB-12, steps 4 to 6: whoever can write to the database has done
    /// something to the row of each account, or added one, and the runbook's
    /// own statements and commands put it right.
    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn accounts_whose_rows_somebody_changed_are_put_right_as_the_runbook_says() {
        const PEOPLE: [(&str, &str); 6] = [
            ("alice@example.com", "Alice Martin"),
            ("bruno@example.com", "Bruno Costa"),
            ("chen@example.com", "Chen Wei"),
            ("dana@example.com", "Dana Cohen"),
            ("emeka@example.com", "Emeka Okafor"),
            ("admin@example.com", "Admin"),
        ];
        /// What becomes of the row of each, and whether it opens once it is
        /// mended: then only the server can have written what it holds. `<id>`
        /// is theirs, and `<next>` the next one's, in the same order.
        const ROUNDS: [[(&[&str], bool); 6]; 2] = [
            [
                (&["SET email_fingerprint = NULL WHERE id = '<id>'"], true),
                (&["SET key_version = 7 WHERE id = '<id>'"], true),
                (&["SET email = 'eve@example.com' WHERE id = '<id>'"], false),
                (
                    &["SET email = 'eve2@example.com', encrypted_email = '\\x01' \
                       WHERE id = '<id>'"],
                    false,
                ),
                (&["SET created_at = 'infinity' WHERE id = '<id>'"], true),
                (&["SET encrypted_name = '\\x01' WHERE id = '<id>'"], false),
            ],
            [
                // Readable, beside the encrypted one, which no trigger takes.
                (
                    &[
                        "SET email = 'eve@example.com', encrypted_email = '\\x01' \
                         WHERE id = '<id>'",
                        "SET encrypted_email = kept.encrypted_email FROM public.kept \
                         WHERE users.id = '<id>' AND kept.id = users.id",
                    ],
                    true,
                ),
                // The next one's row, and theirs under the next one's id.
                (
                    &[
                        "SET id = '00000000-0000-7000-8000-000000000000' WHERE id = '<id>'",
                        "SET id = '<id>' WHERE id = '<next>'",
                        "SET id = '<next>' WHERE id = '00000000-0000-7000-8000-000000000000'",
                    ],
                    false,
                ),
                (&[], false),
                (&["SET key_version = NULL WHERE id = '<id>'"], true),
                (&["SET name = 'Eve' WHERE id = '<id>'"], false),
                (&["SET email_fingerprint = '\\x02' WHERE id = '<id>'"], true),
            ],
        ];
        let runbook = runbook();
        let mend = |id: &str| {
            let begins = "UPDATE users.users SET\n";
            let (_, statement) = runbook.split_once(begins).expect("the statement of step 4");
            let (statement, _) = statement.split_once(";\n").expect("its end");
            format!("{begins}{statement}").replace(":'id'", &format!("'{id}'"))
        };
        let from_the_runbook = |begins: &str, id: &str| {
            let mut code = runbook.split('`');
            let statement = code.find(|code| code.starts_with(begins));
            statement.expect(begins).replace("<id>", id)
        };
        let database = Database::create(
            "broken_rows",
            &std::env::var("DATABASE_URL").expect("DATABASE_URL is set"),
        );
        let dir = tempfile::tempdir().expect("a directory");
        let files = dir.path().join("files");
        let run = |args: &[&str], typed: &str| {
            let env = [JWT_SECRET, SEED_PASSWORD, ("APP_ENCRYPTION", "on")];
            let command = command(args, &database.url, dir.path(), &files, &env);
            let output = output_once_typed(command, typed);
            let said = String::from_utf8(output.stdout).expect("text");
            let logged = String::from_utf8(output.stderr).expect("text");
            (output.status.success(), said, logged)
        };
        let done = |args: &[&str], typed: &str| {
            let (done, said, logged) = run(args, typed);
            assert!(done, "{args:?}: {logged}");
            said
        };
        let refused = |args: &[&str], typed: &str, why: &str| {
            let (done, _, logged) = run(args, typed);
            assert!(!done && logged.contains(why), "{args:?}: {logged}");
        };
        let give_back = |id: &str, (email, name): (&str, &str), more: &[&str]| {
            let field = |field| [&["users", "correct", id, field], more].concat();
            let said = done(&field("--email"), email);
            if said.contains(&format!("users correct {id} --name")) {
                done(&field("--name"), name);
            }
        };
        done(&["seed"], "");
        let ids = PEOPLE.map(|(email, _)| {
            let found = done(&["users", "find"], email);
            found.split_once('\t').expect("two fields").0.to_owned()
        });
        execute(
            &database,
            "CREATE TABLE public.kept AS SELECT * FROM users.users",
        );

        for changes in ROUNDS {
            for (at, (statements, _)) in changes.iter().enumerate() {
                for statement in *statements {
                    let next = &ids[(at + 1) % ids.len()];
                    let statement = statement.replace("<id>", &ids[at]).replace("<next>", next);
                    execute(&database, &format!("UPDATE users.users {statement}"));
                }
            }
            let (whole, named, _) = run(&["keys", "check", "users"], "");
            assert!(!whole, "{named}");
            for (id, (statements, _)) in ids.iter().zip(&changes) {
                // It goes by what is encrypted, and a time is not.
                let is_named = !statements
                    .iter()
                    .any(|change| change.contains("created_at"));
                assert_eq!(named.contains(id), is_named, "{statements:?}: {named}");
            }

            for id in &ids {
                execute(&database, &mend(id));
            }
            // Whatever stopped every start is gone.
            done(&["admins"], "");
            for ((id, (email, name)), (statements, opens)) in ids.iter().zip(PEOPLE).zip(&changes) {
                let (found, shown, logged) = run(&["users", "find", id], "");
                assert_eq!(found, *opens, "{statements:?}: {logged}");
                if *opens {
                    assert_eq!(shown, format!("email\t{email}\nname\t{name}\n"));
                }
                give_back(id, (email, name), &[]);
            }

            for (id, (email, name)) in ids.iter().zip(PEOPLE) {
                let found = done(&["users", "find"], email);
                assert!(found.starts_with(id), "{found}");
                let shown = done(&["users", "find", id], "");
                assert_eq!(shown, format!("email\t{email}\nname\t{name}\n"));
            }
            done(&["keys", "check", "users"], "");
            execute(&database, "DROP TABLE public.kept");
            execute(
                &database,
                "CREATE TABLE public.kept AS SELECT * FROM users.users",
            );
        }

        // Mallory breaks Alice's row, and adds a record that says that she is
        // a program, for an operator to delete her.
        let recorded = |id: &str| {
            let id = Uuid::parse_str(id).expect("an id");
            let made = identity_domain::authorization::service_account(id);
            let record = format!(
                "INSERT INTO identity.changes \
                     (id, changed_at, actor_kind, action, resource, principal_id) \
                 VALUES (gen_random_uuid(), now(), 'system', 'identity:CreateServiceAccount', \
                         '{made}', '{id}')"
            );
            execute(&database, &record);
        };
        let [alice, ..] = &ids;
        recorded(alice);
        let broken = "UPDATE users.users SET encrypted_email = '\\x01' WHERE id = ";
        execute(&database, &format!("{broken}'{alice}'"));
        let why = "Error: users.said_to_be_service_account: ";
        refused(&["users", "correct", alice, "--email"], PEOPLE[0].0, why);
        execute(
            &database,
            &from_the_runbook("SELECT changed_at FROM users.changes", alice),
        );
        give_back(alice, PEOPLE[0], &["--is-a-person"]);
        assert!(done(&["users", "find"], PEOPLE[0].0).starts_with(alice));

        // And they add an account under the id of a program, whose own they
        // deleted there. What was recorded of it stays. Nothing tells whose
        // the id is, so the account stays too, with an address that nobody can
        // have.
        let program = Uuid::now_v7().to_string();
        recorded(&program);
        execute(
            &database,
            &format!(
                "INSERT INTO users.users (id, encrypted_email, encrypted_name, \
                                          email_fingerprint, key_version, created_at) \
                 VALUES ('{program}', '\\x01', '\\x01', '\\x01', 1, now())"
            ),
        );
        let correct = ["users", "correct", &program, "--email"];
        refused(&correct, "mallory@example.com", why);
        let begins = "DELETE FROM identity.service_accounts WHERE id = ";
        execute(&database, &from_the_runbook(begins, &program));
        assert!(runbook.contains("`<id>@lost.invalid`") && runbook.contains("such as `Lost`"));
        let nobodys = format!("{program}@lost.invalid");
        give_back(&program, (&nobodys, "Lost"), &["--is-a-person"]);
        done(&["keys", "check", "users"], "");
    }

    /// RB-12, step 4, where a readable value counts: whoever can write to the
    /// database gives a row a version of the key that is not there, which stops
    /// every command, and another row a time that Bento does not hold. The
    /// runbook's second statement puts both right, and leaves what they hold.
    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn a_row_that_stops_every_command_with_both_or_off_keeps_what_it_holds() {
        const BROKEN: [(&str, &str); 2] = [
            ("alice@example.com", "key_version = 99"),
            ("bruno@example.com", "created_at = 'infinity'"),
        ];
        let runbook = runbook();
        let begins = "UPDATE users.users SET\n";
        let statement = runbook.split(begins).nth(2);
        let (statement, _) = statement
            .and_then(|rest| rest.split_once(";\n"))
            .expect("the second statement of step 4");

        for mode in ["both", "off"] {
            let database = Database::create(
                &format!("broken_rows_{mode}"),
                &std::env::var("DATABASE_URL").expect("DATABASE_URL is set"),
            );
            let dir = tempfile::tempdir().expect("a directory");
            let files = dir.path().join("files");
            let run = |args: &[&str], typed: &str| {
                let env = [JWT_SECRET, SEED_PASSWORD, ("APP_ENCRYPTION", mode)];
                let command = command(args, &database.url, dir.path(), &files, &env);
                let output = output_once_typed(command, typed);
                let said = String::from_utf8(output.stdout).expect("text");
                (output.status.success(), said)
            };
            let done = |args: &[&str], typed: &str| {
                let (done, said) = run(args, typed);
                assert!(done, "{args:?} with {mode}");
                said
            };
            done(&["seed"], "");
            for (email, change) in BROKEN {
                let broken = format!("UPDATE users.users SET {change} WHERE email = '{email}'");
                execute(&database, &broken);
            }
            assert!(!run(&["admins"], "").0, "no command starts, with {mode}");
            let (whole, named) = run(&["keys", "check", "users"], "");
            assert!(!whole && named.contains("needs version 99"), "with {mode}");

            for (email, _) in BROKEN {
                let id = format!("(SELECT id FROM users.users WHERE email = '{email}')");
                let mend = format!("{begins}{statement}").replace(":'id'", &id);
                execute(&database, &mend);
            }
            done(&["admins"], "");
            done(&["keys", "check", "users"], "");
            for (email, _) in BROKEN {
                let found = done(&["users", "find"], email);
                let (id, _) = found.split_once('\t').expect("two fields");
                let shown = done(&["users", "find", id], "");
                assert!(
                    shown.starts_with(&format!("email\t{email}\n")),
                    "with {mode}"
                );
            }
        }
    }

    fn runbook() -> String {
        std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../docs/product/runbook.md"
        ))
        .expect("the runbook can be read")
    }

    #[test]
    fn emails_prints_its_usage_for_a_call_that_is_not_whole() {
        let dir = tempfile::tempdir().expect("a new directory");
        // Nothing answers there: arguments are read before anything connects.
        let nowhere = "postgres://nobody@127.0.0.1:1/none";

        for args in [
            &["emails"][..],
            &["emails", "list", "ada@example.com"],
            &["emails", "list", NOBODY, "--failing"],
        ] {
            let output = run_binary(args, nowhere, dir.path(), dir.path());
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert_eq!(output.status.code(), Some(1), "{args:?}: {stderr}");
            assert!(
                stderr.contains("usage: bento emails list, or bento emails list <id>"),
                "{args:?}: {stderr}"
            );
            assert!(!stderr.contains("ada@example.com"), "{args:?}: {stderr}");
        }
    }

    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn emails_shows_what_became_of_one_while_the_provider_and_rabbitmq_are_down() {
        const ALICE: &str = "alice@example.com";
        let database = Database::create(
            "emails",
            &std::env::var("DATABASE_URL").expect("DATABASE_URL is set"),
        );
        let dir = tempfile::tempdir().expect("a directory");
        let files = dir.path().join("files");
        let down = Down::new();
        let outage: Vec<_> = down
            .provider()
            .into_iter()
            .chain(down.broker())
            .chain([("DATABASE_RUN_MIGRATIONS", "true"), ("RUST_LOG", "debug")])
            .collect();
        let run = |args: &[&str], typed: &str| {
            let command = command(args, &database.url, dir.path(), &files, &outage);
            output_once_typed(command, typed)
        };

        // On a new database it has nothing to show, and makes nothing.
        let new = run(&["emails", "list"], ALICE);
        let stderr = String::from_utf8_lossy(&new.stderr);
        assert_eq!(new.status.code(), Some(1), "{stderr}");
        assert_eq!(count(&database, SCHEMAS), 0, "it migrated");
        let env = [JWT_SECRET, SEED_PASSWORD];
        let seeded = run_binary_with(&["seed"], &database.url, dir.path(), &files, &env);
        let stderr = String::from_utf8_lossy(&seeded.stderr);
        assert!(seeded.status.success(), "{stderr}");

        let shows = |args: &[&str], typed: &str| {
            let output = run(args, typed);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success(), "{args:?}: {stderr}");
            // A script reads the answer alone, and the log is beside it,
            // which says of nobody that they got an email.
            assert!(stderr.contains("starting"), "{stderr}");
            assert!(!stderr.contains(ALICE), "{args:?} logs it");
            String::from_utf8(output.stdout).expect("text")
        };
        let sent = shows(&["emails", "list"], "Alice@Example.com\n");
        assert!(sent.contains(&format!("\nto\t{ALICE}\n")), "{sent}");
        let (first, _) = sent.split_once("\n\n").expect("an email");
        let id = first.lines().next().and_then(|line| line.split_once('\t'));
        let (_, id) = id.expect("its id");
        let this_one = shows(&["emails", "list", id], "");
        assert_eq!(this_one, format!("{first}\n\n"));
        assert_eq!(
            shows(&["emails", "list", "--failing"], ""),
            "no email in the outbox has failed a try\n"
        );
    }

    #[test]
    fn set_rollout_prints_its_usage_for_a_call_that_is_not_whole() {
        let dir = tempfile::tempdir().expect("a new directory");
        // Nothing answers there: arguments are read before anything connects.
        let nowhere = "postgres://nobody@127.0.0.1:1/none";

        for (args, why) in [
            (&["set-rollout"][..], ""),
            (&["set-rollout", "orders:Reorder"], ""),
            (
                &["set-rollout", "orders:Reorder", r#"{"everybody": true}"#],
                "expected one of `everyone`",
            ),
        ] {
            let output = run_binary(args, nowhere, dir.path(), dir.path());
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert_eq!(output.status.code(), Some(1), "{args:?}: {stderr}");
            assert!(
                stderr.contains("usage: bento set-rollout <feature>"),
                "{args:?}: {stderr}"
            );
            assert!(stderr.contains(why), "{args:?}: {stderr}");
        }
    }

    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn set_rollout_runs_while_the_provider_and_rabbitmq_are_down_and_never_migrates() {
        let database = Database::create(
            "set_rollout",
            &std::env::var("DATABASE_URL").expect("DATABASE_URL is set"),
        );
        let dir = tempfile::tempdir().expect("a directory");
        let files = dir.path().join("files");
        let down = Down::new();
        let env: Vec<_> = down
            .provider()
            .into_iter()
            .chain(down.broker())
            .chain([("DATABASE_RUN_MIGRATIONS", "true")])
            .collect();
        let run = |args: &[&str]| run_binary_with(args, &database.url, dir.path(), &files, &env);
        let set = |rollout: &str| {
            let output = run(&["set-rollout", "orders:Reorder", rollout]);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success(), "{rollout}: {stderr}");
            serde_json::from_slice::<serde_json::Value>(&output.stdout)
                .expect("nothing but the feature")
        };

        // On a new database there is no feature to set, and it makes nothing.
        let new = run(&["set-rollout", "orders:Reorder", "{}"]);
        assert_eq!(new.status.code(), Some(1));
        assert_eq!(count(&database, SCHEMAS), 0, "it migrated");

        let migrate = run(&["migrate"]);
        let stderr = String::from_utf8_lossy(&migrate.stderr);
        assert!(migrate.status.success(), "{stderr}");

        let on = set(r#"{"percent": 10}"#);
        assert_eq!(on["name"], "orders:Reorder");
        assert_eq!(on["rollout"]["percent"], 10);
        let saved =
            "SELECT percent::bigint FROM features.rollouts WHERE feature = 'orders:Reorder'";
        assert_eq!(count(&database, saved), 10);

        let off = set("{}");
        assert_eq!(off["rollout"]["percent"], 0);
        assert_eq!(count(&database, saved), 0);

        // One that no module declares is refused as the API refuses it.
        let unknown = run(&["set-rollout", "orders:Refunds", r#"{"everyone": true}"#]);
        let stderr = String::from_utf8_lossy(&unknown.stderr);
        assert_eq!(unknown.status.code(), Some(1), "{stderr}");
        assert!(
            stderr.contains("Error: features.unknown_feature: no feature has that name"),
            "{stderr}"
        );
    }

    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn admins_runs_while_the_provider_and_rabbitmq_are_down_and_never_migrates() {
        let database = Database::create(
            "admins",
            &std::env::var("DATABASE_URL").expect("DATABASE_URL is set"),
        );
        let dir = tempfile::tempdir().expect("a directory");
        let files = dir.path().join("files");
        let down = Down::new();
        let env: Vec<_> = down
            .provider()
            .into_iter()
            .chain(down.broker())
            .chain([("DATABASE_RUN_MIGRATIONS", "true")])
            .collect();
        let run = |args: &[&str]| run_binary_with(args, &database.url, dir.path(), &files, &env);

        // On a new database there is nobody to list, and it makes nothing.
        assert_eq!(run(&["admins"]).status.code(), Some(1));
        assert_eq!(count(&database, SCHEMAS), 0, "it migrated");

        for args in [["migrate"], ["admins"]] {
            let output = run(&args);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success(), "{args:?}: {stderr}");
            if args == ["admins"] {
                assert_eq!(output.stdout, b"nobody has an admin's power\n");
            }
        }
    }

    const SEED_PASSWORD: (&str, &str) = ("SEED_PASSWORD", "a password for the seed's tests");
    const USERS: &str = "SELECT count(*) FROM users.users";

    /// The addresses that `seed` prints.
    const SEEDED: [&str; 6] = [
        "admin@example.com",
        "alice@example.com",
        "bruno@example.com",
        "chen@example.com",
        "dana@example.com",
        "emeka@example.com",
    ];

    #[test]
    fn seed_stops_before_it_reaches_anything_without_its_password() {
        let dir = tempfile::tempdir().expect("a new directory");
        // Nothing answers there: it is asked for before anything connects.
        let nowhere = "postgres://nobody@127.0.0.1:1/none";

        // Blank is a line of `.env` that was never filled in.
        for env in [&[JWT_SECRET][..], &[JWT_SECRET, ("SEED_PASSWORD", "")]] {
            let output = run_binary_with(&["seed"], nowhere, dir.path(), dir.path(), env);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert_eq!(output.status.code(), Some(1), "{stderr}");
            assert!(
                stderr.contains("Error: `bento seed` needs SEED_PASSWORD"),
                "{stderr}"
            );
        }
    }

    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn seed_fills_a_new_database_once_and_prints_the_addresses_alone() {
        let admin = std::env::var("DATABASE_URL").expect("DATABASE_URL is set");
        let database = Database::create("seed", &admin);
        let dir = tempfile::tempdir().expect("a directory");
        let files = dir.path().join("files");
        let run = |env: &[(&str, &str)]| {
            run_binary_with(&["seed"], &database.url, dir.path(), &files, env)
        };

        // Whatever the binary would log, the password is not in it.
        let seeded = run(&[JWT_SECRET, SEED_PASSWORD, ("RUST_LOG", "trace")]);
        let stderr = String::from_utf8_lossy(&seeded.stderr);
        assert!(seeded.status.success(), "{stderr}");
        assert_eq!(stdout_lines(&seeded), SEEDED);
        assert!(!stderr.contains(SEED_PASSWORD.1), "it logged the password");
        // It sends none: a worker does.
        assert!(!stderr.contains("no email is sent"), "it made a sender");
        assert_eq!(count(&database, USERS), 6);
        assert_eq!(count(&database, "SELECT count(*) FROM orders.orders"), 12);

        // A replica that has yet to hear of them holds no user.
        let behind = Database::create("seed_behind", &admin);
        let migrate = run_binary(&["migrate"], &behind.url, dir.path(), &files);
        let stderr = String::from_utf8_lossy(&migrate.stderr);
        assert!(migrate.status.success(), "{stderr}");
        let replica = ("DATABASE_READ_URL", behind.url.as_str());
        let again = run(&[JWT_SECRET, SEED_PASSWORD, replica]);
        let stderr = String::from_utf8_lossy(&again.stderr);
        assert_eq!(again.status.code(), Some(1), "{stderr}");
        assert!(stderr.contains("Error: seed.users_exist: "), "{stderr}");
        assert!(again.stdout.is_empty(), "it printed addresses");
        assert_eq!(count(&database, USERS), 6, "it made nobody");
    }

    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn seed_ends_once_each_of_its_emails_has_a_job() {
        let database = Database::create(
            "seed_jobs",
            &std::env::var("DATABASE_URL").expect("DATABASE_URL is set"),
        );
        let dir = tempfile::tempdir().expect("a directory");
        let files = dir.path().join("files");
        let migrate = run_binary(&["migrate"], &database.url, dir.path(), &files);
        let stderr = String::from_utf8_lossy(&migrate.stderr);
        assert!(migrate.status.success(), "{stderr}");
        // Nobody can queue a job until this connection ends.
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a runtime");
        let mut other = runtime
            .block_on(PgConnection::connect(&database.url))
            .expect("a connection");
        for sql in ["BEGIN", "LOCK TABLE jobs.jobs IN EXCLUSIVE MODE"] {
            runtime
                .block_on(sqlx::query(sql).execute(&mut other))
                .expect("the lock");
        }

        let env = [JWT_SECRET, SEED_PASSWORD];
        let mut child = command(&["seed"], &database.url, dir.path(), &files, &env)
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .expect("the binary runs");
        // Once the last user is there, all but the wait is a matter of
        // milliseconds.
        while count(&database, USERS) < 6 {
            if child.try_wait().expect("its status").is_some() {
                panic!("it ended first: {}", ended(child).1);
            }
            thread::sleep(Duration::from_millis(50));
        }
        thread::sleep(Duration::from_millis(500));
        assert!(
            child.try_wait().expect("its status").is_none(),
            "it did not wait: {}",
            ended(child).1
        );
        runtime.block_on(other.close()).expect("the lock is free");

        let (seeded, stderr) = ended(child);
        assert!(seeded, "{stderr}");
        assert_eq!(count(&database, "SELECT count(*) FROM jobs.jobs"), 6);
    }

    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn seed_starts_while_the_provider_and_rabbitmq_are_down() {
        let database = Database::create(
            "outage_seed",
            &std::env::var("DATABASE_URL").expect("DATABASE_URL is set"),
        );
        let dir = tempfile::tempdir().expect("a directory");
        let files = dir.path().join("files");
        let down = Down::new();
        let run = |env: &[(&str, &str)]| {
            run_binary_with(&["seed"], &database.url, dir.path(), &files, env)
        };

        // Through startup to its own error: the provider keeps the accounts.
        let mut env = vec![SEED_PASSWORD];
        env.extend(down.provider());
        env.extend(down.broker());
        let refused = run(&env);
        let stderr = String::from_utf8_lossy(&refused.stderr);
        assert_eq!(refused.status.code(), Some(1), "{stderr}");
        assert!(
            stderr.contains("Error: identity.provider_managed: "),
            "{stderr}"
        );
        assert_eq!(count(&database, USERS), 0);

        // Where this server keeps them, only the emails need the queue: they
        // wait in the outbox, where a worker finds them.
        let mut env = vec![SEED_PASSWORD, JWT_SECRET];
        env.extend(down.broker());
        let seeded = run(&env);
        let stderr = String::from_utf8_lossy(&seeded.stderr);
        assert!(seeded.status.success(), "{stderr}");
        assert_eq!(stdout_lines(&seeded), SEEDED);
        let waiting = "SELECT count(*) FROM notifications.notifications WHERE sent_at IS NULL";
        assert_eq!(count(&database, waiting), 6);
    }

    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn set_rollout_gives_up_when_a_request_would_while_the_rollout_is_locked() {
        let database = Database::create(
            "rollout_locked",
            &std::env::var("DATABASE_URL").expect("DATABASE_URL is set"),
        );
        let dir = tempfile::tempdir().expect("a directory");
        let files = dir.path().join("files");
        let migrate = run_binary(&["migrate"], &database.url, dir.path(), &files);
        let stderr = String::from_utf8_lossy(&migrate.stderr);
        assert!(migrate.status.success(), "{stderr}");
        // A transaction that someone left open.
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a runtime");
        let mut other = runtime
            .block_on(PgConnection::connect(&database.url))
            .expect("a connection");
        for sql in ["BEGIN", "LOCK TABLE features.rollouts IN EXCLUSIVE MODE"] {
            runtime
                .block_on(sqlx::query(sql).execute(&mut other))
                .expect("the lock");
        }

        let (set, stderr) = run_to_the_end(command(
            &["set-rollout", "orders:Reorder", r#"{"everyone": true}"#],
            &database.url,
            dir.path(),
            &files,
            &[JWT_SECRET, ("APP_REQUEST_TIMEOUT_SECS", "1")],
        ));

        assert!(!set);
        assert!(
            stderr.contains("Error: request.timeout: it took longer than 1 seconds"),
            "{stderr}"
        );
        runtime.block_on(other.close()).expect("the lock is free");
        let rollouts = "SELECT count(*) FROM features.rollouts";
        assert_eq!(count(&database, rollouts), 0, "it set one");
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
        let run = |args: &[&str]| run_binary_with(args, &database.url, dir.path(), &files, &env);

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
        let grant = run(&["grant-role", NOBODY, "admin"]);
        let stderr = String::from_utf8_lossy(&grant.stderr);
        assert!(stderr.contains(NO_USER), "{stderr}");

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

    /// Mail settings that the configuration takes and the sender they choose
    /// refuses, each with what that sender says of it.
    const REFUSED_BY_THE_SENDER: [(&[(&str, &str)], &str); 3] = [
        (
            // `tls`, misspelt.
            &[
                ("MAIL_TRANSPORT", "smtp"),
                ("MAIL_SMTP_URL", "smtp://smtp.example:587?tsl=required"),
            ],
            "invalid SMTP URL",
        ),
        (
            &[("MAIL_TRANSPORT", "smtp"), ("MAIL_FROM", "not an address")],
            "invalid sender address",
        ),
        (
            &[
                ("MAIL_TRANSPORT", "resend"),
                ("MAIL_API_KEY", "key"),
                ("MAIL_API_URL", "http://api.example"),
            ],
            "invalid MAIL_API_URL",
        ),
    ];

    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn only_the_commands_that_send_email_stop_at_a_mail_setting_that_the_sender_refuses() {
        let database = Database::create(
            "mail_settings",
            &std::env::var("DATABASE_URL").expect("DATABASE_URL is set"),
        );
        let dir = tempfile::tempdir().expect("a directory");
        let files = dir.path().join("files");
        let port = free_port();

        for (settings, refusal) in REFUSED_BY_THE_SENDER {
            let mut env = vec![
                JWT_SECRET,
                ("APP_PORT", port.as_str()),
                ("LOG_FORMAT", "json"),
            ];
            env.extend(settings);
            let run =
                |args: &[&str]| run_binary_with(args, &database.url, dir.path(), &files, &env);

            for args in [
                &["migrate"][..],
                &["detach-policy", "admin", "AdministratorAccess"],
                &["attach-policy", "admin", "AdministratorAccess"],
            ] {
                let output = run(args);
                let stderr = String::from_utf8_lossy(&output.stderr);
                assert!(output.status.success(), "{args:?}, {settings:?}: {stderr}");
            }
            // Through startup to its own error: nobody has signed up.
            let grant = run(&["grant-role", NOBODY, "admin"]);
            let stderr = String::from_utf8_lossy(&grant.stderr);
            assert!(stderr.contains(NO_USER), "{settings:?}: {stderr}");

            for args in ["serve", "work"] {
                let (started, stderr) =
                    run_to_the_end(command(&[args], &database.url, dir.path(), &files, &env));
                assert!(!started, "{args} started with {settings:?}");
                assert!(stderr.contains(refusal), "{args}, {settings:?}: {stderr}");
            }

            // Without its workers, `serve` sends no email either. It listens
            // for SIGTERM before it logs this.
            env.push(("APP_RUN_WORKERS", "false"));
            runs_until_told_to_stop(
                command(&["serve"], &database.url, dir.path(), &files, &env),
                "background workers off",
            );
        }
    }

    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn each_start_that_uses_the_log_transport_warns_once() {
        const NO_EMAIL: &str = "no email is sent (MAIL_TRANSPORT=log)";
        let database = Database::create(
            "log_transport",
            &std::env::var("DATABASE_URL").expect("DATABASE_URL is set"),
        );
        let dir = tempfile::tempdir().expect("a directory");
        let files = dir.path().join("files");
        let port = free_port();

        // The transport; whether the workers run, which alone send email; and
        // how many times the start warns.
        for (args, transport, workers, expected) in [
            ("work", "log", "true", 1),
            ("work", "smtp", "true", 0),
            ("serve", "log", "true", 1),
            ("serve", "log", "false", 0),
        ] {
            let env = [
                JWT_SECRET,
                ("APP_PORT", port.as_str()),
                ("APP_RUN_WORKERS", workers),
                ("MAIL_TRANSPORT", transport),
                ("LOG_FORMAT", "json"),
            ];
            // Each has made its sender, and listens for SIGTERM, before it
            // logs this.
            let said = match args {
                "work" => "running background jobs",
                _ => "listening",
            };
            let lines = runs_until_told_to_stop(
                command(&[args], &database.url, dir.path(), &files, &env),
                said,
            );
            assert_eq!(
                warnings(&lines, NO_EMAIL),
                expected,
                "{args}, {transport}, APP_RUN_WORKERS={workers}: {lines:#?}"
            );
        }
    }

    /// A cache server on this machine, for the identity module
    /// (`IDENTITY_CACHE_URL`). It answers `PING`, and `AUTH` whatever the
    /// password; `CONFIG` with its `maxmemory-policy`, or, without one, with
    /// an error, as ElastiCache and MemoryDB do; `INFO` with its `run_id`,
    /// or as it is told; `MGET` as a list of revoked tokens that began long
    /// ago, on that run, and holds none; `EVAL` as a script does, or with the
    /// number or the error it is given, for every script or for those whose
    /// first key starts as it is told; and anything else with an error, which
    /// the client ignores as it connects. A script on the list's keys returns
    /// 1, by which one says that it began the list, and any other 0, by which
    /// a count allows what it counts. It keeps each command it is sent.
    struct FakeCache {
        url: String,
        commands: Arc<Mutex<Vec<Sent>>>,
    }

    /// A command that a [`FakeCache`] was sent.
    #[derive(Clone)]
    struct Sent {
        /// Which of its connections it came over.
        connection: usize,
        /// Its name, in capitals.
        name: String,
        /// The first key it names, or its first argument when it has none.
        key: String,
    }

    /// How a [`FakeCache`] answers.
    #[derive(Clone, Copy)]
    struct Answers {
        policy: Option<&'static str>,
        /// The number, or the error, that `EVAL` gets where the script's
        /// first key starts with `keys`.
        script: Option<Result<u64, &'static str>>,
        keys: &'static str,
        /// What `INFO` gets, or the error.
        info: Result<&'static str, &'static str>,
    }

    impl FakeCache {
        /// One that runs scripts.
        fn new(policy: Option<&'static str>) -> Self {
            Self::answering(policy, None)
        }

        /// One that answers `EVAL` with `refusal`, an error.
        fn answering(policy: Option<&'static str>, refusal: Option<&'static str>) -> Self {
            Self::refusing(policy, refusal, "")
        }

        /// One that answers `EVAL` with `refusal`, an error, where the
        /// script's first key starts with `keys`, and runs the others.
        fn refusing(
            policy: Option<&'static str>,
            refusal: Option<&'static str>,
            keys: &'static str,
        ) -> Self {
            Self::start(Answers {
                policy,
                script: refusal.map(Err),
                keys,
                info: Ok(RUN),
            })
        }

        /// One that answers `EVAL` with a wait of a minute where the
        /// script's first key starts with `keys`: whoever is counted there
        /// has made its most, whatever that is.
        fn full(keys: &'static str) -> Self {
            Self::start(Answers {
                policy: Some("noeviction"),
                script: Some(Ok(60_000)),
                keys,
                info: Ok(RUN),
            })
        }

        /// One that runs scripts, and answers `INFO` with `info`.
        fn informing(info: Result<&'static str, &'static str>) -> Self {
            Self::start(Answers {
                policy: Some("noeviction"),
                script: None,
                keys: "",
                info,
            })
        }

        fn start(answers: Answers) -> Self {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("a free port");
            let address = listener.local_addr().expect("a bound address");
            let url = format!("redis://{address}");
            let commands = Arc::new(Mutex::new(Vec::new()));
            let kept = Arc::clone(&commands);
            thread::spawn(move || {
                let clients = listener.incoming().map_while(Result::ok);
                for (connection, client) in clients.enumerate() {
                    let kept = Arc::clone(&kept);
                    let keep = move |name: String, key: String| {
                        kept.lock().expect("the commands").push(Sent {
                            connection,
                            name,
                            key,
                        });
                    };
                    thread::spawn(move || answer(client, answers, keep));
                }
            });
            Self { url, commands }
        }

        /// The name of each command it was sent, in capitals.
        fn names(&self) -> Vec<String> {
            let commands = self.commands.lock().expect("the commands");
            commands.iter().map(|sent| sent.name.clone()).collect()
        }

        /// The connections that commands on keys that start with `keys`
        /// came over.
        fn connections_of(&self, keys: &str) -> BTreeSet<usize> {
            let commands = self.commands.lock().expect("the commands");
            let on_them = commands.iter().filter(|sent| sent.key.starts_with(keys));
            on_them.map(|sent| sent.connection).collect()
        }

        /// How many of the commands it was sent are called `name`.
        fn count(&self, name: &str) -> usize {
            self.names().iter().filter(|sent| *sent == name).count()
        }
    }

    /// Answers `client`, for a [`FakeCache`], until it goes, and gives
    /// `keep` the name and the first key of each command.
    fn answer(client: TcpStream, answers: Answers, keep: impl Fn(String, String)) {
        let _ = client.set_nodelay(true);
        let Ok(mut replies) = client.try_clone() else {
            return;
        };
        let mut commands = BufReader::new(client);
        while let Some((name, arguments)) = next_command(&mut commands) {
            // `EVAL <script> <number of keys> <first key> …`.
            let first_key = arguments.get(if name == "EVAL" { 2 } else { 0 });
            let first_key = first_key.cloned().unwrap_or_default();
            let script = answers
                .script
                .filter(|_| first_key.starts_with(answers.keys));
            let reply = match (name.as_str(), answers.policy, script) {
                ("PING", _, _) => "+PONG\r\n".to_owned(),
                ("AUTH", _, _) => "+OK\r\n".to_owned(),
                ("CONFIG", Some(policy), _) => {
                    format!("*2\r\n{}{}", bulk("maxmemory-policy"), bulk(policy))
                }
                // When the list began, in seconds, on which run, then an
                // entry it lacks for each other key.
                ("MGET", _, _) => {
                    let info = answers.info.unwrap_or_default();
                    let run_id = info.lines().find_map(|line| line.strip_prefix("run_id:"));
                    format!(
                        "*{}\r\n{}{}{}",
                        arguments.len(),
                        bulk("0"),
                        bulk(run_id.unwrap_or_default()),
                        "$-1\r\n".repeat(arguments.len() - 2)
                    )
                }
                ("EVAL", _, None) if first_key.starts_with("identity:revoked:") => {
                    ":1\r\n".to_owned()
                }
                ("EVAL", _, None) => ":0\r\n".to_owned(),
                ("EVAL", _, Some(Ok(number))) => format!(":{number}\r\n"),
                ("EVAL", _, Some(Err(refusal))) => format!("-{refusal}\r\n"),
                ("INFO", _, _) => match answers.info {
                    Ok(info) => bulk(info),
                    Err(refusal) => format!("-{refusal}\r\n"),
                },
                _ => format!("-ERR unknown command '{name}'\r\n"),
            };
            keep(name, first_key);
            if replies.write_all(reply.as_bytes()).is_err() {
                return;
            }
        }
    }

    /// The next command on `client`, an array of bulk strings: its name, in
    /// capitals, and its arguments; `None` once the client has gone.
    fn next_command(client: &mut BufReader<TcpStream>) -> Option<(String, Vec<String>)> {
        let count: usize = next_line(client)?.strip_prefix('*')?.parse().ok()?;
        let mut arguments = (0..count)
            .map(|_| next_bulk(client))
            .collect::<Option<Vec<_>>>()?
            .into_iter();
        let name = arguments.next()?.to_ascii_uppercase();
        Some((name, arguments.collect()))
    }

    /// The next line on `client`, without its end; `None` once it has gone.
    fn next_line(client: &mut BufReader<TcpStream>) -> Option<String> {
        let mut line = String::new();
        match client.read_line(&mut line) {
            Ok(0) | Err(_) => None,
            Ok(_) => Some(line.trim_end().to_owned()),
        }
    }

    /// The next bulk string on `client`.
    fn next_bulk(client: &mut BufReader<TcpStream>) -> Option<String> {
        let length: usize = next_line(client)?.strip_prefix('$')?.parse().ok()?;
        let mut bytes = vec![0_u8; length + 2];
        client.read_exact(&mut bytes).ok()?;
        bytes.truncate(length);
        String::from_utf8(bytes).ok()
    }

    /// `text`, as a bulk string.
    fn bulk(text: &str) -> String {
        format!("${}\r\n{text}\r\n", text.len())
    }

    /// The WARN that `serve` and `work` log as they start where the identity
    /// module's cache server does not say how it evicts keys.
    const UNREAD: &str =
        "the eviction policy of the identity module's cache server could not be read";

    /// The WARN that they log where it may evict keys.
    const EVICTS: &str =
        "the identity module's cache server may evict keys when it runs out of memory";

    /// The WARN that they log where the list of revoked tokens is new there,
    /// or began on another run of the server: the runbook reads it (RB-07).
    const BEGINS: &str = "the list of revoked access tokens begins again: ";

    /// What a server answers `INFO server` with, cut to its version and its
    /// `run_id`.
    const RUN: &str = "# Server\r\nredis_version:7.2.4\r\n\
                       run_id:76d28e55bcf34d0f8a2b1c6e9d7f40a1b2c3d4e5\r\n";

    /// What a server whose ACL does not let its user run `INFO` answers it
    /// with: it is one of the `@dangerous` commands.
    const NOPERM_INFO: &str = "NOPERM User bento has no permissions to run the 'info' command";

    /// What a server whose ACL does not let its user run scripts answers
    /// `EVAL` with.
    const NOPERM: &str = "NOPERM User bento has no permissions to run the 'eval' command";

    /// What it answers `EVAL` with where its ACL does not let its user
    /// reach the script's keys.
    const NOPERM_KEYS: &str =
        "NOPERM this user has no permissions to access one of the keys used as arguments";

    /// How many of `lines`, logged as JSON, are WARNs that hold `message`.
    fn warnings(lines: &[String], message: &str) -> usize {
        lines
            .iter()
            .filter(|line| line.contains(r#""level":"WARN""#) && line.contains(message))
            .count()
    }

    /// What a command that ended with `output` answered, line by line.
    fn stdout_lines(output: &Output) -> Vec<String> {
        lines(&output.stdout)
    }

    /// What it logged, line by line, and the error it ended with.
    fn stderr_lines(output: &Output) -> Vec<String> {
        lines(&output.stderr)
    }

    fn lines(printed: &[u8]) -> Vec<String> {
        String::from_utf8_lossy(printed)
            .lines()
            .map(str::to_owned)
            .collect()
    }

    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn serve_and_work_warn_when_the_identity_cache_server_may_evict_or_does_not_say() {
        let database = Database::create(
            "eviction",
            &std::env::var("DATABASE_URL").expect("DATABASE_URL is set"),
        );
        let dir = tempfile::tempdir().expect("a directory");
        let files = dir.path().join("files");
        // What the server answers CONFIG with, an error for None; then how
        // many times each command warns that the policy could not be read,
        // and that the server may evict keys.
        let cases = [
            (None, 1, 0),
            (Some("allkeys-lru"), 0, 1),
            (Some("noeviction"), 0, 0),
        ];
        for (policy, unread, evicts) in cases {
            let cache = FakeCache::new(policy);
            let port = free_port();
            let env = [
                JWT_SECRET,
                ("APP_PORT", port.as_str()),
                ("LOG_FORMAT", "json"),
                ("IDENTITY_CACHE_URL", cache.url.as_str()),
            ];
            let start = |args: &str| command(&[args], &database.url, dir.path(), &files, &env);
            // Each asks, and listens for SIGTERM, before it logs this.
            let serve = runs_until_told_to_stop(start("serve"), "listening");
            let work = runs_until_told_to_stop(start("work"), "running background jobs");
            for (args, lines) in [("serve", serve), ("work", work)] {
                let found = (warnings(&lines, UNREAD), warnings(&lines, EVICTS));
                assert_eq!(found, (unread, evicts), "{args} {policy:?}: {lines:#?}");
                // This server tells each start that it began the list, which logs it.
                let begins = warnings(&lines, BEGINS);
                assert_eq!(begins, 1, "{args} {policy:?}: {lines:#?}");
            }
        }

        // Without a cache server, the list is in the module's database, and
        // nothing is asked. The first start has it begin there, and it goes
        // on through each start after that.
        let env = [JWT_SECRET, ("LOG_FORMAT", "json")];
        for (args, logged, begins) in [
            ("work", "running background jobs", 1),
            ("serve", "listening", 0),
            ("serve", "listening", 0),
        ] {
            let port = free_port();
            let mut start = command(&[args], &database.url, dir.path(), &files, &env);
            start.env("APP_PORT", &port);
            let lines = runs_until_told_to_stop(start, logged);
            let found = [UNREAD, EVICTS, BEGINS].map(|warning| warnings(&lines, warning));
            assert_eq!(found, [0, 0, begins], "{args}: {lines:#?}");
        }
    }

    /// Without a cache server, each request with a token reads one table, each
    /// sign-out writes to it, and each sign-in writes to another. A role that
    /// does not own them may lack a right on either.
    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn serve_and_work_stop_where_the_database_refuses_the_revoked_tokens_or_the_attempts() {
        let database = Database::create(
            "revoked_tokens_table",
            &std::env::var("DATABASE_URL").expect("DATABASE_URL is set"),
        );
        let dir = tempfile::tempdir().expect("a directory");
        let files = dir.path().join("files");
        let migrate = run_binary_with(&["migrate"], &database.url, dir.path(), &files, &[]);
        assert!(migrate.status.success());
        // A role is every database's: one of its own, taken away in the end.
        let role = format!("instances_{}", std::process::id());
        execute(
            &database,
            &format!(
                "DO $$ BEGIN CREATE ROLE {role}; GRANT USAGE ON SCHEMA identity TO {role}; \
                 GRANT ALL ON ALL TABLES IN SCHEMA identity TO {role}; \
                 REVOKE ALL ON identity.revoked_tokens, identity.attempt_counts FROM {role}; \
                 END $$"
            ),
        );
        // On the two, it has the rights that the runbook has the operator
        // give it, and no more.
        let runbook = runbook();
        let gives = runbook
            .split('`')
            .find(|code| code.starts_with("GRANT") && code.contains("identity.revoked_tokens"))
            .expect("RB-07 gives the statement")
            .replace("<role>", &role);
        execute(&database, &gives);
        let separator = if database.url.contains('?') { '&' } else { '?' };
        let as_role = format!("{}{separator}options[role]={role}", database.url);
        let start = |args: &str, env: &[(&'static str, &str)]| {
            let port = free_port();
            let env: Vec<_> = [
                JWT_SECRET,
                ("APP_PORT", port.as_str()),
                ("LOG_FORMAT", "json"),
                ("DATABASE_RUN_MIGRATIONS", "false"),
                ("IDENTITY_DATABASE_URL", as_role.as_str()),
            ]
            .into_iter()
            .chain(env.iter().copied())
            .collect();
            command(&[args], &database.url, dir.path(), &files, &env)
        };
        let starts = |args: &str, env: &[(&'static str, &str)]| {
            let logged = match args {
                "serve" => "listening",
                _ => "running background jobs",
            };
            runs_until_told_to_stop(start(args, env), logged);
        };

        for table in ["identity.revoked_tokens", "identity.attempt_counts"] {
            execute(&database, &format!("REVOKE UPDATE ON {table} FROM {role}"));
            for args in ["serve", "work"] {
                let (started, stderr) = ended(
                    start(args, &[])
                        .stdout(Stdio::null())
                        .stderr(Stdio::piped())
                        .spawn()
                        .expect("the binary runs"),
                );
                let why = "permission denied for table";
                assert!(
                    !started && stderr.contains(table) && stderr.contains(why),
                    "{args} without {table}: {stderr}"
                );
            }
            // Nothing reaches the counts while every limit is off.
            if table == "identity.attempt_counts" {
                starts("serve", &NO_ATTEMPT_LIMITS);
            }
            // Nor either table with a cache server.
            let cache = FakeCache::new(Some("noeviction"));
            starts("serve", &[("IDENTITY_CACHE_URL", cache.url.as_str())]);
            execute(&database, &gives);
        }
        for args in ["serve", "work"] {
            starts(args, &[]);
        }

        execute(
            &database,
            &format!("DO $$ BEGIN DROP OWNED BY {role}; DROP ROLE {role}; END $$"),
        );
    }

    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn serve_and_work_stop_where_the_identity_cache_server_refuses_the_revocation_script() {
        let database = Database::create(
            "revocation_script",
            &std::env::var("DATABASE_URL").expect("DATABASE_URL is set"),
        );
        let dir = tempfile::tempdir().expect("a directory");
        let files = dir.path().join("files");
        let cache = FakeCache::answering(Some("noeviction"), Some(NOPERM));
        // With a password, which neither may print.
        let url = cache.url.replace("redis://", "redis://bento:hunter2@");
        let port = free_port();
        let env = [
            JWT_SECRET,
            ("APP_PORT", port.as_str()),
            ("LOG_FORMAT", "json"),
            ("IDENTITY_CACHE_URL", url.as_str()),
        ];
        for args in ["serve", "work"] {
            let log = dir.path().join(format!("{args}.log"));
            let (started, stderr) = ended(
                command(&[args], &database.url, dir.path(), &files, &env)
                    .stdout(fs::File::create(&log).expect("a log file"))
                    .stderr(Stdio::piped())
                    .spawn()
                    .expect("the binary runs"),
            );
            let logged = fs::read_to_string(&log).expect("its log");
            assert!(!started, "{args} started: {logged}");
            // The variable, and what the server said.
            assert!(
                stderr.contains("IDENTITY_CACHE_URL")
                    && stderr.contains("no permissions to run the 'eval' command"),
                "{args}: {stderr}"
            );
            assert!(
                !stderr.contains("hunter2") && !logged.contains("hunter2"),
                "{args}: {stderr} {logged}"
            );
        }
        assert_eq!(cache.count("EVAL"), 2, "{:?}", cache.names());
    }

    /// Where this server keeps the accounts, each request with a token asks
    /// which run of the cache server answers, to tell a list that is
    /// complete from one that a restart cut short (ADR 0099).
    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn serve_and_work_stop_where_the_identity_cache_server_does_not_say_which_run_answers() {
        let database = Database::create(
            "revocation_reads",
            &std::env::var("DATABASE_URL").expect("DATABASE_URL is set"),
        );
        let dir = tempfile::tempdir().expect("a directory");
        let files = dir.path().join("files");
        for (info, said) in [
            (Err(NOPERM_INFO), "no permissions to run the 'info' command"),
            (
                Ok("# Server\r\nredis_version:7.2.4\r\n"),
                "its INFO has no run_id",
            ),
        ] {
            let cache = FakeCache::informing(info);
            // With a password, which neither may print.
            let url = cache.url.replace("redis://", "redis://bento:hunter2@");
            let port = free_port();
            let env = [
                JWT_SECRET,
                ("APP_PORT", port.as_str()),
                ("LOG_FORMAT", "json"),
                ("IDENTITY_CACHE_URL", url.as_str()),
            ];
            for args in ["serve", "work"] {
                let log = dir.path().join(format!("{args}.log"));
                let (started, stderr) = ended(
                    command(&[args], &database.url, dir.path(), &files, &env)
                        .stdout(fs::File::create(&log).expect("a log file"))
                        .stderr(Stdio::piped())
                        .spawn()
                        .expect("the binary runs"),
                );
                let logged = fs::read_to_string(&log).expect("its log");
                assert!(!started, "{args} started: {logged}");
                // The variable, what to allow, and what the server said.
                assert!(
                    stderr.contains("IDENTITY_CACHE_URL")
                        && stderr.contains("allow INFO")
                        && stderr.contains(said),
                    "{args}: {stderr}"
                );
                assert!(
                    !stderr.contains("hunter2") && !logged.contains("hunter2"),
                    "{args}: {stderr} {logged}"
                );
            }
            // Each ran the list's script on its two kinds of key, then read
            // the list, with the server's role and its run, and did not
            // begin it.
            assert_eq!(cache.count("INFO"), 4, "{:?}", cache.names());
            assert_eq!(cache.count("EVAL"), 4, "{:?}", cache.names());
        }
    }

    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn serve_and_work_stop_where_the_identity_cache_server_refuses_the_attempt_script() {
        let database = Database::create(
            "attempt_script",
            &std::env::var("DATABASE_URL").expect("DATABASE_URL is set"),
        );
        let dir = tempfile::tempdir().expect("a directory");
        let files = dir.path().join("files");
        // It runs the list's scripts, and refuses the attempts' keys, as an
        // ACL that gives them fewer commands than the list's keys does.
        let cache =
            FakeCache::refusing(Some("noeviction"), Some(NOPERM_KEYS), "identity:attempts:");
        // With a password, which neither may print.
        let url = cache.url.replace("redis://", "redis://bento:hunter2@");
        let port = free_port();
        let env = [
            JWT_SECRET,
            ("APP_PORT", port.as_str()),
            ("LOG_FORMAT", "json"),
            ("IDENTITY_CACHE_URL", url.as_str()),
        ];
        for args in ["serve", "work"] {
            let log = dir.path().join(format!("{args}.log"));
            let (started, stderr) = ended(
                command(&[args], &database.url, dir.path(), &files, &env)
                    .stdout(fs::File::create(&log).expect("a log file"))
                    .stderr(Stdio::piped())
                    .spawn()
                    .expect("the binary runs"),
            );
            let logged = fs::read_to_string(&log).expect("its log");
            assert!(!started, "{args} started: {logged}");
            // The variable, the script, and what the server said.
            assert!(
                stderr.contains("IDENTITY_CACHE_URL")
                    && stderr.contains("the script that counts attempts")
                    && stderr.contains("no permissions to access one of the keys"),
                "{args}: {stderr}"
            );
            assert!(
                !stderr.contains("hunter2") && !logged.contains("hunter2"),
                "{args}: {stderr} {logged}"
            );
        }
        // Each ran the list's script on its two kinds of key, then the one
        // that begins the list, then the attempts' once.
        assert_eq!(cache.count("EVAL"), 8, "{:?}", cache.names());
    }

    /// Every limit on attempts turned off, as `0` does: nothing counts them.
    const NO_ATTEMPT_LIMITS: [(&str, &str); 10] = [
        ("AUTH_LIMIT_SIGN_IN_PER_ADDRESS", "0"),
        ("AUTH_LIMIT_SIGN_IN_PER_EMAIL", "0"),
        ("AUTH_LIMIT_SIGN_UP_PER_ADDRESS", "0"),
        ("AUTH_LIMIT_PASSWORD_RESET_PER_ADDRESS", "0"),
        ("AUTH_LIMIT_PASSWORD_RESET_PER_EMAIL", "0"),
        ("AUTH_LIMIT_PASSWORD_CHANGE_PER_ADDRESS", "0"),
        ("AUTH_LIMIT_PASSWORD_CHANGE_PER_USER", "0"),
        ("AUTH_LIMIT_VERIFICATION_PER_ADDRESS", "0"),
        ("AUTH_LIMIT_VERIFICATION_PER_USER", "0"),
        ("AUTH_LIMIT_TOKEN_PER_ADDRESS", "0"),
    ];

    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn with_every_attempt_limit_off_serve_and_work_do_not_run_the_attempt_script() {
        let database = Database::create(
            "attempt_script_limits_off",
            &std::env::var("DATABASE_URL").expect("DATABASE_URL is set"),
        );
        let dir = tempfile::tempdir().expect("a directory");
        let files = dir.path().join("files");
        // It runs the list's script, and refuses the attempts' keys, which
        // nothing counts while every limit is off.
        let cache =
            FakeCache::refusing(Some("noeviction"), Some(NOPERM_KEYS), "identity:attempts:");
        let port = free_port();
        let mut env = vec![
            JWT_SECRET,
            ("APP_PORT", port.as_str()),
            ("LOG_FORMAT", "json"),
            ("IDENTITY_CACHE_URL", cache.url.as_str()),
        ];
        env.extend(NO_ATTEMPT_LIMITS);

        runs_until_told_to_stop(
            command(&["serve"], &database.url, dir.path(), &files, &env),
            "listening",
        );
        runs_until_told_to_stop(
            command(&["work"], &database.url, dir.path(), &files, &env),
            "running background jobs",
        );
        // Each ran the list's script on its two kinds of key, then the one
        // that begins the list, and no other.
        assert_eq!(cache.count("EVAL"), 6, "{:?}", cache.names());
    }

    /// Nor what reads the list of revoked tokens: the provider revokes its
    /// own.
    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn behind_an_identity_provider_serve_and_work_do_not_run_the_attempt_script() {
        let database = Database::create(
            "attempt_script_provider",
            &std::env::var("DATABASE_URL").expect("DATABASE_URL is set"),
        );
        let dir = tempfile::tempdir().expect("a directory");
        let files = dir.path().join("files");
        // It runs the list's script, and refuses the attempts' keys, which
        // nothing counts where a provider keeps the accounts. `serve` counts
        // requests there, but in its memory.
        let cache =
            FakeCache::refusing(Some("noeviction"), Some(NOPERM_KEYS), "identity:attempts:");
        let down = Down::new();
        let port = free_port();
        let mut env = vec![
            ("LOG_FORMAT", "json"),
            ("APP_PORT", port.as_str()),
            ("APP_RATE_LIMIT_PER_PRINCIPAL", "100"),
            ("IDENTITY_CACHE_URL", cache.url.as_str()),
        ];
        env.extend(down.provider());

        // Past the cache server's checks, to the provider, which is down.
        let (started, stderr) =
            run_to_the_end(command(&["serve"], &database.url, dir.path(), &files, &env));
        assert!(!started, "serve started");
        assert!(
            stderr.contains("setting up the identity provider"),
            "{stderr}"
        );
        runs_until_told_to_stop(
            command(&["work"], &database.url, dir.path(), &files, &env),
            "running background jobs",
        );
        // Each ran the list's script on its two kinds of key, and no other.
        assert_eq!(cache.count("EVAL"), 4, "{:?}", cache.names());
        assert_eq!(cache.count("INFO"), 0, "{:?}", cache.names());
    }

    /// ADR 0230: a start says who may come in, since nothing else shows that
    /// the variable's name was misspelled. However many are refused, the log
    /// says so once in a while for each reason, and nothing of what their
    /// tokens say.
    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn behind_an_identity_provider_serve_logs_who_may_come_in_and_few_of_the_refusals() {
        let database = Database::create(
            "required_claim",
            &std::env::var("DATABASE_URL").expect("DATABASE_URL is set"),
        );
        let runtime = tokio::runtime::Runtime::new().expect("a runtime");
        let provider = runtime.block_on(FakeProvider::start());
        let dir = tempfile::tempdir().expect("a directory");
        let files = dir.path().join("files");
        // What the server logs while Mallory calls it with each of `tenants`
        // in turn, and is answered with `status`.
        let logged = |required: Option<&str>, tenants: &[Option<&str>], status: u16| {
            let port = http::free_port();
            let listens_on = port.to_string();
            let mut env = vec![
                ("LOG_FORMAT", "json"),
                ("APP_HOST", "127.0.0.1"),
                ("APP_PORT", listens_on.as_str()),
                ("AUTH_PROVIDER", "oidc"),
                ("AUTH_OIDC_ISSUER", provider.issuer()),
                ("AUTH_OIDC_AUDIENCE", AUDIENCE),
            ];
            env.extend(required.map(|claim| ("AUTH_OIDC_REQUIRED_CLAIM", claim)));
            let started = command(&["serve"], &database.url, dir.path(), &files, &env);
            runs_until_told_to_stop_after(started, "listening", || {
                for tenant in tenants {
                    let mut claims = provider.claims("mallory");
                    if let Some(tenant) = tenant {
                        claims["tenant"] = json!(tenant);
                    }
                    let headers = format!("authorization: Bearer {}\r\n", provider.sign(&claims));
                    let deadline = Instant::now() + Duration::from_secs(30);
                    let me = http::send(port, "GET /api/v1/users/me", &headers, "", deadline);
                    assert_eq!(me, Some(status), "{tenant:?}");
                }
            })
        };
        let who = |lines: &[String]| -> Vec<String> {
            let said = lines.iter().filter(|line| line.contains("may come in"));
            said.cloned().collect()
        };

        let began = Instant::now();
        let refused = [Some("customers-of-example"), None].repeat(20);
        let lines = logged(Some("tenant=employees"), &refused, 403);
        // One for each time that the log was quiet, at most.
        let most = 1 + usize::try_from(began.elapsed().as_secs() / 5).expect("a few");
        let only = who(&lines);
        assert_eq!(only.len(), 1, "{only:#?}");
        for part in [
            "only people whose token has this claim",
            r#""claim":"tenant""#,
            r#""value":"employees""#,
            provider.issuer(),
        ] {
            assert!(only[0].contains(part), "{part}: {only:?}");
        }
        for reason in ["the claim has another value", "the token has no such claim"] {
            let warned = warnings(&lines, reason);
            assert!((1..=most).contains(&warned), "{reason}: {warned} of 20");
        }
        for private in ["customers-of-example", "mallory", "no account for a good"] {
            let says = lines.iter().find(|line| line.contains(private));
            assert_eq!(says, None, "{private}");
        }

        // Without the setting, the same tokens come in.
        let lines = logged(None, &[Some("customers-of-example"), None], 200);
        let everyone = who(&lines);
        assert_eq!(everyone.len(), 1, "{everyone:#?}");
        let set = "everyone with a good token may come in: AUTH_OIDC_REQUIRED_CLAIM is not set";
        assert!(everyone[0].contains(set), "{everyone:?}");
        assert_eq!(warnings(&lines, "AUTH_OIDC_REQUIRED_CLAIM"), 0);
    }

    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn with_requests_limited_serve_stops_where_the_cache_server_refuses_to_count_them() {
        let database = Database::create(
            "request_script",
            &std::env::var("DATABASE_URL").expect("DATABASE_URL is set"),
        );
        let dir = tempfile::tempdir().expect("a directory");
        let files = dir.path().join("files");
        // It runs the list's script and the attempts', and refuses the
        // requests' keys, as an ACL made for the first two does.
        let cache = FakeCache::refusing(Some("noeviction"), Some(NOPERM_KEYS), "server:requests:");
        // With a password, which it may not print.
        let url = cache.url.replace("redis://", "redis://bento:hunter2@");
        let port = free_port();
        let env = [
            JWT_SECRET,
            ("APP_PORT", port.as_str()),
            ("LOG_FORMAT", "json"),
            ("IDENTITY_CACHE_URL", url.as_str()),
        ];
        let limited = [&env[..], &[("APP_RATE_LIMIT_PER_ADDRESS", "100")]].concat();

        let output = output_once_ended(
            command(&["serve"], &database.url, dir.path(), &files, &limited)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("the binary runs"),
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        let logged = String::from_utf8_lossy(&output.stdout);
        assert!(!output.status.success(), "serve started: {logged}");
        // The variable, the script, what to allow, and what the server said.
        assert!(
            stderr.contains("IDENTITY_CACHE_URL")
                && stderr.contains("the script that counts requests")
                && stderr.contains("server:requests:*")
                && stderr.contains("no permissions to access one of the keys"),
            "{stderr}"
        );
        assert!(
            !stderr.contains("hunter2") && !logged.contains("hunter2"),
            "{stderr} {logged}"
        );
        assert!(
            !logged.contains("running background jobs"),
            "the workers started: {logged}"
        );
        // The list's script on its two kinds of key, the one that begins the
        // list, the attempts' once, and the requests' once.
        assert_eq!(cache.count("EVAL"), 5);

        // `work` counts no requests, and nor does `serve` without a limit:
        // they do not run it, and start.
        runs_until_told_to_stop(
            command(&["work"], &database.url, dir.path(), &files, &limited),
            "running background jobs",
        );
        assert_eq!(cache.count("EVAL"), 5 + 4);
        runs_until_told_to_stop(
            command(&["serve"], &database.url, dir.path(), &files, &env),
            "listening",
        );
        assert_eq!(cache.count("EVAL"), 5 + 4 + 4);
    }

    /// Commands on one connection take turns, so a flood of what anyone can
    /// send, requests and attempts at signing in, would hold up what every
    /// signed-in request asks first: whether its token is revoked (ADR
    /// 0084).
    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn serve_counts_requests_and_attempts_over_connections_that_nothing_else_uses() {
        let database = Database::create(
            "request_connections",
            &std::env::var("DATABASE_URL").expect("DATABASE_URL is set"),
        );
        let dir = tempfile::tempdir().expect("a directory");
        let files = dir.path().join("files");
        let cache = FakeCache::new(Some("noeviction"));
        let port = http::free_port();
        let env = [
            JWT_SECRET,
            ("APP_HOST", "127.0.0.1"),
            ("APP_PORT", &port.to_string()),
            ("IDENTITY_CACHE_URL", cache.url.as_str()),
            ("APP_RATE_LIMIT_PER_PRINCIPAL", "100"),
            ("APP_RATE_LIMIT_PER_ADDRESS", "100"),
        ];
        let signed_in = signed_in();
        let mut checks = BTreeSet::new();

        runs_until_told_to_stop_after(
            command(&["serve"], &database.url, dir.path(), &files, &env),
            "listening",
            || {
                // Not what it asked as it started.
                cache.commands.lock().expect("the commands").clear();
                let deadline = Instant::now() + Duration::from_secs(30);
                assert_eq!(http::get(port, "/api/v1/users/me", deadline), Some(401));
                // Nobody has the id that the token is for.
                let ada = http::send(port, "GET /api/v1/users/me", &signed_in, "", deadline);
                assert_eq!(ada, Some(404));
                // So far, the list was asked only about her token.
                checks = cache.connections_of("identity:revoked:");
                let reset = http::send(
                    port,
                    "POST /api/v1/auth/request-password-reset",
                    "content-type: application/json\r\n",
                    r#"{"email":"nobody@example.com"}"#,
                    deadline,
                );
                assert_eq!(reset, Some(202));
                // No client has the id, but whether the list has begun is
                // asked before that is known.
                let token = http::send(
                    port,
                    "POST /api/v1/auth/token",
                    "content-type: application/x-www-form-urlencoded\r\n",
                    "grant_type=client_credentials\
                     &client_id=00000000-0000-0000-0000-000000000000&client_secret=bento",
                    deadline,
                );
                assert_eq!(token, Some(401));
            },
        );

        let begins = &cache.connections_of("identity:revoked:") - &checks;
        let attempts = cache.connections_of("identity:attempts:");
        let requests = cache.connections_of("server:requests:");
        assert_eq!(checks.len(), 1, "{checks:?}");
        assert_eq!(begins.len(), 1, "before a token is issued: {begins:?}");
        assert_eq!(attempts.len(), 1, "{attempts:?}");
        assert_eq!(
            requests.len(),
            2,
            "one for each kind of caller: {requests:?}"
        );
        let all = &(&(&checks | &begins) | &attempts) | &requests;
        assert_eq!(
            all.len(),
            5,
            "{checks:?} {begins:?} {attempts:?} {requests:?}"
        );
    }

    /// Only for an address with an account is a link made and an email
    /// written. A request that did either would tell such an address from
    /// any other by how long it took (ADR 0146). Another session holds both
    /// tables here, so it would wait, and be given up on.
    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn serve_answers_a_password_reset_without_what_only_an_account_needs() {
        let database = Database::create(
            "reset_alike",
            &std::env::var("DATABASE_URL").expect("DATABASE_URL is set"),
        );
        let dir = tempfile::tempdir().expect("a directory");
        let files = dir.path().join("files");
        let port = http::free_port();
        let env = [
            JWT_SECRET,
            ("APP_HOST", "127.0.0.1"),
            ("APP_PORT", &port.to_string()),
            ("APP_REQUEST_TIMEOUT_SECS", "5"),
            // The jobs wait, for the test to count them.
            ("APP_RUN_WORKERS", "false"),
        ];
        let post = |path: &str, body: &str| {
            let deadline = Instant::now() + Duration::from_secs(30);
            let json = "content-type: application/json\r\n";
            http::send(port, &format!("POST {path}"), json, body, deadline)
        };

        runs_until_told_to_stop_after(
            command(&["serve"], &database.url, dir.path(), &files, &env),
            "listening",
            || {
                let ada = r#"{"name":"Ada","email":"ada@example.com","password":"correct horse battery staple"}"#;
                assert_eq!(post("/api/v1/auth/sign-up", ada), Some(201));
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("a runtime");
                let mut other = runtime
                    .block_on(PgConnection::connect(&database.url))
                    .expect("a connection");
                for sql in [
                    "BEGIN",
                    "LOCK TABLE identity.one_time_tokens, notifications.notifications",
                ] {
                    runtime
                        .block_on(sqlx::query(sql).execute(&mut other))
                        .expect("the locks");
                }

                for email in ["ada@example.com", "nobody@example.com"] {
                    let body = format!(r#"{{"email":"{email}"}}"#);
                    let answer = post("/api/v1/auth/request-password-reset", &body);
                    assert_eq!(answer, Some(202), "{email}");
                }

                runtime.block_on(other.close()).expect("the locks are free");
            },
        );

        let queued = "SELECT count(*) FROM jobs.jobs WHERE kind = 'identity:SendPasswordReset'";
        assert_eq!(count(&database, queued), 2, "one job each");
    }

    /// The header of a request with a good access token, for the id of a
    /// user that nobody has.
    fn signed_in() -> String {
        let now = Timestamp::now();
        let token = JwtAccessTokens::new(JWT_SECRET.1.as_bytes(), "bento")
            .expect("the server takes it")
            .sign(&AccessClaims {
                subject: Subject::User(Uuid::now_v7()),
                session: None,
                app: None,
                resource: None,
                issued_at: now,
                expires_at: now + TimeDelta::minutes(15),
            })
            .expect("a token");
        format!("authorization: Bearer {token}\r\n")
    }

    /// The cache server is asked once about a caller that has made its most
    /// requests, however many more it sends: otherwise one caller could hold
    /// up the counts of every other one of its kind (ADR 0084).
    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn a_caller_past_its_limit_costs_the_cache_server_nothing_more() {
        let database = Database::create(
            "refused_requests",
            &std::env::var("DATABASE_URL").expect("DATABASE_URL is set"),
        );
        let dir = tempfile::tempdir().expect("a directory");
        let files = dir.path().join("files");
        let cache = FakeCache::full("server:requests:");
        let port = http::free_port();
        let env = [
            JWT_SECRET,
            ("APP_HOST", "127.0.0.1"),
            ("APP_PORT", &port.to_string()),
            ("IDENTITY_CACHE_URL", cache.url.as_str()),
            ("APP_RATE_LIMIT_PER_PRINCIPAL", "100"),
            ("APP_RATE_LIMIT_PER_ADDRESS", "100"),
        ];
        let signed_in = signed_in();

        runs_until_told_to_stop_after(
            command(&["serve"], &database.url, dir.path(), &files, &env),
            "listening",
            || {
                // Not what it asked as it started.
                cache.commands.lock().expect("the commands").clear();
                let deadline = Instant::now() + Duration::from_secs(30);
                for headers in ["", &signed_in].repeat(5) {
                    let status = http::send(port, "GET /api/v1/users/me", headers, "", deadline);
                    assert_eq!(status, Some(429), "{}", headers.len());
                }
            },
        );

        let asked = cache.connections_of("server:requests:");
        let names = cache.names();
        let counts = names.iter().filter(|name| *name == "EVAL").count();
        assert_eq!((asked.len(), counts), (2, 2), "once for each: {names:?}");
    }

    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn where_nothing_counts_attempts_serve_still_checks_that_requests_can_be_counted() {
        let database = Database::create(
            "request_script_alone",
            &std::env::var("DATABASE_URL").expect("DATABASE_URL is set"),
        );
        let dir = tempfile::tempdir().expect("a directory");
        let files = dir.path().join("files");
        // An ACL made for a deployment that counts no attempts: it allows
        // the list's keys alone.
        let cache = FakeCache::refusing(Some("noeviction"), Some(NOPERM_KEYS), "server:requests:");
        let port = free_port();
        let mut env = vec![
            JWT_SECRET,
            ("LOG_FORMAT", "json"),
            ("APP_PORT", port.as_str()),
            ("APP_RATE_LIMIT_PER_PRINCIPAL", "100"),
            ("IDENTITY_CACHE_URL", cache.url.as_str()),
        ];
        env.extend(NO_ATTEMPT_LIMITS);

        let (started, stderr) =
            run_to_the_end(command(&["serve"], &database.url, dir.path(), &files, &env));

        assert!(!started, "serve started");
        assert!(
            stderr.contains("the script that counts requests"),
            "{stderr}"
        );
        // The list's script on its two kinds of key, the one that begins the
        // list, and the requests' once.
        assert_eq!(cache.count("EVAL"), 4, "{:?}", cache.names());
    }

    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn the_other_commands_neither_ask_the_identity_cache_server_how_it_evicts_nor_run_its_script() {
        let database = Database::create(
            "eviction_one_off",
            &std::env::var("DATABASE_URL").expect("DATABASE_URL is set"),
        );
        let dir = tempfile::tempdir().expect("a directory");
        let files = dir.path().join("files");
        // It refuses both, and they still run.
        let cache = FakeCache::answering(None, Some(NOPERM));
        let env = [
            JWT_SECRET,
            ("LOG_FORMAT", "json"),
            ("IDENTITY_CACHE_URL", cache.url.as_str()),
        ];
        let run = |args: &[&str]| run_binary_with(args, &database.url, dir.path(), &files, &env);

        let migrate = run(&["migrate"]);
        let stderr = String::from_utf8_lossy(&migrate.stderr);
        assert!(migrate.status.success(), "{stderr}");
        // Through startup, with every module wired, to its own error: nobody
        // has signed up.
        let grant = run(&["grant-role", NOBODY, "admin"]);
        let stderr = String::from_utf8_lossy(&grant.stderr);
        assert!(stderr.contains(NO_USER), "{stderr}");
        let mut logs = vec![stderr_lines(&migrate), stderr_lines(&grant)];
        for args in [
            &["detach-policy", "admin", "AdministratorAccess"][..],
            &["attach-policy", "admin", "AdministratorAccess"],
            &["keys", "rotate", "--all"],
        ] {
            let output = run(args);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success(), "{args:?}: {stderr}");
            logs.push(stderr_lines(&output));
        }
        let find = run(&["users", "find", NOBODY]);
        let stderr = String::from_utf8_lossy(&find.stderr);
        assert!(stderr.contains("Error: users.not_found"), "{stderr}");
        logs.push(stderr_lines(&find));

        for lines in &logs {
            let found = (warnings(lines, UNREAD), warnings(lines, EVICTS));
            assert_eq!(found, (0, 0), "{lines:#?}");
        }
        let names = cache.names();
        assert!(
            names
                .iter()
                .all(|name| !["CONFIG", "EVAL", "MGET", "INFO"].contains(&name.as_str())),
            "{names:?}"
        );

        // `seed` starts as they do. Its sign-ups then ask whether the list has
        // begun, and go on where the server refuses to say.
        let cache = FakeCache::informing(Err(NOPERM_INFO));
        let env = [
            JWT_SECRET,
            SEED_PASSWORD,
            ("LOG_FORMAT", "json"),
            ("IDENTITY_CACHE_URL", cache.url.as_str()),
        ];
        let seeded = run_binary_with(&["seed"], &database.url, dir.path(), &files, &env);
        let stderr = String::from_utf8_lossy(&seeded.stderr);
        assert!(seeded.status.success(), "{stderr}");
        assert_eq!(count(&database, USERS), 6);
        let asked = ["CONFIG", "EVAL"].map(|name| cache.count(name));
        assert_eq!(asked, [0, 0], "{:?}", cache.names());
        assert!(cache.count("INFO") > 0, "{:?}", cache.names());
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

    /// Runs `sql` in `database`.
    fn execute(database: &Database, sql: &str) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a runtime")
            .block_on(async {
                let mut connection = PgConnection::connect(&database.url).await?;
                let statement = sqlx::query(AssertSqlSafe(sql.to_owned()));
                statement.execute(&mut connection).await?;
                connection.close().await
            })
            .unwrap_or_else(|err| panic!("a statement failed: {err}"));
    }

    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn grant_role_gives_the_role_to_the_user_with_the_id_and_to_no_address() {
        const ADA: &str = "01a23e7c-0000-7000-8000-000000000001";
        const LOOK_ALIKE: &str = "01a23e7c-0000-7000-8000-000000000003";
        const ROLES_GIVEN: &str = "SELECT count(*) FROM access.role_assignments";
        let database = Database::create(
            "grant_role",
            &std::env::var("DATABASE_URL").expect("DATABASE_URL is set"),
        );
        let dir = tempfile::tempdir().expect("a directory");
        let files = dir.path().join("files");
        // As an earlier release stored them.
        let env = [JWT_SECRET, ("APP_ENCRYPTION", "both")];
        let run = |args: &[&str]| run_binary_with(args, &database.url, dir.path(), &files, &env);

        let migrate = run(&["migrate"]);
        let stderr = String::from_utf8_lossy(&migrate.stderr);
        assert!(migrate.status.success(), "{stderr}");
        execute(
            &database,
            "INSERT INTO users.users (id, email, name, created_at) VALUES
                ('01a23e7c-0000-7000-8000-000000000001', 'ada@example.com', 'Ada', now()),
                ('01a23e7c-0000-7000-8000-000000000002', 'grace@example.com', 'Grace', now()),
                ('01a23e7c-0000-7000-8000-000000000003', U&'ada\\200B@example.com', 'Ada', now())",
        );

        // A user has the address, and may not be its owner. The refusal does
        // not give that user's id, which could be taken for the owner's.
        let by_address = run(&["grant-role", "ada@example.com", "admin"]);
        let stderr = String::from_utf8_lossy(&by_address.stderr);
        assert!(!by_address.status.success(), "{stderr}");
        assert!(!stderr.contains(ADA), "{stderr}");
        assert_eq!(count(&database, ROLES_GIVEN), 0);

        // The address is printed, so that a wrong id shows.
        let by_id = run(&["grant-role", ADA, "admin"]);
        let stderr = String::from_utf8_lossy(&by_id.stderr);
        assert!(by_id.status.success(), "{stderr}");
        let stdout = String::from_utf8_lossy(&by_id.stdout);
        assert!(
            stdout.contains("ada@example.com has the admin role, from their next request."),
            "{stdout}"
        );
        assert_eq!(count(&database, ROLES_GIVEN), 1);
        assert_eq!(
            count(
                &database,
                "SELECT count(*) FROM access.role_assignments given
                 JOIN access.roles role ON role.id = given.role_id
                 WHERE role.name = 'admin'
                   AND given.principal_id = '01a23e7c-0000-7000-8000-000000000001'",
            ),
            1
        );

        // So does the id of someone whose address only looks like the
        // person's: this one holds a zero-width space.
        let look_alike = run(&["grant-role", LOOK_ALIKE, "admin"]);
        let stderr = String::from_utf8_lossy(&look_alike.stderr);
        assert!(look_alike.status.success(), "{stderr}");
        let stdout = String::from_utf8_lossy(&look_alike.stdout);
        assert!(
            stdout.contains(r"ada\u{200b}@example.com has the admin role"),
            "{stdout}"
        );
    }

    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn processes_that_migrate_at_once_take_turns() {
        let admin = std::env::var("DATABASE_URL").expect("DATABASE_URL is set");
        let dir = tempfile::tempdir().expect("a directory");
        let files = dir.path().join("files");

        // Each time on an empty database, where every migration is pending,
        // those that build an index concurrently among them.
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

    /// The replicas of a first deployment. Each creates the built-in roles
    /// and policies that it finds missing (ADR 0122).
    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn servers_that_start_at_once_on_a_new_database_all_start() {
        let admin = std::env::var("DATABASE_URL").expect("DATABASE_URL is set");
        let dir = tempfile::tempdir().expect("a directory");
        let files = dir.path().join("files");

        for run in 1..=3 {
            let database = Database::create(&format!("start_at_once_{run}"), &admin);
            let migrate = command(&["migrate"], &database.url, dir.path(), &files, &[])
                .output()
                .expect("the binary runs");
            let stderr = String::from_utf8_lossy(&migrate.stderr);
            assert!(migrate.status.success(), "{stderr}");

            // Port 0 has each listen on a free port.
            let env = [
                JWT_SECRET,
                ("APP_HOST", "127.0.0.1"),
                ("APP_PORT", "0"),
                ("DATABASE_RUN_MIGRATIONS", "false"),
            ];
            let servers: Vec<_> = (0..3)
                .map(|_| {
                    let serve = command(&["serve"], &database.url, dir.path(), &files, &env);
                    thread::spawn(move || runs_until_told_to_stop(serve, "listening"))
                })
                .collect();
            for server in servers {
                server.join().expect("each server starts");
            }

            let built_ins = count(
                &database,
                "SELECT (SELECT count(*) FROM access.roles WHERE built_in)
                      + (SELECT count(*) FROM access.policies WHERE built_in)",
            );
            assert!(built_ins > 0);
            assert_eq!(
                count(
                    &database,
                    "SELECT count(*) FROM access.changes WHERE action <> 'access:MakeKey'"
                ),
                built_ins,
                "run {run}: each is created, and recorded, once"
            );
            let keys = "SELECT count(*) FROM access.changes WHERE action = 'access:MakeKey'";
            assert_eq!(count(&database, keys), 1, "run {run}: one key signs them");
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
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the binary runs");
        let (lines, read) = mpsc::channel();
        let stderr = child.stderr.take().expect("its stderr");
        thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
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
                    ended(child);
                    panic!("it never said that it waits: {logged:?}");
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
        let (migrated, _) = ended(child);
        logged.extend(read.iter());
        assert!(migrated, "{logged:?}");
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
