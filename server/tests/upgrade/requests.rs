//! Requests to whichever server says that it is ready, as a load balancer
//! passes them on, and an account of how each of them went.

use std::{
    collections::BTreeSet,
    fmt::{self, Write as _},
    io::{self, Read as _, Write as _},
    net::{Ipv4Addr, SocketAddr, TcpStream},
    sync::{
        Arc, Mutex, RwLock,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use serde_json::Value;

/// How long a person waits for an answer. The migrations run meanwhile, so
/// one that held a table for longer would show here.
const PATIENCE: Duration = Duration::from_secs(10);

/// How long a load balancer waits for a server to say that it is ready.
const PROBED_WITHIN: Duration = Duration::from_secs(1);

/// A server that people may be sent to.
#[derive(Debug)]
pub struct Server {
    /// The build that it runs.
    pub release: String,
    pub port: u16,
    /// Whether it said so when it was last asked.
    ready: AtomicBool,
}

impl Server {
    pub fn new(release: &str, port: u16) -> Self {
        Self {
            release: release.to_owned(),
            port,
            ready: AtomicBool::new(false),
        }
    }

    /// Asks it whether it is ready, as a load balancer does all the time.
    pub fn probe(&self) -> bool {
        let deadline = Instant::now() + PROBED_WITHIN;
        let ready = crate::http::get(self.port, "/health/ready", deadline) == Some(200);
        self.ready.store(ready, Ordering::SeqCst);
        ready
    }

    /// Sends it `request`, over a connection of its own, and reads the whole
    /// answer.
    fn answer(self: &Arc<Self>, request: &Request<'_>) -> io::Result<Answer> {
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, self.port));
        let mut stream = TcpStream::connect_timeout(&address, PATIENCE)?;
        stream.set_read_timeout(Some(PATIENCE))?;
        stream.set_write_timeout(Some(PATIENCE))?;
        let token = request
            .token
            .map(|token| format!("authorization: Bearer {token}\r\n"));
        write!(
            stream,
            "{} {} HTTP/1.1\r\nhost: localhost\r\nconnection: close\r\n\
             content-type: {}\r\ncontent-length: {}\r\n{}\r\n",
            request.method,
            request.path,
            request.content_type,
            request.body.len(),
            token.unwrap_or_default()
        )?;
        stream.write_all(&request.body)?;
        let mut read = Vec::new();
        stream.read_to_end(&mut read)?;
        let cut = || io::Error::new(io::ErrorKind::UnexpectedEof, "the answer was cut short");
        let end = read.windows(4).position(|four| four == b"\r\n\r\n");
        let end = end.ok_or_else(cut)?;
        let head = String::from_utf8_lossy(&read[..end]).to_ascii_lowercase();
        let body = read[end + 4..].to_vec();
        let header = |name: &str| {
            let lines = head.lines().filter_map(|line| line.split_once(':'));
            let mut named = lines.filter(|(header, _)| *header == name);
            named.next().map(|(_, value)| value.trim().to_owned())
        };
        let whole = header("content-length").is_none_or(|length| length == body.len().to_string());
        let status = head
            .split(' ')
            .nth(1)
            .and_then(|status| status.parse().ok());
        match status {
            Some(status) if whole => Ok(Answer {
                status,
                body,
                id: header("x-request-id").unwrap_or_default(),
                request: request.name(),
                server: Arc::clone(self),
            }),
            _ => Err(cut()),
        }
    }
}

/// The servers of a deployment, behind its load balancer.
#[derive(Debug, Default)]
pub struct Servers {
    all: RwLock<Vec<Arc<Server>>>,
    /// How many requests they were sent.
    sent: AtomicUsize,
}

impl Servers {
    pub fn add(&self, server: Arc<Server>) {
        self.all.write().expect("no thread panicked").push(server);
    }

    pub fn remove(&self, server: &Arc<Server>) {
        let mut all = self.all.write().expect("no thread panicked");
        all.retain(|one| !Arc::ptr_eq(one, server));
    }

    pub fn all(&self) -> Vec<Arc<Server>> {
        self.all.read().expect("no thread panicked").clone()
    }

    /// The builds that they run, whether or not each is ready just now.
    pub fn releases(&self) -> BTreeSet<String> {
        let servers = self.all().into_iter();
        servers.map(|server| server.release.clone()).collect()
    }

    /// The next one's turn, of those that are ready.
    fn next(&self) -> Option<Arc<Server>> {
        let deadline = Instant::now() + PATIENCE;
        while Instant::now() < deadline {
            let mut ready = self.all();
            ready.retain(|server| server.ready.load(Ordering::SeqCst));
            if !ready.is_empty() {
                let turn = self.sent.fetch_add(1, Ordering::Relaxed) % ready.len();
                return Some(ready.swap_remove(turn));
            }
            thread::sleep(Duration::from_millis(10));
        }
        None
    }
}

/// What somebody asks.
#[derive(Debug, Clone)]
pub struct Request<'a> {
    method: &'static str,
    path: String,
    token: Option<&'a str>,
    content_type: &'static str,
    body: Vec<u8>,
}

impl<'a> Request<'a> {
    fn new(method: &'static str, path: &str, token: Option<&'a str>) -> Self {
        Self {
            method,
            path: format!("/api/v1{path}"),
            token,
            content_type: "application/json",
            body: Vec::new(),
        }
    }

    pub fn get(path: &str, token: &'a str) -> Self {
        Self::new("GET", path, Some(token))
    }

    pub fn put(path: &str, token: &'a str, body: &Value) -> Self {
        Self::new("PUT", path, Some(token)).with(body)
    }

    pub fn delete(path: &str, token: &'a str) -> Self {
        Self::new("DELETE", path, Some(token))
    }

    pub fn post(path: &str, token: &'a str, body: &Value) -> Self {
        Self::new("POST", path, Some(token)).with(body)
    }

    /// Of somebody who does not say who they are.
    pub fn anyone(path: &str, body: &Value) -> Self {
        Self::new("POST", path, None).with(body)
    }

    pub fn form(path: &str, body: &str) -> Self {
        Self {
            content_type: "application/x-www-form-urlencoded",
            body: body.as_bytes().to_vec(),
            ..Self::new("POST", path, None)
        }
    }

    pub fn upload(path: &str, token: &'a str, content: &[u8]) -> Self {
        Self {
            content_type: "application/octet-stream",
            body: content.to_vec(),
            ..Self::new("POST", path, Some(token))
        }
    }

    fn with(self, body: &Value) -> Self {
        let body = if body.is_null() {
            String::new()
        } else {
            body.to_string()
        };
        Self {
            body: body.into_bytes(),
            ..self
        }
    }

    /// Its method and its route: each id of the path is `{id}`, and the query
    /// is not there.
    fn name(&self) -> String {
        let path = self.path.split('?').next().unwrap_or_default();
        let segments = path
            .split('/')
            .map(|segment| match uuid::Uuid::parse_str(segment) {
                Ok(_) => "{id}",
                Err(_) => segment,
            });
        format!("{} {}", self.method, segments.collect::<Vec<_>>().join("/"))
    }
}

/// What a server answered.
#[derive(Debug)]
pub struct Answer {
    pub status: u16,
    pub body: Vec<u8>,
    /// By which its server's log names the request.
    id: String,
    request: String,
    server: Arc<Server>,
}

impl Answer {
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or_default()
    }

    /// The text `name` of the body, or an empty one.
    pub fn text(&self, name: &str) -> String {
        self.json()[name].as_str().unwrap_or_default().to_owned()
    }
}

/// That something is wrong, of which the [`Journal`] has the account.
#[derive(Debug)]
pub struct Failed;

/// An answer that was not what it should be, or none.
#[derive(Debug)]
struct Failure {
    release: String,
    request: String,
    what: String,
    /// The request's id, where there was an answer.
    id: Option<String>,
}

/// How the requests went, in the step that the deployment is at.
#[derive(Debug, Default)]
pub struct Journal {
    step: Mutex<Step>,
}

#[derive(Debug, Default)]
struct Step {
    name: String,
    /// How many requests were answered as they should be.
    requests: u32,
    /// Which release has done what which of them asked.
    served: BTreeSet<(String, String)>,
    failures: Vec<Failure>,
    began: Option<Instant>,
    /// The longest that anybody waited for an answer.
    longest: Duration,
    /// What was said of the steps before.
    before: String,
}

impl Journal {
    fn step(&self) -> std::sync::MutexGuard<'_, Step> {
        self.step.lock().expect("no thread panicked")
    }

    /// The deployment comes to another step.
    pub fn begin(&self, name: &str) {
        let mut step = self.step();
        let before = step.told();
        *step = Step {
            name: name.to_owned(),
            began: Some(Instant::now()),
            before,
            ..Step::default()
        };
    }

    pub fn failed(&self) -> bool {
        !self.step().failures.is_empty()
    }

    /// Whether each of `releases`, of which there is one at least, has done
    /// what each of `requests` asks in this step.
    pub fn answered(&self, releases: &BTreeSet<String>, requests: &[&str]) -> bool {
        let step = self.step();
        let answered = |release: &String, request: &str| {
            step.served.contains(&(release.clone(), request.to_owned()))
        };
        let all = |release| requests.iter().all(|request| answered(release, request));
        !releases.is_empty() && releases.iter().all(all)
    }

    /// What went wrong in this step: each request that did, by the release
    /// that answered it, with how often, how the first one went, and what
    /// `logged` has of that one's id.
    pub fn failures(&self, logged: impl Fn(&str) -> Vec<String>) -> String {
        let step = self.step();
        let mut kinds: Vec<Vec<&Failure>> = Vec::new();
        for failure in &step.failures {
            let same = |kind: &&mut Vec<&Failure>| {
                kind[0].request == failure.request && kind[0].release == failure.release
            };
            match kinds.iter_mut().find(same) {
                Some(kind) => kind.push(failure),
                None => kinds.push(vec![failure]),
            }
        }
        let mut said = format!("{}:", step.name);
        for kind in kinds {
            let Failure {
                request,
                release,
                what,
                id,
            } = kind[0];
            let times = kind.len();
            let _ = write!(
                said,
                "\n- {request}, answered by {release}, {times} times: {what}"
            );
            for error in id.as_deref().map(&logged).unwrap_or_default() {
                let _ = write!(said, "\n    {error}");
            }
        }
        said
    }
}

impl Step {
    /// How this step went, and those before.
    fn told(&self) -> String {
        let Some(began) = self.began else {
            return String::new();
        };
        let (took, longest) = (began.elapsed().as_secs_f32(), self.longest.as_millis());
        let (before, name, requests) = (&self.before, &self.name, self.requests);
        format!("{before}{name}: {requests} requests in {took:.1} s, the slowest {longest} ms\n")
    }
}

impl fmt::Display for Journal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.step().told().trim_end())
    }
}

/// Where people ask: the load balancer, or one server alone.
#[derive(Debug, Clone)]
pub struct Desk {
    pub servers: Arc<Servers>,
    pub journal: Arc<Journal>,
    only: Option<Arc<Server>>,
}

impl Desk {
    pub fn new() -> Self {
        Self {
            servers: Arc::default(),
            journal: Arc::default(),
            only: None,
        }
    }

    /// The same, where every request goes to `server`.
    pub fn at(&self, server: &Arc<Server>) -> Self {
        Self {
            only: Some(Arc::clone(server)),
            ..self.clone()
        }
    }

    /// Sends `request`, once, and expects an answer with this `status`.
    pub fn ask(&self, request: &Request<'_>, status: u16) -> Result<Answer, Failed> {
        let Some(server) = self.only.clone().or_else(|| self.servers.next()) else {
            return Err(self.fail("nobody", &request.name(), "no server is ready", None));
        };
        let began = Instant::now();
        let answer = server.answer(request);
        let took = began.elapsed();
        match answer {
            Ok(answer) if answer.status == status => {
                let mut step = self.journal.step();
                step.requests += 1;
                step.longest = step.longest.max(took);
                // One that is refused, as it has to be, shows nothing of what
                // it asks for.
                if status < 300 {
                    let served = (server.release.clone(), answer.request.clone());
                    step.served.insert(served);
                }
                Ok(answer)
            }
            Ok(answer) => {
                let body = String::from_utf8_lossy(&answer.body);
                let body: String = body.chars().take(300).collect();
                Err(self.wrong(&answer, &format!("{}, not {status}: {body}", answer.status)))
            }
            Err(err) => {
                let what = format!("no answer: {err}");
                Err(self.fail(&server.release, &request.name(), &what, None))
            }
        }
    }

    /// The same, of every server that is ready.
    pub fn everywhere(&self, request: &Request<'_>, status: u16) -> Result<(), Failed> {
        let mut servers = match &self.only {
            Some(only) => vec![Arc::clone(only)],
            None => self.servers.all(),
        };
        servers.retain(|server| server.ready.load(Ordering::SeqCst));
        servers
            .iter()
            .try_for_each(|server| self.at(server).ask(request, status).map(drop))
    }

    /// Says that `answer` is not what it should be, as `what` says.
    pub fn wrong(&self, answer: &Answer, what: &str) -> Failed {
        let id = Some(answer.id.clone());
        self.fail(&answer.server.release, &answer.request, what, id)
    }

    fn fail(&self, release: &str, request: &str, what: &str, id: Option<String>) -> Failed {
        self.journal.step().failures.push(Failure {
            release: release.to_owned(),
            request: request.to_owned(),
            what: what.to_owned(),
            id,
        });
        Failed
    }
}
