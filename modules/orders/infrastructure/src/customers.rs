use std::{sync::Arc, time::Duration};

use async_trait::async_trait;
use kernel::AppError;
use orders_domain::{CustomerDirectory, CustomerId};
use platform::cache::Cache;

/// Remembers in the orders module's cache which customers exist, so that
/// placing orders asks another directory, such as the users module, once
/// per customer rather than once per order.
///
/// Only "exists" is remembered, since someone who is not a customer yet
/// may sign up at any moment, so "does not exist" is asked again every
/// time. A user who is deleted still counts as a customer here for up to
/// [`TTL`](Self::TTL): only to a request that their access token let in,
/// and that token is refused once the erasure of their data begins. An
/// order that such a request places is deleted by the erasure's last pass
/// (ADR 0042).
///
/// The cache only saves work: when it fails, the other directory answers.
/// Its failures are logged at debug level, since the cache logs its own: a
/// [`RedisCache`](platform::cache::RedisCache) logs an outage when it starts
/// and when it ends, and a command that its server refuses, such as a `GET`
/// that an ACL does not allow, at WARN, once every 5 seconds at most.
pub struct CachedCustomerDirectory {
    inner: Arc<dyn CustomerDirectory>,
    cache: Arc<dyn Cache>,
}

impl CachedCustomerDirectory {
    /// How long an answer is remembered.
    pub const TTL: Duration = Duration::from_secs(10 * 60);

    pub fn new(inner: Arc<dyn CustomerDirectory>, cache: Arc<dyn Cache>) -> Self {
        Self { inner, cache }
    }

    fn key(id: CustomerId) -> String {
        format!("customer-exists:{}", id.as_uuid())
    }
}

#[async_trait]
impl CustomerDirectory for CachedCustomerDirectory {
    async fn exists(&self, id: CustomerId) -> Result<bool, AppError> {
        let key = Self::key(id);
        match self.cache.get(&key).await {
            Ok(Some(_)) => return Ok(true),
            Ok(None) => {}
            Err(err) => {
                tracing::debug!(error = ?err, "the orders cache failed; asking the directory")
            }
        }
        let exists = self.inner.exists(id).await?;
        if exists && let Err(err) = self.cache.set(&key, b"1", Self::TTL).await {
            tracing::debug!(error = ?err, "the orders cache failed; the answer is not remembered");
        }
        Ok(exists)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use platform::cache::MemoryCache;
    use uuid::Uuid;

    use super::*;

    /// Says every customer exists, and counts how often it was asked.
    #[derive(Default)]
    struct Counting(AtomicUsize);

    #[async_trait]
    impl CustomerDirectory for Counting {
        async fn exists(&self, _id: CustomerId) -> Result<bool, AppError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(true)
        }
    }

    /// A cache server that is down.
    struct Down;

    #[async_trait]
    impl Cache for Down {
        async fn get(&self, _key: &str) -> Result<Option<Vec<u8>>, AppError> {
            Err(AppError::internal("connection refused"))
        }

        async fn set(&self, _key: &str, _value: &[u8], _ttl: Duration) -> Result<(), AppError> {
            Err(AppError::internal("connection refused"))
        }

        async fn delete(&self, _key: &str) -> Result<(), AppError> {
            Err(AppError::internal("connection refused"))
        }
    }

    #[tokio::test]
    async fn a_customer_who_exists_is_looked_up_once() {
        let inner = Arc::new(Counting::default());
        let customers =
            CachedCustomerDirectory::new(inner.clone(), Arc::new(MemoryCache::default()));
        let ada = CustomerId::from_uuid(Uuid::now_v7());

        for _ in 0..3 {
            assert!(customers.exists(ada).await.unwrap());
        }

        assert_eq!(inner.0.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn without_its_cache_the_directory_still_answers() {
        let inner = Arc::new(Counting::default());
        let customers = CachedCustomerDirectory::new(inner.clone(), Arc::new(Down));
        let ada = CustomerId::from_uuid(Uuid::now_v7());

        assert!(customers.exists(ada).await.unwrap());
        assert!(customers.exists(ada).await.unwrap());

        assert_eq!(inner.0.load(Ordering::SeqCst), 2);
    }
}
