//! The contract of `FeatureStore` and `ChangeLog`: checks that every adapter
//! must pass, so that one can replace the other. `kernel::contract_tests!`
//! runs each check against each adapter, as `<adapter>::<check>`.
//! Postgres is ignored by default; see
//! `modules/users/infrastructure/tests/contract.rs`.

// These are tests: a panic in one, or in a helper of one, fails that
// test, as it should (ADR 0063).
#![allow(clippy::indexing_slicing, clippy::panic, clippy::string_slice)]

use features_domain::{
    ChangeLog, FeatureState, FeatureStore, Rollout,
    authorization::{UPDATE_FEATURE, feature},
};
use features_infrastructure::{InMemoryFeatureStore, PgFeatureStore};
use kernel::{Actor, Change, ChangeFilter, Clock, PageRequest, SystemClock, TimeDelta};
use platform::testing::with_read_only_reader;
use sqlx::PgPool;
use uuid::Uuid;

kernel::contract_tests! {
    checks: [
        a_feature_never_set_has_no_state,
        keeps_a_rollout_as_it_was_set,
        setting_a_rollout_again_replaces_it,
        lists_every_state_by_name,
        a_deleted_user_leaves_every_rollout_that_named_them,
        records_who_set_each_rollout,
    ];

    #[tokio::test]
    in_memory() => InMemoryFeatureStore::default();

    #[sqlx::test(migrator = "features_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    postgres(pool: PgPool) => PgFeatureStore::new(with_read_only_reader(pool));
}

/// The two ports, which both adapters implement on one store.
trait Store: FeatureStore + ChangeLog {}
impl<T: FeatureStore + ChangeLog> Store for T {}

/// The record of setting `state`, by whoever it says set it.
fn set_by(state: &FeatureState) -> Change {
    let actor = state.updated_by.map_or_else(Actor::system, Actor::user);
    Change::new(
        &actor,
        UPDATE_FEATURE,
        feature(&state.name),
        state.updated_at,
    )
}

/// Saves `state`, with the record of setting it.
async fn save(store: &dyn Store, state: &FeatureState) -> Change {
    let change = set_by(state);
    store.save(state, &change).await.expect("save");
    change
}

/// Every change that `filter` lists, the newest first.
async fn recorded(store: &dyn Store, filter: &ChangeFilter) -> Vec<Change> {
    ChangeLog::list(store, filter, PageRequest::first(100).expect("a page"))
        .await
        .expect("the changes")
        .into_items()
}

fn state(name: &str, rollout: Rollout) -> FeatureState {
    FeatureState {
        name: name.to_owned(),
        rollout,
        updated_at: SystemClock.now(),
        updated_by: Some(Uuid::now_v7()),
    }
}

async fn a_feature_never_set_has_no_state(store: &dyn Store) {
    assert_eq!(store.find("orders:Reorder").await.expect("find"), None);
    assert!(FeatureStore::list(store).await.expect("list").is_empty());
}

async fn keeps_a_rollout_as_it_was_set(store: &dyn Store) {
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

    save(store, &set).await;
    save(store, &by_the_system).await;

    assert_eq!(store.find("orders:Reorder").await.expect("find"), Some(set));
    assert_eq!(
        store.find("files:Thumbnails").await.expect("find"),
        Some(by_the_system)
    );
    assert_eq!(store.find("orders:reorder").await.expect("find"), None);
}

async fn setting_a_rollout_again_replaces_it(store: &dyn Store) {
    let first = state(
        "orders:Reorder",
        Rollout::new(false, 10, [Uuid::now_v7()]).expect("valid"),
    );
    save(store, &first).await;
    let off = FeatureState {
        updated_at: first.updated_at + TimeDelta::minutes(5),
        ..state("orders:Reorder", Rollout::off())
    };

    save(store, &off).await;

    assert_eq!(store.find("orders:Reorder").await.expect("find"), Some(off));
    assert_eq!(FeatureStore::list(store).await.expect("list").len(), 1);
}

async fn lists_every_state_by_name(store: &dyn Store) {
    for name in ["orders:Reorder", "files:Thumbnails", "billing:Refunds"] {
        save(
            store,
            &state(name, Rollout::new(true, 0, []).expect("valid")),
        )
        .await;
    }

    let names: Vec<String> = FeatureStore::list(store)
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

async fn a_deleted_user_leaves_every_rollout_that_named_them(store: &dyn Store) {
    let (ada, bob) = (Uuid::now_v7(), Uuid::now_v7());
    let named = state(
        "orders:Reorder",
        Rollout::new(false, 10, [ada, bob]).expect("valid"),
    );
    let only_ada = state(
        "files:Thumbnails",
        Rollout::new(false, 0, [ada]).expect("valid"),
    );
    let without_ada = state(
        "billing:Refunds",
        Rollout::new(false, 0, [bob]).expect("valid"),
    );
    let mut saved = Vec::new();
    for set in [&named, &only_ada, &without_ada] {
        saved.push(save(store, set).await);
    }
    let at = named.updated_at + TimeDelta::minutes(5);

    store.forget_user(ada, at).await.expect("forget");
    store
        .forget_user(ada, at + TimeDelta::minutes(1))
        .await
        .expect("forgetting twice changes nothing");

    let by_the_system = |set: &FeatureState, users| FeatureState {
        rollout: Rollout::new(false, set.rollout.percent(), users).expect("valid"),
        updated_at: at,
        updated_by: None,
        ..set.clone()
    };
    assert_eq!(
        store.find("orders:Reorder").await.expect("find"),
        Some(by_the_system(&named, vec![bob])),
        "the rest of the rollout stays"
    );
    assert_eq!(
        store.find("files:Thumbnails").await.expect("find"),
        Some(by_the_system(&only_ada, vec![]))
    );
    assert_eq!(
        store.find("billing:Refunds").await.expect("find"),
        Some(without_ada),
        "a rollout that did not name them is left as it was"
    );
    saved.reverse();
    assert_eq!(
        recorded(store, &ChangeFilter::default()).await,
        saved,
        "forgetting records nothing: the users module records the deletion"
    );
}

async fn records_who_set_each_rollout(store: &dyn Store) {
    let (ada, bob) = (Uuid::now_v7(), Uuid::now_v7());
    let now = SystemClock.now();
    let mut records = Vec::new();
    for (minutes, name, by) in [
        (0, "orders:Reorder", Some(ada)),
        (1, "files:Thumbnails", Some(bob)),
        (2, "orders:Reorder", Some(bob)),
        (3, "files:Thumbnails", None),
    ] {
        let set = FeatureState {
            updated_at: now + TimeDelta::minutes(minutes),
            updated_by: by,
            ..state(name, Rollout::new(true, 0, []).expect("valid"))
        };
        records.push(save(store, &set).await);
    }
    records.reverse();

    assert_eq!(
        recorded(store, &ChangeFilter::default()).await,
        records,
        "each record as given, the newest first, and nothing else"
    );
    let by_bob = ChangeFilter {
        actor: Some(bob),
        ..ChangeFilter::default()
    };
    assert_eq!(recorded(store, &by_bob).await, &records[1..3]);
    let about_reorder = ChangeFilter {
        resource: Some(feature("orders:Reorder")),
        ..ChangeFilter::default()
    };
    assert_eq!(
        recorded(store, &about_reorder).await,
        [records[1].clone(), records[3].clone()]
    );
    let first = ChangeLog::list(
        store,
        &ChangeFilter::default(),
        PageRequest::first(3).expect("a page"),
    )
    .await
    .expect("a page");
    let rest = ChangeLog::list(
        store,
        &ChangeFilter::default(),
        PageRequest::after(first.next_cursor().expect("more").clone(), 3).expect("a page"),
    )
    .await
    .expect("a page");
    assert_eq!(first.items(), &records[..3]);
    assert_eq!(rest.items(), &records[3..]);
}
