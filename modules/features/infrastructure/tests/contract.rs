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
use kernel::{
    Actor, AppError, Change, ChangeFilter, Clock, PageRequest, SystemClock, TimeDelta, Timestamp,
};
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
        a_save_decided_on_the_stored_rollout_is_kept,
        a_save_decided_on_an_older_rollout_changes_nothing,
        a_save_decided_on_a_time_before_any_stored_changes_nothing,
        a_save_decided_before_a_user_was_forgotten_changes_nothing,
        saves_decided_on_one_read_at_once_keep_one,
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

/// Saves `state`, with the record of setting it, whatever is stored.
async fn save(store: &dyn Store, state: &FeatureState) -> Change {
    let change = set_by(state);
    store.save(state, None, &change).await.expect("save");
    change
}

/// Saves `state`, decided on the rollout that was set at `read`, with the
/// record of setting it: returns the record, and what the save answered.
async fn save_read(
    store: &dyn Store,
    state: &FeatureState,
    read: Timestamp,
) -> (Change, Result<(), AppError>) {
    let change = set_by(state);
    let saved = store.save(state, Some(read), &change).await;
    (change, saved)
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

/// An admin reads a rollout and changes it: decided on the rollout that is
/// stored, the change is kept, with its record.
async fn a_save_decided_on_the_stored_rollout_is_kept(store: &dyn Store) {
    let ada = Uuid::now_v7();
    let read = state(
        "orders:Reorder",
        Rollout::new(false, 10, [ada]).expect("valid"),
    );
    let first = save(store, &read).await;
    let change = FeatureState {
        updated_at: read.updated_at + TimeDelta::minutes(1),
        ..state(
            "orders:Reorder",
            Rollout::new(true, 0, [ada]).expect("valid"),
        )
    };

    let (record, saved) = save_read(store, &change, read.updated_at).await;

    saved.expect("the stored rollout is the one that was read");
    assert_eq!(
        store.find("orders:Reorder").await.expect("find"),
        Some(change)
    );
    assert_eq!(
        recorded(store, &ChangeFilter::default()).await,
        [record, first]
    );
}

/// Two admins read one rollout and change it: the first change is kept,
/// and the second, decided on a rollout set again since, changes and
/// records nothing. Nor does a change decided on a rollout that is not
/// stored.
async fn a_save_decided_on_an_older_rollout_changes_nothing(store: &dyn Store) {
    let read = state(
        "orders:Reorder",
        Rollout::new(false, 10, []).expect("valid"),
    );
    let mut records = vec![save(store, &read).await];
    let first = FeatureState {
        updated_at: read.updated_at + TimeDelta::minutes(1),
        ..state(
            "orders:Reorder",
            Rollout::new(false, 20, []).expect("valid"),
        )
    };
    let second = FeatureState {
        updated_at: read.updated_at + TimeDelta::minutes(2),
        ..state("orders:Reorder", Rollout::off())
    };
    let (record, saved) = save_read(store, &first, read.updated_at).await;
    saved.expect("the first change");
    records.insert(0, record);

    let (_, stale) = save_read(store, &second, read.updated_at).await;
    let never_set = state(
        "files:Thumbnails",
        Rollout::new(true, 0, []).expect("valid"),
    );
    let (_, missing) = save_read(store, &never_set, read.updated_at).await;

    for (what, saved) in [("stale", stale), ("missing", missing)] {
        let err = saved.expect_err(what);
        assert_eq!(err.code(), "features.changed_concurrently", "{what}");
    }
    assert_eq!(
        store.find("orders:Reorder").await.expect("find"),
        Some(first),
        "the first change stays"
    );
    assert_eq!(store.find("files:Thumbnails").await.expect("find"), None);
    assert_eq!(
        recorded(store, &ChangeFilter::default()).await,
        records,
        "only the changes that were saved are recorded"
    );
}

/// A change decided on a version that no answer gave, from long before
/// any time a store keeps, such as the earliest that a version can name,
/// changes and records nothing, as any other version that no rollout was
/// set at: Postgres holds no time before 4714 BC.
async fn a_save_decided_on_a_time_before_any_stored_changes_nothing(store: &dyn Store) {
    let stored = state(
        "orders:Reorder",
        Rollout::new(false, 10, []).expect("valid"),
    );
    let records = vec![save(store, &stored).await];
    let change = FeatureState {
        updated_at: stored.updated_at + TimeDelta::minutes(1),
        ..state("orders:Reorder", Rollout::off())
    };

    for read in [Timestamp::MIN, Timestamp::MIN + TimeDelta::days(1_000_000)] {
        let (_, saved) = save_read(store, &change, read).await;

        let err = saved.expect_err("no rollout was set at that time");
        assert_eq!(err.code(), "features.changed_concurrently", "{read}");
    }
    assert_eq!(
        store.find("orders:Reorder").await.expect("find"),
        Some(stored),
        "the stored rollout stays"
    );
    assert_eq!(recorded(store, &ChangeFilter::default()).await, records);
}

/// An admin reads a rollout that names Ada, and Ada is deleted: a change
/// decided on that read would name her again, so it changes nothing.
async fn a_save_decided_before_a_user_was_forgotten_changes_nothing(store: &dyn Store) {
    let (ada, bob) = (Uuid::now_v7(), Uuid::now_v7());
    let read = state(
        "orders:Reorder",
        Rollout::new(false, 0, [ada, bob]).expect("valid"),
    );
    let records = vec![save(store, &read).await];
    let at = read.updated_at + TimeDelta::minutes(1);
    store.forget_user(ada, at).await.expect("forget");
    let forgotten = FeatureState {
        rollout: Rollout::new(false, 0, [bob]).expect("valid"),
        updated_at: at,
        updated_by: None,
        ..read.clone()
    };
    let again = FeatureState {
        updated_at: at + TimeDelta::minutes(1),
        ..state(
            "orders:Reorder",
            Rollout::new(true, 0, [ada, bob]).expect("valid"),
        )
    };

    let (_, saved) = save_read(store, &again, read.updated_at).await;

    let err = saved.expect_err("decided before she was forgotten");
    assert_eq!(err.code(), "features.changed_concurrently");
    assert_eq!(
        store.find("orders:Reorder").await.expect("find"),
        Some(forgotten),
        "she stays out"
    );
    assert_eq!(recorded(store, &ChangeFilter::default()).await, records);
}

/// Eight admins read one rollout and save a change of it at once, each set
/// at a time of its own: one is kept, whichever comes first, with its
/// record, and the others change nothing. In Postgres, up to five of them,
/// as many as a test's pool connects, wait on one another for the row.
async fn saves_decided_on_one_read_at_once_keep_one(store: &dyn Store) {
    let read = state("orders:Reorder", Rollout::off());
    let first = save(store, &read).await;
    let changes: Vec<FeatureState> = (1..=8_u8)
        .map(|n| FeatureState {
            updated_at: read.updated_at + TimeDelta::minutes(i64::from(n)),
            ..state("orders:Reorder", Rollout::new(false, n, []).expect("valid"))
        })
        .collect();
    let records: Vec<Change> = changes.iter().map(set_by).collect();
    let write = |n: usize| store.save(&changes[n], Some(read.updated_at), &records[n]);

    let written = tokio::join!(
        write(0),
        write(1),
        write(2),
        write(3),
        write(4),
        write(5),
        write(6),
        write(7)
    );

    let written = [
        written.0, written.1, written.2, written.3, written.4, written.5, written.6, written.7,
    ];
    let mut kept = Vec::new();
    for ((change, record), result) in changes.iter().zip(&records).zip(&written) {
        match result {
            Ok(()) => kept.push((change.clone(), record.clone())),
            Err(err) => assert_eq!(err.code(), "features.changed_concurrently", "{err:?}"),
        }
    }
    let [(change, record)]: [(FeatureState, Change); 1] = kept
        .try_into()
        .unwrap_or_else(|kept: Vec<_>| panic!("one change is kept, not {}", kept.len()));
    assert_eq!(
        store.find("orders:Reorder").await.expect("find"),
        Some(change),
        "the kept change stays"
    );
    assert_eq!(
        recorded(store, &ChangeFilter::default()).await,
        [record, first],
        "with its record, alone"
    );
}
