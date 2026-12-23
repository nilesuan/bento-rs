//! An SMTP server for tests, on 127.0.0.1: it takes every email, or gives a
//! command the reply that it is told to.

use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    task::JoinHandle,
};

#[derive(Default)]
struct State {
    /// The reply to each command that has one of its own, by its verb.
    replies: HashMap<&'static str, &'static str>,
    /// The text of each email taken, headers included, oldest first.
    taken: Vec<String>,
}

/// An SMTP server on 127.0.0.1. It stops when dropped.
pub(crate) struct FakeSmtp {
    address: SocketAddr,
    state: Arc<Mutex<State>>,
    server: JoinHandle<()>,
}

impl FakeSmtp {
    /// Starts it. It accepts any login and any email, until told otherwise.
    pub async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("a free port");
        let address = listener.local_addr().expect("a bound address");
        let state = Arc::new(Mutex::new(State::default()));
        let server = tokio::spawn(serve(listener, state.clone()));
        Self {
            address,
            state,
            server,
        }
    }

    pub fn address(&self) -> SocketAddr {
        self.address
    }

    /// Answers each `verb` command, such as `AUTH` or `RCPT`, with `reply`
    /// from now on.
    pub fn answer(&self, verb: &'static str, reply: &'static str) {
        lock(&self.state).replies.insert(verb, reply);
    }

    /// The text of each email taken so far, headers included, oldest first.
    pub fn taken(&self) -> Vec<String> {
        lock(&self.state).taken.clone()
    }
}

impl Drop for FakeSmtp {
    fn drop(&mut self) {
        self.server.abort();
    }
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

async fn serve(listener: TcpListener, state: Arc<Mutex<State>>) {
    while let Ok((stream, _)) = listener.accept().await {
        tokio::spawn(converse(BufReader::new(stream), state.clone()));
    }
}

/// Answers a client's commands until it goes.
async fn converse(mut client: BufReader<TcpStream>, state: Arc<Mutex<State>>) -> Option<()> {
    say(&mut client, "220 fake.example ESMTP").await?;
    loop {
        let command = hear(&mut client).await?;
        let verb = command.split([' ', ':']).next()?.to_ascii_uppercase();
        let told = lock(&state).replies.get(verb.as_str()).copied();
        let reply = match (told, verb.as_str()) {
            (Some(reply), _) => reply,
            (None, "EHLO") => "250-fake.example\r\n250 AUTH PLAIN",
            (None, "AUTH") => "235 2.7.0 Accepted",
            (None, "DATA") => {
                say(&mut client, "354 Go on").await?;
                let mut email = String::new();
                loop {
                    let line = hear(&mut client).await?;
                    if line == "." {
                        break;
                    }
                    email.push_str(&line);
                    email.push('\n');
                }
                lock(&state).taken.push(email);
                "250 2.0.0 Taken"
            }
            (None, _) => "250 2.0.0 OK",
        };
        say(&mut client, reply).await?;
    }
}

/// Sends `reply`, if the client is still there.
async fn say(client: &mut BufReader<TcpStream>, reply: &str) -> Option<()> {
    let line = format!("{reply}\r\n");
    client.get_mut().write_all(line.as_bytes()).await.ok()
}

/// The next line that the client sends, without its end.
async fn hear(client: &mut BufReader<TcpStream>) -> Option<String> {
    let mut line = String::new();
    let read = client.read_line(&mut line).await.ok()?;
    (read > 0).then(|| line.trim_end_matches(['\r', '\n']).to_owned())
}
