//! `PgOrderRepository` against a real database. Ignored by default; see
//! `modules/users/infrastructure/tests/postgres.rs` for how to run them.

use kernel::{Clock, PageRequest, SystemClock};
use orders_domain::{CustomerId, Order, OrderRepository, OrderStatus};
use orders_infrastructure::PgOrderRepository;
use sqlx::PgPool;
use uuid::Uuid;

fn order(customer_id: CustomerId) -> Order {
    Order::place(customer_id, 4_200, SystemClock.now()).expect("valid order")
}

#[sqlx::test(migrator = "orders_infrastructure::MIGRATOR")]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn stores_finds_and_updates_orders(pool: PgPool) {
    let orders = PgOrderRepository::new(pool);
    let mut placed = order(CustomerId::from_uuid(Uuid::now_v7()));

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

#[sqlx::test(migrator = "orders_infrastructure::MIGRATOR")]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn lists_only_the_customers_orders(pool: PgPool) {
    let orders = PgOrderRepository::new(pool);
    let customer = CustomerId::from_uuid(Uuid::now_v7());
    let mine = order(customer);
    orders.insert(&mine).await.expect("insert mine");
    orders
        .insert(&order(CustomerId::from_uuid(Uuid::now_v7())))
        .await
        .expect("insert other");

    let listed = orders
        .list_by_customer(customer, PageRequest::default())
        .await
        .expect("list");

    assert_eq!(listed, vec![mine]);
}

#[sqlx::test(migrator = "orders_infrastructure::MIGRATOR")]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn updating_a_missing_order_is_not_found(pool: PgPool) {
    let orders = PgOrderRepository::new(pool);

    let err = orders
        .update(&order(CustomerId::from_uuid(Uuid::now_v7())))
        .await
        .expect_err("missing order");

    assert_eq!(err.code(), "orders.not_found");
}
