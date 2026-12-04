//! The contract of [`OrderRepository`], run against both adapters: the
//! in-memory one, and `PgOrderRepository` against a real database (ignored
//! by default; see `modules/users/infrastructure/tests/contract.rs`).

use chrono::{DateTime, TimeDelta, Utc};
use kernel::{Clock, PageRequest, SystemClock};
use orders_domain::{CustomerId, Order, OrderRepository, OrderStatus};
use orders_infrastructure::{InMemoryOrderRepository, PgOrderRepository};
use sqlx::PgPool;
use uuid::Uuid;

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
    postgres(pool: PgPool) => PgOrderRepository::new(pool);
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
