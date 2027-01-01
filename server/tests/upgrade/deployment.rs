//! A deployment: a database, a cache server, a folder for files and a mail
//! server, which every process shares, and the servers and workers of either
//! release, each started, asked whether it is ready and stopped as the
//! documents say (docs/product/build-and-deployment.md, RB-01).

use std::{
    cell::RefCell,
    fs::{self, File},
    io::{Read as _, Seek as _},
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use serde_json::Value;
use sqlx::{AssertSqlSafe, Connection as _, PgConnection};
use tempfile::TempDir;
use tokio::runtime::Runtime;

use crate::{
    database::Database,
    http::free_port,
    mail::MailServer,
    releases::Release,
    requests::{Desk, Server},
};

/// How long anything may take that a deployment waits for.
pub const PATIENCE: Duration = Duration::from_secs(60);

pub struct Deployment {
    pub desk: Desk,
    pub mail: Arc<MailServer>,
    processes: Vec<Process>,
    /// Where each process logs, those that have ended too.
    logs: Vec<PathBuf>,
    _balancer: Balancer,
    env: Vec<(String, String)>,
    dir: TempDir,
    runtime: Runtime,
    connection: RefCell<PgConnection>,
    /// Dropped last, once nothing is connected to it.
    _database: Database,
}

/// How `child` has ended, once it has. One that takes longer than [`PATIENCE`]
/// is killed.
fn ended(child: &mut Child) -> Option<ExitStatus> {
    let deadline = Instant::now() + PATIENCE;
    loop {
        match child.try_wait().expect("its status") {
            Some(status) => return Some(status),
            None if Instant::now() > deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            None => thread::sleep(Duration::from_millis(20)),
        }
    }
}

/// `serve` or `work`, killed when it is dropped if it still runs.
struct Process {
    command: &'static str,
    child: Child,
    /// Where it answers whether it is ready.
    probes: Arc<Server>,
    log: PathBuf,
}

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Asks each server all the time whether it is ready.
struct Balancer {
    asks: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Balancer {
    fn start(desk: &Desk) -> Self {
        let asks = Arc::new(AtomicBool::new(true));
        let (servers, goes_on) = (Arc::clone(&desk.servers), Arc::clone(&asks));
        let thread = thread::spawn(move || {
            while goes_on.load(Ordering::SeqCst) {
                for server in servers.all() {
                    server.probe();
                }
                thread::sleep(Duration::from_millis(50));
            }
        });
        Self {
            asks,
            thread: Some(thread),
        }
    }
}

impl Drop for Balancer {
    fn drop(&mut self) {
        self.asks.store(false, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Deployment {
    /// One whose database, which `test` names, is new and empty.
    pub fn new(test: &str) -> Self {
        let admin = std::env::var("DATABASE_URL").expect("DATABASE_URL is set");
        let database = Database::create(&format!("upgrade_{test}"), &admin);
        let dir = tempfile::tempdir().expect("a directory");
        fs::create_dir(dir.path().join("files")).expect("a folder for files");
        let files = dir.path().join("files").display().to_string();
        let mail = Arc::new(MailServer::start());
        let smtp = format!("smtp://127.0.0.1:{}", mail.port);
        let env = [
            ("DATABASE_URL", &*database.url),
            // The new version's `migrate` does it, once.
            ("DATABASE_RUN_MIGRATIONS", "false"),
            ("CACHE_URL", "redis://localhost:6379"),
            ("APP_HOST", "127.0.0.1"),
            ("APP_RUN_WORKERS", "false"),
            // More than the balancer takes at most to see that one stops, when
            // each of two servers answers it at the last moment.
            ("APP_SHUTDOWN_DELAY_SECS", "3"),
            ("APP_ENCRYPTION_KEY", "upgrade-root-key-0123456789abcdef"),
            ("AUTH_JWT_SECRET", "upgrade-test-only-0123456789abcdef"),
            // Everybody asks from one address.
            ("AUTH_LIMIT_SIGN_IN_PER_ADDRESS", "0"),
            ("AUTH_LIMIT_SIGN_IN_PER_EMAIL", "0"),
            ("AUTH_LIMIT_SIGN_UP_PER_ADDRESS", "0"),
            ("AUTH_LIMIT_PASSWORD_RESET_PER_ADDRESS", "0"),
            ("AUTH_LIMIT_PASSWORD_RESET_PER_EMAIL", "0"),
            ("AUTH_LIMIT_PASSWORD_CHANGE_PER_ADDRESS", "0"),
            ("AUTH_LIMIT_PASSWORD_CHANGE_PER_USER", "0"),
            ("FILES_ENABLED", "true"),
            ("FILES_STORAGE", "local"),
            ("FILES_LOCAL_DIR", &*files),
            ("JOBS_QUEUE", "postgres"),
            ("LOG_FORMAT", "json"),
            ("MAIL_SMTP_URL", &*smtp),
            ("RUST_LOG", "info"),
        ];
        let env = env.map(|(name, value)| (name.to_owned(), value.to_owned()));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build();
        let runtime = runtime.expect("a runtime");
        let connection = runtime.block_on(PgConnection::connect(&database.url));
        let desk = Desk::new();
        Self {
            _balancer: Balancer::start(&desk),
            desk,
            mail,
            processes: Vec::new(),
            logs: Vec::new(),
            env: env.into(),
            dir,
            runtime,
            connection: RefCell::new(connection.expect("the new database")),
            _database: database,
        }
    }

    fn command(&self, release: &Release, args: &[&str]) -> Command {
        let mut command = Command::new(&release.program);
        command
            .args(args)
            .env_clear()
            .envs(self.env.iter().cloned())
            .envs(release.settings.iter().copied())
            .current_dir(self.dir.path());
        command
    }

    /// Runs a command of `release` to its end. What it printed, once it has
    /// ended well.
    pub fn run(&self, release: &Release, args: &[&str]) -> Result<String, String> {
        let [printed, said] = [(); 2].map(|()| tempfile::tempfile().expect("a file"));
        let same = |file: &File| file.try_clone().expect("the same file");
        let mut command = self.command(release, args);
        command.stdin(Stdio::null()).stdout(same(&printed));
        let child = command.stderr(same(&said)).spawn();
        let mut child = child.unwrap_or_else(|err| panic!("{}: {err}", release.program.display()));
        let ended = ended(&mut child);
        let read = |mut file: File| {
            let mut text = String::new();
            file.rewind()
                .and_then(|()| file.read_to_string(&mut text))
                .expect("what it wrote");
            text
        };
        let how = match ended {
            Some(status) if status.success() => return Ok(read(printed)),
            Some(_) => "failed",
            None => "did not end",
        };
        let (command, name) = (args.join(" "), &release.name);
        Err(format!("`{command}` of {name} {how}: {}", read(said)))
    }

    /// Starts a server of `release` beside those that run, and sends people
    /// to it once it is ready.
    pub fn serve(&mut self, release: &Release) -> Result<(), String> {
        let few = [("DATABASE_MAX_CONNECTIONS", "5")];
        let server = self.start(release, "serve", "APP_PORT", &few)?;
        self.desk.servers.add(server);
        Ok(())
    }

    /// Starts a worker of `release` beside those that run: one that sends
    /// five emails at once, a quarter of either number, and so does not fall
    /// behind.
    pub fn work(&mut self, release: &Release) -> Result<(), String> {
        let many = [
            ("DATABASE_MAX_CONNECTIONS", "20"),
            ("JOBS_CONCURRENCY", "20"),
        ];
        self.start(release, "work", "APP_HEALTH_PORT", &many)
            .map(drop)
    }

    fn start(
        &mut self,
        release: &Release,
        command: &'static str,
        port_name: &str,
        sizes: &[(&str, &str)],
    ) -> Result<Arc<Server>, String> {
        let port = free_port();
        let log = self
            .dir
            .path()
            .join(format!("{command}-{}.log", self.logs.len()));
        let file = File::create(&log).expect("a file for its log");
        let errors = file.try_clone().expect("the same file");
        let mut start = self.command(release, &[command]);
        start
            .env(port_name, port.to_string())
            .envs(sizes.iter().copied());
        let start = start.stdin(Stdio::null()).stdout(file).stderr(errors);
        let child = start.spawn();
        let probes = Arc::new(Server::new(&release.name, port));
        self.logs.push(log.clone());
        self.processes.push(Process {
            command,
            child: child.expect("the program starts"),
            probes: Arc::clone(&probes),
            log,
        });
        let process = self.processes.last_mut().expect("the one just added");
        let deadline = Instant::now() + PATIENCE;
        while !probes.probe() {
            let ended = process.child.try_wait().expect("its status");
            if ended.is_some() || Instant::now() > deadline {
                let logged = fs::read_to_string(&process.log).unwrap_or_default();
                return Err(format!(
                    "`{command}` of {} was never ready: {logged}",
                    release.name
                ));
            }
            thread::sleep(Duration::from_millis(20));
        }
        Ok(probes)
    }

    /// Tells the `command` of `release`, `serve` or `work`, to stop, as a
    /// platform does, and waits until it has ended.
    pub fn stop(&mut self, release: &Release, command: &str) -> Result<(), String> {
        let runs = |process: &Process| {
            process.command == command && process.probes.release == release.name
        };
        let at = self.processes.iter().position(runs).expect("it runs");
        let mut process = self.processes.remove(at);
        let told = Command::new("kill")
            .args(["-TERM", &process.child.id().to_string()])
            .status();
        assert!(told.expect("kill runs").success(), "SIGTERM was not sent");
        let ended = ended(&mut process.child);
        self.desk.servers.remove(&process.probes);
        if ended.is_some_and(|status| status.success()) {
            return Ok(());
        }
        let logged = fs::read_to_string(&process.log).unwrap_or_default();
        Err(format!(
            "`{command}` of {} did not stop well: {logged}",
            release.name
        ))
    }

    /// The server of `release` that runs.
    pub fn server(&self, release: &Release) -> Arc<Server> {
        let mut servers = self.desk.servers.all().into_iter();
        let server = servers.find(|server| server.release == release.name);
        server.expect("it runs")
    }

    /// Waits until `is_so`, which `what` says in words.
    pub fn wait_until(&self, what: &str, is_so: impl Fn() -> bool) -> Result<(), String> {
        let deadline = Instant::now() + PATIENCE;
        while !is_so() {
            if Instant::now() > deadline {
                let waited = PATIENCE.as_secs();
                let jobs = self.jobs();
                return Err(format!(
                    "not within {waited} seconds: {what}. The jobs:\n{jobs}"
                ));
            }
            thread::sleep(Duration::from_millis(50));
        }
        Ok(())
    }

    /// Runs `sql`, one statement or several.
    pub fn sql(&self, sql: &str) {
        let mut connection = self.connection.borrow_mut();
        let done = sqlx::raw_sql(AssertSqlSafe(sql.to_owned())).execute(&mut *connection);
        let done = self.runtime.block_on(done);
        done.unwrap_or_else(|err| panic!("{sql}: {err}"));
    }

    /// The one number that `sql` selects.
    pub fn count(&self, sql: &str) -> i64 {
        let mut connection = self.connection.borrow_mut();
        let read = sqlx::query_scalar(AssertSqlSafe(sql.to_owned())).fetch_one(&mut *connection);
        let read = self.runtime.block_on(read);
        read.unwrap_or_else(|err| panic!("{sql}: {err}"))
    }

    /// The jobs that are in the queue: how many of each kind, how often the
    /// one that was tried most was, and when the first is due.
    fn jobs(&self) -> String {
        let jobs = "SELECT coalesce(string_agg(line, E'\\n'), 'none') FROM ( \
                 SELECT format('%s %s, tried %s times, due in %s s', count(*), kind, \
                               max(attempts), extract(epoch FROM min(run_at) - now())) AS line \
                 FROM jobs.jobs GROUP BY kind \
             ) AS kinds";
        let mut connection = self.connection.borrow_mut();
        let read = sqlx::query_scalar(jobs).fetch_one(&mut *connection);
        self.runtime
            .block_on(read)
            .unwrap_or_else(|err| panic!("{jobs}: {err}"))
    }

    /// The names of the files that hold what people uploaded.
    pub fn contents(&self) -> Vec<String> {
        fn within(folder: &Path, found: &mut Vec<String>) {
            for entry in fs::read_dir(folder).expect("the folder").flatten() {
                match entry.file_type() {
                    Ok(kind) if kind.is_dir() => within(&entry.path(), found),
                    // One that is gone since it was listed.
                    Err(_) => {}
                    Ok(_) => found.push(entry.file_name().to_string_lossy().into_owned()),
                }
            }
        }
        let mut found = Vec::new();
        within(&self.dir.path().join("files"), &mut found);
        found
    }

    /// The errors that a server has logged of the request `id`.
    pub fn logged(&self, id: &str) -> Vec<String> {
        let lines = self.lines().filter(|line| line.contains(id));
        let lines = lines.filter_map(|line| serde_json::from_str::<Value>(&line).ok());
        let errors = lines.map(|line| line["fields"]["error"].as_str().map(ToOwned::to_owned));
        errors.flatten().collect()
    }

    /// The errors that any process has logged, and what one said as it
    /// panicked.
    pub fn errors(&self) -> impl Iterator<Item = String> {
        let wrong =
            |line: &String| line.contains(r#""level":"ERROR""#) || line.contains("panicked");
        self.lines().filter(wrong)
    }

    fn lines(&self) -> impl Iterator<Item = String> {
        let logs = self
            .logs
            .iter()
            .map(|log| fs::read_to_string(log).expect("a log"));
        let lines = logs.flat_map(|log| log.lines().map(ToOwned::to_owned).collect::<Vec<_>>());
        lines.collect::<Vec<_>>().into_iter()
    }
}
