//! The contracts of the orders ports: checks that every adapter must pass,
//! so that any of them can replace another. `kernel::contract_tests!` runs
//! each check against each adapter, as `orders::<adapter>::<check>` and
//! `customers::<adapter>::<check>`.
//! Postgres is ignored by default; see
//! `modules/users/infrastructure/tests/contract.rs`.

use std::{
    collections::HashSet,
    sync::{Arc, RwLock},
};

use async_trait::async_trait;
use chrono::{DateTime, TimeDelta, Utc};
use kernel::{AppError, Clock, PageRequest, SystemClock};
use orders_domain::{CustomerDirectory, CustomerId, Order, OrderRepository, OrderStatus};
use orders_infrastructure::{
    CachedCustomerDirectory, InMemoryOrderRepository, PgOrderRepository, UsersCustomerDirectory,
};
use platform::{cache::MemoryCache, testing::with_read_only_reader};
use sqlx::PgPool;
use users_contracts::{UserDirectory, UserSummary};
use uuid::Uuid;

/// Where orders are kept.
mod orders {
    use super::*;

    kernel::contract_tests! {
        checks: [
            stores_finds_and_updates_orders,
            lists_only_the_customers_orders_oldest_first,
            pages_through_a_customers_orders,
            updating_a_missing_order_is_not_found,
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

    fn order_at(customer_id: CustomerId, at: DateTime<Utc>) -> Order {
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
        orders.update(&placed).await.expect("update");

        let stored = orders
            .find_by_id(placed.id())
            .await
            .expect("find")
            .expect("exists");
        assert_eq!(stored.status(), OrderStatus::Cancelled);
        assert_eq!(stored, placed);
    }

    async fn lists_only_the_customers_orders_oldest_first(orders: &dyn OrderRepository) {
        let ada = customer();
        let now = SystemClock.now();
        let newer = order_at(ada, now);
        let older = order_at(ada, now - TimeDelta::hours(1));
        orders.insert(&newer).await.expect("insert newer");
        orders.insert(&older).await.expect("insert older");
        orders
            .insert(&order(customer()))
            .await
            .expect("insert other");

        let listed = orders
            .list_by_customer(ada, PageRequest::default())
            .await
            .expect("list");

        assert_eq!(listed, vec![older, newer]);
    }

    async fn pages_through_a_customers_orders(orders: &dyn OrderRepository) {
        let ada = customer();
        let first = order(ada);
        let second = order(ada);
        orders.insert(&first).await.expect("insert first");
        orders.insert(&second).await.expect("insert second");

        let page = PageRequest::new(Some(1), Some(1)).expect("valid page");

        assert_eq!(
            orders.list_by_customer(ada, page).await.expect("list"),
            vec![second]
        );
    }

    async fn updating_a_missing_order_is_not_found(orders: &dyn OrderRepository) {
        let err = orders
            .update(&order(customer()))
            .await
            .expect_err("missing order");

        assert_eq!(err.code(), "orders.not_found");
    }
}

/// Who the customers are: the users module's users, asked through its
/// contract, with or without the orders cache in front.
mod customers {
    use super::*;

    kernel::contract_tests! {
        checks: [
            a_customer_exists_when_the_user_does,
            someone_who_signs_up_later_is_a_customer_from_then_on,
        ];

        #[tokio::test]
        users() => Customers::new(|users| Arc::new(UsersCustomerDirectory::new(users)));

        #[tokio::test]
        cached() => Customers::new(|users| {
            Arc::new(CachedCustomerDirectory::new(
                Arc::new(UsersCustomerDirectory::new(users)),
                Arc::new(MemoryCache::default()),
            ))
        });
    }

    /// The users module, as far as a directory can tell: who has signed up.
    #[derive(Default)]
    struct Users(RwLock<HashSet<Uuid>>);

    #[async_trait]
    impl UserDirectory for Users {
        async fn find_user(&self, id: Uuid) -> Result<Option<UserSummary>, AppError> {
            let known = self.0.read().expect("not poisoned").contains(&id);
            Ok(known.then(|| UserSummary {
                id,
                email: format!("{id}@example.com"),
                name: "Ada".to_owned(),
            }))
        }

        async fn find_user_by_email(&self, _email: &str) -> Result<Option<UserSummary>, AppError> {
            Ok(None)
        }
    }

    /// A directory, and the users it answers about.
    struct Customers {
        users: Arc<Users>,
        directory: Arc<dyn CustomerDirectory>,
    }

    impl Customers {
        fn new(
            directory: impl FnOnce(Arc<dyn UserDirectory>) -> Arc<dyn CustomerDirectory>,
        ) -> Self {
            let users = Arc::new(Users::default());
            Self {
                directory: directory(users.clone()),
                users,
            }
        }

        fn sign_up(&self, id: Uuid) -> CustomerId {
            self.users.0.write().expect("not poisoned").insert(id);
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
