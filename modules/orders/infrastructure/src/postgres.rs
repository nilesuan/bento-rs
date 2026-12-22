use async_trait::async_trait;
use kernel::{AppError, Change, ChangeFilter, Page, PageRequest, TimeAndId, Timestamp};
use orders_domain::{
    ChangeLog, CustomerId, Order, OrderError, OrderId, OrderRepository, OrderStatus,
};
use platform::database::{Database, PgTimestamp, list_changes, push_page, record_change};
use sqlx::QueryBuilder;
use uuid::Uuid;

/// The module's records of changes (ADR 0054).
const CHANGES: &str = "orders.changes";

/// [`OrderRepository`] backed by the `orders.orders` table, and
/// [`ChangeLog`] by `orders.changes`.
#[derive(Debug, Clone)]
pub struct PgOrderRepository {
    db: Database,
}

impl PgOrderRepository {
    pub fn new(db: impl Into<Database>) -> Self {
        Self { db: db.into() }
    }
}

#[derive(sqlx::FromRow)]
struct OrderRow {
    id: Uuid,
    customer_id: Uuid,
    total_cents: i64,
    status: String,
    #[sqlx(try_from = "PgTimestamp")]
    placed_at: Timestamp,
    cancelled_at: Option<PgTimestamp>,
}

impl OrderRow {
    fn into_order(self) -> Result<Order, AppError> {
        let status = match self.status.as_str() {
            "placed" => OrderStatus::Placed,
            "cancelled" => OrderStatus::Cancelled,
            other => {
                return Err(AppError::internal(format!(
                    "orders.orders row {} has an unknown status {other:?}",
                    self.id
                )));
            }
        };
        Ok(Order::restore(
            OrderId::from_uuid(self.id),
            CustomerId::from_uuid(self.customer_id),
            self.total_cents,
            status,
            self.placed_at,
            self.cancelled_at.map(Timestamp::from),
        ))
    }
}

/// How a status is stored. Must match the CHECK constraint in the migration.
fn status_column(status: OrderStatus) -> &'static str {
    match status {
        OrderStatus::Placed => "placed",
        OrderStatus::Cancelled => "cancelled",
    }
}

#[async_trait]
impl OrderRepository for PgOrderRepository {
    async fn insert(&self, order: &Order) -> Result<(), AppError> {
        sqlx::query(
            "INSERT INTO orders.orders \
             (id, customer_id, total_cents, status, placed_at, cancelled_at) \
             VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(order.id().as_uuid())
        .bind(order.customer_id().as_uuid())
        .bind(order.total_cents())
        .bind(status_column(order.status()))
        .bind(PgTimestamp::from(order.placed_at()))
        .bind(order.cancelled_at().map(PgTimestamp::from))
        .execute(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        Ok(())
    }

    async fn update(
        &self,
        order: &Order,
        read: OrderStatus,
        change: Option<&Change>,
    ) -> Result<(), AppError> {
        let mut tx = self.db.writer().begin().await.map_err(AppError::internal)?;
        // Only while the row still has the status that was read: of two
        // writes decided on the same read, the second changes nothing.
        let result = sqlx::query(
            "UPDATE orders.orders SET status = $2, cancelled_at = $3 \
             WHERE id = $1 AND status = $4",
        )
        .bind(order.id().as_uuid())
        .bind(status_column(order.status()))
        .bind(order.cancelled_at().map(PgTimestamp::from))
        .bind(status_column(read))
        .execute(&mut *tx)
        .await
        .map_err(AppError::internal)?;
        if result.rows_affected() == 0 {
            // Nothing changed: the order is missing, or its status is no
            // longer the one that was read. Nothing is recorded either: the
            // transaction rolls back as it is dropped.
            let exists = sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS (SELECT 1 FROM orders.orders WHERE id = $1)",
            )
            .bind(order.id().as_uuid())
            .fetch_one(&mut *tx)
            .await
            .map_err(AppError::internal)?;
            return Err(if exists {
                OrderError::ChangedConcurrently
            } else {
                OrderError::NotFound
            }
            .into());
        }
        if let Some(change) = change {
            record_change(&mut tx, CHANGES, change).await?;
        }
        tx.commit().await.map_err(AppError::internal)?;
        Ok(())
    }

    async fn find_by_id(&self, id: OrderId) -> Result<Option<Order>, AppError> {
        sqlx::query_as::<_, OrderRow>(
            "SELECT id, customer_id, total_cents, status, placed_at, cancelled_at \
             FROM orders.orders WHERE id = $1",
        )
        .bind(id.as_uuid())
        .fetch_optional(self.db.writer())
        .await
        .map_err(AppError::internal)?
        .map(OrderRow::into_order)
        .transpose()
    }

    // From the reader: a list may lag a moment behind the writes.
    async fn list_by_customer(
        &self,
        customer_id: CustomerId,
        page: PageRequest,
    ) -> Result<Page<Order>, AppError> {
        let mut query = QueryBuilder::new(
            "SELECT id, customer_id, total_cents, status, placed_at, cancelled_at \
             FROM orders.orders WHERE customer_id = ",
        );
        query.push_bind(customer_id.as_uuid());
        push_page(&mut query, &page, ("placed_at", "id"), true)?;
        let orders = query
            .build_query_as::<OrderRow>()
            .fetch_all(self.db.reader())
            .await
            .map_err(AppError::internal)?;
        page.try_page(orders, OrderRow::into_order, sort_key)
    }

    async fn delete_by_customer(&self, customer_id: CustomerId) -> Result<u64, AppError> {
        let result = sqlx::query("DELETE FROM orders.orders WHERE customer_id = $1")
            .bind(customer_id.as_uuid())
            .execute(self.db.writer())
            .await
            .map_err(AppError::internal)?;
        Ok(result.rows_affected())
    }
}

#[async_trait]
impl ChangeLog for PgOrderRepository {
    async fn list(
        &self,
        filter: &ChangeFilter,
        page: PageRequest,
    ) -> Result<Page<Change>, AppError> {
        list_changes(self.db.reader(), CHANGES, filter, &page).await
    }
}

/// An order's place in a customer's list: when it was placed, then its id.
pub(crate) fn sort_key(order: &Order) -> TimeAndId {
    // To the microsecond, as Postgres keeps it, so that in memory the list
    // is in the same order, with the same cursors.
    TimeAndId::new(order.placed_at().trunc_subsecs(6), order.id().as_uuid())
}
