//! The contracts of the orders ports: checks that every adapter must pass,
//! so that any of them can replace another. `kernel::contract_tests!` runs
//! each check against each adapter, as `orders::<adapter>::<check>` and
//! `customers::<adapter>::<check>`. The adapters of [`OrderRepository`]
//! keep the records of cancels that its `update` saves, and read them as a
//! [`ChangeLog`].
//!
//! The runs on Postgres are ignored by default, because they need it:
//! `DATABASE_URL` must point at a server where the user may create
//! databases (`docker compose up -d` gives you one). Run them with
//! `cargo test -- --include-ignored`; CI does.

// These are tests: a panic in one, or in a helper of one, fails that
// test, as it should (ADR 0063).
#![allow(clippy::indexing_slicing, clippy::panic, clippy::string_slice)]

use std::{
    collections::HashSet,
    sync::{Arc, RwLock},
};

use async_trait::async_trait;
use kernel::{
    Actor, AppError, Change, ChangeFilter, Clock, CursorKey as _, PageRequest, SystemClock,
    TenantId, TimeAndId, TimeDelta, Timestamp,
};
use orders_domain::{
    ChangeLog, CustomerDirectory, CustomerId, Order, OrderRepository, OrderStatus,
    authorization::{self, CANCEL_ORDER},
};
use orders_infrastructure::{
    CachedCustomerDirectory, InMemoryOrderRepository, PgOrderRepository, TABLES,
};
use platform::{
    cache::MemoryCache,
    tenants::working_for,
    testing::{with_read_only_reader, with_tenants},
};
use sqlx::PgPool;
use uuid::Uuid;

/// Where orders are kept.
mod orders {
    use super::*;

    kernel::contract_tests! {
        checks: [
            stores_finds_and_updates_orders,
            lists_only_the_customers_orders_newest_first,
            pages_through_a_customers_orders_both_ways,
            a_cursor_from_before_4714_bc_is_older_than_every_order,
            a_new_order_does_not_move_the_next_page,
            updating_a_missing_order_is_not_found,
            an_update_decided_on_an_old_read_changes_nothing,
            updates_decided_on_one_read_at_once_save_one,
            deleting_a_customers_orders_leaves_the_others,
            records_who_cancelled_each_order,
            a_duplicate_record_leaves_the_order_as_it_was,
        ];

        #[tokio::test]
        in_memory() => InMemoryOrderRepository::default();

        #[sqlx::test(migrator = "orders_infrastructure::MIGRATOR")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        postgres(pool: PgPool) => PgOrderRepository::new(with_read_only_reader(pool));
    }

    /// The same in a tenant, as a server with tenants has it: Postgres hides
    /// all other rows from its login.
    mod in_a_tenant {
        use super::*;

        kernel::contract_tests! {
            checks: [
                stores_finds_and_updates_orders,
                lists_only_the_customers_orders_newest_first,
                pages_through_a_customers_orders_both_ways,
                updating_a_missing_order_is_not_found,
                an_update_decided_on_an_old_read_changes_nothing,
                updates_decided_on_one_read_at_once_save_one,
                deleting_a_customers_orders_leaves_the_others,
                records_who_cancelled_each_order,
                a_duplicate_record_leaves_the_order_as_it_was,
            ];

            #[sqlx::test(migrator = "orders_infrastructure::MIGRATOR")]
            #[ignore = "needs DATABASE_URL; run with --include-ignored"]
            postgres(pool: PgPool) => PgOrderRepository::new(
                with_tenants(&pool, TABLES).await.of_tenant(TenantId::generate())
            );
        }
    }

    /// What two tenants see of each other: nothing.
    mod tenants {
        use super::*;

        kernel::contract_tests! {
            checks: [each_tenant_has_its_own_orders_and_records];

            #[tokio::test]
            in_memory() => InMemoryOrderRepository::default();

            #[sqlx::test(migrator = "orders_infrastructure::MIGRATOR")]
            #[ignore = "needs DATABASE_URL; run with --include-ignored"]
            postgres(pool: PgPool) => PgOrderRepository::new(with_tenants(&pool, TABLES).await);
        }
    }

    fn customer() -> CustomerId {
        CustomerId::from_uuid(Uuid::now_v7())
    }

    fn order_at(customer_id: CustomerId, at: Timestamp) -> Order {
        Order::place(customer_id, 4_200, at).expect("valid order")
    }

    fn order(customer_id: CustomerId) -> Order {
        order_at(customer_id, SystemClock.now())
    }

    /// An adapter of both ports, as each of ours is: the records are read
    /// from the store that saves them.
    trait Store: OrderRepository + ChangeLog {}
    impl<T: OrderRepository + ChangeLog> Store for T {}

    /// The record of `by` cancelling `order`, when the order says it was
    /// cancelled.
    fn cancelled_by(by: &Actor, order: &Order) -> Change {
        let at = order.cancelled_at().expect("a cancelled order");
        Change::new(by, CANCEL_ORDER, authorization::order(order.id()), at)
            .principal(order.customer_id().as_uuid())
    }

    /// Someone other than the customer, such as an admin.
    fn admin() -> Actor {
        Actor::user(Uuid::now_v7())
    }

    async fn recorded(orders: &dyn Store, filter: &ChangeFilter) -> Vec<Change> {
        ChangeLog::list(orders, filter, PageRequest::first(100).expect("a page"))
            .await
            .expect("the changes")
            .into_items()
    }

    /// Of one customer who is in two tenants, and an admin in each: what is
    /// done in one shows in no other, nor outside of them, and changes
    /// nothing there.
    async fn each_tenant_has_its_own_orders_and_records(orders: &dyn Store) {
        let (acme, globex) = (TenantId::generate(), TenantId::generate());
        let ada = customer();
        let placed = order(ada);
        let mut cancelled = placed.clone();
        cancelled.cancel(SystemClock.now()).expect("cancel");
        let cancel = cancelled_by(&admin(), &cancelled);
        working_for(acme, orders.insert(&placed))
            .await
            .expect("insert");

        for whom in [Some(globex), None] {
            working_for(whom, async {
                assert_eq!(orders.find_by_id(placed.id()).await.expect("find"), None);
                let listed = orders.list_by_customer(ada, PageRequest::default()).await;
                assert!(listed.expect("list").items().is_empty());
                let err = orders
                    .update(&cancelled, OrderStatus::Placed, Some(&cancel))
                    .await
                    .expect_err("it is not there");
                assert_eq!(err.code(), "orders.not_found");
                assert_eq!(orders.delete_by_customer(ada).await.expect("delete"), 0);
            })
            .await;
        }
        working_for(acme, async {
            let found = orders.find_by_id(placed.id()).await.expect("find");
            assert_eq!(found, Some(placed.clone()), "as it was");
            orders
                .update(&cancelled, OrderStatus::Placed, Some(&cancel))
                .await
                .expect("update");
            assert_eq!(recorded(orders, &ChangeFilter::default()).await, [cancel]);
        })
        .await;
        for whom in [Some(globex), None] {
            let theirs = working_for(whom, recorded(orders, &ChangeFilter::default())).await;
            assert!(theirs.is_empty(), "{theirs:?}");
        }
    }

    async fn stores_finds_and_updates_orders(orders: &dyn Store) {
        let mut placed = order(customer());

        orders.insert(&placed).await.expect("insert");
        assert_eq!(
            orders.find_by_id(placed.id()).await.expect("find"),
            Some(placed.clone())
        );

        placed.cancel(SystemClock.now()).expect("cancel");
        orders
            .update(&placed, OrderStatus::Placed, None)
            .await
            .expect("update");

        let stored = orders
            .find_by_id(placed.id())
            .await
            .expect("find")
            .expect("exists");
        assert_eq!(stored.status(), OrderStatus::Cancelled);
        assert_eq!(stored, placed);
        assert!(
            recorded(orders, &ChangeFilter::default()).await.is_empty(),
            "no record given, none saved"
        );
    }

    async fn lists_only_the_customers_orders_newest_first(orders: &dyn OrderRepository) {
        let ada = customer();
        let now = SystemClock.now();
        let older = order_at(ada, now - TimeDelta::hours(1));
        let newer = order_at(ada, now);
        orders.insert(&older).await.expect("insert older");
        orders.insert(&newer).await.expect("insert newer");
        orders
            .insert(&order(customer()))
            .await
            .expect("insert other");

        let listed = orders
            .list_by_customer(ada, PageRequest::default())
            .await
            .expect("list");

        assert_eq!(listed.items(), [newer, older]);
    }

    /// Five orders of one customer, as the list orders them, the second and
    /// third placed at the same moment, so that a page of two ends between
    /// them; and another customer's order at that moment too.
    async fn five_orders(orders: &dyn OrderRepository, ada: CustomerId) -> Vec<Order> {
        let now = SystemClock.now();
        let mut all = Vec::new();
        for minutes_ago in [3, 2, 1, 1, 0] {
            let order = order_at(ada, now - TimeDelta::minutes(minutes_ago));
            orders.insert(&order).await.expect("insert");
            all.push(order);
        }
        let other = order_at(customer(), now - TimeDelta::minutes(1));
        orders.insert(&other).await.expect("insert other");
        all.sort_by_key(|order| TimeAndId::new(order.placed_at(), order.id().as_uuid()));
        all
    }

    async fn pages_through_a_customers_orders_both_ways(orders: &dyn OrderRepository) {
        let ada = customer();
        let all = five_orders(orders, ada).await;
        let page = |request: Result<PageRequest, AppError>| async move {
            orders
                .list_by_customer(ada, request.expect("a valid page"))
                .await
                .expect("list")
        };

        let first = page(PageRequest::first(2)).await;
        let second = page(PageRequest::after(
            first.next_cursor().expect("more").clone(),
            2,
        ))
        .await;
        let third = page(PageRequest::after(
            second.next_cursor().expect("more").clone(),
            2,
        ))
        .await;

        assert_eq!(
            all[1].placed_at(),
            all[2].placed_at(),
            "a tie between pages"
        );
        assert_eq!(first.items(), &all[..2]);
        assert_eq!(second.items(), &all[2..4], "past a tie, by id");
        assert_eq!(third.items(), &all[4..], "only this customer's");
        assert_eq!(third.next_cursor(), None);

        let back = page(PageRequest::before(
            third.previous_cursor().expect("before").clone(),
            2,
        ))
        .await;
        assert_eq!(back, second, "the same page, cursors included");
        let across = page(PageRequest::after(
            first.next_cursor().expect("more").clone(),
            1,
        ))
        .await;
        assert_eq!(across.items(), &all[2..3], "on past a tie, by id");
        let tie = page(PageRequest::before(
            second.previous_cursor().expect("before").clone(),
            1,
        ))
        .await;
        assert_eq!(tie.items(), &all[1..2], "back before a tie, by id");
        let last = page(PageRequest::last(2)).await;
        assert_eq!(last.items(), &all[3..]);
    }

    /// A client can make up a cursor, with a time that Postgres refuses:
    /// one from before 4714 BC. No order is older than it.
    async fn a_cursor_from_before_4714_bc_is_older_than_every_order(orders: &dyn OrderRepository) {
        let ada = customer();
        let all = five_orders(orders, ada).await;
        let cursor = TimeAndId::new(Timestamp::MIN, Uuid::nil()).to_cursor();
        let page = |request: Result<PageRequest, AppError>| async move {
            orders
                .list_by_customer(ada, request.expect("a valid page"))
                .await
                .expect("list")
        };

        let after = page(PageRequest::after(cursor.clone(), 2)).await;
        assert!(after.items().is_empty() && !after.has_next());

        let before = page(PageRequest::before(cursor, 2)).await;
        assert_eq!(before.items(), &all[3..], "the oldest");
        assert!(before.has_previous(), "newer ones come before them");
    }

    async fn a_new_order_does_not_move_the_next_page(orders: &dyn OrderRepository) {
        let ada = customer();
        let all = five_orders(orders, ada).await;
        let first = orders
            .list_by_customer(ada, PageRequest::first(2).expect("valid"))
            .await
            .expect("list");
        let next =
            PageRequest::after(first.next_cursor().expect("more").clone(), 2).expect("valid");

        let newest = order_at(ada, all[0].placed_at() + TimeDelta::minutes(1));
        orders.insert(&newest).await.expect("insert");

        let second = orders.list_by_customer(ada, next).await.expect("list");
        assert_eq!(second.items(), &all[2..4]);
    }

    async fn deleting_a_customers_orders_leaves_the_others(orders: &dyn Store) {
        let (ada, bob) = (customer(), customer());
        let now = SystemClock.now();
        let placed = Order::place(ada, 1_000, now).expect("valid");
        let mut cancelled = Order::place(ada, 2_000, now).expect("valid");
        let bobs = Order::place(bob, 3_000, now).expect("valid");
        for order in [&placed, &cancelled, &bobs] {
            orders.insert(order).await.expect("insert");
        }
        cancelled.cancel(now).expect("cancel");
        let cancel = cancelled_by(&admin(), &cancelled);
        orders
            .update(&cancelled, OrderStatus::Placed, Some(&cancel))
            .await
            .expect("update");

        assert_eq!(orders.delete_by_customer(ada).await.expect("delete"), 2);
        assert_eq!(
            orders.delete_by_customer(ada).await.expect("delete again"),
            0,
            "deleting twice changes nothing"
        );

        for order in [&placed, &cancelled] {
            assert_eq!(orders.find_by_id(order.id()).await.expect("find"), None);
        }
        assert_eq!(
            orders.find_by_id(bobs.id()).await.expect("find"),
            Some(bobs)
        );
        assert_eq!(
            recorded(orders, &ChangeFilter::default()).await,
            [cancel],
            "a record outlives the order it names"
        );
    }

    async fn updating_a_missing_order_is_not_found(orders: &dyn Store) {
        let mut missing = order(customer());
        missing.cancel(SystemClock.now()).expect("cancel");
        let cancel = cancelled_by(&admin(), &missing);

        let err = orders
            .update(&missing, OrderStatus::Placed, Some(&cancel))
            .await
            .expect_err("missing order");

        assert_eq!(err.code(), "orders.not_found");
        assert!(
            recorded(orders, &ChangeFilter::default()).await.is_empty(),
            "nothing changed, nothing recorded"
        );
    }

    /// Two requests read the order placed, and each cancels it, with a
    /// record of it: the first write wins, and the second, decided on a
    /// status the order no longer has, changes nothing, and saves no
    /// record.
    async fn an_update_decided_on_an_old_read_changes_nothing(orders: &dyn Store) {
        let placed = order(customer());
        orders.insert(&placed).await.expect("insert");
        let (mut first, mut second) = (placed.clone(), placed.clone());
        let now = SystemClock.now();
        first.cancel(now).expect("cancel");
        second.cancel(now + TimeDelta::seconds(1)).expect("cancel");
        let (firsts, seconds) = (
            cancelled_by(&admin(), &first),
            cancelled_by(&admin(), &second),
        );

        orders
            .update(&first, OrderStatus::Placed, Some(&firsts))
            .await
            .expect("the first write");
        let err = orders
            .update(&second, OrderStatus::Placed, Some(&seconds))
            .await
            .expect_err("the second write");

        assert_eq!(err.code(), "orders.changed_concurrently");
        assert_eq!(
            orders.find_by_id(placed.id()).await.expect("find"),
            Some(first),
            "the first write stays, with its cancelledAt"
        );
        assert_eq!(
            recorded(orders, &ChangeFilter::default()).await,
            [firsts],
            "only the write that was saved is recorded"
        );
    }

    /// Eight requests read the order placed, and cancel it at once, each at
    /// a time of its own and with a record of its own: one write is saved,
    /// whichever comes first, with its record, and the others change
    /// nothing. In Postgres, up to five of them, as many as a test's pool
    /// connects, wait on one another for the row.
    async fn updates_decided_on_one_read_at_once_save_one(orders: &dyn Store) {
        let placed = order(customer());
        orders.insert(&placed).await.expect("insert");
        let now = SystemClock.now();
        let cancelled: Vec<Order> = (0..8)
            .map(|second| {
                let mut copy = placed.clone();
                copy.cancel(now + TimeDelta::seconds(second))
                    .expect("cancel");
                copy
            })
            .collect();
        let records: Vec<Change> = cancelled
            .iter()
            .map(|copy| cancelled_by(&admin(), copy))
            .collect();
        let write = |n: usize| orders.update(&cancelled[n], OrderStatus::Placed, Some(&records[n]));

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
        let mut saved = Vec::new();
        let mut saved_records = Vec::new();
        for ((copy, record), result) in cancelled.iter().zip(&records).zip(&written) {
            match result {
                Ok(()) => {
                    saved.push(copy.clone());
                    saved_records.push(record.clone());
                }
                Err(err) => assert_eq!(err.code(), "orders.changed_concurrently", "{err:?}"),
            }
        }
        assert_eq!(saved.len(), 1, "one write is saved: {written:?}");
        assert_eq!(
            orders.find_by_id(placed.id()).await.expect("find"),
            saved.pop(),
            "the saved write stays, with its cancelledAt"
        );
        assert_eq!(
            recorded(orders, &ChangeFilter::default()).await,
            saved_records,
            "and its record, alone"
        );
    }

    async fn records_who_cancelled_each_order(orders: &dyn Store) {
        let (admin, robot) = (Uuid::now_v7(), Uuid::now_v7());
        let (ada, bob) = (customer(), customer());
        let now = SystemClock.now();
        let mut records = Vec::new();
        let mut cancelled = Vec::new();
        for (minutes, whose, by) in [
            (0, ada, Some(Actor::user(admin))),
            (1, bob, Some(Actor::service_account(robot))),
            // Her own: no record.
            (2, ada, None),
            (3, ada, Some(Actor::user(admin))),
        ] {
            let mut order = order_at(whose, now);
            orders.insert(&order).await.expect("insert");
            order
                .cancel(now + TimeDelta::minutes(minutes))
                .expect("cancel");
            let change = by.map(|by| cancelled_by(&by, &order));
            orders
                .update(&order, OrderStatus::Placed, change.as_ref())
                .await
                .expect("update");
            assert_eq!(
                orders.find_by_id(order.id()).await.expect("find"),
                Some(order.clone())
            );
            records.extend(change);
            cancelled.push(order.id());
        }
        records.reverse();

        assert_eq!(
            recorded(orders, &ChangeFilter::default()).await,
            records,
            "each record as given, the newest first, and nothing else"
        );
        let by_the_admin = ChangeFilter {
            actor: Some(admin),
            ..ChangeFilter::default()
        };
        assert_eq!(
            recorded(orders, &by_the_admin).await,
            [records[0].clone(), records[2].clone()]
        );
        let about_bob = ChangeFilter {
            principal: Some(bob.as_uuid()),
            ..ChangeFilter::default()
        };
        assert_eq!(recorded(orders, &about_bob).await, &records[1..2]);
        let on_bobs_order = ChangeFilter {
            resource: Some(authorization::order(cancelled[1])),
            ..ChangeFilter::default()
        };
        assert_eq!(recorded(orders, &on_bobs_order).await, &records[1..2]);
        let first = ChangeLog::list(
            orders,
            &ChangeFilter::default(),
            PageRequest::first(2).expect("a page"),
        )
        .await
        .expect("a page");
        let rest = ChangeLog::list(
            orders,
            &ChangeFilter::default(),
            PageRequest::after(first.next_cursor().expect("more").clone(), 2).expect("a page"),
        )
        .await
        .expect("a page");
        assert_eq!(first.items(), &records[..2]);
        assert_eq!(rest.items(), &records[2..]);
    }

    async fn a_duplicate_record_leaves_the_order_as_it_was(orders: &dyn Store) {
        let (hers, his) = (order(customer()), order(customer()));
        orders.insert(&hers).await.expect("insert hers");
        orders.insert(&his).await.expect("insert his");
        let admin = admin();
        let now = SystemClock.now();
        let (mut hers_cancelled, mut his_cancelled) = (hers.clone(), his.clone());
        hers_cancelled.cancel(now).expect("cancel");
        his_cancelled.cancel(now).expect("cancel");
        let first = cancelled_by(&admin, &hers_cancelled);
        orders
            .update(&hers_cancelled, OrderStatus::Placed, Some(&first))
            .await
            .expect("cancel hers");

        let mut duplicate = cancelled_by(&admin, &his_cancelled);
        duplicate.id = first.id;
        let err = orders
            .update(&his_cancelled, OrderStatus::Placed, Some(&duplicate))
            .await
            .expect_err("duplicate change id");

        assert_eq!(err.code(), "internal");
        assert_eq!(
            orders.find_by_id(his.id()).await.expect("find"),
            Some(his),
            "saved together or not at all"
        );
        assert_eq!(recorded(orders, &ChangeFilter::default()).await, [first]);
    }
}

/// Who the customers are, with or without the orders cache in front. In
/// the server, the users module answers through a bridge, which is tested
/// there; here a plain directory stands in for it.
mod customers {
    use super::*;

    kernel::contract_tests! {
        checks: [
            a_customer_exists_when_the_user_does,
            someone_who_signs_up_later_is_a_customer_from_then_on,
        ];

        // The stand-in itself: what every directory must do.
        #[tokio::test]
        known() => Customers::new(|known| known);

        #[tokio::test]
        cached() => Customers::new(|known| {
            Arc::new(CachedCustomerDirectory::new(
                known,
                Arc::new(MemoryCache::default()),
            ))
        });
    }

    /// The customers someone has vouched for: who has signed up.
    #[derive(Default)]
    struct Known(RwLock<HashSet<Uuid>>);

    #[async_trait]
    impl CustomerDirectory for Known {
        async fn exists(&self, id: CustomerId) -> Result<bool, AppError> {
            Ok(self.0.read().expect("not poisoned").contains(&id.as_uuid()))
        }
    }

    /// A directory, and the customers it answers about.
    struct Customers {
        known: Arc<Known>,
        directory: Arc<dyn CustomerDirectory>,
    }

    impl Customers {
        fn new(
            directory: impl FnOnce(Arc<dyn CustomerDirectory>) -> Arc<dyn CustomerDirectory>,
        ) -> Self {
            let known = Arc::new(Known::default());
            Self {
                directory: directory(known.clone()),
                known,
            }
        }

        fn sign_up(&self, id: Uuid) -> CustomerId {
            self.known.0.write().expect("not poisoned").insert(id);
            CustomerId::from_uuid(id)
        }
    }

    async fn a_customer_exists_when_the_user_does(customers: &Customers) {
        let ada = customers.sign_up(Uuid::now_v7());
        let stranger = CustomerId::from_uuid(Uuid::now_v7());

        assert!(customers.directory.exists(ada).await.expect("exists"));
        assert!(!customers.directory.exists(stranger).await.expect("exists"));
    }

    async fn someone_who_signs_up_later_is_a_customer_from_then_on(customers: &Customers) {
        let id = Uuid::now_v7();
        let later = CustomerId::from_uuid(id);
        assert!(!customers.directory.exists(later).await.expect("exists"));

        customers.sign_up(id);

        assert!(customers.directory.exists(later).await.expect("exists"));
        assert!(customers.directory.exists(later).await.expect("exists"));
    }
}
