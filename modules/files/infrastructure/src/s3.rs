use async_trait::async_trait;
use files_domain::{BlobKey, BlobStore};
use kernel::AppError;
use object_store::{
    ObjectStoreExt, PutPayload,
    aws::{AmazonS3, AmazonS3Builder},
    path::Path,
};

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
        Self::with_builder(AmazonS3Builder::from_env(), settings)
    }

    /// With the credentials and options already set on `builder`.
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
}

#[async_trait]
impl BlobStore for S3BlobStore {
    async fn put(&self, key: &BlobKey, content: Vec<u8>) -> Result<(), AppError> {
        self.store
            .put(&self.path(key), PutPayload::from(content))
            .await
            .map_err(AppError::internal)?;
        Ok(())
    }

    async fn get(&self, key: &BlobKey) -> Result<Option<Vec<u8>>, AppError> {
        let object = match self.store.get(&self.path(key)).await {
            Ok(object) => object,
            Err(object_store::Error::NotFound { .. }) => return Ok(None),
            Err(err) => return Err(AppError::internal(err)),
        };
        let content = object.bytes().await.map_err(AppError::internal)?;
        Ok(Some(content.into()))
    }

    async fn delete(&self, key: &BlobKey) -> Result<(), AppError> {
        match self.store.delete(&self.path(key)).await {
            Ok(()) | Err(object_store::Error::NotFound { .. }) => Ok(()),
            Err(err) => Err(AppError::internal(err)),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use kernel::ErrorKind;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    use super::*;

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
    async fn read_cut_off_then(rest: String) -> (Result<Option<Vec<u8>>, AppError>, String) {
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
        let store = S3BlobStore::with_builder(
            AmazonS3Builder::new()
                .with_region("us-east-1")
                .with_skip_signature(true),
            &S3Settings {
                bucket: "test-bucket".to_owned(),
                prefix: "uploads".to_owned(),
                endpoint: Some(endpoint),
            },
        )
        .unwrap();

        let key = BlobKey::parse("report.txt").unwrap();
        let read = tokio::time::timeout(Duration::from_secs(10), store.get(&key))
            .await
            .expect("the read ends");
        let requests = tokio::time::timeout(Duration::from_secs(10), s3)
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
