//! The contract of `FeatureStore`: checks that every adapter must pass, so
//! that one can replace the other. `kernel::contract_tests!` runs each check
//! against each adapter, as `<adapter>::<check>`.
//! Postgres is ignored by default; see
//! `modules/users/infrastructure/tests/contract.rs`.

use chrono::TimeDelta;
use features_domain::{FeatureState, FeatureStore, Rollout};
use features_infrastructure::{InMemoryFeatureStore, PgFeatureStore};
use kernel::{Clock, SystemClock};
use platform::testing::with_read_only_reader;
use sqlx::PgPool;
use uuid::Uuid;

kernel::contract_tests! {
    checks: [
        a_feature_never_set_has_no_state,
        keeps_a_rollout_as_it_was_set,
        setting_a_rollout_again_replaces_it,
        lists_every_state_by_name,
    ];

    #[tokio::test]
    in_memory() => InMemoryFeatureStore::default();

    #[sqlx::test(migrator = "features_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    postgres(pool: PgPool) => PgFeatureStore::new(with_read_only_reader(pool));
}

fn state(name: &str, rollout: Rollout) -> FeatureState {
    FeatureState {
        name: name.to_owned(),
        rollout,
        updated_at: SystemClock.now(),
        updated_by: Some(Uuid::now_v7()),
    }
}

async fn a_feature_never_set_has_no_state(store: &dyn FeatureStore) {
    assert_eq!(store.find("orders:Reorder").await.expect("find"), None);
    assert!(store.list().await.expect("list").is_empty());
}

async fn keeps_a_rollout_as_it_was_set(store: &dyn FeatureStore) {
    let users = [Uuid::now_v7(), Uuid::now_v7()];
    let set = state(
        "orders:Reorder",
        Rollout::new(false, 25, users).expect("valid"),
    );
    let by_the_system = FeatureState {
        updated_by: None,
        ..state(
            "files:Thumbnails",
            Rollout::new(true, 0, []).expect("valid"),
        )
    };

    store.save(&set).await.expect("save");
    store.save(&by_the_system).await.expect("save");

    assert_eq!(store.find("orders:Reorder").await.expect("find"), Some(set));
    assert_eq!(
        store.find("files:Thumbnails").await.expect("find"),
        Some(by_the_system)
    );
    assert_eq!(store.find("orders:reorder").await.expect("find"), None);
}

async fn setting_a_rollout_again_replaces_it(store: &dyn FeatureStore) {
    let first = state(
        "orders:Reorder",
        Rollout::new(false, 10, [Uuid::now_v7()]).expect("valid"),
    );
    store.save(&first).await.expect("save");
    let off = FeatureState {
        updated_at: first.updated_at + TimeDelta::minutes(5),
        ..state("orders:Reorder", Rollout::off())
    };

    store.save(&off).await.expect("save again");

    assert_eq!(store.find("orders:Reorder").await.expect("find"), Some(off));
    assert_eq!(store.list().await.expect("list").len(), 1);
}

async fn lists_every_state_by_name(store: &dyn FeatureStore) {
    for name in ["orders:Reorder", "files:Thumbnails", "billing:Refunds"] {
        store
            .save(&state(name, Rollout::new(true, 0, []).expect("valid")))
            .await
            .expect("save");
    }

    let names: Vec<String> = store
        .list()
        .await
        .expect("list")
        .into_iter()
        .map(|state| state.name)
        .collect();

    assert_eq!(
        names,
        ["billing:Refunds", "files:Thumbnails", "orders:Reorder"]
    );
}
