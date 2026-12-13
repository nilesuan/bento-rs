//! The contracts of the orders ports: checks that every adapter must pass,
//! so that any of them can replace another. `kernel::contract_tests!` runs
//! each check against each adapter, as `orders::<adapter>::<check>` and
//! `customers::<adapter>::<check>`.
//! Postgres is ignored by default; see
//! `modules/users/infrastructure/tests/contract.rs`.

// These are tests: a panic in one, or in a helper of one, fails that
// test, as it should (ADR 0063).
#![allow(clippy::indexing_slicing, clippy::panic, clippy::string_slice)]

use std::{
    collections::HashSet,
    sync::{Arc, RwLock},
};

use async_trait::async_trait;
use kernel::{AppError, Clock, PageRequest, SystemClock, TimeAndId, TimeDelta, Timestamp};
use orders_domain::{CustomerDirectory, CustomerId, Order, OrderRepository, OrderStatus};
use orders_infrastructure::{CachedCustomerDirectory, InMemoryOrderRepository, PgOrderRepository};
use platform::{cache::MemoryCache, testing::with_read_only_reader};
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
            a_new_order_does_not_move_the_next_page,
            updating_a_missing_order_is_not_found,
            an_update_decided_on_an_old_read_changes_nothing,
            updates_decided_on_one_read_at_once_save_one,
            deleting_a_customers_orders_leaves_the_others,
        ];

        #[tokio::test]
        in_memory() => InMemoryOrderRepository::default();

        #[sqlx::test(migrator = "orders_infrastructure::MIGRATOR")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        postgres(pool: PgPool) => PgOrderRepository::new(with_read_only_reader(pool));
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

    async fn stores_finds_and_updates_orders(orders: &dyn OrderRepository) {
        let mut placed = order(customer());

        orders.insert(&placed).await.expect("insert");
        assert_eq!(
            orders.find_by_id(placed.id()).await.expect("find"),
            Some(placed.clone())
        );

        placed.cancel(SystemClock.now()).expect("cancel");
        orders
            .update(&placed, OrderStatus::Placed)
            .await
            .expect("update");

        let stored = orders
            .find_by_id(placed.id())
            .await
            .expect("find")
            .expect("exists");
        assert_eq!(stored.status(), OrderStatus::Cancelled);
        assert_eq!(stored, placed);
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

    async fn deleting_a_customers_orders_leaves_the_others(orders: &dyn OrderRepository) {
        let (ada, bob) = (customer(), customer());
        let now = SystemClock.now();
        let placed = Order::place(ada, 1_000, now).expect("valid");
        let mut cancelled = Order::place(ada, 2_000, now).expect("valid");
        let bobs = Order::place(bob, 3_000, now).expect("valid");
        for order in [&placed, &cancelled, &bobs] {
            orders.insert(order).await.expect("insert");
        }
        cancelled.cancel(now).expect("cancel");
        orders
            .update(&cancelled, OrderStatus::Placed)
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
    }

    async fn updating_a_missing_order_is_not_found(orders: &dyn OrderRepository) {
        let err = orders
            .update(&order(customer()), OrderStatus::Placed)
            .await
            .expect_err("missing order");

        assert_eq!(err.code(), "orders.not_found");
    }

    /// Two requests read the order placed, and each cancels it: the first
    /// write wins, and the second, decided on a status the order no longer
    /// has, changes nothing.
    async fn an_update_decided_on_an_old_read_changes_nothing(orders: &dyn OrderRepository) {
        let placed = order(customer());
        orders.insert(&placed).await.expect("insert");
        let (mut first, mut second) = (placed.clone(), placed.clone());
        let now = SystemClock.now();
        first.cancel(now).expect("cancel");
        second.cancel(now + TimeDelta::seconds(1)).expect("cancel");

        orders
            .update(&first, OrderStatus::Placed)
            .await
            .expect("the first write");
        let err = orders
            .update(&second, OrderStatus::Placed)
            .await
            .expect_err("the second write");

        assert_eq!(err.code(), "orders.changed_concurrently");
        assert_eq!(
            orders.find_by_id(placed.id()).await.expect("find"),
            Some(first),
            "the first write stays, with its cancelledAt"
        );
    }

    /// Eight requests read the order placed, and cancel it at once, each at
    /// a time of its own: one write is saved, whichever comes first, and the
    /// others change nothing. In Postgres, up to five of them, as many as a
    /// test's pool connects, wait on one another for the row.
    async fn updates_decided_on_one_read_at_once_save_one(orders: &dyn OrderRepository) {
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
        let write = |n: usize| orders.update(&cancelled[n], OrderStatus::Placed);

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
        for (copy, result) in cancelled.iter().zip(&written) {
            match result {
                Ok(()) => saved.push(copy.clone()),
                Err(err) => assert_eq!(err.code(), "orders.changed_concurrently", "{err:?}"),
            }
        }
        assert_eq!(saved.len(), 1, "one write is saved: {written:?}");
        assert_eq!(
            orders.find_by_id(placed.id()).await.expect("find"),
            saved.pop(),
            "the saved write stays, with its cancelledAt"
        );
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
