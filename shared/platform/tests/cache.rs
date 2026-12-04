//! The contract of the cache port: checks that every adapter must pass, so
//! that any of them can replace another. `kernel::contract_tests!` runs
//! each check against each adapter, as `<adapter>::<check>`.

use std::time::Duration;

use platform::cache::{Cache, MemoryCache, RedisCache, redis_connection};
use uuid::Uuid;

kernel::contract_tests! {
    checks: [
        stores_and_returns_values,
        a_missing_key_has_no_value,
        setting_again_replaces_the_value_and_its_time_to_live,
        deleting_forgets_and_a_missing_key_is_fine,
        entries_expire_after_their_time_to_live,
        keeps_any_bytes,
        keys_are_exact,
    ];

    #[tokio::test]
    memory() => MemoryCache::default();

    #[tokio::test]
    #[ignore = "needs Valkey or Redis on localhost:6379 (docker compose up -d); run with --include-ignored"]
    redis() => redis();
}

/// The Valkey of `docker-compose.yml`, read and written on one connection.
fn redis() -> RedisCache {
    let connection = redis_connection("redis://localhost:6379").expect("a valid URL");
    RedisCache::new(
        "the Valkey of docker-compose.yml",
        connection.clone(),
        connection,
    )
}

const MINUTE: Duration = Duration::from_secs(60);

/// A key no other test or run uses. Entries are set for a minute at most,
/// so a shared server forgets them.
fn key() -> String {
    format!("contract:{}", Uuid::now_v7())
}

async fn stores_and_returns_values(cache: &dyn Cache) {
    let key = key();

    cache.set(&key, b"hello", MINUTE).await.expect("set");

    assert_eq!(cache.get(&key).await.expect("get"), Some(b"hello".to_vec()));
}

async fn a_missing_key_has_no_value(cache: &dyn Cache) {
    assert_eq!(cache.get(&key()).await.expect("get"), None);
}

async fn setting_again_replaces_the_value_and_its_time_to_live(cache: &dyn Cache) {
    let key = key();
    cache
        .set(&key, b"first, and longer", Duration::from_millis(100))
        .await
        .expect("set");

    cache.set(&key, b"second", MINUTE).await.expect("set");
    tokio::time::sleep(Duration::from_millis(300)).await;

    assert_eq!(
        cache.get(&key).await.expect("get"),
        Some(b"second".to_vec())
    );
}

async fn deleting_forgets_and_a_missing_key_is_fine(cache: &dyn Cache) {
    let key = key();
    cache.set(&key, b"hello", MINUTE).await.expect("set");

    cache.delete(&key).await.expect("delete");
    cache.delete(&key).await.expect("delete");

    assert_eq!(cache.get(&key).await.expect("get"), None);
}

async fn entries_expire_after_their_time_to_live(cache: &dyn Cache) {
    let (short, zero) = (key(), key());
    cache
        .set(&short, b"hello", Duration::from_millis(100))
        .await
        .expect("set");
    // Taken as a millisecond.
    cache
        .set(&zero, b"hello", Duration::ZERO)
        .await
        .expect("set");
    assert_eq!(
        cache.get(&short).await.expect("get"),
        Some(b"hello".to_vec())
    );

    tokio::time::sleep(Duration::from_millis(300)).await;

    assert_eq!(cache.get(&short).await.expect("get"), None);
    assert_eq!(cache.get(&zero).await.expect("get"), None);
}

async fn keeps_any_bytes(cache: &dyn Cache) {
    let (empty, binary, large) = (key(), key(), key());
    let every_byte: Vec<u8> = (0..=255).collect();
    let one_mib = vec![0xa5; 1024 * 1024];

    cache.set(&empty, b"", MINUTE).await.expect("set");
    cache.set(&binary, &every_byte, MINUTE).await.expect("set");
    cache.set(&large, &one_mib, MINUTE).await.expect("set");

    assert_eq!(cache.get(&empty).await.expect("get"), Some(Vec::new()));
    assert_eq!(cache.get(&binary).await.expect("get"), Some(every_byte));
    assert_eq!(cache.get(&large).await.expect("get"), Some(one_mib));
}

async fn keys_are_exact(cache: &dyn Cache) {
    let key = key();
    let (upper, longer) = (key.to_uppercase(), format!("{key}:more"));
    cache.set(&key, b"key", MINUTE).await.expect("set");
    cache.set(&upper, b"upper", MINUTE).await.expect("set");
    cache.set(&longer, b"longer", MINUTE).await.expect("set");

    cache.delete(&upper).await.expect("delete");

    assert_eq!(cache.get(&key).await.expect("get"), Some(b"key".to_vec()));
    assert_eq!(cache.get(&upper).await.expect("get"), None);
    assert_eq!(
        cache.get(&longer).await.expect("get"),
        Some(b"longer".to_vec())
    );
}
