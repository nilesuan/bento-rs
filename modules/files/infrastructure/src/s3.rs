use std::{borrow::Cow, mem, sync::Arc, time::Duration};

use async_trait::async_trait;
use bytes::Bytes;
use files_domain::{BlobKey, BlobStore, Content, Pieces};
use futures_util::{
    FutureExt as _, TryStreamExt as _,
    future::try_join,
    stream::{self, BoxStream},
};
use http_body_util::{BodyExt as _, StreamBody};
use kernel::AppError;
use object_store::{
    Attribute, Attributes, ClientOptions, GetOptions, GetRange, ObjectStore as _,
    ObjectStoreExt as _, PutPayload, RetryConfig,
    aws::{AmazonS3, AmazonS3Builder},
    client::{
        HttpClient, HttpConnector, HttpError, HttpErrorKind, HttpRequest, HttpResponse,
        HttpResponseBody, HttpService, ReqwestConnector,
    },
    multipart::{MultipartStore as _, PartId},
    path::Path,
};
use tokio::{runtime::Handle, time::timeout};
use uuid::Uuid;

/// The largest content that goes to S3 in one request, for which it is in
/// memory as a whole. A larger one goes in parts.
const ONE_REQUEST: u64 = 10 * 1024 * 1024;

/// How large each part is, but for the last: the least that S3 takes. Two of
/// them are in memory at most, so a content of any size takes no more of it
/// than one that goes in one request. S3 takes 10,000 of them, or 48 GiB.
const PART: usize = 5 * 1024 * 1024;

/// How long S3 may leave whoever reads a content without its answer, or
/// without the next bytes of that, before it is asked again. Half of the time
/// that a request has by default, so that there is some left for that.
const SILENCE: Duration = Duration::from_secs(15);

/// For how long after a request for a content object_store asks S3 again, ten
/// times at most, while it is silent, fails or breaks off.
const PATIENCE: Duration = Duration::from_secs(30);

/// Whose object this is: the upload in parts that made it.
const UPLOAD: Attribute = Attribute::Metadata(Cow::Borrowed("upload"));

/// Which bucket the contents go in, and where in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct S3Settings {
    pub bucket: String,
    /// Put in front of every key: with `uploads/`, the content under key
    /// `k` is the object `uploads/k`. May be empty.
    pub prefix: String,
    /// The address of a service other than AWS that speaks the S3 API, such
    /// as S3Mock, MinIO, Garage or Cloudflare R2: `http://localhost:9090`.
    /// Requests then name the bucket in the path. `None` for AWS itself.
    pub endpoint: Option<String>,
}

/// [`BlobStore`] in an S3 bucket, or in a bucket of any service with the
/// same API. Each key is one object.
///
/// A content of more than 10 MiB goes up in parts. S3 keeps the parts of an
/// upload that ended halfway, and charges for them, so the store has it drop
/// them when an upload fails or is given up on. It cannot do that for one
/// that ended with the process, which takes a rule of the bucket's own
/// (`AbortIncompleteMultipartUpload`).
#[derive(Debug)]
pub struct S3BlobStore {
    store: AmazonS3,
    /// The same bucket, for reading contents, which takes as long as the
    /// reader does.
    reads: AmazonS3,
    prefix: Path,
}

impl S3BlobStore {
    /// Credentials and the region come from the standard AWS environment
    /// variables (`AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`,
    /// `AWS_SESSION_TOKEN`, `AWS_REGION`, ...), or else from the instance,
    /// container or pod role, as with the AWS SDKs.
    pub fn from_env(settings: &S3Settings) -> Result<Self, AppError> {
        Self::with_builder(AmazonS3Builder::from_env(), settings)
    }

    /// With the credentials and options already set on `builder`. Its limit
    /// on the time of a request, 30 seconds unless it is changed, what it says
    /// of trying again, and its HTTP client are for every request but a read:
    /// they would cut off whoever downloads a file slowly.
    pub fn with_builder(builder: AmazonS3Builder, settings: &S3Settings) -> Result<Self, AppError> {
        Self::with_patience(PATIENCE, builder, settings)
    }

    fn with_patience(
        patience: Duration,
        builder: AmazonS3Builder,
        settings: &S3Settings,
    ) -> Result<Self, AppError> {
        let mut builder = builder.with_bucket_name(&settings.bucket);
        if let Some(endpoint) = &settings.endpoint {
            builder = builder
                .with_endpoint(endpoint)
                .with_allow_http(endpoint.starts_with("http://"));
        }
        let store = builder.clone().build().map_err(AppError::internal)?;
        let reads = builder
            .with_credentials(Arc::clone(store.credentials()))
            .with_http_connector(Patient)
            .with_retry(RetryConfig {
                retry_timeout: patience,
                ..RetryConfig::default()
            });
        Ok(Self {
            store,
            reads: reads.build().map_err(AppError::internal)?,
            prefix: Path::parse(&settings.prefix).map_err(AppError::internal)?,
        })
    }

    fn path(&self, key: &BlobKey) -> Path {
        self.prefix.clone().join(key.as_str())
    }

    /// Sends each part while the next one fills.
    async fn put_in_parts(&self, path: Path, content: Content) -> Result<(), AppError> {
        let mut parts = Parts {
            content,
            rest: Bytes::new(),
        };
        let mut part = parts.next().await?;
        let mut upload = Upload::begin(self.store.clone(), path).await?;
        while !part.is_empty() {
            ((), part) = try_join(upload.send(part), parts.next()).await?;
        }
        upload.complete().await
    }
}

#[async_trait]
impl BlobStore for S3BlobStore {
    async fn put(&self, key: &BlobKey, content: Content) -> Result<(), AppError> {
        let path = self.path(key);
        if content.size() > ONE_REQUEST {
            return self.put_in_parts(path, content).await;
        }
        let content = PutPayload::from(content.collect().await?);
        self.store
            .put(&path, content)
            .await
            .map_err(AppError::internal)?;
        Ok(())
    }

    async fn get(&self, key: &BlobKey) -> Result<Option<Content>, AppError> {
        let path = self.path(key);
        match self.reads.get(&path).await {
            Ok(object) => {
                let size = object.meta.size;
                let object = FromS3 {
                    store: self.reads.clone(),
                    path,
                    etag: object.meta.e_tag.clone(),
                    answer: object.into_stream(),
                    read: 0,
                };
                Ok(Some(Content::new(size, object)))
            }
            Err(object_store::Error::NotFound { .. }) => Ok(None),
            Err(err) => Err(AppError::internal(err)),
        }
    }

    async fn delete(&self, key: &BlobKey) -> Result<(), AppError> {
        match self.store.delete(&self.path(key)).await {
            Ok(()) | Err(object_store::Error::NotFound { .. }) => Ok(()),
            Err(err) => Err(AppError::internal(err)),
        }
    }
}

/// An object as it arrives. When an answer breaks off, object_store asks for
/// the rest, but ten times at most, and only within [`PATIENCE`]. Once it has
/// given up, S3 is asked anew, one time while somebody waits for a piece. So
/// whoever reads may take as long as they like.
struct FromS3 {
    store: AmazonS3,
    path: Path,
    /// Which content the read began with. Another may take its place.
    etag: Option<String>,
    answer: BoxStream<'static, object_store::Result<Bytes>>,
    /// How many bytes have come.
    read: u64,
}

impl FromS3 {
    async fn ask_for_the_rest(&mut self) -> Result<(), AppError> {
        let rest = GetOptions {
            range: Some(GetRange::Offset(self.read)),
            ..GetOptions::default()
        };
        let rest = self.store.get_opts(&self.path, rest).await;
        let rest = rest.map_err(AppError::internal)?;
        if rest.meta.e_tag != self.etag {
            return Err(AppError::internal("another content has taken its place"));
        }
        self.answer = rest.into_stream();
        Ok(())
    }
}

#[async_trait]
impl Pieces for FromS3 {
    async fn next(&mut self) -> Result<Option<Bytes>, AppError> {
        let mut piece = self.answer.try_next().await;
        if piece.is_err() && self.etag.is_some() {
            self.ask_for_the_rest().await?;
            piece = self.answer.try_next().await;
        }
        let piece = piece.map_err(AppError::internal)?;
        self.read += piece.as_ref().map_or(0, |piece| piece.len() as u64);
        Ok(piece)
    }
}

/// Makes the HTTP client that contents are read with. An answer of any length
/// takes as long as its reader does, so what it limits is each wait for S3
/// ([`SILENCE`]), and not the pauses between them, as the client's own
/// `read_timeout` would. object_store then asks again.
#[derive(Debug)]
struct Patient;

impl HttpConnector for Patient {
    fn connect(&self, options: &ClientOptions) -> object_store::Result<HttpClient> {
        let options = options.clone();
        let options = options.with_timeout_disabled().with_read_timeout_disabled();
        let client = ReqwestConnector::default().connect(&options)?;
        Ok(HttpClient::new(PatientClient(client)))
    }
}

#[derive(Debug)]
struct PatientClient(HttpClient);

#[async_trait]
impl HttpService for PatientClient {
    async fn call(&self, request: HttpRequest) -> Result<HttpResponse, HttpError> {
        let answer = unless_silent(self.0.execute(request)).await?;
        Ok(answer.map(|body| {
            let frames = stream::try_unfold(body, |mut body| async {
                let frame = unless_silent(body.frame().map(Option::transpose)).await?;
                Ok(frame.map(|frame| (frame, body)))
            });
            HttpResponseBody::new(StreamBody::new(frames))
        }))
    }
}

/// What S3 says, if it does so before [`SILENCE`] is over.
async fn unless_silent<T>(
    answer: impl Future<Output = Result<T, HttpError>>,
) -> Result<T, HttpError> {
    timeout(SILENCE, answer)
        .await
        .unwrap_or_else(|silent| Err(HttpError::new(HttpErrorKind::Timeout, silent)))
}

/// A content, cut into parts of [`PART`] bytes, each in a buffer of its own.
struct Parts {
    content: Content,
    /// What the last part had no room for.
    rest: Bytes,
}

impl Parts {
    /// The next part. The last one may be smaller than the others, and an
    /// empty one says that there are no more.
    async fn next(&mut self) -> Result<Vec<u8>, AppError> {
        let mut part = Vec::with_capacity(PART);
        while part.len() < PART {
            if self.rest.is_empty() {
                let Some(piece) = self.content.next().await? else {
                    break;
                };
                self.rest = piece;
            }
            let fits = self.rest.len().min(PART - part.len());
            part.extend_from_slice(&self.rest.split_to(fits));
        }
        Ok(part)
    }
}

/// An upload in parts. Unless it is completed, S3 is told to drop them.
struct Upload {
    store: AmazonS3,
    path: Path,
    /// What S3 calls it.
    id: String,
    /// What the object that it makes says of itself, as [`UPLOAD`].
    mark: String,
    /// The parts that S3 has.
    sent: Vec<PartId>,
    completed: bool,
}

impl Upload {
    async fn begin(store: AmazonS3, path: Path) -> Result<Self, AppError> {
        let mark = Uuid::now_v7().to_string();
        let marked = Attributes::from_iter([(UPLOAD, mark.clone())]);
        let id = store.create_multipart_opts(&path, marked.into()).await;
        Ok(Self {
            id: id.map_err(AppError::internal)?,
            mark,
            store,
            path,
            sent: Vec::new(),
            completed: false,
        })
    }

    /// Sends the next part.
    async fn send(&mut self, part: Vec<u8>) -> Result<(), AppError> {
        let number = self.sent.len();
        let part = self
            .store
            .put_part(&self.path, &self.id, number, part.into())
            .await;
        self.sent.push(part.map_err(AppError::internal)?);
        Ok(())
    }

    /// Makes the object of its parts.
    async fn complete(mut self) -> Result<(), AppError> {
        let parts = mem::take(&mut self.sent);
        let completed = self
            .store
            .complete_multipart(&self.path, &self.id, parts)
            .await;
        // S3 may have done it, although its answer was lost. It forgets the
        // upload then, and says so to whoever asks again.
        if let Err(err) = completed
            && !self.has_made_its_object().await
        {
            return Err(AppError::internal(err));
        }
        self.completed = true;
        Ok(())
    }

    /// Whether what S3 has under the path came from this upload.
    async fn has_made_its_object(&self) -> bool {
        let head = GetOptions {
            head: true,
            ..GetOptions::default()
        };
        let object = self.store.get_opts(&self.path, head).await;
        object.is_ok_and(|object| {
            let mark = object.attributes.get(&UPLOAD);
            mark.is_some_and(|mark| mark.as_ref() == self.mark)
        })
    }
}

/// The upload failed, or whoever waited for it has left: a drop is all that
/// both have in common, so a task of its own tells S3.
impl Drop for Upload {
    fn drop(&mut self) {
        // There is no runtime once the process has begun to end.
        let (false, Ok(runtime)) = (self.completed, Handle::try_current()) else {
            return;
        };
        let (store, path, id) = (
            self.store.clone(),
            self.path.clone(),
            mem::take(&mut self.id),
        );
        runtime.spawn(async move {
            match store.abort_multipart(&path, &id).await {
                Ok(()) | Err(object_store::Error::NotFound { .. }) => {}
                Err(error) => tracing::warn!(
                    key = path.filename(),
                    ?error,
                    "could not remove the parts of an upload that ended halfway; \
                     they may be left in the bucket"
                ),
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Mutex,
        atomic::{AtomicU64, Ordering::SeqCst},
    };

    use kernel::ErrorKind;
    use tokio::{
        io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
        net::{TcpListener, TcpStream},
        select,
        sync::{Semaphore, mpsc},
        time::{self, Instant, timeout},
    };

    use super::*;

    const MIB: u64 = 1024 * 1024;

    /// The store of the bucket `test-bucket` of the S3 at `endpoint`, and a
    /// key.
    fn store_at(endpoint: String) -> (S3BlobStore, BlobKey) {
        store_with_patience(PATIENCE, endpoint)
    }

    fn store_with_patience(patience: Duration, endpoint: String) -> (S3BlobStore, BlobKey) {
        let store = S3BlobStore::with_patience(
            patience,
            AmazonS3Builder::new()
                .with_region("us-east-1")
                .with_skip_signature(true)
                // As with `AWS_READ_TIMEOUT`.
                .with_client_options(ClientOptions::new().with_read_timeout(SILENCE)),
            &S3Settings {
                bucket: "test-bucket".to_owned(),
                prefix: "uploads".to_owned(),
                endpoint: Some(endpoint),
            },
        );
        (store.unwrap(), BlobKey::parse("report.txt").unwrap())
    }

    /// The first answer to a read: half of the object, whose other 5 bytes
    /// object_store asks for again if the connection drops here.
    const HALF: &str = "HTTP/1.1 200 OK\r\n\
        content-length: 10\r\n\
        etag: \"v1\"\r\n\
        last-modified: Tue, 22 Dec 2026 00:00:00 GMT\r\n\
        \r\n\
        hello";

    /// An answer to that second request whose body ends, cleanly, after
    /// `body`, whatever its range says.
    fn rest_of_the_object(body: &str) -> String {
        format!(
            "HTTP/1.1 206 Partial Content\r\n\
            content-range: bytes 5-9/10\r\n\
            etag: \"v1\"\r\n\
            last-modified: Tue, 22 Dec 2026 00:00:00 GMT\r\n\
            transfer-encoding: chunked\r\n\
            \r\n\
            {:x}\r\n{body}\r\n0\r\n\r\n",
            body.len()
        )
    }

    /// An S3 on 127.0.0.1 whose answers a test writes itself, and its store.
    async fn s3_by_hand() -> (TcpListener, S3BlobStore, BlobKey) {
        s3_with_patience(PATIENCE).await
    }

    async fn s3_with_patience(patience: Duration) -> (TcpListener, S3BlobStore, BlobKey) {
        let s3 = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", s3.local_addr().unwrap());
        let (store, key) = store_with_patience(patience, endpoint);
        (s3, store, key)
    }

    /// The next request that `s3` gets, without a body, and the connection to
    /// answer it on.
    async fn request_to(s3: &TcpListener) -> (String, TcpStream) {
        let (mut connection, _) = s3.accept().await.unwrap();
        let mut request = Vec::new();
        while !request.ends_with(b"\r\n\r\n") {
            let mut buffer = [0; 1024];
            let read = connection.read(&mut buffer).await.unwrap();
            assert!(read > 0, "the request ended before its headers did");
            request.extend_from_slice(&buffer[..read]);
        }
        let request = String::from_utf8(request).unwrap().to_ascii_lowercase();
        (request, connection)
    }

    /// Reads an object from an S3 that gives [`HALF`], then `rest`: what the
    /// store returns, and the second request.
    async fn read_cut_off_then(rest: String) -> (Result<Vec<u8>, AppError>, String) {
        let (s3, store, key) = s3_by_hand().await;
        let s3 = tokio::spawn(async move {
            let mut requests = Vec::new();
            for answer in [HALF.to_owned(), rest] {
                let (request, mut connection) = request_to(&s3).await;
                requests.push(request);
                connection.write_all(answer.as_bytes()).await.unwrap();
                // The connection closes here, which cuts `HALF` short.
            }
            requests
        });

        let read = async { store.get(&key).await?.expect("an object").collect().await };
        let read = timeout(Duration::from_secs(10), read)
            .await
            .expect("the read ends");
        let requests = timeout(Duration::from_secs(10), s3)
            .await
            .expect("S3 is asked twice")
            .unwrap();
        (read, requests[1].clone())
    }

    #[tokio::test]
    async fn a_read_whose_body_ends_early_fails_rather_than_return_part_of_the_file() {
        let (read, retry) = read_cut_off_then(rest_of_the_object("wo")).await;

        assert!(retry.contains("\r\nrange: bytes=5-9\r\n"), "{retry}");
        let err = read.unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Internal);
        assert!(
            format!("{err:?}").contains("expected 10 bytes, got 7"),
            "{err:?}"
        );
    }

    #[tokio::test]
    async fn a_read_whose_body_runs_past_its_range_fails() {
        let (read, _) = read_cut_off_then(rest_of_the_object("world!!")).await;

        let err = read.unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Internal);
        assert!(
            format!("{err:?}").contains("expected 10 bytes, got 12"),
            "{err:?}"
        );
    }

    /// A content of which S3 has sent [`HALF`], and the connection to send the
    /// rest on.
    async fn half_a_content() -> (Content, TcpStream) {
        let (s3, store, key) = s3_by_hand().await;
        let s3 = tokio::spawn(async move {
            let (_, mut connection) = request_to(&s3).await;
            connection.write_all(HALF.as_bytes()).await.unwrap();
            connection
        });
        let mut content = store.get(&key).await.unwrap().expect("an object");
        assert_eq!(content.next().await.unwrap().unwrap(), "hello");
        (content, s3.await.unwrap())
    }

    #[tokio::test]
    async fn whoever_reads_may_take_as_long_as_they_like() {
        let (mut content, mut connection) = half_a_content().await;

        time::pause();
        time::advance(Duration::from_secs(24 * 60 * 60)).await;
        time::resume();
        connection.write_all(b"world").await.unwrap();

        // On the same connection: nobody answers another.
        let next = timeout(Duration::from_secs(10), content.next()).await;
        assert_eq!(next.expect("it goes on").unwrap().unwrap(), "world");
    }

    /// Does `work` with a clock that runs far ahead of its sockets, so that
    /// waiting takes no time. It has five minutes of that clock.
    async fn at_speed<T>(work: impl Future<Output = T>) -> T {
        time::pause();
        let clock = async {
            loop {
                time::advance(Duration::from_millis(1)).await;
            }
        };
        let done = select! {
            done = timeout(Duration::from_secs(300), work) => done.expect("it ends"),
            () = clock => unreachable!("it never stops"),
        };
        time::resume();
        done
    }

    #[tokio::test]
    async fn s3_is_asked_again_once_it_has_been_silent_for_15_seconds() {
        let (s3, store, key) = s3_by_hand().await;
        let began = Instant::now();
        let mut asked = Vec::new();
        // Nothing at first, then half of the object, and then its rest: each
        // connection stays open, and falls silent.
        let answers = ["".to_owned(), HALF.to_owned(), rest_of_the_object("world")];
        let s3 = async {
            let mut connections = Vec::new();
            for answer in answers {
                let (request, mut connection) = request_to(&s3).await;
                asked.push((request, began.elapsed().as_secs()));
                connection.write_all(answer.as_bytes()).await.unwrap();
                connections.push(connection);
            }
            connections
        };
        let read = async { store.get(&key).await?.expect("an object").collect().await };

        let (read, _connections) = at_speed(async { tokio::join!(read, s3) }).await;

        assert_eq!(read.unwrap(), b"helloworld");
        let [(_, first), (again, second), (rest, third)] = &asked[..] else {
            panic!("{asked:?}")
        };
        assert!((0..5).contains(first), "{first}");
        assert!((15..20).contains(second), "{second}");
        assert!((30..35).contains(third), "{third}");
        assert!(!again.contains("\r\nrange: "), "{again}");
        assert!(rest.contains("\r\nrange: bytes=5-9\r\n"), "{rest}");
    }

    #[tokio::test]
    async fn a_read_from_an_s3_that_is_down_says_why_it_fails() {
        let (s3, store, key) = s3_by_hand().await;
        drop(s3);

        let err = at_speed(store.get(&key)).await.expect_err("nobody answers");

        assert!(format!("{err:?}").contains("tcp connect error"), "{err:?}");
    }

    #[tokio::test]
    async fn a_read_fails_once_an_s3_that_never_answers_has_used_up_the_patience() {
        let (_s3, store, key) = s3_with_patience(Duration::ZERO).await;
        let began = Instant::now();

        let read = at_speed(store.get(&key)).await;

        read.expect_err("nobody answers");
        assert!(began.elapsed() < 2 * SILENCE, "{:?}", began.elapsed());
    }

    const OBJECT: &[u8] = b"more bytes than object_store asks for by itself";

    /// What an S3 does that is asked for this byte of [`OBJECT`], or for a
    /// later one.
    #[derive(Clone, Copy)]
    enum Then {
        /// It never gives it.
        Nothing(usize),
        /// It has another object now, and gives a byte of that.
        Another(usize),
    }

    /// Reads [`OBJECT`] from an S3 that hangs up after each byte that it gives,
    /// and, the first time that it is asked, before that.
    async fn read_byte_by_byte(
        patience: Duration,
        then: Option<Then>,
    ) -> Result<Vec<u8>, AppError> {
        let (s3, store, key) = s3_with_patience(patience).await;
        let s3 = async {
            let mut asked_before = false;
            loop {
                let (request, mut connection) = request_to(&s3).await;
                let range = request.split_once("\r\nrange: bytes=");
                let (status, at) = match range {
                    Some((_, range)) => ("206 Partial Content", range.split_once('-').unwrap().0),
                    None => ("200 OK", "0"),
                };
                let at: usize = at.parse().unwrap();
                let mut gives = mem::replace(&mut asked_before, true);
                let mut etag = "v1";
                match then {
                    Some(Then::Nothing(from)) if at >= from => gives = false,
                    Some(Then::Another(from)) if at >= from => etag = "v2",
                    _ => {}
                }
                let head = format!(
                    "HTTP/1.1 {status}\r\n\
                    content-length: {}\r\n\
                    content-range: bytes {at}-{}/{}\r\n\
                    etag: \"{etag}\"\r\n\
                    last-modified: Tue, 22 Dec 2026 00:00:00 GMT\r\n\
                    \r\n",
                    OBJECT.len() - at,
                    OBJECT.len() - 1,
                    OBJECT.len(),
                );
                let byte = if gives { &OBJECT[at..=at] } else { b"" };
                let answer = [head.as_bytes(), byte].concat();
                connection.write_all(&answer).await.unwrap();
            }
        };
        let read = async { store.get(&key).await?.expect("an object").collect().await };
        at_speed(async {
            select! {
                read = read => read,
                () = s3 => unreachable!("it never stops"),
            }
        })
        .await
    }

    /// object_store's patience, and that which it has left once whoever reads
    /// has taken longer than that.
    const PATIENCES: [Duration; 2] = [PATIENCE, Duration::ZERO];

    #[tokio::test]
    async fn a_read_goes_on_for_as_long_as_s3_brings_some_more() {
        for patience in PATIENCES {
            let read = read_byte_by_byte(patience, None).await;
            assert_eq!(read.unwrap(), OBJECT);

            for from in [0, 1, 11] {
                let read = read_byte_by_byte(patience, Some(Then::Nothing(from))).await;
                read.expect_err("no more comes");
            }
        }
    }

    #[tokio::test]
    async fn a_read_never_goes_on_with_another_content() {
        for patience in PATIENCES {
            // object_store asks for the first ten bytes by itself.
            for from in 1..=12 {
                let read = read_byte_by_byte(patience, Some(Then::Another(from))).await;
                read.expect_err("the rest is of another content");
            }
        }
    }

    /// A content of pieces of 1 MiB, and then what `end` says.
    struct Source {
        left: u64,
        end: End,
        given: Arc<AtomicU64>,
    }

    #[derive(Clone, Copy)]
    enum End {
        Whole,
        Broken,
        Never,
    }

    impl Source {
        /// One that is said to hold 100 MiB, but ends after `mib`, and how
        /// many bytes it has given.
        fn that_stops_after(mib: u64, end: End) -> (Content, Arc<AtomicU64>) {
            let given = Arc::new(AtomicU64::new(0));
            let source = Self {
                left: mib,
                end,
                given: given.clone(),
            };
            (Content::new(100 * MIB, source), given)
        }
    }

    #[async_trait]
    impl Pieces for Source {
        async fn next(&mut self) -> Result<Option<Bytes>, AppError> {
            if self.left == 0 {
                return match self.end {
                    End::Whole => Ok(None),
                    End::Broken => Err(AppError::internal("the line went dead")),
                    End::Never => std::future::pending().await,
                };
            }
            self.left -= 1;
            self.given.fetch_add(MIB, SeqCst);
            Ok(Some(vec![0; MIB as usize].into()))
        }
    }

    /// An S3 on 127.0.0.1 that takes uploads in parts.
    struct S3 {
        /// Told what it was asked for: the method and the query of each
        /// request, and how long each part was.
        asked: mpsc::UnboundedSender<String>,
        /// It answers a part once this has a permit for it.
        answers: Semaphore,
        completes: Completes,
        /// How often it was asked to complete an upload.
        completed: AtomicU64,
        /// Which upload made the object that it has.
        mark: Mutex<String>,
    }

    /// What it says to whoever asks it to complete an upload.
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Completes {
        /// That it has.
        Yes,
        /// Nothing, although it has. If it is asked again, that it knows of no
        /// such upload.
        Silently,
        /// That it has, but its answer breaks off.
        Halfway,
        /// That it knows of no such upload. The object that it has came from
        /// another one.
        No,
    }

    /// The endpoint of an S3 that answers this many parts, and what it is
    /// asked for.
    async fn s3_that_answers(
        parts: usize,
        completes: Completes,
    ) -> (String, mpsc::UnboundedReceiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let (asked, requests) = mpsc::unbounded_channel();
        let s3 = Arc::new(S3 {
            asked,
            answers: Semaphore::new(parts),
            completes,
            completed: AtomicU64::new(0),
            mark: Mutex::new("another".to_owned()),
        });
        tokio::spawn(async move {
            loop {
                let (connection, _) = listener.accept().await.unwrap();
                let s3 = s3.clone();
                // One that is dropped halfway is no failure.
                tokio::spawn(async move {
                    let _ = s3.answer(connection).await;
                });
            }
        });
        (endpoint, requests)
    }

    impl S3 {
        async fn answer(&self, connection: TcpStream) -> std::io::Result<()> {
            let mut connection = BufReader::new(connection);
            let mut head = String::new();
            while !head.ends_with("\r\n\r\n") {
                if connection.read_line(&mut head).await? == 0 {
                    return Ok(());
                }
            }
            let head = head.to_ascii_lowercase();
            let header = |name: &str| {
                let mut lines = head.lines();
                lines.find_map(|line| line.strip_prefix(name)?.strip_prefix(": "))
            };
            let length = header("content-length").map_or(0, |length| length.parse().unwrap());
            let (method, target) = head.split_once(' ').unwrap();
            let (target, _) = target.split_once(' ').unwrap();
            let (path, query) = target.split_once('?').unwrap_or((target, ""));
            assert_eq!(path, "/test-bucket/uploads/report.txt");

            connection.read_exact(&mut vec![0; length]).await?;
            let asked = match method {
                "put" => format!("put {query}: {length}"),
                _ => format!("{method} {query}"),
            };
            self.asked.send(asked).unwrap();
            let mut left_out = 0;
            let (status, body) = match (method, query) {
                ("put", _) => {
                    self.answers.acquire().await.unwrap().forget();
                    ("200 OK", "")
                }
                ("post", "uploads=") => {
                    if self.completes != Completes::No {
                        let mark = header("x-amz-meta-upload").unwrap();
                        mark.clone_into(&mut self.mark.lock().unwrap());
                    }
                    (
                        "200 OK",
                        "<InitiateMultipartUploadResult><UploadId>7</UploadId>\
                         </InitiateMultipartUploadResult>",
                    )
                }
                ("post", _) => match (self.completes, self.completed.fetch_add(1, SeqCst)) {
                    (Completes::Yes, _) => (
                        "200 OK",
                        "<CompleteMultipartUploadResult><ETag>\"v1\"</ETag>\
                         </CompleteMultipartUploadResult>",
                    ),
                    (Completes::Silently, 0) => return Ok(()),
                    (Completes::Halfway, 0) => {
                        left_out = 1;
                        ("200 OK", "<CompleteMultipartUploadResult>")
                    }
                    _ => ("404 Not Found", "<Error><Code>NoSuchUpload</Code></Error>"),
                },
                ("head", _) => ("200 OK", ""),
                _ => ("204 No Content", ""),
            };
            let answer = format!(
                "HTTP/1.1 {status}\r\netag: \"v1\"\r\nx-amz-meta-upload: {}\r\n\
                 content-length: {}\r\nconnection: close\r\n\r\n{body}",
                self.mark.lock().unwrap(),
                body.len() + left_out
            );
            connection.write_all(answer.as_bytes()).await
        }
    }

    /// The next request that S3 got.
    async fn next(requests: &mut mpsc::UnboundedReceiver<String>) -> String {
        timeout(Duration::from_secs(10), requests.recv())
            .await
            .expect("S3 is asked")
            .expect("S3 runs")
    }

    #[tokio::test]
    async fn a_content_of_more_than_10_mib_goes_up_in_parts_of_5() {
        let (endpoint, mut requests) = s3_that_answers(3, Completes::Yes).await;
        let (store, key) = store_at(endpoint);

        let content = vec![0; ONE_REQUEST as usize + 1];
        let put = store.put(&key, content.into());
        let put = timeout(Duration::from_secs(10), put).await;
        put.expect("S3 has it all").unwrap();

        for expected in [
            "post uploads=",
            "put partnumber=1&uploadid=7: 5242880",
            "put partnumber=2&uploadid=7: 5242880",
            "put partnumber=3&uploadid=7: 1",
            "post uploadid=7",
        ] {
            assert_eq!(next(&mut requests).await, expected);
        }
        // Such as word to drop the parts, which a task of its own would send.
        let more = timeout(Duration::from_millis(300), requests.recv()).await;
        assert!(more.is_err(), "S3 was asked for more: {more:?}");
    }

    #[tokio::test]
    async fn an_upload_counts_if_s3_made_its_object_whatever_became_of_the_answer() {
        for (completes, stored) in [
            (Completes::Silently, true),
            (Completes::Halfway, true),
            (Completes::No, false),
        ] {
            let (endpoint, _requests) = s3_that_answers(3, completes).await;
            let (store, key) = store_at(endpoint);

            let content = vec![0; ONE_REQUEST as usize + 1];
            let put = timeout(Duration::from_secs(10), store.put(&key, content.into())).await;

            assert_eq!(put.expect("S3 answers").is_ok(), stored, "{completes:?}");
        }
    }

    #[tokio::test]
    async fn s3_is_told_to_drop_the_parts_of_an_upload_that_breaks_off() {
        for end in [End::Broken, End::Whole] {
            let (endpoint, mut requests) = s3_that_answers(3, Completes::Yes).await;
            let (store, key) = store_at(endpoint);

            // Fewer bytes than it was said to hold.
            let (content, _) = Source::that_stops_after(11, end);
            let err = store.put(&key, content).await.unwrap_err();

            let why = match end {
                End::Broken => "the line went dead",
                _ => "expected 104857600 bytes, got 11534336",
            };
            assert!(format!("{err:?}").contains(why), "{err:?}");
            let mut asked = Vec::new();
            while asked.last().is_none_or(|last| last != "delete uploadid=7") {
                asked.push(next(&mut requests).await);
            }
            assert!(!asked.contains(&"post uploadid=7".to_owned()), "{asked:?}");
        }
    }

    #[tokio::test]
    async fn s3_is_told_to_drop_the_parts_of_an_upload_that_is_given_up_on() {
        let (endpoint, mut requests) = s3_that_answers(1, Completes::Yes).await;
        let (store, key) = store_at(endpoint);

        let (content, _) = Source::that_stops_after(6, End::Never);
        let put = tokio::spawn(async move { store.put(&key, content).await });
        assert_eq!(next(&mut requests).await, "post uploads=");
        assert_eq!(
            next(&mut requests).await,
            "put partnumber=1&uploadid=7: 5242880"
        );
        put.abort();

        assert_eq!(next(&mut requests).await, "delete uploadid=7");
    }

    #[tokio::test]
    async fn a_content_is_read_no_further_than_s3_takes_it() {
        let (endpoint, mut requests) = s3_that_answers(0, Completes::Yes).await;
        let (store, key) = store_at(endpoint);

        let (content, given) = Source::that_stops_after(100, End::Whole);
        let put = tokio::spawn(async move { store.put(&key, content).await });
        assert_eq!(next(&mut requests).await, "post uploads=");
        next(&mut requests).await;
        // Time enough for the rest of it, if nothing held it back.
        tokio::time::sleep(Duration::from_millis(300)).await;
        put.abort();

        assert_eq!(given.load(SeqCst), 10 * MIB, "two parts");
    }

    #[test]
    fn preserves_literal_characters_in_the_prefix() {
        let store = S3BlobStore::with_builder(
            AmazonS3Builder::new().with_region("us-east-1"),
            &S3Settings {
                bucket: "test-bucket".to_owned(),
                prefix: "uploads/~archive/".to_owned(),
                endpoint: None,
            },
        )
        .unwrap();

        let key = BlobKey::parse("report.txt").unwrap();
        assert_eq!(store.path(&key).as_ref(), "uploads/~archive/report.txt");
    }
}
