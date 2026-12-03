use std::sync::Arc;

use kernel::Clock;
use orders_application::OrdersUseCases;
use orders_domain::{CustomerDirectory, OrderRepository};
use orders_infrastructure::{InMemoryOrderRepository, PgOrderRepository, UsersCustomerDirectory};
use sqlx::{PgPool, migrate::Migrator};
use users_application::{UserDirectoryService, UsersUseCases};
use users_contracts::UserDirectory;
use users_domain::UserRepository;
use users_infrastructure::{InMemoryUserRepository, PgUserRepository};

/// Every module's use cases, wired to concrete adapters.
///
/// Adding a module: build its use cases in [`Modules::wire`], add a field
/// here, then mount its routes and schema parts in `app.rs` and `graphql.rs`.
#[derive(Clone)]
pub struct Modules {
    pub users: UsersUseCases,
    pub orders: OrdersUseCases,
}

impl Modules {
    /// Production wiring: repositories backed by Postgres.
    pub fn postgres(pool: PgPool, clock: Arc<dyn Clock>) -> Self {
        Self::wire(
            Arc::new(PgUserRepository::new(pool.clone())),
            Arc::new(PgOrderRepository::new(pool)),
            clock,
        )
    }

    /// Everything in memory: for tests, and for trying the API without a database.
    pub fn in_memory(clock: Arc<dyn Clock>) -> Self {
        Self::wire(
            Arc::new(InMemoryUserRepository::default()),
            Arc::new(InMemoryOrderRepository::default()),
            clock,
        )
    }

    fn wire(
        user_repository: Arc<dyn UserRepository>,
        order_repository: Arc<dyn OrderRepository>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        // users
        let users = UsersUseCases::new(user_repository.clone(), clock.clone());
        let user_directory: Arc<dyn UserDirectory> =
            Arc::new(UserDirectoryService::new(user_repository));

        // orders: its CustomerDirectory port is answered through the users contract.
        let customers: Arc<dyn CustomerDirectory> =
            Arc::new(UsersCustomerDirectory::new(user_directory));
        let orders = OrdersUseCases::new(order_repository, customers, clock);

        Self { users, orders }
    }
}

/// Every module's migrations, in the order they run.
pub fn migrators() -> [&'static Migrator; 2] {
    [
        &users_infrastructure::MIGRATOR,
        &orders_infrastructure::MIGRATOR,
    ]
}
