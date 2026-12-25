//! Plugs the orders module into the program: what it declares, the adapters
//! it is built with, and the bridge to the users module.

use std::sync::Arc;

use async_trait::async_trait;
use framework::{Host, Manifest, Module, Parts, Seed};
use kernel::{Actor, AppError};
use orders_api::{OrdersMutation, OrdersQuery};
use orders_application::{OrdersUseCases, PlaceOrderInput};
use orders_domain::{ChangeLog, CustomerDirectory, CustomerId, OrderRepository};
use orders_infrastructure::{CachedCustomerDirectory, InMemoryOrderRepository, PgOrderRepository};
use users_contracts::UserDirectory;

/// The orders module.
#[derive(Default)]
pub struct Orders {
    /// What keeps the orders where there is no database, as in tests.
    pub in_memory: Arc<InMemoryOrderRepository>,
}

impl Module for Orders {
    type Query = OrdersQuery;
    type Mutation = OrdersMutation;

    fn manifest(&self) -> Manifest {
        Manifest::new("orders")
            .access(orders_domain::authorization::MODULE_ACCESS)
            .features(orders_domain::features::FEATURES)
            .migrations(&orders_infrastructure::MIGRATOR)
    }

    async fn build(&self, host: Host) -> anyhow::Result<Parts<OrdersQuery, OrdersMutation>> {
        let (orders, changes): (Arc<dyn OrderRepository>, Arc<dyn ChangeLog>) = match host.database
        {
            Some(database) => {
                let orders = PgOrderRepository::new(database);
                (Arc::new(orders.clone()), Arc::new(orders))
            }
            None => (self.in_memory.clone(), self.in_memory.clone()),
        };
        // The customers that the bridge finds are remembered in the
        // module's cache.
        let customers = UsersCustomerDirectory::new(host.users);
        let customers = CachedCustomerDirectory::new(Arc::new(customers), host.cache);
        let use_cases = OrdersUseCases::new(
            host.authorizer,
            host.features,
            orders,
            changes,
            Arc::new(customers),
            host.clock,
        );

        Ok(Parts::new(
            orders_api::router(use_cases.clone()),
            OrdersQuery::new(use_cases.clone()),
            OrdersMutation::new(use_cases.clone()),
        )
        .user_eraser(use_cases.user_eraser())
        .change_records(use_cases.change_records())
        .seed(Arc::new(SampleOrders(use_cases))))
    }
}

/// Orders' [`CustomerDirectory`], answered by the users module: a customer
/// is a user. A bridge: it only translates and delegates (ADR 0032).
struct UsersCustomerDirectory {
    users: Arc<dyn UserDirectory>,
}

impl UsersCustomerDirectory {
    fn new(users: Arc<dyn UserDirectory>) -> Self {
        Self { users }
    }
}

#[async_trait]
impl CustomerDirectory for UsersCustomerDirectory {
    async fn exists(&self, id: CustomerId) -> Result<bool, AppError> {
        Ok(self.users.find_user(id.as_uuid()).await?.is_some())
    }
}

/// The orders that the `seed` command places.
struct SampleOrders(OrdersUseCases);

/// What each order of each customer comes to, in cents.
const TOTALS: [&[i64]; 5] = [
    &[4_200, 12_900, 1_550],
    &[2_350, 8_990],
    &[19_900, 640, 3_275],
    &[5_400, 7_750],
    &[990, 26_000],
];

#[async_trait]
impl Seed for SampleOrders {
    /// Places each customer's orders, and cancels the last.
    async fn seed(&self, customers: &[Actor]) -> Result<(), AppError> {
        let mut last = None;
        for (customer, totals) in customers.iter().zip(TOTALS) {
            for &total_cents in totals {
                let input = PlaceOrderInput { total_cents };
                let order = self.0.place_order.execute(customer, input).await?;
                last = Some((customer, order.id));
            }
        }
        if let Some((customer, order)) = last {
            self.0.cancel_order.execute(customer, order).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use kernel::SystemClock;
    use users_application::{RegisterUser, UserDirectoryService, UserRegistryService};
    use users_contracts::UserRegistry;
    use users_infrastructure::InMemoryUserRepository;
    use uuid::Uuid;

    use super::*;

    #[tokio::test]
    async fn a_customer_is_a_user_from_the_moment_they_sign_up() {
        let users = Arc::new(InMemoryUserRepository::default());
        let directory = Arc::new(UserDirectoryService::new(users.clone()));
        let registry = UserRegistryService::new(RegisterUser::new(
            users.clone(),
            users,
            Arc::new(SystemClock),
            Duration::from_secs(60),
        ));
        let customers = UsersCustomerDirectory::new(directory);
        let stranger = CustomerId::from_uuid(Uuid::now_v7());

        let ada = registry
            .register_user("ada@example.com", "Ada Lovelace")
            .await
            .expect("a valid user");

        let ada = CustomerId::from_uuid(ada.id);
        assert!(customers.exists(ada).await.expect("an answer"));
        assert!(!customers.exists(stranger).await.expect("an answer"));
    }
}
