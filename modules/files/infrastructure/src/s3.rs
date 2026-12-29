use std::{
    borrow::Cow, collections::BinaryHeap, error::Error, iter, mem, sync::Arc, time::Duration,
};

use async_trait::async_trait;
use bytes::Bytes;
use files_domain::{BlobKey, BlobStore, Content, FileError, Pieces, StoredBlob, buffer};
use futures_util::{TryStreamExt as _, future::try_join};
use kernel::{AppError, Timestamp};
use object_store::{
    Attribute, Attributes, ClientConfigKey, GetOptions, GetRange, ObjectMeta, ObjectStore as _,
    ObjectStoreExt as _, PutPayload, RetryConfig, RetryError,
    aws::{AmazonS3, AmazonS3Builder, AmazonS3ConfigKey},
    multipart::{MultipartStore as _, PartId},
    path::Path,
};
use tokio::runtime::Handle;
use uuid::Uuid;

/// The largest content that goes to S3 in one request, for which it is in
/// memory as a whole. A larger one goes in parts.
const ONE_REQUEST: u64 = 10 * 1024 * 1024;

/// How large each part is, but for the last: the least that S3 takes. Two of
/// them are in memory at most, so a content of any size takes no more of it
/// than one that goes in one request. S3 takes 10,000 of them, or 48 GiB.
const PART: usize = 5 * 1024 * 1024;

/// How much of a content S3 is asked for at a time. All of it is here before
/// whoever reads gets any, so one who reads slowly, or not at all, keeps no
/// connection to S3 waiting, nor several MiB of what it has sent in the
/// kernel.
const RANGE: u64 = 512 * 1024;

/// How long S3 may leave a read without its answer, or without the next bytes
/// of that, before it is asked again.
const SILENCE: Duration = Duration::from_secs(10);

/// For how long after a read's request object_store asks S3 again, ten times
/// at most, while it is silent, fails or breaks off. With one more
/// [`SILENCE`] after that, a read fails before the 30 seconds are over that a
/// request has by default, so that the log has what S3 did.
const PATIENCE: Duration = Duration::from_secs(15);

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
    /// The same bucket, for reads.
    reads: AmazonS3,
    prefix: Path,
    /// Whether the bucket lists its objects in the order of their names, as
    /// a general purpose bucket does, and a directory bucket of S3 Express
    /// One Zone does not.
    lists_in_order: bool,
}

impl S3BlobStore {
    /// Credentials and the region come from the standard AWS environment
    /// variables (`AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`,
    /// `AWS_SESSION_TOKEN`, `AWS_REGION`, ...), or else from the instance,
    /// container or pod role, as with the AWS SDKs.
    pub fn from_env(settings: &S3Settings) -> Result<Self, AppError> {
        Self::with_builder(AmazonS3Builder::from_env(), settings)
    }

    /// With the credentials and options already set on `builder`. A read has
    /// its own limits on how long S3 may be silent, and be asked again.
    pub fn with_builder(builder: AmazonS3Builder, settings: &S3Settings) -> Result<Self, AppError> {
        let mut builder = builder.with_bucket_name(&settings.bucket);
        if let Some(endpoint) = &settings.endpoint {
            builder = builder
                .with_endpoint(endpoint)
                .with_allow_http(endpoint.starts_with("http://"));
        }
        let store = builder.clone().build().map_err(AppError::internal)?;
        // As object_store tells a directory bucket.
        let express = builder.get_config_value(&AmazonS3ConfigKey::S3Express);
        let lists_in_order = express.is_none_or(|express| express != "true");
        let silence = AmazonS3ConfigKey::Client(ClientConfigKey::ReadTimeout);
        let reads = builder
            .with_credentials(Arc::clone(store.credentials()))
            .with_config(silence, format!("{SILENCE:?}"))
            .with_retry(RetryConfig {
                retry_timeout: PATIENCE,
                ..RetryConfig::default()
            });
        Ok(Self {
            store,
            reads: reads.build().map_err(AppError::internal)?,
            prefix: Path::parse(&settings.prefix).map_err(AppError::internal)?,
            lists_in_order,
        })
    }

    fn path(&self, key: &BlobKey) -> Path {
        self.prefix.clone().join(key.as_str())
    }

    /// The key that the object at `location` is kept under, if it is right
    /// under the prefix and its name is a key.
    fn key_of(&self, location: &Path) -> Option<BlobKey> {
        let mut parts = location.prefix_match(&self.prefix)?;
        let name = parts.next()?;
        match parts.next() {
            None => BlobKey::parse(name.as_ref()),
            Some(_) => None,
        }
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
        let (object, first) = match range_of(&self.reads, &path, 0).await {
            Ok(range) => range,
            Err(object_store::Error::NotFound { .. }) => return Ok(None),
            Err(err) if is_down(&err) => return Err(AppError::internal(err)),
            // An object that holds nothing has no range to give.
            Err(err) => match self.reads.head(&path).await {
                Ok(object) if object.size == 0 => (object, Bytes::new()),
                _ => return Err(AppError::internal(err)),
            },
        };
        let object = FromS3 {
            store: self.reads.clone(),
            path,
            object,
            first: Some(first),
            read: 0,
        };
        Ok(Some(Content::new(object.object.size, object)))
    }

    async fn delete(&self, key: &BlobKey) -> Result<(), AppError> {
        match self.store.delete(&self.path(key)).await {
            Ok(()) | Err(object_store::Error::NotFound { .. }) => Ok(()),
            Err(err) => Err(AppError::internal(err)),
        }
    }

    /// S3 lists a general purpose bucket's objects in the order of their
    /// names, 1,000 to a request, from after the one it is given, and
    /// object_store asks for the next 1,000 only as they are read: a page
    /// reads as far as its last key. A directory bucket of S3 Express One
    /// Zone keeps no order and takes no name to start after, so object_store
    /// filters the prefix from its start. There, and wherever keys come out
    /// of order, a page reads the prefix to its end, to keep the first keys
    /// after `after` (ADR 0164).
    ///
    /// object_store fails a listing that meets an object whose name it cannot
    /// read, such as one with an empty segment or a control character, which
    /// no key has: the error names it.
    async fn list(&self, after: Option<&BlobKey>, limit: u32) -> Result<Vec<StoredBlob>, AppError> {
        let limit = usize::try_from(limit).unwrap_or(usize::MAX);
        let mut objects = match after {
            Some(after) => self
                .store
                .list_with_offset(Some(&self.prefix), &self.path(after)),
            None => self.store.list(Some(&self.prefix)),
        };
        // The first keys so far, the last of them on top. Once the page is
        // full of keys that came in order, none that comes later is among
        // the first.
        let mut first = BinaryHeap::new();
        let (mut in_order, mut previous) = (self.lists_in_order, None);
        while !(in_order && first.len() == limit) {
            let Some(object) = objects.try_next().await.map_err(AppError::internal)? else {
                break;
            };
            let Some(key) = self.key_of(&object.location) else {
                continue;
            };
            if after.is_some_and(|after| key <= *after) {
                continue;
            }
            in_order &= previous.as_ref().is_none_or(|previous| key > *previous);
            previous = Some(key.clone());
            let modified = object.last_modified;
            let stored_at =
                Timestamp::from_timestamp(modified.timestamp(), modified.timestamp_subsec_nanos())
                    .ok_or_else(|| {
                        AppError::internal(format!("S3 says {key} was stored at {modified}"))
                    })?;
            first.push(Listed(StoredBlob { key, stored_at }));
            if first.len() > limit {
                first.pop();
            }
        }
        Ok(first
            .into_sorted_vec()
            .into_iter()
            .map(|Listed(stored)| stored)
            .collect())
    }
}

/// A listed content, in the order of its key, which no other content of a
/// listing has.
struct Listed(StoredBlob);

impl PartialEq for Listed {
    fn eq(&self, other: &Self) -> bool {
        self.0.key == other.0.key
    }
}

impl Eq for Listed {}

impl Ord for Listed {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.0.key.cmp(&other.0.key)
    }
}

impl PartialOrd for Listed {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// The bytes of the object at `path` from this one on, [`RANGE`] of them, or
/// as many as there are, and what S3 says of the object. When S3 breaks off,
/// object_store asks it for the rest.
async fn range_of(
    store: &AmazonS3,
    path: &Path,
    from: u64,
) -> object_store::Result<(ObjectMeta, Bytes)> {
    let options = GetOptions {
        range: Some(GetRange::Bounded(from..from + RANGE)),
        ..GetOptions::default()
    };
    let range = store.get_opts(path, options).await?;
    Ok((range.meta.clone(), range.bytes().await?))
}

/// Whether S3 failed, or said nothing, however often it was asked.
fn is_down(err: &object_store::Error) -> bool {
    let mut causes = iter::successors(Some(err as &(dyn Error + 'static)), |&err| err.source());
    let given_up = causes.find_map(|err| err.downcast_ref::<RetryError>());
    given_up.is_some_and(|err| err.status().is_none_or(|status| status.is_server_error()))
}

/// An object, of which S3 gives one range after another, each once somebody
/// waits for it.
struct FromS3 {
    store: AmazonS3,
    path: Path,
    /// What S3 said of it as the read began. Another may take its place.
    object: ObjectMeta,
    /// Its first range, until somebody reads it.
    first: Option<Bytes>,
    /// How many bytes have been read.
    read: u64,
}

#[async_trait]
impl Pieces for FromS3 {
    async fn next(&mut self) -> Result<Option<Bytes>, AppError> {
        if self.read == self.object.size {
            return Ok(None);
        }
        let range = match self.first.take() {
            Some(first) => first,
            None => {
                let range = range_of(&self.store, &self.path, self.read).await;
                let (object, range) = range.map_err(|err| match err {
                    // Someone has deleted it, which is no failure to log.
                    object_store::Error::NotFound { .. } => FileError::NotFound.into(),
                    err => AppError::internal(err),
                })?;
                if object.e_tag != self.object.e_tag {
                    return Err(AppError::internal("another content has taken its place"));
                }
                range
            }
        };
        self.read += range.len() as u64;
        Ok(Some(range))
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
        let mut part = buffer(PART)?;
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

    use tokio::{
        io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
        net::{TcpListener, TcpStream},
        select,
        sync::{Semaphore, mpsc},
        time::{self, timeout},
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

    /// What an S3 gives that is asked for a range of its object.
    #[derive(Clone, Copy, Debug)]
    enum Gives {
        /// That range.
        All,
        /// Half of it, and then it hangs up.
        Half,
        /// This many bytes, as if there were no more to give.
        Only(usize),
        /// That range of another object, which has taken its place.
        Another,
        /// Nothing, and this status.
        Nothing(&'static str),
        /// Not a word, although it does not hang up.
        Silence,
    }

    /// An S3 on 127.0.0.1 that has an object of `size` bytes, of which it gives
    /// what `gives` says, by how often it was asked before; its store, and
    /// what it is asked for: the first and the last byte of each range.
    async fn s3_with_an_object(
        size: usize,
        gives: impl Fn(usize) -> Gives + Send + 'static,
    ) -> (S3BlobStore, BlobKey, mpsc::UnboundedReceiver<String>) {
        let (s3, store, key) = s3_by_hand().await;
        let (asked, requests) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            let object = object_of(size);
            let mut silent = Vec::new();
            let mut before = 0;
            loop {
                let (request, mut connection) = request_to(&s3).await;
                let range = request.split_once("\r\nrange: bytes=");
                let range = range.map(|(_, range)| range.split_once("\r\n").unwrap().0);
                // Not every test listens.
                let _ = asked.send(range.unwrap_or("head").to_owned());
                let answer = match range {
                    Some(range) => given(&object, range, gives(before)),
                    None => {
                        let headers = format!("etag: \"v1\"\r\ncontent-length: {size}");
                        Some(last_answer("200 OK", &headers, b""))
                    }
                };
                before += 1;
                match answer {
                    // The store hangs up once it has seen enough.
                    Some(answer) => _ = connection.write_all(&answer).await,
                    None => silent.push(connection),
                }
            }
        });
        (store, key, requests)
    }

    /// The answer to a request for `range` of `object`, if there is one.
    fn given(object: &[u8], range: &str, gives: Gives) -> Option<Vec<u8>> {
        let (first, last) = range.split_once('-').unwrap();
        let (first, last): (usize, usize) = (first.parse().unwrap(), last.parse().unwrap());
        let last = last.min(object.len().saturating_sub(1));
        let (etag, length, body) = match gives {
            Gives::Silence => return None,
            Gives::Nothing(status) => {
                return Some(last_answer(status, "content-length: 0", b""));
            }
            Gives::Only(bytes) => ("v1", bytes, vec![b'!'; bytes]),
            _ => {
                let mut whole = object[first..=last].to_vec();
                let length = whole.len();
                if let Gives::Half = gives {
                    whole.truncate(length / 2);
                }
                let etag = if let Gives::Another = gives {
                    "v2"
                } else {
                    "v1"
                };
                (etag, length, whole)
            }
        };
        let headers = format!(
            "etag: \"{etag}\"\r\ncontent-length: {length}\r\n\
             content-range: bytes {first}-{last}/{}",
            object.len()
        );
        Some(last_answer("206 Partial Content", &headers, &body))
    }

    /// An answer after which its connection ends.
    fn last_answer(status: &str, headers: &str, body: &[u8]) -> Vec<u8> {
        let head = format!(
            "HTTP/1.1 {status}\r\nconnection: close\r\n\
             last-modified: Sat, 26 Dec 2026 00:00:00 GMT\r\n{headers}\r\n\r\n"
        );
        [head.as_bytes(), body].concat()
    }

    /// `size` bytes that show it if a part of them is lost, given twice or
    /// moved.
    fn object_of(size: usize) -> Vec<u8> {
        let numbers = (0..=u32::MAX).flat_map(u32::to_le_bytes);
        numbers.take(size).collect()
    }

    /// Reads all that `store` has under `key`.
    async fn read_whole(store: &S3BlobStore, key: &BlobKey) -> Result<Vec<u8>, AppError> {
        let read = async { store.get(key).await?.expect("an object").collect().await };
        timeout(Duration::from_secs(60), read)
            .await
            .expect("it ends")
    }

    /// Lets this much time pass in none.
    async fn skip(time: Duration) {
        time::pause();
        time::advance(time).await;
        time::resume();
    }

    /// Everything that S3 has been asked for.
    fn all(requests: &mut mpsc::UnboundedReceiver<String>) -> Vec<String> {
        std::iter::from_fn(|| requests.try_recv().ok()).collect()
    }

    #[tokio::test]
    async fn an_object_is_asked_for_a_range_at_a_time_once_somebody_waits_for_it() {
        let size = 2 * RANGE as usize + 7;
        let (store, key, mut requests) = s3_with_an_object(size, |_| Gives::All).await;

        let mut content = store.get(&key).await.unwrap().expect("an object");
        assert_eq!(content.size(), size as u64);
        let mut read = Vec::new();
        for range in ["0-524287", "524288-1048575", "1048576-1572863"] {
            read.push(content.next().await.unwrap().expect("a range"));
            assert_eq!(all(&mut requests), [range]);
            // Whoever reads may take as long as they like.
            skip(Duration::from_secs(24 * 60 * 60)).await;
        }

        assert!(content.next().await.unwrap().is_none());
        assert_eq!(all(&mut requests), [""; 0]);
        assert!(read.concat() == object_of(size), "it is another object");
    }

    #[tokio::test]
    async fn s3_is_asked_for_the_rest_of_a_range_that_it_broke_off() {
        let size = RANGE as usize + 10;
        let breaks_off = |before| match before {
            0 | 2 => Gives::Half,
            _ => Gives::All,
        };
        let (store, key, mut requests) = s3_with_an_object(size, breaks_off).await;

        let read = read_whole(&store, &key).await.unwrap();

        assert!(read == object_of(size), "it is another object");
        let asked = all(&mut requests);
        let ranges = [
            "0-524287",
            "262144-524287",
            "524288-1048575",
            "524293-524297",
        ];
        assert_eq!(asked, ranges);
    }

    #[tokio::test]
    async fn a_read_fails_where_s3_gives_another_number_of_bytes_than_it_was_asked_for() {
        let size = RANGE as usize + 10;
        for wrong in [0, 9, 11] {
            let gives = move |before| match before {
                0 => Gives::All,
                _ => Gives::Only(wrong),
            };
            let (store, key, _) = s3_with_an_object(size, gives).await;

            let err = read_whole(&store, &key).await.unwrap_err();

            let why = format!("expected 10 bytes, got {wrong}");
            assert!(format!("{err:?}").contains(&why), "{err:?}");
        }
    }

    #[tokio::test]
    async fn a_read_never_goes_on_with_another_content() {
        // Within a range, and with the next one.
        for (first, then) in [(Gives::Half, Gives::Another), (Gives::All, Gives::Another)] {
            let gives = move |before| match before {
                0 => first,
                _ => then,
            };
            let (store, key, _) = s3_with_an_object(2 * RANGE as usize, gives).await;

            read_whole(&store, &key)
                .await
                .expect_err("the rest is of another content");
        }
    }

    #[tokio::test]
    async fn an_object_that_is_deleted_while_it_is_read_is_not_found() {
        let gives = |before| match before {
            0 => Gives::All,
            _ => Gives::Nothing("404 Not Found"),
        };
        let (store, key, _) = s3_with_an_object(2 * RANGE as usize, gives).await;

        let err = read_whole(&store, &key).await.unwrap_err();

        assert_eq!(err.code(), "files.not_found");
    }

    #[tokio::test]
    async fn an_object_that_holds_nothing_has_no_range_to_give() {
        let no_range = |_| Gives::Nothing("416 Range Not Satisfiable");
        let (store, key, mut requests) = s3_with_an_object(0, no_range).await;
        assert_eq!(read_whole(&store, &key).await.unwrap(), b"");
        assert_eq!(all(&mut requests), ["0-524287", "head"]);

        let (store, key, _) = s3_with_an_object(10, no_range).await;
        let err = store.get(&key).await.expect_err("it has 10 bytes to give");
        assert!(format!("{err:?}").contains("416"), "{err:?}");
    }

    /// Does `work` with a clock that runs far ahead of its sockets, so that
    /// waiting takes no time. It has ten minutes of that clock.
    async fn at_speed<T>(work: impl Future<Output = T>) -> T {
        time::pause();
        let clock = async {
            loop {
                time::advance(Duration::from_millis(1)).await;
            }
        };
        let done = select! {
            done = timeout(Duration::from_secs(600), work) => done.expect("it ends"),
            () = clock => unreachable!("it never stops"),
        };
        time::resume();
        done
    }

    #[tokio::test]
    async fn a_read_from_an_s3_that_is_down_says_why_it_fails() {
        let (s3, store, key) = s3_by_hand().await;
        drop(s3);

        let err = at_speed(store.get(&key)).await.expect_err("nobody answers");

        assert!(format!("{err:?}").contains("tcp connect error"), "{err:?}");
    }

    #[tokio::test]
    async fn an_s3_that_fails_is_asked_ten_times_more_and_for_nothing_else() {
        for (gives, why) in [
            (Gives::Nothing("503 Slow Down"), "503"),
            (Gives::Silence, "operation timed out"),
        ] {
            let (store, key, mut requests) = s3_with_an_object(10, move |_| gives).await;

            let err = at_speed(store.get(&key)).await.expect_err("S3 is down");

            let err = format!("{err:?}");
            assert!(err.contains(why), "{err}");
            assert!(err.contains("retry_timeout: 15s"), "{err}");
            assert_eq!(all(&mut requests), ["0-524287"; 11]);
        }
    }

    #[tokio::test]
    async fn s3_is_asked_again_once_it_has_been_silent_for_10_seconds() {
        let size = RANGE as usize + 10;
        // For each of the two ranges, it is silent at first.
        let gives = |before| match before {
            0 | 2 => Gives::Silence,
            _ => Gives::All,
        };
        let (store, key, mut requests) = s3_with_an_object(size, gives).await;
        let read = tokio::spawn(async move { read_whole(&store, &key).await });
        let mut asked = async |within| timeout(within, requests.recv()).await.ok().flatten();

        for range in ["0-524287", "524288-1048575"] {
            let soon = Duration::from_secs(5);
            assert_eq!(asked(soon).await.as_deref(), Some(range));
            skip(Duration::from_secs(8)).await;
            let too_soon = asked(Duration::from_millis(100)).await;
            assert_eq!(too_soon, None, "it may still answer");
            skip(Duration::from_secs(2)).await;
            assert_eq!(asked(soon).await.as_deref(), Some(range));
        }

        let read = read.await.unwrap().unwrap();
        assert!(read == object_of(size), "it is another object");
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

    /// What S3 answers to a listing of `objects`, each with its time, and
    /// the token of the next page, if there is one.
    fn listing(objects: &[(&str, &str)], next: Option<&str>) -> String {
        let contents: String = objects
            .iter()
            .map(|(name, at)| {
                format!(
                    "<Contents><Key>{name}</Key><LastModified>{at}</LastModified>\
                     <ETag>&quot;1&quot;</ETag><Size>1</Size>\
                     <StorageClass>STANDARD</StorageClass></Contents>"
                )
            })
            .collect();
        let more = next.map_or_else(String::new, |token| {
            format!("<NextContinuationToken>{token}</NextContinuationToken>")
        });
        let body = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
             <ListBucketResult xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\">\
             <Name>test-bucket</Name><Prefix>uploads/</Prefix><KeyCount>{}</KeyCount>\
             <MaxKeys>1000</MaxKeys><IsTruncated>{}</IsTruncated>{more}{contents}\
             </ListBucketResult>",
            objects.len(),
            next.is_some(),
        );
        format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/xml\r\ncontent-length: {}\r\n\r\n{body}",
            body.len()
        )
    }

    #[tokio::test]
    async fn a_listing_keeps_the_keys_right_under_the_prefix_from_after_its_cursor() {
        let (s3, store, _) = s3_by_hand().await;
        let after = BlobKey::parse("a").unwrap();
        let list = tokio::spawn(async move { store.list(Some(&after), 10).await });

        let (request, mut connection) = request_to(&s3).await;
        let objects = [
            ("uploads/b", "2026-12-29T10:00:00.000Z"),
            // Deeper under the prefix, and with a capital: not keys.
            ("uploads/b/c", "2026-12-29T10:00:00.000Z"),
            ("uploads/c", "2026-12-29T10:00:01.500Z"),
            ("uploads/cD", "2026-12-29T10:00:00.000Z"),
        ];
        let answer = listing(&objects, None);
        connection.write_all(answer.as_bytes()).await.unwrap();
        let page = timeout(Duration::from_secs(10), list).await;

        let asked = request.lines().next().unwrap();
        let from = "?list-type=2&prefix=uploads%2f&start-after=uploads%2fa ";
        assert!(asked.contains(from), "{asked}");
        let page = page.expect("S3 answered").unwrap().unwrap();
        let at = |seconds, nanos| Timestamp::from_timestamp(seconds, nanos).unwrap();
        let expected = [
            StoredBlob {
                key: BlobKey::parse("b").unwrap(),
                stored_at: at(1_798_538_400, 0),
            },
            StoredBlob {
                key: BlobKey::parse("c").unwrap(),
                stored_at: at(1_798_538_401, 500_000_000),
            },
        ];
        assert_eq!(page, expected);
    }

    #[tokio::test]
    async fn a_page_asks_s3_for_no_more_than_it_gives() {
        let (s3, store, _) = s3_by_hand().await;
        let list = tokio::spawn(async move { store.list(None, 2).await });

        let (request, mut connection) = request_to(&s3).await;
        let objects = [
            ("uploads/a", "2026-12-29T10:00:00.000Z"),
            ("uploads/b", "2026-12-29T10:00:00.000Z"),
        ];
        let answer = listing(&objects, Some("more"));
        connection.write_all(answer.as_bytes()).await.unwrap();
        let page = timeout(Duration::from_secs(10), list).await;

        assert!(!request.contains("start-after"), "{request}");
        let page = page.expect("S3 answered").unwrap().unwrap();
        let keys: Vec<_> = page.iter().map(|stored| stored.key.as_str()).collect();
        assert_eq!(keys, ["a", "b"]);
        let more = timeout(Duration::from_millis(300), s3.accept()).await;
        assert!(more.is_err(), "S3 was asked for the next page");
    }

    #[tokio::test]
    async fn a_listing_out_of_order_still_gives_the_first_keys_after_its_cursor() {
        let (s3, store, _) = s3_by_hand().await;
        let list = tokio::spawn(async move { store.list(None, 2).await });

        let (_, mut connection) = request_to(&s3).await;
        let at = "2026-12-29T10:00:00.000Z";
        let objects = [
            ("uploads/c", at),
            ("uploads/a", at),
            ("uploads/d", at),
            ("uploads/b", at),
        ];
        let answer = listing(&objects, None);
        connection.write_all(answer.as_bytes()).await.unwrap();
        let page = timeout(Duration::from_secs(10), list).await;

        let page = page.expect("S3 answered").unwrap().unwrap();
        let keys: Vec<_> = page.iter().map(|stored| stored.key.as_str()).collect();
        assert_eq!(keys, ["a", "b"]);
    }

    #[test]
    fn a_directory_bucket_is_known_to_list_out_of_order() {
        for (express, in_order) in [(false, true), (true, false)] {
            let store = S3BlobStore::with_builder(
                AmazonS3Builder::new()
                    .with_region("us-west-2")
                    .with_skip_signature(true)
                    .with_s3_express(express),
                &S3Settings {
                    bucket: "bento--usw2-az1--x-s3".to_owned(),
                    prefix: "uploads".to_owned(),
                    endpoint: None,
                },
            )
            .unwrap();

            assert_eq!(store.lists_in_order, in_order, "express: {express}");
        }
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
