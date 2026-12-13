//! An email provider's API for tests: an HTTP server on 127.0.0.1 that
//! records each request and gives the answer it is told to.

// A fake for tests: a panic here fails the test that called it, as it
// should. clippy.toml allows indexing and `panic!` in tests, but no
// option allows slicing a `str` there (ADR 0063).
#![allow(clippy::string_slice)]

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use reqwest::StatusCode;
use serde_json::Value;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    task::JoinHandle,
};

/// The most of a request that is read before its body.
const MAX_HEAD_BYTES: usize = 64 * 1024;

/// A request the fake received.
#[derive(Debug, Clone)]
pub(crate) struct Request {
    pub method: String,
    pub path: String,
    headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Request {
    /// The value of the header `name`, compared without case.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(header, _)| header.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).expect("a JSON body")
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

struct Answer {
    status: u16,
    /// Headers besides `content-type`, `content-length` and `connection`.
    headers: Vec<(String, String)>,
    body: String,
    /// What follows the first half of the body, if it is not sent whole.
    rest: Option<Rest>,
}

/// What follows the first half of a body that is not sent whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Rest {
    /// The connection is lost.
    Lost,
    /// Nothing: the connection stays open, and nothing more comes.
    Stalled,
}

struct State {
    answer: Answer,
    requests: Vec<Request>,
}

/// An email provider's API on 127.0.0.1. It stops when dropped.
pub(crate) struct FakeApi {
    url: String,
    state: Arc<Mutex<State>>,
    server: JoinHandle<()>,
}

impl FakeApi {
    /// Starts it. It answers 200, with `{}`, until told otherwise.
    pub async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("a free port");
        let url = format!("http://{}", listener.local_addr().expect("a bound address"));
        let state = Arc::new(Mutex::new(State {
            answer: Answer {
                status: 200,
                headers: Vec::new(),
                body: "{}".to_owned(),
                rest: None,
            },
            requests: Vec::new(),
        }));
        let server = tokio::spawn(serve(listener, state.clone()));
        Self { url, state, server }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    /// Answers every request with `status` and `body` from now on.
    pub fn answer(&self, status: u16, body: &str) {
        self.answer_with_headers(status, &[], body);
    }

    /// Answers every request with `status`, `headers` and `body` from now
    /// on.
    pub fn answer_with_headers(&self, status: u16, headers: &[(&str, &str)], body: &str) {
        self.answer_part(status, headers, body, None);
    }

    /// Answers every request with `status` from now on, but loses the
    /// connection partway through the body.
    pub fn answer_cut_short(&self, status: u16) {
        self.answer_part(
            status,
            &[],
            r#"[{"status": "sent", "message": "Queued"}]"#,
            Some(Rest::Lost),
        );
    }

    /// Answers every request with `status` and `headers` from now on, and
    /// with `body` whole, or with its first half and then `rest`.
    pub fn answer_part(
        &self,
        status: u16,
        headers: &[(&str, &str)],
        body: &str,
        rest: Option<Rest>,
    ) {
        self.state().answer = Answer {
            status,
            headers: headers
                .iter()
                .map(|&(name, value)| (name.to_owned(), value.to_owned()))
                .collect(),
            body: body.to_owned(),
            rest,
        };
    }

    /// Answers every request with a redirect to `url` from now on.
    pub fn redirect_to(&self, url: &str) {
        self.answer_with_headers(307, &[("location", url)], "");
    }

    /// The requests received so far, oldest first.
    pub fn requests(&self) -> Vec<Request> {
        self.state().requests.clone()
    }
}

impl Drop for FakeApi {
    fn drop(&mut self) {
        self.server.abort();
    }
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

async fn serve(listener: TcpListener, state: Arc<Mutex<State>>) {
    while let Ok((stream, _)) = listener.accept().await {
        tokio::spawn(answer(stream, state.clone()));
    }
}

/// Reads one request, records it and answers it, then closes the
/// connection, unless the answer stalls.
async fn answer(mut stream: TcpStream, state: Arc<Mutex<State>>) {
    let Some(request) = read_request(&mut stream).await else {
        return;
    };
    let (response, rest) = {
        let mut state = lock(&state);
        state.requests.push(request);
        let Answer {
            status,
            headers,
            body,
            rest,
        } = &state.answer;
        let reason = StatusCode::from_u16(*status)
            .ok()
            .and_then(|status| status.canonical_reason())
            .unwrap_or("Unknown");
        let headers: String = headers
            .iter()
            .map(|(name, value)| format!("{name}: {value}\r\n"))
            .collect();
        let sent = if rest.is_some() {
            &body[..body.len() / 2]
        } else {
            body
        };
        let response = format!(
            "HTTP/1.1 {status} {reason}\r\ncontent-type: application/json\r\n\
             content-length: {}\r\n{headers}connection: close\r\n\r\n{sent}",
            body.len()
        );
        (response, *rest)
    };
    // The client may have gone: nothing to do then.
    let _ = stream.write_all(response.as_bytes()).await;
    if rest == Some(Rest::Stalled) {
        // Until the client, out of time, closes the connection.
        let _ = tokio::io::copy(&mut stream, &mut tokio::io::sink()).await;
    }
    let _ = stream.shutdown().await;
}

async fn read_request(stream: &mut TcpStream) -> Option<Request> {
    let mut data = Vec::new();
    let head_end = loop {
        if let Some(end) = find(&data, b"\r\n\r\n") {
            break end;
        }
        if data.len() > MAX_HEAD_BYTES {
            return None;
        }
        read_more(stream, &mut data).await?;
    };
    let head = String::from_utf8_lossy(&data[..head_end]).into_owned();
    let mut lines = head.split("\r\n");
    let mut request_line = lines.next()?.split_whitespace();
    let method = request_line.next()?.to_owned();
    let path = request_line.next()?.to_owned();
    let headers: Vec<(String, String)> = lines
        .filter_map(|line| {
            let (name, value) = line.split_once(':')?;
            Some((name.trim().to_owned(), value.trim().to_owned()))
        })
        .collect();
    let mut request = Request {
        method,
        path,
        headers,
        body: Vec::new(),
    };
    let rest = data.split_off(head_end + 4);
    request.body = if let Some(length) = request.header("content-length") {
        let length = length.parse().ok()?;
        let mut body = rest;
        while body.len() < length {
            read_more(stream, &mut body).await?;
        }
        body.truncate(length);
        body
    } else if request
        .header("transfer-encoding")
        .is_some_and(|coding| coding.eq_ignore_ascii_case("chunked"))
    {
        read_chunked(stream, rest).await?
    } else {
        rest
    };
    Some(request)
}

/// The body of a request sent in chunks, of which `data` is the start.
async fn read_chunked(stream: &mut TcpStream, mut data: Vec<u8>) -> Option<Vec<u8>> {
    let mut body = Vec::new();
    let mut at = 0;
    loop {
        let line_end = loop {
            if let Some(end) = find(&data[at..], b"\r\n") {
                break at + end;
            }
            read_more(stream, &mut data).await?;
        };
        let size = String::from_utf8_lossy(&data[at..line_end]).into_owned();
        let size = usize::from_str_radix(size.split(';').next()?.trim(), 16).ok()?;
        at = line_end + 2;
        if size == 0 {
            return Some(body);
        }
        while data.len() < at + size + 2 {
            read_more(stream, &mut data).await?;
        }
        body.extend_from_slice(&data[at..at + size]);
        at += size + 2;
    }
}

async fn read_more(stream: &mut TcpStream, data: &mut Vec<u8>) -> Option<()> {
    let mut chunk = [0; 4096];
    let read = stream.read(&mut chunk).await.ok()?;
    if read == 0 {
        return None;
    }
    data.extend_from_slice(&chunk[..read]);
    Some(())
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}
