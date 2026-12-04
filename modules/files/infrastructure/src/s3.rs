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
    /// The prefix's segments, without empty ones.
    prefix: Vec<String>,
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
        Ok(Self {
            store: builder.build().map_err(AppError::internal)?,
            prefix: settings
                .prefix
                .split('/')
                .filter(|segment| !segment.is_empty())
                .map(str::to_owned)
                .collect(),
        })
    }

    fn path(&self, key: &BlobKey) -> Path {
        Path::from_iter(self.prefix.iter().map(String::as_str).chain([key.as_str()]))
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
