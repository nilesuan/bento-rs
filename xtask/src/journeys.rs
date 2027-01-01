//! Runs the journeys: the files of [Hurl](https://hurl.dev) in [`FOLDER`],
//! each of which walks through the API as one of its clients does, against
//! the program itself, with every service behind it
//! ([ADR 0237](../../docs/adr/0237-walk-through-the-whole-api-with-hurl.md)).
//!
//! A run has all of it to itself, and takes it away at its end:
//!
//! - **the services** of `docker-compose.yml`, started afresh as a Compose
//!   project of the run's own, on ports that Docker picks;
//! - **the program**, built from the workspace as it is, with a database that
//!   it seeds, and secrets that nobody else knows. It reads neither the
//!   caller's environment nor their `.env`, but what [`SETTINGS`] says.
//!
//! So a run finds nothing that an earlier one left. It leaves alone the data,
//! the queue, the files and the inbox of a server that a developer runs, and
//! goes on beside it, or beside another run.

use std::{
    env,
    fs::{self, File},
    io::{self, PipeWriter, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::{self, Child, Command, ExitStatus, Stdio},
    thread,
    time::{Duration, Instant},
};

use serde::Deserialize;

use crate::{metadata::cargo_metadata, rename};

/// Where the journeys are, in the repository.
pub const FOLDER: &str = "server/tests/journeys";

/// What the program is told besides what a run tells it, written as in a
/// `.env`: here, to turn on what is off unless a setting or `app.toml` turns it
/// on; in a project, also what its own modules cannot do without. It may be
/// missing.
pub const SETTINGS: &str = "server/tests/journeys/settings.env";

/// The package of the program that a project ships.
const PROGRAM: &str = "server";

/// Hurl's image: its release, and the digest that names the same image for
/// ever. Dependabot does not read it: move both by hand, to what `docker
/// buildx imagetools inspect ghcr.io/orange-opensource/hurl:<release>` prints
/// for all platforms.
///
/// It is an image and not the release's archive, since the program in that
/// needs `libxml2.so.2`, which newer Linux systems, Ubuntu 26.04 among them,
/// no longer have.
const IMAGE: &str = "ghcr.io/orange-opensource/hurl:8.1.0@sha256:f8aed33658ba793ed53c5a5b2e57cadd9ec9322c8b56c550652c1f4cbaa241c5";

/// The services of `docker-compose.yml` that the program works with, each
/// with the ports that it is reached at.
const SERVICES: &[(&str, &[u16])] = &[
    ("postgres", &[5432]),
    ("valkey", &[6379]),
    ("rabbitmq", &[5672]),
    ("s3mock", &[9090]),
    // Takes emails over SMTP, and shows them in an inbox over HTTP.
    ("mailpit", &[1025, 8025]),
];

/// The first administrator, whom `seed` makes.
const ADMIN: &str = "admin@example.com";

/// How long the program may take to start: it connects to every service.
const START: Duration = Duration::from_secs(60);

/// How many lines of the program's log a failure shows.
const SHOWN: usize = 40;

/// Runs the journeys called `names`, or all of them, for the workspace at
/// `root`. Returns how many passed: an error says that one did not, once Hurl
/// has said which and why.
pub fn run(root: &Path, names: &[&str]) -> Result<usize, String> {
    let journeys = choose(root, names)?;
    let name = rename::name(root).ok_or("server/Cargo.toml names no program")?;
    let hurl = Hurl::find();
    let project = format!("{name}-journeys-{}", random(4)?);
    let logs = cargo_metadata(root)?.target_directory.join("journeys");
    fs::create_dir_all(&logs)
        .map_err(|err| format!("could not create {}: {err}", logs.display()))?;
    let log = logs.join(format!("{project}.log"));

    eprintln!(
        "Building the program, and starting its services: the first run downloads their images"
    );
    let compose = ["compose", "--progress", "quiet", "--project-name", &project];
    let mut undo = vec!["docker"];
    undo.extend(compose);
    undo.extend(["down", "--volumes", "--timeout", "1"]);
    // Dropped last, whichever step fails.
    let mut clean_up = CleanUp::new(&undo)?;
    let until_started = clean_up.waits()?;
    let (services, program) = thread::scope(|scope| {
        let services = scope.spawn(|| {
            hurl.fetch()?;
            Services::start(root, &compose, until_started)
        });
        let program = build(root);
        let services = services
            .join()
            .map_err(|_| "starting the services panicked".to_owned());
        (services.flatten(), program)
    });
    let (program, services) = (program?, services?);

    let password = random(16)?;
    let server = Server {
        program,
        settings: settings(root, &name, &services)?,
        log,
    };
    server.seed(&password)?;
    let (port, mut serving) = server.serve()?;
    clean_up.kills(&serving)?;
    server.wait_until_ready(port, &mut serving)?;

    let machine = hurl.names_this_machine();
    let told = [
        ("HURL_VARIABLE_host", format!("http://{machine}:{port}")),
        (
            "HURL_VARIABLE_inbox",
            format!("http://{machine}:{}", services.inbox),
        ),
        ("HURL_VARIABLE_admin_email", ADMIN.to_owned()),
        ("HURL_SECRET_admin_password", password),
    ];
    let files = journeys.iter().map(|name| format!("{FOLDER}/{name}.hurl"));
    let status = hurl
        .command(root, &told)
        .args(["--test", "--error-format", "long"])
        // Docker's settings may give each container a proxy, which would look
        // for the program on a machine of its own.
        .args(["--no-proxy", machine])
        .args(files)
        .status()
        .map_err(|err| format!("could not run Hurl: {err}"))?;
    if !status.success() {
        return Err(server.failed(
            "a journey did not pass, for the reasons above. `cargo xtask journeys <name>` runs \
             one alone",
            |line| line.contains(" WARN ") || line.contains(" ERROR "),
        ));
    }
    let _ = fs::remove_file(&server.log);
    Ok(journeys.len())
}

/// The names of the journeys to run: those that `names` give, each by its
/// name or its file's path, or all that the workspace at `root` has.
fn choose(root: &Path, names: &[&str]) -> Result<Vec<String>, String> {
    let named = |path: &Path| Some(path.file_stem()?.to_string_lossy().into_owned());
    let mut all: Vec<String> = fs::read_dir(root.join(FOLDER))
        .into_iter()
        .flatten()
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|path| path.extension().is_some_and(|it| it == "hurl"))
        .filter_map(|path| named(&path))
        .collect();
    all.sort();
    if all.is_empty() {
        return Err(format!(
            "there are no journeys: {FOLDER}/ holds no `.hurl` file. How to write one: \
             docs/testing.md"
        ));
    }
    if names.is_empty() {
        return Ok(all);
    }
    let mut chosen = Vec::new();
    for name in names {
        let found = named(Path::new(name)).filter(|name| all.contains(name));
        chosen.push(found.ok_or_else(|| {
            format!(
                "no journey is called `{name}`: {FOLDER}/ has {}",
                all.join(", ")
            )
        })?);
    }
    Ok(chosen)
}

/// The Hurl that runs the journeys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Hurl {
    /// The caller's own, on their `PATH`.
    Installed,
    /// The one in [`IMAGE`].
    Image,
}

impl Hurl {
    /// The caller's own, unless they have none, or one that is older than the
    /// image's, which may not read what the journeys are written in.
    fn find() -> Self {
        let installed = Command::new("hurl")
            .arg("--version")
            .output()
            .ok()
            .and_then(|output| release(&String::from_utf8_lossy(&output.stdout)));
        if installed >= release(IMAGE) {
            Self::Installed
        } else {
            Self::Image
        }
    }

    /// Downloads it, unless it is here.
    fn fetch(self) -> Result<(), String> {
        if self == Self::Installed {
            return Ok(());
        }
        let status = Command::new("docker")
            .args(["pull", "--quiet", IMAGE])
            .stdout(Stdio::null())
            .status();
        succeeded("docker pull", status).map_err(|err| {
            format!(
                "could not get Hurl's image, {IMAGE}: {err}. A Hurl of your own will do, as new \
                 as that or newer: install it (https://hurl.dev/docs/installation.html), and run \
                 this again"
            )
        })
    }

    /// The name that it reaches this machine by.
    fn names_this_machine(self) -> &'static str {
        // Where Docker runs containers in a virtual machine, that is not this
        // one, and this is Docker's name for it.
        if self == Self::Image && !cfg!(target_os = "linux") {
            "host.docker.internal"
        } else {
            "127.0.0.1"
        }
    }

    /// Hurl, to run on files that are named by their path from `root`, and
    /// told `variables`, and no other. What a variable is stays out of the
    /// command, since every program here may read that.
    fn command(self, root: &Path, variables: &[(&str, String)]) -> Command {
        let mut command;
        match self {
            Self::Installed => {
                command = Command::new("hurl");
                // The caller's may name a file of options.
                command.current_dir(root).env_clear();
                command.envs(env::vars_os().filter(|(name, _)| name == "PATH"));
            }
            Self::Image => {
                let folder = root.join(FOLDER);
                command = Command::new("docker");
                command
                    .args(["run", "--rm", "--init", "--workdir", "/work", "--mount"])
                    .arg(format!(
                        "type=bind,source={},target=/work/{FOLDER},readonly",
                        folder.display()
                    ));
                if cfg!(target_os = "linux") {
                    command.args(["--network", "host"]);
                }
                for (name, _) in variables {
                    command.args(["--env", name]);
                }
                command.arg(IMAGE);
            }
        }
        command.envs(variables.iter().map(|(name, value)| (name, value)));
        command
    }
}

/// The first release that `text` names, such as `8.1.0`: its numbers, which
/// compare as releases do.
fn release(text: &str) -> Option<Vec<u32>> {
    text.split(|c: char| !c.is_ascii_digit() && c != '.')
        .find(|word| word.starts_with(|c: char| c.is_ascii_digit()) && word.contains('.'))?
        .split('.')
        .map(|number| number.parse().ok())
        .collect()
}

/// The ports of this machine that the services are reached at.
struct Services {
    postgres: u16,
    valkey: u16,
    rabbitmq: u16,
    s3: u16,
    smtp: u16,
    inbox: u16,
}

impl Services {
    /// Starts them, for the Compose project that the words `compose` name,
    /// and waits until each is ready. `held` is open until Docker has done
    /// that, even if this process ends meanwhile.
    fn start(root: &Path, compose: &[&str], held: Stdio) -> Result<Self, String> {
        let mut starting = Command::new("docker")
            .args(compose)
            .arg("--file")
            .arg(root.join("docker-compose.yml"))
            .args(["--file", "-", "up", "--detach", "--quiet-pull", "--wait"])
            .args(SERVICES.iter().map(|(service, _)| service))
            .stdin(Stdio::piped())
            .stdout(held)
            .spawn()
            .map_err(|err| {
                format!("could not run `docker`, which runs the program's services: {err}")
            })?;
        if let Some(mut input) = starting.stdin.take() {
            // One that ends without reading says why.
            let _ = input.write_all(changes_to_the_services().as_bytes());
        }
        succeeded("docker compose up", starting.wait())
            .map_err(|err| format!("could not start the program's services: {err}"))?;

        let port = |service: &str, port: u16| {
            let output = Command::new("docker")
                .args(compose)
                .args(["port", service, &port.to_string()])
                .stderr(Stdio::inherit())
                .output()
                .map_err(|err| format!("could not run `docker`: {err}"))?;
            let address = String::from_utf8_lossy(&output.stdout);
            address
                .trim()
                .rsplit_once(':')
                .and_then(|(_, port)| port.parse().ok())
                .ok_or_else(|| format!("Docker gave {service} no port for its {port}: `{address}`"))
        };
        Ok(Self {
            postgres: port("postgres", 5432)?,
            valkey: port("valkey", 6379)?,
            rabbitmq: port("rabbitmq", 5672)?,
            s3: port("s3mock", 9090)?,
            smtp: port("mailpit", 1025)?,
            inbox: port("mailpit", 8025)?,
        })
    }
}

/// What a run has otherwise than `docker-compose.yml` says: ports of this
/// machine that nothing else has, which Docker picks, for this machine alone.
fn changes_to_the_services() -> String {
    let services = SERVICES.iter().map(|(service, ports)| {
        let ports: Vec<_> = ports
            .iter()
            .map(|port| format!("\"127.0.0.1::{port}\""))
            .collect();
        format!(
            "  {service}:\n    ports: !override [{}]\n",
            ports.join(", ")
        )
    });
    format!("services:\n{}", services.collect::<String>())
}

/// Builds the program of the workspace at `root`, and returns where it is.
fn build(root: &Path) -> Result<PathBuf, String> {
    let output = crate::cargo(root)
        .args(["build", "--package", PROGRAM])
        // Its messages name what it built. rustc's own are written as a build
        // writes them.
        .arg("--message-format=json-render-diagnostics")
        .stderr(Stdio::inherit())
        .output()
        .map_err(|err| format!("could not run cargo build: {err}"))?;
    if !output.status.success() {
        return Err("the program does not build, for the reasons above".to_owned());
    }
    built(&String::from_utf8_lossy(&output.stdout))
        .ok_or_else(|| format!("cargo built no program for the package {PROGRAM}"))
}

/// The program that `messages`, what `cargo build --message-format=json`
/// prints, say was built.
fn built(messages: &str) -> Option<PathBuf> {
    #[derive(Deserialize)]
    struct Message {
        executable: Option<PathBuf>,
    }
    messages
        .lines()
        .filter_map(|line| serde_json::from_str::<Message>(line).ok())
        .find_map(|message| message.executable)
}

/// What every run tells the program, unless [`SETTINGS`] says otherwise: to use
/// each of its services, and to set no limit by address, since the journeys
/// all come from one, as a deployment's clients do not.
const CHOICES: &[(&str, &str)] = &[
    ("NO_COLOR", "1"),
    ("JOBS_QUEUE", "rabbitmq"),
    ("FILES_STORAGE", "s3"),
    ("MAIL_TRANSPORT", "smtp"),
    ("AUTH_LIMIT_SIGN_IN_PER_ADDRESS", "0"),
    ("AUTH_LIMIT_SIGN_UP_PER_ADDRESS", "0"),
    ("AUTH_LIMIT_PASSWORD_RESET_PER_ADDRESS", "0"),
    ("AUTH_LIMIT_PASSWORD_CHANGE_PER_ADDRESS", "0"),
    ("AUTH_LIMIT_VERIFICATION_PER_ADDRESS", "0"),
    ("AUTH_LIMIT_TOKEN_PER_ADDRESS", "0"),
];

/// All that the program is told: [`CHOICES`], what [`SETTINGS`] says, where its
/// services are, and secrets of the run's own. The rest is as a deployment that
/// sets nothing else has it.
fn settings(root: &Path, name: &str, services: &Services) -> Result<Vec<(String, String)>, String> {
    let at = |scheme: &str, port: u16| format!("{scheme}://127.0.0.1:{port}");
    let mut own = vec![
        ("APP_ENCRYPTION_KEY", random(32)?),
        ("AUTH_JWT_SECRET", random(32)?),
        (
            // As docker-compose.yml has it, by the project's name.
            "DATABASE_URL",
            format!(
                "postgres://{name}:{name}@127.0.0.1:{}/{name}",
                services.postgres
            ),
        ),
        ("CACHE_URL", at("redis", services.valkey)),
        ("JOBS_RABBITMQ_URL", at("amqp", services.rabbitmq)),
        ("FILES_S3_BUCKET", "testing".to_owned()),
        ("FILES_S3_ENDPOINT", at("http", services.s3)),
        ("AWS_ACCESS_KEY_ID", "test".to_owned()),
        ("AWS_SECRET_ACCESS_KEY", "test".to_owned()),
        ("AWS_REGION", "us-east-1".to_owned()),
        ("MAIL_SMTP_URL", at("smtp", services.smtp)),
    ];
    let switches = root.join("app.toml");
    if switches.is_file() {
        own.push(("APP_CONFIG_FILE", switches.display().to_string()));
    }

    // Where a name comes twice, the program is told the last.
    let mut settings: Vec<(String, String)> = CHOICES
        .iter()
        .map(|&(name, value)| (name.to_owned(), value.to_owned()))
        .collect();
    let file = root.join(SETTINGS);
    if file.is_file() {
        let wrong = |err: dotenvy::Error| format!("could not read {SETTINGS}: {err}");
        for setting in dotenvy::from_path_iter(&file).map_err(wrong)? {
            let (name, value) = setting.map_err(wrong)?;
            if own.iter().any(|(own, _)| *own == name) {
                return Err(format!(
                    "{SETTINGS} sets {name}, of which every run has its own: take that line out"
                ));
            }
            settings.push((name, value));
        }
    }
    settings.extend(
        own.into_iter()
            .map(|(name, value)| (name.to_owned(), value)),
    );
    Ok(settings)
}

/// The program, as one run has it.
struct Server {
    program: PathBuf,
    settings: Vec<(String, String)>,
    /// What it writes, which stays when the run fails.
    log: PathBuf,
}

impl Server {
    /// The program, to run with its settings and nothing of the caller's.
    fn command(&self) -> Result<Command, String> {
        let log = File::options().create(true).append(true).open(&self.log);
        let (out, err) = log
            .and_then(|log| Ok((log.try_clone()?, log)))
            .map_err(|err| format!("could not write {}: {err}", self.log.display()))?;
        let mut command = Command::new(&self.program);
        command
            .env_clear()
            .envs(self.settings.iter().map(|(name, value)| (name, value)))
            // It looks for a `.env` in the folder that it runs in, and in
            // those above it, which a checkout's would be.
            .current_dir("/")
            .stdin(Stdio::null())
            .stdout(out)
            .stderr(err);
        Ok(command)
    }

    /// Makes the database's tables, and the first users, whose password is
    /// `password`.
    fn seed(&self, password: &str) -> Result<(), String> {
        let status = self
            .command()?
            .arg("seed")
            .env("SEED_PASSWORD", password)
            .status();
        succeeded("seed", status).map_err(|err| self.did_not_start(&format!("the program: {err}")))
    }

    /// Starts to serve, on the port that it returns.
    fn serve(&self) -> Result<(u16, Child), String> {
        let port = free_port().ok_or("no port from 20000 to 29999 is free")?;
        let serving = self
            .command()?
            .env("APP_PORT", port.to_string())
            .spawn()
            .map_err(|err| format!("could not run {}: {err}", self.program.display()))?;
        Ok((port, serving))
    }

    /// Waits until the program, which is `serving` on `port`, reaches every
    /// service.
    fn wait_until_ready(&self, port: u16, serving: &mut Child) -> Result<(), String> {
        let started = Instant::now();
        while !is_ready(port) {
            if let Ok(Some(status)) = serving.try_wait() {
                return Err(
                    self.did_not_start(&format!("the program stopped as it started: {status}"))
                );
            }
            if started.elapsed() > START {
                let why = format!(
                    "the program was not ready within {} seconds",
                    START.as_secs()
                );
                return Err(self.failed(&why, |_| true));
            }
            thread::sleep(Duration::from_millis(100));
        }
        Ok(())
    }

    /// `why` the program did not start, with what it says itself.
    fn did_not_start(&self, why: &str) -> String {
        let said = self.failed(why, |_| true);
        format!("{said}\nA setting that it cannot do without goes in {SETTINGS}")
    }

    /// `why` the run failed, with the last lines of the program's log that
    /// `tell` of it, and where the rest is.
    fn failed(&self, why: &str, tell: impl Fn(&str) -> bool) -> String {
        let log = fs::read_to_string(&self.log).unwrap_or_default();
        let mut lines: Vec<&str> = log.lines().filter(|line| tell(line)).collect();
        lines.drain(..lines.len().saturating_sub(SHOWN));
        let mut said = format!("{why}.\nThe program's log is {}", self.log.display());
        if !lines.is_empty() {
            said += &format!(", which says:\n{}", lines.join("\n"));
        }
        said
    }
}

/// Whether the program on `port` answers that it is ready.
fn is_ready(port: u16) -> bool {
    let ask = || {
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port))?;
        stream.set_read_timeout(Some(START))?;
        stream.write_all(
            b"GET /health/ready HTTP/1.1\r\nhost: localhost\r\nconnection: close\r\n\r\n",
        )?;
        let mut answer = String::new();
        stream.read_to_string(&mut answer)?;
        Ok::<_, io::Error>(answer)
    };
    ask().is_ok_and(|answer| answer.starts_with("HTTP/1.1 200 "))
}

/// A port that nothing listens on. The system hands out higher ones, so only
/// what asks for this one by its number takes it before the program does.
fn free_port() -> Option<u16> {
    let start = process::id() % 10_000;
    (0..10_000)
        .filter_map(|next| u16::try_from(20_000 + (start + next) % 10_000).ok())
        .find(|port| TcpListener::bind((Ipv4Addr::LOCALHOST, *port)).is_ok())
}

/// `bytes` bytes that nobody can guess, in hex.
fn random(bytes: u64) -> Result<String, String> {
    let mut random = Vec::new();
    File::open("/dev/urandom")
        .and_then(|source| source.take(bytes).read_to_end(&mut random))
        .map_err(|err| format!("could not read /dev/urandom: {err}"))?;
    Ok(random.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Fails unless `command`, whose end was `status`, succeeded.
fn succeeded(command: &str, status: io::Result<ExitStatus>) -> Result<(), String> {
    match status {
        Ok(status) if status.success() => Ok(()),
        Ok(status) => Err(format!("`{command}` failed: {status}")),
        Err(err) => Err(format!("could not run `{command}`: {err}")),
    }
}

/// Takes away what a run started, once the run is over, however it ends: a
/// shell waits for that, and does the rest. This process may be gone by then,
/// as after Ctrl-C, or be killed at any time.
struct CleanUp {
    shell: Child,
    /// What the shell reads, until it is closed.
    tell: Option<PipeWriter>,
}

/// What the shell runs. It reads until nothing can write to it any more, which
/// is when this process has dropped its [`CleanUp`], or ended, and so has each
/// program that [`CleanUp::waits`] is for. What one of those prints is not for
/// it. Ctrl-C, which a terminal sends to every program that runs in it, does
/// not stop it.
const AT_THE_END: &str = r#"
trap '' HUP INT TERM
programs=
while read -r word program; do
  [ "$word" != kill ] || programs="$programs $program"
done
[ -z "$programs" ] || kill -KILL $programs 2> /dev/null
exec "$@" < /dev/null
"#;

impl CleanUp {
    /// Runs the command `undo` at the end.
    fn new(undo: &[&str]) -> Result<Self, String> {
        let wrong = |err| format!("could not run `sh`: {err}");
        let (told, tell) = io::pipe().map_err(wrong)?;
        let shell = Command::new("sh")
            .args(["-c", AT_THE_END, "sh"])
            .args(undo)
            .stdin(told)
            .spawn()
            .map_err(wrong)?;
        Ok(Self {
            shell,
            tell: Some(tell),
        })
    }

    /// Kills `program` too, before that.
    fn kills(&mut self, program: &Child) -> Result<(), String> {
        let mut tell = self.tell.as_ref().ok_or("nothing to tell `sh` by")?;
        writeln!(tell, "kill {}", program.id()).map_err(|err| format!("could not tell `sh`: {err}"))
    }

    /// Waits for a program too, before any of that: the one that has what this
    /// returns as its output. One that starts what is to be taken away goes on
    /// doing so when this process alone is killed.
    fn waits(&self) -> Result<Stdio, String> {
        let tell = self.tell.as_ref().ok_or("nothing to hold `sh` by")?;
        let held = tell
            .try_clone()
            .map_err(|err| format!("could not hold `sh`: {err}"))?;
        Ok(held.into())
    }
}

impl Drop for CleanUp {
    fn drop(&mut self) {
        drop(self.tell.take());
        let _ = self.shell.wait();
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader};

    use super::*;
    use crate::{Fixture, workspace_root};

    /// Services that nothing listens at.
    const NOWHERE: Services = Services {
        postgres: 1,
        valkey: 2,
        rabbitmq: 3,
        s3: 4,
        smtp: 5,
        inbox: 6,
    };

    #[test]
    fn journeys_are_chosen_by_their_names_or_their_files() {
        let fixture = Fixture::new();
        for file in ["sign-up.hurl", "place-orders.hurl", "README.md"] {
            fixture.write(&format!("{FOLDER}/{file}"), "");
        }
        let choose = |names: &[&str]| choose(&fixture.0, names);
        let names = |names: &[&str]| Ok(names.iter().map(|&name| name.to_owned()).collect());
        assert_eq!(choose(&[]), names(&["place-orders", "sign-up"]));
        assert_eq!(choose(&["sign-up"]), names(&["sign-up"]));
        assert_eq!(
            choose(&["server/tests/journeys/sign-up.hurl", "place-orders"]),
            names(&["sign-up", "place-orders"])
        );
        assert_eq!(
            choose(&["sign-up", "sign-in"]),
            Err(
                "no journey is called `sign-in`: server/tests/journeys/ has place-orders, sign-up"
                    .to_owned()
            )
        );
    }

    /// As a project is, until it writes one.
    #[test]
    fn a_workspace_without_journeys_is_told_how_to_write_one() {
        let error = choose(&Fixture::new().0, &[]).expect_err("there are none");
        assert!(error.contains("docs/testing.md"), "{error}");
    }

    #[test]
    fn a_hurl_of_the_callers_runs_them_if_it_is_as_new_as_the_images() {
        let pinned = release(IMAGE).expect("the image names its release");
        let said = "hurl 8.1.0 (x86_64-pc-linux-gnu) libcurl/8.5.0 OpenSSL/3.0.13 zlib/1.3";
        assert_eq!(release(said), Some(vec![8, 1, 0]));
        assert!(release("hurl 10.0.0") > release("hurl 9.12.3"));
        assert!(Some(pinned) > release("hurl 4.3.0"));
        assert!(release("hurl 4.3.0") > release("hurl: command not found"));
    }

    /// Every program of this machine may read another's command.
    #[test]
    fn a_secret_is_no_part_of_hurls_command() {
        let (name, secret) = ("HURL_SECRET_it", random(16).expect("it"));
        for hurl in [Hurl::Installed, Hurl::Image] {
            let command = hurl.command(&workspace_root(), &[(name, secret.clone())]);
            let says_it = |arg: &std::ffi::OsStr| arg.to_string_lossy().contains(&secret);
            assert!(!command.get_args().any(says_it), "{hurl:?}");
            assert!(
                command
                    .get_envs()
                    .any(|(set, value)| set == name && value.is_some_and(says_it)),
                "{hurl:?}"
            );
        }
    }

    #[test]
    fn the_services_are_those_of_the_compose_file_on_ports_of_dockers_choice() {
        let compose =
            fs::read_to_string(workspace_root().join("docker-compose.yml")).expect("the services");
        for (service, ports) in SERVICES {
            let (_, service) = compose
                .split_once(&format!("\n  {service}:\n"))
                .expect("the service");
            let (service, _) = service.split_once("\n\n").unwrap_or((service, ""));
            for port in *ports {
                let published = format!(":{port}\"");
                assert!(
                    service.lines().any(|line| line.ends_with(&published)),
                    "{port}: {service}"
                );
            }
        }
        let changes = changes_to_the_services();
        assert!(changes.starts_with(
            "services:\n  postgres:\n    ports: !override [\"127.0.0.1::5432\"]\n  valkey:\n"
        ));
        assert!(changes.ends_with(
            "  mailpit:\n    ports: !override [\"127.0.0.1::1025\", \"127.0.0.1::8025\"]\n"
        ));
    }

    /// What the program of the workspace at `root` is told `name` to be.
    fn told(root: &Path, name: &str) -> Option<String> {
        let settings = settings(root, "shop", &NOWHERE).expect("what it is told");
        let (_, value) = settings.into_iter().rfind(|(set, _)| set == name)?;
        Some(value)
    }

    /// The program ignores one that it does not have, and runs without what it
    /// was to turn on. [`SETTINGS`] is the project's own, as `.env.example` is,
    /// so this looks at what every run says alone.
    #[test]
    fn every_setting_is_one_of_the_programs() {
        let known = workspace_root().join(".env.example");
        let known = fs::read_to_string(known).expect("its settings");
        let fixture = Fixture::new();
        fixture.write("app.toml", "");
        for (name, _) in settings(&fixture.0, "shop", &NOWHERE).expect("random secrets") {
            assert!(
                // Not the program's alone: https://no-color.org.
                name == "NO_COLOR" || known.contains(&format!("{name}=")),
                "{name}"
            );
        }
        let name = "shop";
        assert_eq!(
            told(&fixture.0, "DATABASE_URL").expect("a database"),
            format!("postgres://{name}:{name}@127.0.0.1:1/{name}"),
            "as docker-compose.yml has it, by the project's name"
        );
        let switches = told(&fixture.0, "APP_CONFIG_FILE").expect("its switches");
        assert!(Path::new(&switches).is_file(), "{switches}");
    }

    #[test]
    fn a_project_says_what_else_its_program_cannot_do_without() {
        let fixture = Fixture::new();
        assert_eq!(told(&fixture.0, "BILLING_API_KEY"), None);
        assert_eq!(told(&fixture.0, "JOBS_QUEUE").as_deref(), Some("rabbitmq"));

        fixture.write(
            SETTINGS,
            "# What billing needs.\nBILLING_API_KEY=\"for tests\"\n\nJOBS_QUEUE=postgres\n",
        );
        assert_eq!(
            told(&fixture.0, "BILLING_API_KEY").as_deref(),
            Some("for tests"),
            "read as a `.env` is"
        );
        assert_eq!(
            told(&fixture.0, "JOBS_QUEUE").as_deref(),
            Some("postgres"),
            "the file wins"
        );

        let wrong = |text: &str| {
            fixture.write(SETTINGS, text);
            settings(&fixture.0, "shop", &NOWHERE).expect_err(text)
        };
        let error = wrong("DATABASE_URL=postgres://localhost/mine\n");
        assert!(
            error.contains(SETTINGS) && error.contains("DATABASE_URL"),
            "{error}"
        );
        let error = wrong("BILLING_API_KEY\n");
        assert!(error.contains(SETTINGS), "{error}");
    }

    #[test]
    fn the_program_is_the_one_that_cargo_says_it_built() {
        let messages = r#"{"reason":"compiler-artifact","target":{"kind":["lib"]},"executable":null}
{"reason":"compiler-artifact","target":{"kind":["bin"]},"executable":"/target/debug/shop"}
{"reason":"build-finished","success":true}"#;
        assert_eq!(built(messages), Some(PathBuf::from("/target/debug/shop")));
        assert_eq!(built(r#"{"reason":"build-finished","success":true}"#), None);
    }

    #[test]
    fn a_failure_shows_the_end_of_what_the_program_logged() {
        let fixture = Fixture::new();
        let lines: Vec<String> = (1..=100).map(|line| format!("line {line}")).collect();
        fixture.write("the.log", &lines.join("\n"));
        let server = Server {
            program: PathBuf::new(),
            settings: Vec::new(),
            log: fixture.0.join("the.log"),
        };
        let said = server.failed("it stopped", |line| line.ends_with('0'));
        let (why, shown) = said.split_once("which says:\n").expect("the log's lines");
        assert!(why.starts_with("it stopped.\n") && why.contains("the.log"));
        assert_eq!(shown.lines().count(), 10);
        let said = server.failed("it stopped", |_| true);
        assert!(!said.contains("line 60\n") && said.ends_with("line 99\nline 100"));
        let said = server.failed("it stopped", |_| false);
        assert!(said.ends_with("the.log"), "nothing of it tells why");
    }

    #[test]
    fn what_a_run_started_goes_when_the_run_ends() {
        let fixture = Fixture::new();
        let gone = fixture.0.join("gone");
        let undo = ["touch", gone.to_str().expect("a path")];
        let mut program = Command::new("sleep").arg("600").spawn().expect("sleep");

        let mut clean_up = CleanUp::new(&undo).expect("a shell");
        clean_up.kills(&program).expect("a shell that reads");
        assert!(!gone.exists() && matches!(program.try_wait(), Ok(None)));
        drop(clean_up);
        assert!(gone.exists(), "the run waits until all of it is gone");
        assert!(!program.wait().expect("its end").success());
    }

    /// As when the run is killed while Docker still downloads the services:
    /// it starts them all the same.
    #[test]
    fn what_a_program_goes_on_starting_goes_once_it_has_started() {
        let fixture = Fixture::new();
        let [started, gone] = ["started", "gone"].map(|file| fixture.0.join(file));
        let path = |file: &Path| file.to_str().expect("a path").to_owned();
        // It fails if nothing is there yet.
        let undo = ["mv", &path(&started), &path(&gone)];
        let clean_up = CleanUp::new(&undo).expect("a shell");
        let mut starting = Command::new("sh")
            .args(["-c", "echo it starts; sleep 0.3; touch \"$1\"", "sh"])
            .arg(&started)
            .stdout(clean_up.waits().expect("its output"))
            .spawn()
            .expect("sh");
        drop(clean_up);
        assert!(gone.exists() && !started.exists());
        assert!(starting.wait().expect("its end").success());
    }

    #[test]
    fn the_program_is_ready_once_it_says_so() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("a port");
        let port = listener.local_addr().expect("its address").port();
        let program = thread::spawn(move || {
            for status in ["503 Service Unavailable", "200 OK"] {
                let (mut caller, _) = listener.accept().expect("a caller");
                let asked: Vec<String> = BufReader::new(&caller)
                    .lines()
                    .map(|line| line.expect("what it asks"))
                    .take_while(|line| !line.is_empty())
                    .collect();
                assert_eq!(asked[0], "GET /health/ready HTTP/1.1");
                write!(caller, "HTTP/1.1 {status}\r\n\r\n").expect("the answer");
            }
        });
        assert!(!is_ready(port));
        assert!(is_ready(port));
        program.join().expect("both were asked");
        assert!(!is_ready(port), "nothing listens there any more");
    }
}
