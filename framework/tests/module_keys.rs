//! A project's module that encrypts a column gets a key of its own with its
//! database, as Bento's modules do (ADR 0180), and a start stops where the
//! module's list or its table is missing. Ignored by default, like the
//! contracts' Postgres runs.

use std::sync::Arc;

use files_infrastructure::InMemoryBlobStore;
use framework::{
    Bento, Host, Manifest, Module, Modules, NoFields, Off, OffModules, Parts, Service, Settings,
};
use jobs_infrastructure::InMemoryJobQueue;
use kernel::SystemClock;
use notifications_infrastructure::InMemoryMailbox;
use platform::{
    config::Config,
    crypto::EncryptedColumn,
    database,
    resources::{Opening, Resources},
    testing::is_readable_in,
};
use sqlx::{ConnectOptions as _, PgPool};
use utoipa_axum::router::OpenApiRouter;
use uuid::Uuid;

const PHONE: EncryptedColumn = EncryptedColumn::new("customers.customers", "phone");

/// A module that keeps phone numbers, and whether its manifest says that it
/// encrypts them.
struct Customers {
    listed: bool,
}

impl Module for Customers {
    type Query = NoFields;
    type Mutation = NoFields;

    fn manifest(&self) -> Manifest {
        let manifest = Manifest::new("customers");
        if self.listed {
            manifest.encrypted(&[PHONE])
        } else {
            manifest
        }
    }

    /// Keeps a number, as the module's repository would.
    async fn build(&self, host: Host) -> anyhow::Result<Parts<NoFields, NoFields>> {
        if let Some(database) = &host.database {
            let (id, key) = (Uuid::now_v7(), host.keys()?.to_write().await?);
            let row = key.row(id);
            sqlx::query(
                "INSERT INTO customers.customers (id, phone, key_version) VALUES ($1, $2, $3)",
            )
            .bind(id)
            .bind(row.seal(&PHONE, b"555-0100")?)
            .bind(row.version())
            .execute(database.writer())
            .await?;
        }
        Ok(Parts::new(OpenApiRouter::new(), NoFields(), NoFields()))
    }
}

/// Starts a program that has the module, on `pool`'s database.
async fn start(pool: &PgPool, listed: bool) -> anyhow::Result<Modules> {
    start_without(pool, listed, OffModules::default()).await
}

/// The same, where `off` are off.
async fn start_without(pool: &PgPool, listed: bool, off: OffModules) -> anyhow::Result<Modules> {
    let service = Service {
        name: "my-shop",
        version: "1.2.3",
        commit: None,
    };
    let program = Bento::new(service).module(Customers { listed }).build();
    let url = pool.connect_options().to_url_lossy().to_string();
    let config = Config::from_lookup("tests", &program.module_names(), |name| {
        (name == "DATABASE_URL").then(|| url.clone())
    })?;
    let resources = Resources::connect(&config, true, Opening::OnFirstUse).await?;
    let migrations = program.migrations().into_iter();
    let migrators: Vec<_> = migrations.map(|(_, migrator)| migrator).collect();
    database::migrate(pool, &migrators).await?;
    program
        .postgres(
            &resources,
            Arc::new(InMemoryMailbox::default()),
            Some(Arc::new(InMemoryBlobStore::default())),
            Arc::new(InMemoryJobQueue::default()),
            &Settings {
                off,
                ..Settings::for_tests()
            },
            Arc::new(SystemClock),
        )
        .await
}

/// Makes the module's tables, as its migrations would.
async fn migrate(pool: &PgPool, statements: &[&'static str]) {
    for statement in statements {
        sqlx::query(*statement)
            .execute(pool)
            .await
            .expect(statement);
    }
}

const CUSTOMERS: [&str; 2] = [
    "CREATE SCHEMA customers",
    "CREATE TABLE customers.customers \
         (id UUID PRIMARY KEY, phone BYTEA, key_version INTEGER)",
];

const DATA_KEYS: &str = "CREATE TABLE customers.data_keys (id UUID PRIMARY KEY, \
         version INTEGER NOT NULL UNIQUE CHECK (version > 0), locked_key BYTEA NOT NULL, \
         created_at TIMESTAMPTZ NOT NULL, unused_since TIMESTAMPTZ, retired_at TIMESTAMPTZ)";

// The tests are in a module named after the integration whose service
// they need, which CI selects them by (xtask/src/integrations.rs).
mod postgres {
    use super::*;

    #[sqlx::test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_projects_module_gets_a_key_of_its_own(pool: PgPool) {
        migrate(&pool, &CUSTOMERS).await;
        migrate(&pool, &[DATA_KEYS]).await;

        start(&pool, true).await.expect("it starts");

        let keys: Vec<i32> = sqlx::query_scalar(
            "SELECT version FROM customers.data_keys \
             UNION ALL SELECT version FROM notifications.data_keys",
        )
        .fetch_all(&pool)
        .await
        .expect("the keys");
        assert_eq!(keys, [1, 1], "each module has made its own");
        let version: i32 = sqlx::query_scalar("SELECT key_version FROM customers.customers")
            .fetch_one(&pool)
            .await
            .expect("the customer");
        assert_eq!(version, 1);
        assert!(!is_readable_in(&pool, "customers.customers", "555-0100").await);
    }

    #[sqlx::test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_start_stops_without_the_modules_list_or_its_table(pool: PgPool) {
        migrate(&pool, &CUSTOMERS).await;
        let refused = |listed| {
            let pool = pool.clone();
            async move {
                let started = start(&pool, listed).await;
                format!("{:#}", started.err().expect("it does not start"))
            }
        };

        let said = refused(true).await;
        assert!(
            said.starts_with("the customers module has no table customers.data_keys"),
            "{said}"
        );
        let said = refused(false).await;
        assert!(said.contains("Manifest::encrypted"), "{said}");
    }

    /// Nothing is made for it, a table for its key neither (ADR 0170).
    #[sqlx::test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_module_that_is_off_needs_a_key_only_if_it_ran_before(pool: PgPool) {
        let without = |off| start_without(&pool, true, OffModules::default().and("customers", off));

        without(Off::NeverRan).await.expect("it starts");

        let started = without(Off::RanBefore).await;
        let said = format!("{:#}", started.err().expect("it does not start"));
        assert!(
            said.starts_with("the customers module has no table customers.data_keys"),
            "{said}"
        );
    }
}
