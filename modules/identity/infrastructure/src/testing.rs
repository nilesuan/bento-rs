//! An identity provider for tests ([`FakeProvider`]): a discovery document
//! and a key set, served over HTTP on 127.0.0.1, and the tokens it signs.
//! Enabled by the `testing` feature.

// Helpers for tests: a panic here fails the test that called it, as it
// should (ADR 0063).
#![allow(clippy::indexing_slicing, clippy::panic, clippy::string_slice)]

use std::sync::{Arc, Mutex, PoisonError};

use jsonwebtoken::{Algorithm, EncodingKey, Header, jwk::Jwk};
use kernel::Timestamp;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    task::JoinHandle,
};

use crate::OidcSettings;

/// The audience of [`FakeProvider`]'s tokens: the API they are for.
pub const AUDIENCE: &str = "test-api";

/// The header of a PKCS#8 document holding a P-256 private key, which the
/// key's 32 bytes follow.
const P256_PKCS8_HEADER: [u8; 35] = [
    0x30, 0x41, 0x02, 0x01, 0x00, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01,
    0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, 0x04, 0x27, 0x30, 0x25, 0x02, 0x01,
    0x01, 0x04, 0x20,
];

/// A signing key made up for a test (ES256), and its public half.
pub struct TestKey {
    id: String,
    encoding: EncodingKey,
    jwk: Jwk,
}

impl TestKey {
    pub fn new(id: &str) -> Self {
        loop {
            let mut der = P256_PKCS8_HEADER.to_vec();
            let mut secret = [0; 32];
            getrandom::fill(&mut secret).expect("the system has randomness");
            der.extend_from_slice(&secret);
            let encoding = EncodingKey::from_ec_der(&der);
            // A few numbers are not P-256 keys: one in four billion.
            if let Ok(mut jwk) = Jwk::from_encoding_key(&encoding, Algorithm::ES256) {
                jwk.common.key_id = Some(id.to_owned());
                return Self {
                    id: id.to_owned(),
                    encoding,
                    jwk,
                };
            }
        }
    }

    /// The public key, as a key set publishes it.
    pub fn jwk(&self) -> Value {
        serde_json::to_value(&self.jwk).expect("a JWK is JSON")
    }

    /// A token that says `claims`, signed with this key, under its id.
    pub fn sign(&self, claims: &Value) -> String {
        let mut header = Header::new(Algorithm::ES256);
        header.kid = Some(self.id.clone());
        jsonwebtoken::encode(&header, claims, &self.encoding).expect("the key signs")
    }
}

struct State {
    issuer: String,
    /// The keys in the key set, the one that signs last.
    keys: Vec<TestKey>,
    /// Other keys published as they are.
    extra: Vec<Value>,
    jwks_requests: usize,
    discovery: bool,
    up: bool,
    /// Where the key set is, which the discovery document names.
    keys_path: String,
    /// Whether requests for the key set are answered.
    keys_up: bool,
    /// Leaves its own keys out of the key set.
    withdrawn: bool,
}

impl State {
    fn respond(&mut self, path: &str) -> (&'static str, String) {
        if !self.up {
            return ("503 Service Unavailable", "{}".to_owned());
        }
        match path {
            "/.well-known/openid-configuration" if self.discovery => (
                "200 OK",
                json!({
                    "issuer": self.issuer,
                    "jwks_uri": format!("{}{}", self.issuer, self.keys_path),
                    "id_token_signing_alg_values_supported": ["ES256"],
                })
                .to_string(),
            ),
            _ if path == self.keys_path && !self.keys_up => {
                ("503 Service Unavailable", "{}".to_owned())
            }
            _ if path == self.keys_path => {
                self.jwks_requests += 1;
                let mut keys: Vec<Value> = if self.withdrawn {
                    Vec::new()
                } else {
                    self.keys.iter().map(TestKey::jwk).collect()
                };
                keys.extend(self.extra.iter().cloned());
                ("200 OK", json!({ "keys": keys }).to_string())
            }
            _ => ("404 Not Found", "{}".to_owned()),
        }
    }
}

/// An identity provider on 127.0.0.1, for tests: it publishes its discovery
/// document and its keys, and signs tokens for [`AUDIENCE`]. It stops when
/// dropped.
pub struct FakeProvider {
    issuer: String,
    state: Arc<Mutex<State>>,
    server: JoinHandle<()>,
}

impl FakeProvider {
    /// Starts it, with one key.
    pub async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("a free port");
        let issuer = format!("http://{}", listener.local_addr().expect("a bound address"));
        let state = Arc::new(Mutex::new(State {
            issuer: issuer.clone(),
            keys: vec![TestKey::new("key-1")],
            extra: Vec::new(),
            jwks_requests: 0,
            discovery: true,
            up: true,
            keys_path: "/jwks".to_owned(),
            keys_up: true,
            withdrawn: false,
        }));
        let server = tokio::spawn(serve(listener, state.clone()));
        Self {
            issuer,
            state,
            server,
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn issuer(&self) -> &str {
        &self.issuer
    }

    pub fn jwks_url(&self) -> String {
        format!("{}{}", self.issuer, self.state().keys_path)
    }

    /// The settings that trust this provider, for [`AUDIENCE`].
    pub fn settings(&self) -> OidcSettings {
        OidcSettings::new(&self.issuer, AUDIENCE)
    }

    /// What a token for `subject` says: issued now for [`AUDIENCE`], valid
    /// for an hour, for `<subject>@example.com`, a confirmed address, and
    /// Ada Lovelace.
    pub fn claims(&self, subject: &str) -> Value {
        let now = Timestamp::now().timestamp();
        json!({
            "iss": self.issuer,
            "aud": AUDIENCE,
            "sub": subject,
            "email": format!("{subject}@example.com"),
            "email_verified": true,
            "name": "Ada Lovelace",
            "iat": now,
            "exp": now + 3600,
        })
    }

    /// A token for `subject`, with [`claims`](Self::claims).
    pub fn token(&self, subject: &str) -> String {
        self.sign(&self.claims(subject))
    }

    /// A token that says `claims`, signed with the provider's current key.
    pub fn sign(&self, claims: &Value) -> String {
        self.state()
            .keys
            .last()
            .expect("the provider has a key")
            .sign(claims)
    }

    /// The id of the key it signs with.
    pub fn key_id(&self) -> String {
        self.state()
            .keys
            .last()
            .expect("the provider has a key")
            .id
            .clone()
    }

    /// The key it signs with, as its key set publishes it.
    pub fn key_jwk(&self) -> Value {
        self.state()
            .keys
            .last()
            .expect("the provider has a key")
            .jwk()
    }

    /// Publishes a new key and signs with it from now on. The old ones stay
    /// published.
    pub fn rotate_key(&self) {
        let mut state = self.state();
        let id = format!("key-{}", state.keys.len() + 1);
        state.keys.push(TestKey::new(&id));
    }

    /// Publishes only the key it signs with.
    pub fn withdraw_old_keys(&self) {
        let mut state = self.state();
        let current = state.keys.pop().expect("the provider has a key");
        state.keys = vec![current];
        state.extra.clear();
    }

    /// Publishes no key from now on, but one given to
    /// [`publish`](Self::publish) later. It still signs with its key.
    pub fn withdraw_every_key(&self) {
        let mut state = self.state();
        state.withdrawn = true;
        state.extra.clear();
    }

    /// Publishes its own keys again, after
    /// [`withdraw_every_key`](Self::withdraw_every_key).
    pub fn republish_keys(&self) {
        self.state().withdrawn = false;
    }

    /// Publishes another key, given as a JWK.
    pub fn publish(&self, jwk: Value) {
        self.state().extra.push(jwk);
    }

    /// How many times its key set has been fetched.
    pub fn jwks_requests(&self) -> usize {
        self.state().jwks_requests
    }

    /// Answers every request with a 503 from now on.
    pub fn go_down(&self) {
        self.state().up = false;
    }

    /// Answers requests again, after [`go_down`](Self::go_down).
    pub fn come_back(&self) {
        self.state().up = true;
    }

    /// Answers requests for its discovery document with a 404 from now on.
    pub fn go_down_for_discovery(&self) {
        self.state().discovery = false;
    }

    /// Answers requests for its key set with a 503 from now on, and those
    /// for its discovery document as before.
    pub fn go_down_for_keys(&self) {
        self.state().keys_up = false;
    }

    /// Publishes its key set at `path` from now on, where it answers, and
    /// names it in its discovery document. The old path answers 404.
    pub fn move_keys(&self, path: &str) {
        let mut state = self.state();
        state.keys_path = path.to_owned();
        state.keys_up = true;
    }
}

impl Drop for FakeProvider {
    fn drop(&mut self) {
        self.server.abort();
    }
}

async fn serve(listener: TcpListener, state: Arc<Mutex<State>>) {
    while let Ok((stream, _)) = listener.accept().await {
        tokio::spawn(answer(stream, state.clone()));
    }
}

/// Answers one HTTP/1.1 request, then closes the connection.
async fn answer(mut stream: TcpStream, state: Arc<Mutex<State>>) {
    let mut request = Vec::new();
    let mut chunk = [0; 1024];
    while !request.windows(4).any(|window| window == b"\r\n\r\n") && request.len() < 16 * 1024 {
        match stream.read(&mut chunk).await {
            Ok(0) | Err(_) => return,
            Ok(read) => request.extend_from_slice(&chunk[..read]),
        }
    }
    let request = String::from_utf8_lossy(&request);
    let path = request.split_whitespace().nth(1).unwrap_or("/");
    let (status, body) = state
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .respond(path);
    let response = format!(
        "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\
         connection: close\r\n\r\n{body}",
        body.len()
    );
    // The client may have gone: nothing to do then.
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.shutdown().await;
}
