use std::{ffi::OsString, mem, time::Duration};

use async_trait::async_trait;
use bytes::Bytes;
use files_domain::{BlobKey, BlobStore, Content, Pieces};
use futures_util::{TryStreamExt as _, future::try_join, stream::BoxStream};
use kernel::AppError;
use object_store::{
    ClientOptions, ObjectStoreExt, PutPayload,
    aws::{AmazonS3, AmazonS3Builder},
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

/// The most time that S3 may leave a request without an answer, or an answer
/// without its next bytes.
const READ_TIMEOUT: Duration = Duration::from_secs(30);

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
    prefix: Path,
}

impl S3BlobStore {
    /// Credentials and the region come from the standard AWS environment
    /// variables (`AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`,
    /// `AWS_SESSION_TOKEN`, `AWS_REGION`, ...), or else from the instance,
    /// container or pod role, as with the AWS SDKs.
    pub fn from_env(settings: &S3Settings) -> Result<Self, AppError> {
        Self::with_builder(builder_from(std::env::vars_os()), settings)
    }

    /// With the credentials and options already set on `builder`. Mind its
    /// `timeout`, 30 seconds unless it is changed: it ends when the last byte
    /// of a content is read, so it cuts off whoever reads slowly.
    pub fn with_builder(builder: AmazonS3Builder, settings: &S3Settings) -> Result<Self, AppError> {
        let mut builder = builder.with_bucket_name(&settings.bucket);
        if let Some(endpoint) = &settings.endpoint {
            builder = builder
                .with_endpoint(endpoint)
                .with_allow_http(endpoint.starts_with("http://"));
        }
        let prefix = Path::parse(&settings.prefix).map_err(AppError::internal)?;
        Ok(Self {
            store: builder.build().map_err(AppError::internal)?,
            prefix,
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
        match self.store.get(&self.path(key)).await {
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

/// What [`AmazonS3Builder::from_env`] makes of `variables`, with other limits
/// on time. Its own, 30 seconds for a whole answer, would cut off whoever
/// downloads a file slowly. `AWS_TIMEOUT` and `AWS_READ_TIMEOUT` still win.
fn builder_from(variables: impl IntoIterator<Item = (OsString, OsString)>) -> AmazonS3Builder {
    let limits = ClientOptions::new()
        .with_timeout_disabled()
        .with_read_timeout(READ_TIMEOUT);
    let mut builder = AmazonS3Builder::new().with_client_options(limits);
    for (name, value) in variables {
        if let (Some(name), Some(value)) = (name.to_str(), value.to_str())
            && name.starts_with("AWS_")
            && let Ok(key) = name.to_ascii_lowercase().parse()
        {
            builder = builder.with_config(key, value);
        }
    }
    builder
}

/// An object as it arrives.
struct FromS3(BoxStream<'static, object_store::Result<Bytes>>);

#[async_trait]
impl Pieces for FromS3 {
    async fn next(&mut self) -> Result<Option<Bytes>, AppError> {
        self.0.try_next().await.map_err(AppError::internal)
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

    /// Makes the object of its parts.
    async fn complete(mut self) -> Result<(), AppError> {
        let parts = mem::take(&mut self.sent);
        self.store
            .complete_multipart(&self.path, &self.id, parts)
            .await
            .map_err(AppError::internal)?;
        self.completed = true;
        Ok(())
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
        Arc,
        atomic::{AtomicU64, Ordering::SeqCst},
    };

    use kernel::ErrorKind;
    use object_store::{ClientConfigKey, aws::AmazonS3ConfigKey};
    use tokio::{
        io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
        net::{TcpListener, TcpStream},
        sync::{Semaphore, mpsc},
        time::timeout,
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

    /// The first answer to a read: the connection drops after 5 of the
    /// body's 10 bytes, so object_store asks again for the other 5.
    const CUT_OFF: &str = "HTTP/1.1 200 OK\r\n\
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

    /// Reads an object from an S3 on 127.0.0.1 that gives [`CUT_OFF`],
    /// then `rest`: what the store returns, and the second request.
    async fn read_cut_off_then(rest: String) -> (Result<Vec<u8>, AppError>, String) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let s3 = tokio::spawn(async move {
            let mut requests = Vec::new();
            for answer in [CUT_OFF.to_owned(), rest] {
                let (mut connection, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    let mut buffer = [0; 1024];
                    let read = connection.read(&mut buffer).await.unwrap();
                    assert!(read > 0, "the request ended before its headers did");
                    request.extend_from_slice(&buffer[..read]);
                }
                requests.push(String::from_utf8(request).unwrap().to_ascii_lowercase());
                connection.write_all(answer.as_bytes()).await.unwrap();
                // The connection closes here, which cuts `CUT_OFF` short.
            }
            requests
        });
        let (store, key) = store_at(endpoint);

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

    /// An S3 on 127.0.0.1 that takes uploads in parts. It answers a part once
    /// `answers` has a permit for it. Tells what it was asked for: the method
    /// and the query of each request, and how long each part was.
    async fn s3_that_answers(answers: usize) -> (String, mpsc::UnboundedReceiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let (asked, requests) = mpsc::unbounded_channel();
        let answers = Arc::new(Semaphore::new(answers));
        tokio::spawn(async move {
            loop {
                let (connection, _) = listener.accept().await.unwrap();
                let (asked, answers) = (asked.clone(), answers.clone());
                // One that is dropped halfway is no failure.
                tokio::spawn(async move {
                    let _ = answer_one(connection, &asked, &answers).await;
                });
            }
        });
        (endpoint, requests)
    }

    async fn answer_one(
        connection: TcpStream,
        asked: &mpsc::UnboundedSender<String>,
        answers: &Semaphore,
    ) -> std::io::Result<()> {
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
        let (path, query) = target.split_once([' ', '?']).unwrap();
        assert_eq!(path, "/test-bucket/uploads/report.txt");
        let query = query.split(' ').next().unwrap();

        connection.read_exact(&mut vec![0; length]).await?;
        let (status, body) = match method {
            "put" => {
                asked.send(format!("put {query}: {length}")).unwrap();
                answers.acquire().await.unwrap().forget();
                ("200 OK", "")
            }
            "delete" => {
                asked.send(format!("delete {query}")).unwrap();
                ("204 No Content", "")
            }
            _ => {
                asked.send(format!("{method} {query}")).unwrap();
                let body = if query.starts_with("uploads") {
                    "<InitiateMultipartUploadResult><UploadId>7</UploadId>\
                     </InitiateMultipartUploadResult>"
                } else {
                    "<CompleteMultipartUploadResult><ETag>\"v1\"</ETag>\
                     </CompleteMultipartUploadResult>"
                };
                ("200 OK", body)
            }
        };
        let answer = format!(
            "HTTP/1.1 {status}\r\netag: \"v1\"\r\ncontent-length: {}\r\n\
             connection: close\r\n\r\n{body}",
            body.len()
        );
        connection.write_all(answer.as_bytes()).await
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
    fn a_read_may_last_unless_the_environment_says_how_long() {
        let limits = |variables: &[(&str, &str)]| {
            let variables = variables
                .iter()
                .map(|(name, value)| (name.into(), value.into()));
            let builder = builder_from(variables);
            [ClientConfigKey::Timeout, ClientConfigKey::ReadTimeout]
                .map(|key| builder.get_config_value(&AmazonS3ConfigKey::Client(key)))
        };

        assert_eq!(limits(&[]), [None, Some("30s".to_owned())]);
        assert_eq!(
            limits(&[("AWS_TIMEOUT", "5 minutes"), ("AWS_READ_TIMEOUT", "90s")]),
            [Some("5 minutes".to_owned()), Some("90s".to_owned())]
        );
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
