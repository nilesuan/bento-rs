//! A project's module that encrypts a column, or signs a table, gets a key of
//! its own with its database, as Bento's modules do (ADRs 0180 and 0182), and
//! a start stops where the module's list or its table is missing. The workers
//! go on with a change of that key, and an operator lists and changes it with
//! the `keys` command (ADR 0181). Ignored by default, like the contracts'
//! Postgres runs.

// These are tests: a panic in one, or in a helper of one, fails that
// test, as it should (ADR 0063).
#![allow(clippy::indexing_slicing, clippy::panic)]

use std::{
    sync::{Arc, LazyLock},
    time::Duration,
};

use files_infrastructure::InMemoryBlobStore;
use framework::{
    Bento, Host, Keys, Manifest, Module, Modules, NoFields, Off, OffModules, Parts, Service,
    Settings, Sweeper, Which,
};
use identity_infrastructure::OidcSettings;
use jobs_infrastructure::InMemoryJobQueue;
use kernel::{Actor, AppError, Author, ChangeFilter, PageRequest, SystemClock};
use notifications_infrastructure::InMemoryMailbox;
use platform::{
    config::{Config, EncryptionConfig, EncryptionMode},
    crypto::{EncryptedColumn, Encryption, ModuleKeys, SignedTable},
    database,
    resources::{Opening, Resources},
    testing::{is_readable_in, unread_module_keys},
};
use sqlx::{
    ConnectOptions as _, PgPool, SqlStr,
    migrate::{Migration, MigrationType, Migrator},
};
use tokio::sync::watch;
use utoipa_axum::router::OpenApiRouter;
use uuid::Uuid;

const PHONE: EncryptedColumn = EncryptedColumn::new("customers.customers", "phone");
const CONTRACTS: SignedTable = SignedTable::new("customers.contracts", &["discount"]);
/// Of a module that is not in the database.
const TICKETS: EncryptedColumn = EncryptedColumn::new("tickets.tickets", "text");

/// What a module that keeps phone numbers, or contracts, says of them in its
/// manifest.
#[derive(Debug, Clone, Copy)]
enum Customers {
    Encrypts,
    Signs,
    SaysNothing,
}

/// Its history. What makes the tables is in each test ([`migrate`]).
static MIGRATIONS: LazyLock<Migrator> = LazyLock::new(|| {
    let nothing = SqlStr::from_static("SELECT 1");
    let first = Migration::new(1, "first".into(), MigrationType::Simple, nothing, false);
    let mut migrations = Migrator::with_migrations(vec![first]);
    migrations.dangerous_set_table_name("customers._sqlx_migrations");
    migrations
});

impl Module for Customers {
    type Query = NoFields;
    type Mutation = NoFields;

    fn manifest(&self) -> Manifest {
        let manifest = Manifest::new("customers").migrations(&MIGRATIONS);
        match self {
            Self::Encrypts => manifest.encrypted(&[PHONE]),
            Self::Signs => manifest.signed(&[CONTRACTS]),
            Self::SaysNothing => manifest,
        }
    }

    /// Keeps a number or a contract, as the module's repository would.
    async fn build(&self, host: Host) -> anyhow::Result<Parts<NoFields, NoFields>> {
        if let Some(database) = &host.database {
            let (id, key) = (Uuid::now_v7(), host.keys()?.to_write().await?);
            let insert = if let Self::Signs = self {
                let signed = key.sign(&CONTRACTS.new_row(id, &[("discount", &10)])?)?;
                sqlx::query(
                    "INSERT INTO customers.contracts (id, discount, signature, key_version) \
                     VALUES ($1, 10, $2, $3)",
                )
                .bind(id)
                .bind(signed.code)
                .bind(signed.version)
            } else {
                let row = key.row(id);
                sqlx::query(
                    "INSERT INTO customers.customers (id, phone, key_version) VALUES ($1, $2, $3)",
                )
                .bind(id)
                .bind(row.seal(&PHONE, b"555-0100")?)
                .bind(row.version())
            };
            insert.execute(database.writer()).await?;
        }
        Ok(Parts::new(OpenApiRouter::new(), NoFields(), NoFields()))
    }
}

/// Starts a program that has the module, on `pool`'s database.
async fn start(pool: &PgPool, customers: Customers) -> anyhow::Result<Modules> {
    start_with(pool, customers, &Settings::for_tests()).await
}

async fn start_with(
    pool: &PgPool,
    customers: Customers,
    settings: &Settings,
) -> anyhow::Result<Modules> {
    let service = Service {
        name: "my-shop",
        version: "1.2.3",
        commit: None,
    };
    let program = Bento::new(service).module(customers).build();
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
            settings,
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

const CUSTOMERS: [&str; 3] = [
    "CREATE SCHEMA customers",
    "CREATE TABLE customers.customers \
         (id UUID PRIMARY KEY, phone BYTEA, key_version INTEGER)",
    "CREATE TABLE customers.contracts (id UUID PRIMARY KEY, discount INTEGER NOT NULL, \
         signature BYTEA, key_version INTEGER)",
];

const DATA_KEYS: &str = "CREATE TABLE customers.data_keys (id UUID PRIMARY KEY, \
         version INTEGER NOT NULL UNIQUE CHECK (version > 0), locked_key BYTEA NOT NULL, \
         created_at TIMESTAMPTZ NOT NULL, unused_since TIMESTAMPTZ, retired_at TIMESTAMPTZ)";

const CHANGES: &str = "CREATE TABLE customers.changes (id UUID PRIMARY KEY, \
         changed_at TIMESTAMPTZ NOT NULL, actor_kind TEXT NOT NULL, actor_id UUID, \
         action TEXT NOT NULL, resource TEXT NOT NULL, related TEXT, principal_id UUID)";

/// The module's key, as another process has it: it knows nothing yet of what
/// the database holds.
fn customers_key(pool: &PgPool) -> ModuleKeys {
    unread_module_keys(pool, "customers", &[PHONE][..])
}

/// What a call of the `keys` command prints, and how it ends.
async fn call(call: Keys, keys: &[ModuleKeys]) -> (Vec<String>, Result<(), AppError>) {
    let mut said = Vec::new();
    let limit = Duration::from_secs(30);
    let done = call.run(keys, limit, &mut |line| said.push(line)).await;
    (said, done)
}

/// The version that each customer's number is encrypted with.
async fn versions(pool: &PgPool) -> Vec<i32> {
    let versions = "SELECT key_version FROM customers.customers ORDER BY id";
    let versions = sqlx::query_scalar(versions).fetch_all(pool).await;
    versions.expect("the customers")
}

// The tests are in a module named after the integration whose service
// they need, which CI selects them by (xtask/src/integrations.rs).
mod postgres {
    use super::*;

    #[sqlx::test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_projects_module_gets_a_key_of_its_own(pool: PgPool) {
        migrate(&pool, &CUSTOMERS).await;
        migrate(&pool, &[DATA_KEYS, CHANGES]).await;

        start(&pool, Customers::Encrypts).await.expect("it starts");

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

    /// The module offers no records of its own, nor does Bento's.
    #[sqlx::test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn each_new_version_is_in_the_admins_one_list_of_changes(pool: PgPool) {
        migrate(&pool, &CUSTOMERS).await;
        migrate(&pool, &[DATA_KEYS, CHANGES]).await;

        let modules = start(&pool, Customers::Encrypts).await.expect("it starts");

        for module in ["customers", "notifications"] {
            let filter = ChangeFilter {
                resource: Some(format!("urn:bento::{module}:key/1")),
                ..ChangeFilter::default()
            };
            let page = PageRequest::first(10).expect("a page");
            let list = &modules.audit.list_changes;
            let changes = list.execute(&Actor::system(), &filter, page).await;
            let changes = changes.expect("the list");
            let made: Vec<_> = changes
                .items()
                .iter()
                .map(|change| (change.action.as_str(), change.by))
                .collect();
            let action = format!("{module}:MakeKey");
            assert_eq!(made, [(action.as_str(), Author::System)]);
        }
    }

    /// Behind an identity provider, identity offers its records to nobody
    /// (ADR 0047), and a project's module may keep its own to itself.
    #[sqlx::test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn the_one_list_has_nothing_that_a_module_does_not_offer(pool: PgPool) {
        migrate(&pool, &CUSTOMERS).await;
        migrate(&pool, &[DATA_KEYS, CHANGES]).await;
        let provider = OidcSettings::new("https://id.example.com", "tests");
        let settings = Settings::for_tests().with_provider(provider);
        let settings = settings.checking_no_tokens();
        let modules = start_with(&pool, Customers::Encrypts, &settings).await;
        let modules = modules.expect("it starts");
        migrate(
            &pool,
            &[
                "INSERT INTO customers.changes (id, changed_at, actor_kind, action, resource) \
                 VALUES (gen_random_uuid(), now(), 'system', 'customers:DeleteCustomer', \
                         'urn:bento::customers:customer/1')",
                "INSERT INTO identity.changes (id, changed_at, actor_kind, action, resource) \
                 VALUES (gen_random_uuid(), now(), 'system', 'identity:DeleteServiceAccount', \
                         'urn:bento::identity:service-account/1')",
            ],
        )
        .await;

        let (filter, page) = (ChangeFilter::default(), PageRequest::first(100));
        let list = &modules.audit.list_changes;
        let page = page.expect("a page");
        let changes = list.execute(&Actor::system(), &filter, page).await;
        let changes = changes.expect("the list");

        let actions = changes.items().iter().map(|change| change.action.as_str());
        let mut listed: Vec<_> = actions.filter(|a| !a.starts_with("access:")).collect();
        listed.sort_unstable();
        assert_eq!(listed, ["customers:MakeKey", "notifications:MakeKey"]);
    }

    #[sqlx::test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_module_that_only_signs_gets_a_key_too(pool: PgPool) {
        migrate(&pool, &CUSTOMERS).await;
        migrate(&pool, &[DATA_KEYS, CHANGES]).await;

        start(&pool, Customers::Signs).await.expect("it starts");

        let signed: (i32, i32) =
            sqlx::query_as("SELECT key_version, length(signature) FROM customers.contracts")
                .fetch_one(&pool)
                .await
                .expect("the contract");
        assert_eq!(signed, (1, 32));
        // So the next start asks whether each row is signed.
        migrate(
            &pool,
            &["UPDATE customers.contracts SET key_version = NULL"],
        )
        .await;
        let refused = start(&pool, Customers::Signs).await.err();
        let said = format!("{:#}", refused.expect("it does not start"));
        assert!(
            said.starts_with("customers.contracts has rows that are not signed"),
            "{said}"
        );
    }

    #[sqlx::test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_start_stops_without_the_modules_list_or_its_table(pool: PgPool) {
        migrate(&pool, &CUSTOMERS).await;
        let refused = |customers| {
            let pool = pool.clone();
            async move {
                let started = start(&pool, customers).await;
                format!("{:#}", started.err().expect("it does not start"))
            }
        };

        for (missing, then) in [("data_keys", DATA_KEYS), ("changes", CHANGES)] {
            let expected = format!("the customers module has no table customers.{missing}");
            for customers in [Customers::Encrypts, Customers::Signs] {
                let said = refused(customers).await;
                assert!(said.starts_with(&expected), "{customers:?}: {said}");
            }
            migrate(&pool, &[then]).await;
        }
        let said = refused(Customers::SaysNothing).await;
        assert!(
            said.contains("Manifest::encrypted") && said.contains("Manifest::signed"),
            "{said}"
        );
    }

    #[sqlx::test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn the_workers_go_on_with_a_change_of_a_key(pool: PgPool) {
        migrate(&pool, &CUSTOMERS).await;
        migrate(&pool, &[DATA_KEYS, CHANGES]).await;
        let modules = start(&pool, Customers::Encrypts).await.expect("it starts");
        let new = customers_key(&pool).new_version().await;
        assert_eq!(new.expect("a new version"), Some(2));
        assert_eq!(versions(&pool).await, [1]);

        let (stop, running) = watch::channel(false);
        let workers = tokio::spawn(Sweeper::new(&modules).run(running));
        let moved = async {
            while versions(&pool).await != [2] {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        let moved = tokio::time::timeout(Duration::from_secs(20), moved).await;
        moved.expect("a worker writes the row anew as it starts");

        stop.send_replace(true);
        let stopped = tokio::time::timeout(Duration::from_secs(20), workers).await;
        stopped.expect("in time").expect("it stops");
    }

    /// It may encrypt a column that this program does not know, in rows that
    /// it does.
    #[sqlx::test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn the_workers_leave_a_change_of_a_key_to_a_newer_release(pool: PgPool) {
        migrate(&pool, &CUSTOMERS).await;
        migrate(&pool, &[DATA_KEYS, CHANGES]).await;
        let modules = start(&pool, Customers::Encrypts).await.expect("it starts");
        customers_key(&pool).new_version().await.expect("made");
        let (_, running) = watch::channel(false);
        let newer = "INSERT INTO customers._sqlx_migrations \
             (version, description, success, checksum, execution_time) \
             VALUES (2, 'newer', true, '', 0)";

        migrate(&pool, &[newer]).await;
        Sweeper::new(&modules).tend_keys(&running).await;
        assert_eq!(versions(&pool).await, [1]);

        let older = "DELETE FROM customers._sqlx_migrations WHERE version = 2";
        migrate(&pool, &[older]).await;
        // One that has not just seen that there is a newer release.
        let modules = start(&pool, Customers::Encrypts).await.expect("it starts");
        Sweeper::new(&modules).tend_keys(&running).await;
        assert_eq!(versions(&pool).await, [2, 2]);
    }

    #[sqlx::test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn an_operator_lists_and_changes_a_modules_key(pool: PgPool) {
        migrate(&pool, &CUSTOMERS).await;
        migrate(&pool, &[DATA_KEYS, CHANGES]).await;
        start(&pool, Customers::Encrypts).await.expect("it starts");
        let keys = [customers_key(&pool)];
        let customers = || Which::Module("customers".to_owned());

        let (said, done) = call(Keys::Rotate(customers()), &keys).await;
        done.expect("every row is written anew");
        assert_eq!(
            said,
            [
                "customers: version 2 of its key is in use",
                "customers: rows encrypted or signed anew: 1",
            ]
        );
        assert_eq!(versions(&pool).await, [2]);

        // What nothing opens is left, named, and nothing of it is printed.
        let id = Uuid::now_v7();
        sqlx::query("INSERT INTO customers.customers VALUES ($1, 'not encrypted', 2)")
            .bind(id)
            .execute(&pool)
            .await
            .expect("a row that nobody encrypted");
        let (said, done) = call(Keys::Rotate(Which::All), &keys).await;
        let refused = done.expect_err("a row was left out");
        assert_eq!(refused.code(), "keys.rows_left_out");
        assert!(refused.message().contains("reasons above: 1."), "{refused}");
        let [new, anew, left] = said.as_slice() else {
            panic!("{said:?}");
        };
        assert_eq!(new, "customers: version 3 of its key is in use");
        assert_eq!(anew, "customers: rows encrypted or signed anew: 1");
        assert!(left.starts_with("customers: left out: "), "{left}");
        assert!(left.contains(&id.to_string()), "{left}");
        assert!(!left.contains("not encrypted"), "{left}");

        let (said, done) = call(Keys::List, &keys).await;
        done.expect("the list");
        let columns: Vec<Vec<&str>> = said.iter().map(|line| line.split('\t').collect()).collect();
        let made_at: Vec<&str> = columns
            .iter()
            .filter_map(|line| line.get(4).copied())
            .collect();
        let [third, second, first, "-"] = made_at.as_slice() else {
            panic!("{said:?}");
        };
        assert!(first <= second && second <= third, "{said:?}");
        assert_eq!(
            columns,
            [
                ["customers", "3", "newest", "1", third, "current"],
                ["customers", "2", "older", "1", second, "current"],
                ["customers", "1", "older", "0", first, "current"],
                ["customers", "none", "-", "0", "-", "-"],
            ]
        );
    }

    #[sqlx::test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn one_module_that_fails_holds_up_no_other(pool: PgPool) {
        migrate(&pool, &CUSTOMERS).await;
        migrate(&pool, &[DATA_KEYS, CHANGES]).await;
        start(&pool, Customers::Encrypts).await.expect("it starts");
        // Its migrations have not run.
        let tickets = unread_module_keys(&pool, "tickets", &[TICKETS][..]);
        let keys = [tickets, customers_key(&pool)];

        let (said, done) = call(Keys::Rotate(Which::All), &keys).await;

        assert_eq!(done.expect_err("one failed").code(), "internal");
        assert_eq!(
            said,
            [
                "tickets: rows encrypted or signed anew: 0",
                "customers: version 2 of its key is in use",
                "customers: rows encrypted or signed anew: 1",
            ]
        );
        assert_eq!(versions(&pool).await, [2]);

        let another = Keys::Rotate(Which::Module("customer".to_owned()));
        let (said, done) = call(another, &keys).await;
        let refused = done.expect_err("no module has that name");
        assert_eq!(refused.code(), "keys.no_such_module");
        assert!(refused.message().ends_with("These do: tickets, customers"));
        assert!(said.is_empty(), "{said:?}");
    }

    #[sqlx::test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn an_operator_changes_the_root_key(pool: PgPool) {
        migrate(&pool, &CUSTOMERS).await;
        migrate(&pool, &[DATA_KEYS, CHANGES]).await;
        let root = |key: &Uuid, previous: &[&Uuid]| {
            let long = |key: &Uuid| format!("{key}{key}");
            let encryption = Encryption::new(&EncryptionConfig {
                mode: EncryptionMode::On,
                key: Some(long(key)),
                previous_keys: previous.iter().map(|key| long(key)).collect(),
            });
            let encryption = encryption.expect("the root keys");
            let database = pool.clone().into();
            [ModuleKeys::unread(
                "customers",
                database,
                &[PHONE][..],
                &encryption,
            )]
        };
        let (old, new) = (Uuid::new_v4(), Uuid::new_v4());
        let made = root(&old, &[])[0].new_version().await;
        assert_eq!(made.expect("a version"), Some(1));

        // Without the old one, it says what it lacks.
        let (said, done) = call(Keys::Relock, &root(&new, &[])).await;
        let refused = done.expect_err("nothing opens it");
        assert_eq!(refused.code(), "keys.versions_unopened");
        assert_eq!(
            said,
            [
                "customers: versions of its key locked anew with APP_ENCRYPTION_KEY: 0, and \
                 locked with it already: 0",
                "customers: version 1 is locked with a root key that is not in the settings",
            ]
        );

        for (anew, already) in [(1, 0), (0, 1)] {
            let (said, done) = call(Keys::Relock, &root(&new, &[&old])).await;
            done.expect("each is locked anew");
            assert_eq!(
                said,
                [
                    format!(
                        "customers: versions of its key locked anew with APP_ENCRYPTION_KEY: \
                         {anew}, and locked with it already: {already}"
                    ),
                    "Nothing here needs APP_ENCRYPTION_PREVIOUS_KEYS any more.".to_owned(),
                ]
            );
        }
        let (said, done) = call(Keys::List, &root(&new, &[])).await;
        done.expect("the list");
        assert!(said[0].ends_with("\tcurrent"), "{said:?}");
    }

    /// Nothing is made for it, a table for its key neither (ADR 0170).
    #[sqlx::test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_module_that_is_off_needs_a_key_only_if_it_ran_before(pool: PgPool) {
        let without = async |off| {
            let settings = Settings {
                off: OffModules::default().and("customers", off),
                ..Settings::for_tests()
            };
            start_with(&pool, Customers::Encrypts, &settings).await
        };

        // Its tables, but for the one with its keys.
        migrate(&pool, &CUSTOMERS).await;

        without(Off::NeverRan).await.expect("it starts");

        let started = without(Off::RanBefore).await;
        let said = format!("{:#}", started.err().expect("it does not start"));
        assert!(
            said.starts_with("the customers module has no table customers.data_keys"),
            "{said}"
        );
    }
}
