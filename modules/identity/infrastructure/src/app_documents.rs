//! [`HttpAppDocuments`]: the documents in which apps say who they are (OAuth
//! Client ID Metadata Documents), read from the apps' own addresses.
//!
//! An app's address is written by whoever sends a person to the page that
//! connects it, so it may be anyone's, and lead anywhere. This server asks
//! only for what the whole internet can: over HTTPS, and from addresses that
//! are public ([`is_public`]), which it checks as it connects, once the name
//! has been resolved, so that no name can lead it into a network of its own.
//! It follows no redirect, for the same reason.

use std::{
    collections::HashMap,
    net::{SocketAddr, ToSocketAddrs},
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use async_trait::async_trait;
use identity_domain::{
    AppAddress, AppDocument, AppDocumentFields, AppDocuments, IdentityError, is_public,
};
use kernel::AppError;
use reqwest::{
    Url,
    dns::{Addrs, Name, Resolve, Resolving},
    header, redirect,
};
use serde::{Deserialize, de::IgnoredAny};
use tokio::{sync::Semaphore, time::Instant};

/// Longer documents are refused: the longest that the standard has a server
/// read.
const MAX_DOCUMENT_BYTES: usize = 5 * 1024;
/// How long a read may take, the wait for its turn included: someone looks
/// at a page meanwhile, and wonders who is asking.
const READ_WITHIN: Duration = Duration::from_secs(5);
/// How long a document that was read is used again: a person reads the page
/// and types a password between the two times that it is needed. An app that
/// changes its document waits this long at most.
const FRESH_FOR: Duration = Duration::from_secs(5 * 60);
/// How many documents are kept at once.
const MAX_KEPT: usize = 256;
/// How many documents may be read at once.
const MAX_READS: usize = 32;
/// How many names may be looked up at once. A lookup cannot be given up on:
/// it holds a thread until the system's resolver answers. So there are more
/// of them than reads, or a few names that nobody answers for would keep
/// every other app from being looked up; and far fewer than tokio has
/// threads for all that blocks, 512.
const MAX_LOOKUPS: usize = 2 * MAX_READS;

/// Said of whatever could not be fetched, and never why: a caller must not
/// learn which names this server's own resolver knows.
const UNREACHABLE: IdentityError = IdentityError::UnreadableApp(
    "it could not be fetched. This server reads it over HTTPS, from a public address, within a \
     few seconds, and follows no redirect",
);

/// Says why in the log, for whoever runs the server, and only when asked
/// for: whoever opens the page chooses what this server fetches.
fn unreachable(error: &dyn std::fmt::Debug) -> IdentityError {
    tracing::debug!(?error, "an app's document could not be fetched");
    UNREACHABLE
}

/// Whether a document that was read then may be used again.
fn is_fresh(read: Instant) -> bool {
    read.elapsed() < FRESH_FOR
}

/// [`AppDocuments`], over HTTPS.
pub struct HttpAppDocuments {
    http: reqwest::Client,
    reads: Semaphore,
    /// The documents read lately, by their address, and when.
    kept: Mutex<HashMap<AppAddress, (Instant, AppDocument)>>,
    read_within: Duration,
    /// For tests, whose apps are on this machine: where the app of an
    /// address really is.
    #[cfg(test)]
    really_at: Option<SocketAddr>,
}

impl HttpAppDocuments {
    /// Fails only when the system's certificates, or its randomness, cannot
    /// be read.
    pub fn new() -> Result<Self, reqwest::Error> {
        Ok(Self {
            http: client(true)?,
            reads: Semaphore::new(MAX_READS),
            kept: Mutex::default(),
            read_within: READ_WITHIN,
            #[cfg(test)]
            really_at: None,
        })
    }

    /// The document of `address`, if it was read lately.
    fn kept(&self, address: &AppAddress) -> Option<AppDocument> {
        let kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        let (read, document) = kept.get(address)?;
        is_fresh(*read).then(|| document.clone())
    }

    fn keep(&self, address: &AppAddress, document: &AppDocument) {
        let mut kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        if kept.len() >= MAX_KEPT {
            kept.retain(|_, (read, _)| is_fresh(*read));
        }
        // Full of fresh ones: whoever opens that many pages is no person,
        // and this one is read again when it is needed.
        if kept.len() < MAX_KEPT || kept.contains_key(address) {
            kept.insert(address.clone(), (Instant::now(), document.clone()));
        }
    }

    /// Where the document is. `None` if the client reads another address in
    /// it than the domain did, which no address is known to have it do.
    fn url_of(&self, address: &AppAddress) -> Option<Url> {
        let url = read_as_written(address.as_str())?;
        #[cfg(test)]
        if let Some(at) = self.really_at {
            return Url::parse(&format!("http://{at}{}", url.path())).ok();
        }
        Some(url)
    }

    async fn fetch(&self, address: &AppAddress) -> Result<AppDocument, IdentityError> {
        let url = self.url_of(address).ok_or(UNREACHABLE)?;
        let _turn = self.reads.acquire().await.map_err(|_| UNREACHABLE)?;
        let mut response = self
            .http
            .get(url)
            .header(header::ACCEPT, "application/json")
            .send()
            .await
            .map_err(|err| unreachable(&err))?;
        if response.status() != reqwest::StatusCode::OK {
            return Err(IdentityError::UnreadableApp(
                "the server there does not answer with it (HTTP 200)",
            ));
        }
        // Whoever may put files on the host, such as pictures and notes, can
        // rarely choose this for them.
        if !response
            .headers()
            .get(header::CONTENT_TYPE)
            .is_some_and(is_json)
        {
            return Err(IdentityError::UnreadableApp(
                "the server there does not call it JSON (`content-type: application/json`)",
            ));
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|err| unreachable(&err))? {
            if body.len() + chunk.len() > MAX_DOCUMENT_BYTES {
                return Err(IdentityError::UnreadableApp("it is longer than 5 KB"));
            }
            body.extend_from_slice(&chunk);
        }
        let document: Document = serde_json::from_slice(&body).map_err(|_| {
            IdentityError::UnreadableApp("it is not the JSON of a client metadata document")
        })?;
        AppDocument::new(address, document.into())
    }
}

#[async_trait]
impl AppDocuments for HttpAppDocuments {
    async fn read(&self, address: &AppAddress) -> Result<AppDocument, AppError> {
        if let Some(document) = self.kept(address) {
            return Ok(document);
        }
        let document = tokio::time::timeout(self.read_within, self.fetch(address))
            .await
            .map_err(|err| unreachable(&err))??;
        self.keep(address, &document);
        Ok(document)
    }
}

/// The address as the client reads it, if that is how it is written, and on
/// a host with a name.
fn read_as_written(address: &str) -> Option<Url> {
    Url::parse(address)
        .ok()
        .filter(|url| url.as_str() == address && url.domain().is_some())
}

/// The client that reads them: over HTTPS alone, from public addresses
/// alone, following no redirect. Straight there, whatever proxy the
/// environment names: one would resolve the name itself, and might reach what
/// this server must not. Only a test, whose apps have no certificate, says
/// not to take `https_only`.
fn client(https_only: bool) -> Result<reqwest::Client, reqwest::Error> {
    reqwest::Client::builder()
        .user_agent(concat!(
            env!("CARGO_PKG_NAME"),
            "/",
            env!("CARGO_PKG_VERSION")
        ))
        .https_only(https_only)
        .no_proxy()
        .redirect(redirect::Policy::none())
        .dns_resolver(PublicAddresses::default())
        // Each read resolves the name again, and checks where it leads.
        .pool_max_idle_per_host(0)
        .build()
}

/// Whether the server calls its answer JSON: `application/json`, or a type
/// made of it, `application/client-metadata+json`, with parameters or not.
fn is_json(content_type: &header::HeaderValue) -> bool {
    content_type
        .to_str()
        .ok()
        .and_then(|value| value.split(';').next())
        .map(|essence| essence.trim().to_ascii_lowercase())
        .and_then(|essence| essence.strip_prefix("application/").map(str::to_owned))
        .is_some_and(|subtype| subtype == "json" || subtype.ends_with("+json"))
}

/// The system's resolver, which gives only the public addresses of a name,
/// and fails for a name that has none.
struct PublicAddresses {
    lookups: Arc<Semaphore>,
}

impl Default for PublicAddresses {
    fn default() -> Self {
        Self {
            lookups: Arc::new(Semaphore::new(MAX_LOOKUPS)),
        }
    }
}

impl Resolve for PublicAddresses {
    fn resolve(&self, name: Name) -> Resolving {
        let lookups = self.lookups.clone();
        Box::pin(async move {
            let turn = lookups.acquire_owned().await?;
            let found = tokio::task::spawn_blocking(move || {
                // Until the lookup ends, though its caller may give up on it.
                let _turn = turn;
                (name.as_str(), 0)
                    .to_socket_addrs()
                    .map(Iterator::collect::<Vec<_>>)
            })
            .await??;
            let public: Vec<SocketAddr> = found
                .into_iter()
                .filter(|address| is_public(address.ip()))
                .collect();
            if public.is_empty() {
                return Err("the name has no public address".into());
            }
            Ok(Box::new(public.into_iter()) as Addrs)
        })
    }
}

/// The fields that matter here, of those that RFC 7591 and OpenID Connect
/// have for a client.
#[derive(Deserialize)]
struct Document {
    client_id: String,
    #[serde(default)]
    client_name: Option<String>,
    #[serde(default)]
    redirect_uris: Vec<String>,
    #[serde(default)]
    token_endpoint_auth_method: Option<String>,
    #[serde(default)]
    token_endpoint_auth_methods_supported: Option<Vec<String>>,
    #[serde(default)]
    client_secret: Option<IgnoredAny>,
}

impl From<Document> for AppDocumentFields {
    fn from(document: Document) -> Self {
        Self {
            client_id: document.client_id,
            client_name: document.client_name,
            redirect_uris: document.redirect_uris,
            auth_methods: document.token_endpoint_auth_methods_supported.or_else(|| {
                document
                    .token_endpoint_auth_method
                    .map(|method| vec![method])
            }),
            publishes_a_secret: document.client_secret.is_some(),
        }
    }
}

/// [`AppDocuments`] that hold what was put there: for tests, whose apps have
/// no address on the internet, and for a server that lets no app in, which
/// asks for none.
#[derive(Clone, Default)]
pub struct InMemoryAppDocuments(Arc<Mutex<HashMap<String, AppDocumentFields>>>);

impl InMemoryAppDocuments {
    /// Has the document at `address` say `fields`.
    pub fn publish(&self, address: &str, fields: AppDocumentFields) {
        let mut documents = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        documents.insert(address.to_owned(), fields);
    }
}

#[async_trait]
impl AppDocuments for InMemoryAppDocuments {
    async fn read(&self, address: &AppAddress) -> Result<AppDocument, AppError> {
        let documents = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let fields = documents
            .get(address.as_str())
            .cloned()
            .ok_or(UNREACHABLE)?;
        Ok(AppDocument::new(address, fields)?)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
        task::JoinHandle,
    };

    use super::*;

    const ADDRESS: &str = "https://claude.ai/oauth/claude-code-client-metadata";

    /// Claude Code's, as it was on 2026-12-26.
    const DOCUMENT: &str = r#"{"client_id":"https://claude.ai/oauth/claude-code-client-metadata","client_name":"Claude Code","client_uri":"https://claude.ai","redirect_uris":["http://localhost/callback","http://127.0.0.1/callback"],"grant_types":["authorization_code","refresh_token"],"response_types":["code"],"application_type":"native","token_endpoint_auth_method":"none"}"#;

    /// The longest that is read, in bytes: 5 KB, as the standard has it, and
    /// as the guide says.
    const LONGEST: usize = 5_120;

    /// An app's server on this machine, which answers every request with
    /// what `answer` gives for its path, whole. It stops when dropped.
    struct Site {
        at: SocketAddr,
        requests: Arc<AtomicUsize>,
        server: JoinHandle<()>,
    }

    impl Site {
        async fn start(answer: impl Fn(&str) -> String + Send + 'static) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let at = listener.local_addr().unwrap();
            let requests = Arc::new(AtomicUsize::new(0));
            let served = requests.clone();
            let server = tokio::spawn(async move {
                while let Ok((mut stream, _)) = listener.accept().await {
                    served.fetch_add(1, Ordering::SeqCst);
                    let mut request = [0; 4096];
                    let read = stream.read(&mut request).await.unwrap_or(0);
                    let request = String::from_utf8_lossy(&request[..read]).into_owned();
                    let path = request.split(' ').nth(1).unwrap_or("/");
                    let _ = stream.write_all(answer(path).as_bytes()).await;
                    let _ = stream.shutdown().await;
                }
            });
            Self {
                at,
                requests,
                server,
            }
        }

        /// One that answers with a document.
        async fn of(document: &str) -> Self {
            let answer = ok("application/json", document);
            Self::start(move |_| answer.clone()).await
        }

        fn requests(&self) -> usize {
            self.requests.load(Ordering::SeqCst)
        }

        /// A reader that finds every app here, over HTTP.
        fn documents(&self) -> HttpAppDocuments {
            HttpAppDocuments {
                http: client(false).unwrap(),
                read_within: Duration::from_secs(30),
                really_at: Some(self.at),
                ..HttpAppDocuments::new().unwrap()
            }
        }
    }

    impl Drop for Site {
        fn drop(&mut self) {
            self.server.abort();
        }
    }

    fn ok(content_type: &str, body: &str) -> String {
        format!(
            "HTTP/1.1 200 OK\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\n\
             connection: close\r\n\r\n{body}",
            body.len()
        )
    }

    fn address() -> AppAddress {
        AppAddress::parse(ADDRESS).unwrap()
    }

    /// Why the document at [`ADDRESS`] is no use.
    async fn refused(documents: &HttpAppDocuments) -> String {
        let err = documents.read(&address()).await.unwrap_err();
        assert_eq!(err.code(), "identity.unreadable_app");
        err.message().to_owned()
    }

    #[tokio::test]
    async fn reads_what_a_real_app_says_of_itself() {
        let site = Site::of(DOCUMENT).await;

        let document = site.documents().read(&address()).await.unwrap();

        assert_eq!(document.name().unwrap().as_str(), "Claude Code");
        assert_eq!(
            document.return_addresses(),
            ["http://localhost/callback", "http://127.0.0.1/callback"]
        );
    }

    #[tokio::test]
    async fn a_document_is_read_again_only_once_it_is_old() {
        let site = Site::of(DOCUMENT).await;
        let documents = site.documents();

        for _ in 0..3 {
            documents.read(&address()).await.unwrap();
        }
        assert_eq!(site.requests(), 1);

        {
            let mut kept = documents.kept.lock().unwrap();
            let (read, _) = kept.get_mut(&address()).unwrap();
            *read = Instant::now().checked_sub(FRESH_FOR).unwrap();
        }
        documents.read(&address()).await.unwrap();
        assert_eq!(site.requests(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn a_document_is_old_after_five_minutes() {
        let documents = HttpAppDocuments::new().unwrap();
        let document: Document = serde_json::from_str(DOCUMENT).unwrap();
        let document = AppDocument::new(&address(), document.into()).unwrap();
        documents.keep(&address(), &document);

        tokio::time::advance(Duration::from_millis(299_999)).await;
        assert!(documents.kept(&address()).is_some());
        tokio::time::advance(Duration::from_millis(1)).await;
        assert!(documents.kept(&address()).is_none());
    }

    #[tokio::test]
    async fn only_so_many_documents_are_kept() {
        let site = Site::start(|path| {
            let document = DOCUMENT.replace("/oauth/claude-code-client-metadata", path);
            ok("application/json", &document)
        })
        .await;
        let documents = site.documents();
        let read = async |n: usize| {
            let address = AppAddress::parse(&format!("https://claude.ai/{n}")).unwrap();
            documents.read(&address).await.unwrap();
        };
        let kept = || documents.kept.lock().unwrap().len();

        for n in 0..MAX_KEPT + 2 {
            read(n).await;
        }
        assert_eq!(kept(), MAX_KEPT);
        let past = Instant::now().checked_sub(FRESH_FOR).unwrap();
        for (read, _) in documents.kept.lock().unwrap().values_mut() {
            *read = past;
        }
        read(MAX_KEPT).await;
        assert_eq!(kept(), 1, "the old ones made way");
    }

    #[tokio::test]
    async fn an_answer_that_is_no_document_is_refused_and_not_kept() {
        let longest = format!("{DOCUMENT}{}", " ".repeat(LONGEST - DOCUMENT.len()));
        let too_long = format!("{longest} ");
        let in_chunks = |body: &str| {
            format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\n\
                 transfer-encoding: chunked\r\nconnection: close\r\n\r\n{:x}\r\n{body}\r\n0\r\n\r\n",
                body.len()
            )
        };
        let not_found = "HTTP/1.1 404 Not Found\r\ncontent-type: application/json\r\n\
             content-length: 2\r\nconnection: close\r\n\r\n{}"
            .to_owned();
        for (answer, why) in [
            (not_found, "HTTP 200"),
            (ok("text/html", DOCUMENT), "content-type"),
            (ok("text/json", DOCUMENT), "content-type"),
            (ok("image/svg+xml", DOCUMENT), "content-type"),
            (ok("application/json", &too_long), "longer than 5 KB"),
            (in_chunks(&too_long), "longer than 5 KB"),
            (ok("application/json", "not JSON"), "not the JSON"),
            (ok("application/json", "[]"), "not the JSON"),
            (ok("application/json", "{}"), "not the JSON"),
            (
                ok(
                    "application/json",
                    &DOCUMENT.replace("claude.ai/oauth", "evil.example"),
                ),
                "another app's",
            ),
            (
                ok(
                    "application/json",
                    &DOCUMENT.replace("\"none\"", "\"private_key_jwt\""),
                ),
                "`none`",
            ),
            (
                ok(
                    "application/json",
                    &DOCUMENT.replace("client_uri", "client_secret"),
                ),
                "client_secret",
            ),
        ] {
            let site = Site::start(move |_| answer.clone()).await;
            let documents = site.documents();
            for requests in 1..=2 {
                let said = refused(&documents).await;
                assert!(said.contains(why), "{said}");
                assert_eq!(site.requests(), requests, "it asks again: {why}");
            }
        }
        for answer in [
            ok("application/json", &longest),
            in_chunks(&longest),
            ok("Application/JSON; charset=utf-8", DOCUMENT),
            ok("application/client-metadata+json", DOCUMENT),
        ] {
            let site = Site::start(move |_| answer.clone()).await;
            assert!(site.documents().read(&address()).await.is_ok());
        }
    }

    #[tokio::test]
    async fn a_document_says_how_it_signs_in_in_one_field_or_in_a_list() {
        let documents = [
            // As ChatGPT's documentation says: the list goes first.
            (
                r#""token_endpoint_auth_method":"private_key_jwt","token_endpoint_auth_methods_supported":["none","private_key_jwt"]"#,
                true,
            ),
            (
                r#""token_endpoint_auth_method":"none","token_endpoint_auth_methods_supported":["private_key_jwt"]"#,
                false,
            ),
            (r#""token_endpoint_auth_methods_supported":[]"#, false),
            (r#""client_secret":null"#, true),
        ];
        for (fields, taken) in documents {
            let document = DOCUMENT.replace(r#""token_endpoint_auth_method":"none""#, fields);
            let site = Site::of(&document).await;
            let read = site.documents().read(&address()).await;
            assert_eq!(read.is_ok(), taken, "{fields}");
        }
    }

    #[test]
    fn an_address_that_the_client_reads_in_another_way_is_not_asked() {
        assert!(read_as_written(ADDRESS).is_some());
        for address in [
            "https://claude.ai/oauth/../app",
            "https://CLAUDE.ai/app",
            "https://127.0.0.1/app",
            "https://[::1]/app",
            "no address",
        ] {
            assert_eq!(read_as_written(address), None, "{address}");
        }
    }

    #[tokio::test]
    async fn no_redirect_is_followed() {
        let elsewhere = Site::of(DOCUMENT).await;
        let location = format!("http://{}/", elsewhere.at);
        let site = Site::start(move |_| {
            format!(
                "HTTP/1.1 302 Found\r\nlocation: {location}\r\ncontent-length: 0\r\n\
                 connection: close\r\n\r\n"
            )
        })
        .await;

        assert!(refused(&site.documents()).await.contains("HTTP 200"));

        assert_eq!(site.requests(), 1);
        assert_eq!(elsewhere.requests(), 0);
    }

    #[tokio::test]
    async fn a_server_that_does_not_answer_in_time_is_given_up_on() {
        // It takes the connection, and says nothing.
        let silent = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let documents = HttpAppDocuments {
            read_within: Duration::from_millis(50),
            really_at: Some(silent.local_addr().unwrap()),
            ..Site::of(DOCUMENT).await.documents()
        };

        assert!(refused(&documents).await.contains("could not be fetched"));

        // As it is while others take every turn.
        let site = Site::of(DOCUMENT).await;
        let documents = HttpAppDocuments {
            read_within: Duration::from_millis(50),
            reads: Semaphore::new(0),
            ..site.documents()
        };
        assert!(refused(&documents).await.contains("could not be fetched"));
        assert_eq!(site.requests(), 0);
    }

    /// The client that production uses connects to nothing on this machine,
    /// though the name leads here.
    #[tokio::test]
    async fn a_name_that_leads_into_the_servers_own_network_is_never_asked() {
        let site = Site::of(DOCUMENT).await;
        let port = site.at.port();

        let client = client(true).unwrap();
        let there = client.get(format!("https://localhost:{port}/"));
        let refused = there.send().await.unwrap_err();

        assert!(refused.is_connect(), "{refused:?}");
        assert!(
            format!("{refused:?}").contains("the name has no public address"),
            "{refused:?}"
        );
        let plain = client.get(format!("http://127.0.0.1:{port}/"));
        assert!(plain.send().await.is_err(), "nor is anything without TLS");
        assert_eq!(site.requests(), 0);
    }

    #[tokio::test]
    async fn documents_in_memory_are_checked_as_those_on_the_internet_are() {
        let documents = InMemoryAppDocuments::default();
        let publish = |address| {
            let document: Document = serde_json::from_str(DOCUMENT).unwrap();
            documents.publish(address, document.into());
        };
        let read = async |address| {
            let address = AppAddress::parse(address).unwrap();
            let read = documents.read(&address).await;
            read.map_err(|err| err.message().to_owned())
        };

        let nowhere = read(ADDRESS).await.unwrap_err();
        assert!(nowhere.contains("could not be fetched"), "{nowhere}");
        publish(ADDRESS);
        assert!(read(ADDRESS).await.is_ok());
        publish("https://evil.example/app");
        let copied = read("https://evil.example/app").await.unwrap_err();
        assert!(copied.contains("another app's"), "{copied}");
    }

    #[tokio::test]
    async fn a_lookup_keeps_its_turn_until_it_ends() {
        let resolver = PublicAddresses {
            lookups: Arc::new(Semaphore::new(1)),
        };
        let lookups = resolver.lookups.clone();

        let found = resolver.resolve("localhost".parse().unwrap()).await;
        assert!(found.is_err(), "it leads here");
        assert_eq!(lookups.available_permits(), 1, "it has ended");

        let turn = lookups.clone().try_acquire_owned().unwrap();
        let waiting = resolver.resolve("localhost".parse().unwrap());
        let waited = tokio::time::timeout(Duration::from_millis(50), waiting).await;
        assert!(waited.is_err(), "it waits for its turn");
        drop(turn);
    }
}
