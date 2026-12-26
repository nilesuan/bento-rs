use std::{mem, sync::Arc, time::Duration};

use async_trait::async_trait;
use bytes::Bytes;
use files_domain::{BlobKey, BlobStore, Content, Pieces};
use futures_util::{TryStreamExt as _, future::try_join, stream::BoxStream};
use kernel::AppError;
use object_store::{
    ClientConfigKey, ObjectStoreExt, PutPayload, RetryConfig,
    aws::{AmazonS3, AmazonS3Builder, AmazonS3ConfigKey},
    multipart::{MultipartStore as _, PartId},
    path::Path,
};
use tokio::runtime::Handle;

/// The largest content that goes to S3 in one request, for which it is in
/// memory as a whole. A larger one goes in parts.
const ONE_REQUEST: u64 = 10 * 1024 * 1024;

/// How large each part is, but for the last: the least that S3 takes. Two of
/// them are in memory at most, so a content of any size takes no more of it
/// than one that goes in one request. S3 takes 10,000 of them, or 48 GiB.
const PART: usize = 5 * 1024 * 1024;

/// The most time that whoever reads a content waits for S3: for its answer to
/// begin, and then for each next piece, however often S3 has to be asked again
/// meanwhile.
const LONGEST_WAIT: Duration = Duration::from_secs(30);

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
    /// The same bucket, for reading contents, which may take as long as the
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
    /// on the time of a request, 30 seconds unless it is changed, and what it
    /// says of trying again are for every request but a read. That would be
    /// cut off, where somebody downloads a file slowly.
    pub fn with_builder(builder: AmazonS3Builder, settings: &S3Settings) -> Result<Self, AppError> {
        let mut builder = builder.with_bucket_name(&settings.bucket);
        if let Some(endpoint) = &settings.endpoint {
            builder = builder
                .with_endpoint(endpoint)
                .with_allow_http(endpoint.starts_with("http://"));
        }
        let store = builder.clone().build().map_err(AppError::internal)?;
        // No limit on the whole, nor on how often S3 is asked again where an
        // answer breaks off: each wait has its own ([`LONGEST_WAIT`]).
        let whole = AmazonS3ConfigKey::Client(ClientConfigKey::Timeout);
        let reads = builder
            .with_credentials(Arc::clone(store.credentials()))
            .with_config(whole, "365 days")
            .with_retry(RetryConfig {
                max_retries: usize::MAX,
                retry_timeout: Duration::MAX,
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
        let size = content.size();
        let mut parts = Parts {
            content,
            rest: Bytes::new(),
        };
        let mut part = parts.next().await?;
        let mut upload = Upload::begin(self.store.clone(), path).await?;
        while !part.is_empty() {
            ((), part) = try_join(upload.send(part), parts.next()).await?;
        }
        upload.complete(size).await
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
        match wait_for(self.reads.get(&self.path(key))).await? {
            Ok(object) => {
                let size = object.meta.size;
                Ok(Some(Content::new(size, FromS3(object.into_stream()))))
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

/// What S3 answers, unless that takes longer than [`LONGEST_WAIT`].
async fn wait_for<T>(answer: impl Future<Output = T>) -> Result<T, AppError> {
    tokio::time::timeout(LONGEST_WAIT, answer)
        .await
        .map_err(|_| AppError::internal("S3 did not go on with its answer within 30 seconds"))
}

/// An object as it arrives.
struct FromS3(BoxStream<'static, object_store::Result<Bytes>>);

#[async_trait]
impl Pieces for FromS3 {
    async fn next(&mut self) -> Result<Option<Bytes>, AppError> {
        let piece = wait_for(self.0.try_next()).await?;
        piece.map_err(AppError::internal)
    }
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
    /// The parts that S3 has.
    sent: Vec<PartId>,
    completed: bool,
}

impl Upload {
    async fn begin(store: AmazonS3, path: Path) -> Result<Self, AppError> {
        let id = store.create_multipart(&path).await;
        Ok(Self {
            id: id.map_err(AppError::internal)?,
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

    /// Makes the object of its parts, which hold `size` bytes.
    async fn complete(mut self, size: u64) -> Result<(), AppError> {
        let parts = mem::take(&mut self.sent);
        let completed = self
            .store
            .complete_multipart(&self.path, &self.id, parts)
            .await;
        match completed {
            Ok(_) => {}
            // S3 forgets an upload once it has made the object. So where its
            // answer to that was lost, and it is asked again, it says that
            // there is no such upload.
            Err(object_store::Error::NotFound { .. }) if self.made_an_object_of(size).await => {}
            Err(err) => return Err(AppError::internal(err)),
        }
        self.completed = true;
        Ok(())
    }

    /// Whether an object of `size` bytes is where this one goes.
    async fn made_an_object_of(&self, size: u64) -> bool {
        let object = self.store.head(&self.path).await;
        object.is_ok_and(|object| object.size == size)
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
    use std::{
        pin::pin,
        sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst},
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
        let store = S3BlobStore::with_builder(
            AmazonS3Builder::new()
                .with_region("us-east-1")
                .with_skip_signature(true),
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
        let s3 = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (store, key) = store_at(format!("http://{}", s3.local_addr().unwrap()));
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

    /// How `read` fails, and how long it takes, where S3 sends nothing more.
    async fn left_waiting<T>(read: impl Future<Output = Result<T, AppError>>) -> (String, u64) {
        // With nothing else to do, a paused clock goes on to the next limit.
        time::pause();
        let began = Instant::now();
        let failure = read.await.err().map(|err| format!("{err:?}"));
        let waited = began.elapsed().as_secs_f64().round() as u64;
        time::resume();
        (failure.expect("it fails"), waited)
    }

    #[tokio::test]
    async fn s3_has_30_seconds_to_begin_an_answer_and_to_go_on_with_it() {
        let (s3, store, key) = s3_by_hand().await;
        let mut get = pin!(store.get(&key));
        let _connection = select! {
            _ = &mut get => panic!("S3 has not answered"),
            (_, connection) = request_to(&s3) => connection,
        };
        let begins = left_waiting(get).await;

        let (mut content, _connection) = half_a_content().await;
        let goes_on = left_waiting(content.next()).await;

        for (failure, waited) in [begins, goes_on] {
            assert!(failure.contains("within 30 seconds"), "{failure}");
            assert_eq!(waited, 30);
        }
    }

    /// Makes the clock run far ahead of the sockets, and never past them.
    async fn hurry() {
        time::pause();
        loop {
            time::advance(Duration::from_millis(1)).await;
        }
    }

    #[tokio::test]
    async fn a_read_goes_on_however_often_its_connection_breaks() {
        const OBJECT: &[u8] = b"more than eleven bytes";
        let (s3, store, key) = s3_by_hand().await;
        // One byte for each request, and then the connection closes.
        let one_by_one = async {
            loop {
                let (request, mut connection) = request_to(&s3).await;
                let from = request.split_once("\r\nrange: bytes=");
                let from: usize = from.map_or(0, |(_, range)| {
                    range.split('-').next().unwrap().parse().unwrap()
                });
                let answer = format!(
                    "HTTP/1.1 {}\r\n\
                    content-length: {}\r\n\
                    content-range: bytes {from}-{}/{}\r\n\
                    etag: \"v1\"\r\n\
                    last-modified: Tue, 22 Dec 2026 00:00:00 GMT\r\n\
                    \r\n\
                    {}",
                    if from == 0 {
                        "200 OK"
                    } else {
                        "206 Partial Content"
                    },
                    OBJECT.len() - from,
                    OBJECT.len() - 1,
                    OBJECT.len(),
                    char::from(OBJECT[from]),
                );
                connection.write_all(answer.as_bytes()).await.unwrap();
            }
        };

        let read = async { store.get(&key).await?.expect("an object").collect().await };
        let read: Result<Vec<u8>, AppError> = select! {
            read = read => read,
            () = one_by_one => unreachable!(),
            () = hurry() => unreachable!(),
        };

        assert_eq!(read.unwrap(), OBJECT);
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
        /// Whether its answer to the request that completes an upload gets
        /// lost. After that, it knows no such upload.
        loses_its_answer: AtomicBool,
        /// How large the object is that a completed upload made.
        object: u64,
    }

    /// The endpoint of an S3 that answers this many parts, and what it is
    /// asked for.
    async fn s3_that_answers(parts: usize) -> (String, mpsc::UnboundedReceiver<String>) {
        s3_that_loses_its_answer(parts, None).await
    }

    /// One that loses its answer to the request that completes an upload,
    /// where an object of so many bytes is there afterwards.
    async fn s3_that_loses_its_answer(
        parts: usize,
        object: Option<u64>,
    ) -> (String, mpsc::UnboundedReceiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let (asked, requests) = mpsc::unbounded_channel();
        let s3 = Arc::new(S3 {
            asked,
            answers: Semaphore::new(parts),
            loses_its_answer: AtomicBool::new(object.is_some()),
            object: object.unwrap_or_default(),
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
            let length = head
                .lines()
                .find_map(|line| line.strip_prefix("content-length: "))
                .map_or(0, |length| length.parse().unwrap());
            let (method, target) = head.split_once(' ').unwrap();
            let (target, _) = target.split_once(' ').unwrap();
            let (path, query) = target.split_once('?').unwrap_or((target, ""));
            assert_eq!(path, "/test-bucket/uploads/report.txt");

            connection.read_exact(&mut vec![0; length]).await?;
            let size = match method {
                "put" => format!(": {length}"),
                _ => String::new(),
            };
            let asked = format!("{method} {query}{size}");
            self.asked.send(asked).unwrap();
            let mut length = None;
            let (status, body) = match (method, query) {
                ("put", _) => {
                    self.answers.acquire().await.unwrap().forget();
                    ("200 OK", "")
                }
                ("post", "uploads=") => (
                    "200 OK",
                    "<InitiateMultipartUploadResult><UploadId>7</UploadId>\
                     </InitiateMultipartUploadResult>",
                ),
                ("post", _) if self.loses_its_answer.swap(false, SeqCst) => return Ok(()),
                ("post", _) if self.object > 0 => {
                    ("404 Not Found", "<Error><Code>NoSuchUpload</Code></Error>")
                }
                ("post", _) => (
                    "200 OK",
                    "<CompleteMultipartUploadResult><ETag>\"v1\"</ETag>\
                     </CompleteMultipartUploadResult>",
                ),
                ("head", _) => {
                    length = Some(self.object);
                    ("200 OK", "")
                }
                _ => ("204 No Content", ""),
            };
            let length = length.unwrap_or(body.len() as u64);
            let answer = format!(
                "HTTP/1.1 {status}\r\netag: \"v1\"\r\ncontent-length: {length}\r\n\
                 connection: close\r\n\r\n{body}"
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
        let (endpoint, mut requests) = s3_that_answers(3).await;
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

    /// S3 has the object, and only its word of that was lost.
    #[tokio::test]
    async fn an_upload_that_s3_completed_counts_though_its_answer_was_lost() {
        let size = ONE_REQUEST + 1;
        for (object, stored) in [(size, true), (size - 1, false)] {
            let (endpoint, mut requests) = s3_that_loses_its_answer(3, Some(object)).await;
            let (store, key) = store_at(endpoint);

            let put = store.put(&key, vec![0; size as usize].into());
            let put = timeout(Duration::from_secs(10), put).await;

            assert_eq!(put.expect("S3 answers").is_ok(), stored, "{object} bytes");
            let mut asked = Vec::new();
            while asked.last().is_none_or(|last| last != "head ") {
                asked.push(next(&mut requests).await);
            }
            assert_eq!(asked[4..], ["post uploadid=7", "post uploadid=7", "head "]);
        }
    }

    #[tokio::test]
    async fn s3_is_told_to_drop_the_parts_of_an_upload_that_breaks_off() {
        for end in [End::Broken, End::Whole] {
            let (endpoint, mut requests) = s3_that_answers(3).await;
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
        let (endpoint, mut requests) = s3_that_answers(1).await;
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
        let (endpoint, mut requests) = s3_that_answers(0).await;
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
