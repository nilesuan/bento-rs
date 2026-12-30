//! A project's module that encrypts a column, or signs a table, gets a key of
//! its own with its database, as Bento's modules do (ADRs 0180 and 0182), and
//! a start stops where the module's list or its table is missing. It goes on
//! where a role or a policy does not count, or is gone. The workers go on
//! with a change of that key, and an operator lists and changes it with the
//! `keys` command (ADR 0181). Ignored by default, like the contracts'
//! Postgres runs.

// These are tests: a panic in one, or in a helper of one, fails that
// test, as it should (ADR 0063).
#![allow(clippy::indexing_slicing, clippy::panic)]

use std::{
    collections::BTreeMap,
    sync::{Arc, LazyLock},
    time::Duration,
};

use access_application::PutPolicyInput;
use access_domain::Principal;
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
    testing::{is_readable_in, module_keys, unread_module_keys},
};
use sqlx::{
    ConnectOptions as _, PgPool, SqlStr,
    migrate::{Migration, MigrationType, Migrator},
};
use tokio::sync::watch;
use users_application::RegisterUserInput;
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

/// Somebody for each of `roles`, who holds it and nothing else but what
/// everybody has.
async fn holders(modules: &Modules, roles: &[&str]) -> Vec<Actor> {
    let mut holders = Vec::new();
    for role in roles {
        let input = RegisterUserInput {
            id: None,
            email: format!("{role}@example.com"),
            name: (*role).to_owned(),
        };
        let person = modules.users.register_user.execute(input).await;
        let person = person.expect("a user").id;
        let assign = &modules.access.assign_role;
        assign
            .execute(&Actor::system(), Principal::User(person), role)
            .await
            .expect(role);
        holders.push(Actor::user(person));
    }
    holders
}

/// Whether each of `people` may list the users, or the code that refuses it.
async fn may_list(modules: &Modules, people: &[Actor]) -> Vec<Result<(), &'static str>> {
    let mut may_list = Vec::new();
    for person in people {
        let page = PageRequest::first(10).expect("a page");
        let listed = modules.users.list_users.execute(person, page).await;
        may_list.push(listed.map(drop).map_err(|err| err.code()));
    }
    may_list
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

    /// Once each: access, identity and users offer their records themselves,
    /// and of the others the framework lists these.
    #[sqlx::test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn each_new_version_is_in_the_admins_one_list_of_changes(pool: PgPool) {
        migrate(&pool, &CUSTOMERS).await;
        migrate(&pool, &[DATA_KEYS, CHANGES]).await;

        let modules = start(&pool, Customers::Encrypts).await.expect("it starts");

        for module in [
            "customers",
            "files",
            "jobs",
            "notifications",
            "access",
            "identity",
            "users",
        ] {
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
        assert_eq!(
            listed,
            [
                "customers:MakeKey",
                "files:MakeKey",
                "identity:MakeKey",
                "jobs:MakeKey",
                "notifications:MakeKey",
                "users:MakeKey"
            ]
        );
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

    /// Whoever can change the database cannot keep a server from starting
    /// with a role or a policy that does not count: only its holders are
    /// refused. The code knows what a built-in policy says, and writes it
    /// again.
    #[sqlx::test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_start_goes_on_where_a_role_or_a_policy_does_not_count(pool: PgPool) {
        migrate(&pool, &CUSTOMERS).await;
        migrate(&pool, &[DATA_KEYS, CHANGES]).await;
        let (system, policy) = (Actor::system(), "AccessSelfService");
        let before = start(&pool, Customers::Encrypts).await.expect("it starts");
        let before = before.access.get_policy.execute(&system, policy).await;
        migrate(
            &pool,
            &[
                "UPDATE access.policies SET document = '{}' WHERE name = 'AccessSelfService'",
                "UPDATE access.roles SET description = 'Mine.' WHERE name = 'support'",
            ],
        )
        .await;

        let modules = start(&pool, Customers::Encrypts).await.expect("it starts");

        let written = modules.access.get_policy.execute(&system, policy).await;
        assert_eq!(
            written.expect("it counts again").document,
            before.expect("a policy that ships").document
        );
        let anyone = Actor::user(Uuid::now_v7());
        let asked = modules.access.get_policy.execute(&anyone, policy).await;
        assert_eq!(
            asked.expect_err("not an admin").code(),
            "authorization.denied"
        );
        let roles = modules.access.list_roles.execute(&system).await;
        let refused = format!("{:?}", roles.expect_err("one is left as it is"));
        assert!(refused.contains("of access.roles is not what"), "{refused}");
    }

    /// Whoever can change the database deletes a built-in role or policy, and
    /// waits for a server to start. It makes neither what it was at first,
    /// which an admin had changed since: the policy is attached to nothing,
    /// and the role stays away until an operator says what it holds. Whoever
    /// has it without being given it is refused meanwhile.
    #[sqlx::test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_start_gives_nobody_back_what_an_admin_took_away(pool: PgPool) {
        migrate(&pool, &CUSTOMERS).await;
        migrate(&pool, &[DATA_KEYS, CHANGES]).await;
        let (system, anyone) = (Actor::system(), Actor::user(Uuid::now_v7()));
        let roles = async |modules: &Modules| {
            let roles = modules.access.list_roles.execute(&system).await;
            let roles = roles.expect("the roles").into_iter();
            roles
                .map(|role| (role.name, role.policies))
                .collect::<BTreeMap<_, _>>()
        };
        let modules = start(&pool, Customers::Encrypts).await.expect("it starts");
        for (role, policy) in [
            ("authenticated", "FilesSelfService"),
            ("support", "UsersReadOnlyAccess"),
        ] {
            let detach = &modules.access.detach_role_policy;
            detach.execute(&system, role, policy).await.expect(policy);
        }
        let before = roles(&modules).await;
        migrate(
            &pool,
            &[
                "DELETE FROM access.roles WHERE name = 'authenticated'",
                "DELETE FROM access.role_policies WHERE policy_id = \
                     (SELECT id FROM access.policies WHERE name = 'UsersReadOnlyAccess')",
                "DELETE FROM access.policies WHERE name = 'UsersReadOnlyAccess'",
            ],
        )
        .await;

        // The second start finds what the first has left.
        for _ in 0..2 {
            let modules = start(&pool, Customers::Encrypts).await.expect("it starts");
            let after = roles(&modules).await;
            assert!(!after.contains_key("authenticated"), "{after:?}");
            assert_eq!(after["support"], before["support"]);
            let policy = modules.access.get_policy;
            let policy = policy.execute(&system, "UsersReadOnlyAccess").await;
            assert!(policy.expect("it is written again").built_in);
            let refused = modules.access.list_roles.execute(&anyone).await;
            let refused = refused.expect_err("the role of everybody is gone");
            assert!(
                format!("{refused:?}").contains("the role authenticated"),
                "{refused:?}"
            );
        }

        let modules = start(&pool, Customers::Encrypts).await.expect("it starts");
        let put_back = modules.access.install_built_ins;
        let put_back = put_back.put_back("authenticated", "AccessSelfService");
        assert!(put_back.await.expect("an operator says so"));

        let modules = start(&pool, Customers::Encrypts).await.expect("it starts");
        assert_eq!(
            roles(&modules).await["authenticated"],
            ["AccessSelfService"]
        );
        let refused = modules.access.list_roles.execute(&anyone).await;
        assert_eq!(
            refused.expect_err("not an admin").code(),
            "authorization.denied"
        );

        // Nor does an admin make it: an ordinary role under a name that ships
        // would stop the next start.
        migrate(&pool, &["DELETE FROM access.roles WHERE name = 'support'"]).await;
        let put = &modules.access.put_role;
        let refused = put.execute(&system, "support", "Ours.").await;
        assert_eq!(
            refused.expect_err("the code ships it").code(),
            "access.built_in_role"
        );
        start(&pool, Customers::Encrypts).await.expect("it starts");
    }

    /// As above, by somebody who adds a record too: it says that Bento deleted
    /// the policy or the role, as it does where a release retires a policy. An
    /// admin has taken the policies that ship from two roles, since the people
    /// who have them were to have less. The start that took a policy for new
    /// would attach it again, and one of the two would be an admin.
    #[sqlx::test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_record_that_somebody_adds_gives_nobody_back_what_an_admin_took_away(pool: PgPool) {
        const TAKEN: [(&str, &str); 2] = [
            ("support", "UsersReadOnlyAccess"),
            ("admin", "AdministratorAccess"),
        ];
        migrate(&pool, &CUSTOMERS).await;
        migrate(&pool, &[DATA_KEYS, CHANGES]).await;
        let system = Actor::system();
        let modules = start(&pool, Customers::Encrypts).await.expect("it starts");
        // Either policy lets its holder list the users.
        let people = holders(&modules, &TAKEN.map(|(role, _)| role)).await;
        assert_eq!(may_list(&modules, &people).await, [Ok(()); 2]);
        let refused = [Err("authorization.denied"); 2];
        for (role, policy) in TAKEN {
            let detach = &modules.access.detach_role_policy;
            detach.execute(&system, role, policy).await.expect(policy);
        }
        assert_eq!(may_list(&modules, &people).await, refused);
        migrate(
            &pool,
            &[
                "DELETE FROM access.policies \
                     WHERE name IN ('UsersReadOnlyAccess', 'AdministratorAccess')",
                "DELETE FROM access.roles WHERE name = 'authenticated'",
                "INSERT INTO access.changes (id, changed_at, actor_kind, action, resource) \
                 SELECT gen_random_uuid(), now() + interval '1 hour', 'system', action, \
                        'urn:bento::access:' || resource \
                 FROM (VALUES ('access:DeletePolicy', 'policy/UsersReadOnlyAccess'), \
                              ('access:DeletePolicy', 'policy/AdministratorAccess'), \
                              ('access:DeleteRole', 'role/authenticated')) \
                      AS made_up (action, resource)",
            ],
        )
        .await;

        for _ in 0..2 {
            let modules = start(&pool, Customers::Encrypts).await.expect("it starts");
            let internal = [Err("internal"); 2];
            assert_eq!(
                may_list(&modules, &people).await,
                internal,
                "without a role of all"
            );
            let roles = modules.access.list_roles.execute(&system).await;
            for role in roles.expect("the roles") {
                assert_ne!(role.name, "authenticated");
                for (_, policy) in TAKEN {
                    assert!(!role.policies.contains(&policy.to_owned()), "{role:?}");
                }
            }
            for (_, policy) in TAKEN {
                let written = modules.access.get_policy.execute(&system, policy).await;
                assert!(written.expect("it is written again").built_in);
            }
        }

        let modules = start(&pool, Customers::Encrypts).await.expect("it starts");
        let put_back = modules.access.install_built_ins.clone();
        let put_back = put_back.put_back("authenticated", "AccessSelfService");
        assert!(put_back.await.expect("an operator says so"));
        assert_eq!(may_list(&modules, &people).await, refused);
    }

    /// Somebody adds service accounts in the database under the ids of an
    /// admin and of somebody whom a policy denies something, for an admin to
    /// find there and to delete. What the two hold is theirs, and stays: it is
    /// all that lets the one in, and all that keeps the other out. So it is
    /// with `both`, where such an account counts, and where they have broken
    /// the user's row too, so that nobody can read whose it is.
    #[sqlx::test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn an_account_added_under_the_id_of_a_user_takes_nothing_of_theirs_with_it(pool: PgPool) {
        migrate(&pool, &CUSTOMERS).await;
        migrate(&pool, &[DATA_KEYS, CHANGES]).await;
        let (system, may) = (Actor::system(), [Ok(()), Err("authorization.denied")]);
        let modules = start(&pool, Customers::Encrypts).await.expect("it starts");
        let people = holders(&modules, &["admin", "support"]).await;
        let deny = PutPolicyInput {
            description: "Whoever has left the team.".to_owned(),
            document: serde_json::json!({
                "Statement": { "Effect": "Deny", "Action": "users:ListUsers", "Resource": "*" }
            }),
        };
        let put = modules.access.put_policy.execute(&system, "Left", deny);
        put.await.expect("a policy");
        let denied = Principal::User(people[1].require_user().expect("a user"));
        let attach = &modules.access.attach_user_policy;
        let attached = attach.execute(&system, denied, "Left").await;
        attached.expect("it binds them");
        assert_eq!(may_list(&modules, &people).await, may);

        let added = "INSERT INTO identity.service_accounts (id, name, description, created_at) \
                     SELECT id, 'etl-' || id, 'Nightly.', now() FROM access.principals";
        let broken = "UPDATE users.users SET encrypted_email = '\\x01'";
        let (on, both) = (EncryptionMode::On, EncryptionMode::Both);
        for (mode, also) in [(on, ""), (both, ""), (on, broken), (both, broken)] {
            let settings = Settings {
                encryption: Encryption::for_tests().with_mode(mode),
                ..Settings::for_tests()
            };
            let modules = start_with(&pool, Customers::Encrypts, &settings).await;
            let modules = modules.expect("it starts");
            migrate(&pool, &[added, also]).await;
            let accounts = modules.identity.service_accounts().expect("they are there");
            for person in &people {
                let id = person.require_user().expect("a user");
                let found = accounts.get_service_account.execute(&system, id).await;
                assert_eq!(found.is_ok(), mode == both);
                let deleted = accounts.delete_service_account.execute(&system, id).await;
                deleted.expect("an admin found it");
            }

            let left = "SELECT count(*) FROM identity.service_accounts";
            let left: i64 = sqlx::query_scalar(left)
                .fetch_one(&pool)
                .await
                .expect("how many");
            assert_eq!(left, 0);
            // Whoever gives the role again gives nobody back what was denied.
            // It takes a user who can be read.
            if also.is_empty() {
                let assign = &modules.access.assign_role;
                let assigned = assign.execute(&system, denied, "support").await;
                assigned.expect("they have it still");
            }
            assert_eq!(may_list(&modules, &people).await, may, "{mode:?}: {also}");
        }
    }

    /// As above, where no record says under its present name that Bento had
    /// made what somebody deletes, once `records` has run on a database that
    /// the release before has served, whose rows nothing has signed. No
    /// built-in has changed since that release, so none is to be brought in
    /// step. The first start records each all the same. So neither what it
    /// ships with, nor what an admin has taken from it, comes back.
    async fn check_that_the_first_start_records_what_it_finds(pool: PgPool, records: &'static str) {
        const TAKEN: [(&str, &str); 3] = [
            ("support", "UsersReadOnlyAccess"),
            ("admin", "AdministratorAccess"),
            ("authenticated", "FilesSelfService"),
        ];
        let system = Actor::system();
        migrate(&pool, &CUSTOMERS).await;
        migrate(&pool, &[DATA_KEYS, CHANGES]).await;
        let modules = start(&pool, Customers::Encrypts).await.expect("it starts");
        let people = holders(&modules, &["support", "admin"]).await;
        migrate(
            &pool,
            &[
                "ALTER TABLE access.changes DISABLE TRIGGER changes_refuse_edits",
                records,
                "ALTER TABLE access.changes ENABLE ALWAYS TRIGGER changes_refuse_edits",
                "UPDATE access.policies SET key_version = NULL, signature = NULL",
                "UPDATE access.roles SET key_version = NULL, signature = NULL",
                "UPDATE access.principals SET key_version = NULL, signature = NULL",
            ],
        )
        .await;

        let both = Settings {
            encryption: Encryption::for_tests().with_mode(EncryptionMode::Both),
            ..Settings::for_tests()
        };
        let modules = start_with(&pool, Customers::Encrypts, &both).await;
        let modules = modules.expect("it starts with `both`");
        assert_eq!(may_list(&modules, &people).await, [Ok(()); 2]);
        let signed = access_infrastructure::SIGNED;
        let keys = [module_keys(&pool, "access", signed, EncryptionMode::Both).await];
        let (_, done) = call(Keys::Rotate(Which::All), &keys).await;
        done.expect("every row is signed");
        let modules = start(&pool, Customers::Encrypts).await.expect("it starts");
        assert_eq!(may_list(&modules, &people).await, [Ok(()); 2]);
        for (role, policy) in TAKEN {
            let detach = &modules.access.detach_role_policy;
            detach.execute(&system, role, policy).await.expect(policy);
        }
        let refused = [Err("authorization.denied"); 2];
        assert_eq!(may_list(&modules, &people).await, refused);

        migrate(
            &pool,
            &["DELETE FROM access.policies \
                   WHERE name IN ('UsersReadOnlyAccess', 'AdministratorAccess')"],
        )
        .await;
        let modules = start(&pool, Customers::Encrypts).await.expect("it starts");
        assert_eq!(may_list(&modules, &people).await, refused);
        for (_, policy) in &TAKEN[..2] {
            let written = modules.access.get_policy.execute(&system, policy).await;
            assert!(written.expect("it is written again").built_in);
        }

        migrate(
            &pool,
            &["DELETE FROM access.roles WHERE name = 'authenticated'"],
        )
        .await;
        let modules = start(&pool, Customers::Encrypts).await.expect("it starts");
        let roles = modules.access.list_roles.execute(&system).await;
        for role in roles.expect("the roles") {
            assert_ne!(role.name, "authenticated");
        }
    }

    /// The project has moved to `urn:bento:`, from names that began with its
    /// own.
    #[sqlx::test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn what_is_recorded_under_an_older_name_comes_back_to_nobody(pool: PgPool) {
        let older = "UPDATE access.changes \
             SET resource = replace(resource, 'urn:bento:', 'urn:my-api:')";
        check_that_the_first_start_records_what_it_finds(pool, older).await;
    }

    /// Records are kept since ADR 0041.
    #[sqlx::test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn what_is_from_before_there_were_records_comes_back_to_nobody(pool: PgPool) {
        let none = "DELETE FROM access.changes";
        check_that_the_first_start_records_what_it_finds(pool, none).await;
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

    /// How it ends says whether there is anything to look at, so that a
    /// scheduler can tell.
    #[sqlx::test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn an_operator_checks_which_rows_count(pool: PgPool) {
        migrate(&pool, &CUSTOMERS).await;
        migrate(&pool, &[DATA_KEYS, CHANGES]).await;
        start(&pool, Customers::Encrypts).await.expect("it starts");
        let keys = [customers_key(&pool)];
        let customers = || Which::Module("customers".to_owned());

        let (said, done) = call(Keys::Check(Which::All), &keys).await;
        done.expect("every row counts");
        assert_eq!(
            said,
            ["customers: rows looked at: 1, and that do not count: 0"]
        );

        let id = Uuid::now_v7();
        sqlx::query("INSERT INTO customers.customers VALUES ($1, 'not encrypted', 0)")
            .bind(id)
            .execute(&pool)
            .await
            .expect("a row that nobody encrypted");
        let (said, done) = call(Keys::Check(customers()), &keys).await;
        let refused = done.expect_err("a row does not count");
        assert_eq!(refused.code(), "keys.rows_do_not_count");
        assert!(refused.message().contains("reasons above: 1."), "{refused}");
        let [named, counted] = said.as_slice() else {
            panic!("{said:?}");
        };
        let table = "customers: does not count: ";
        assert!(named.starts_with(table), "{named}");
        assert!(named.contains("customers.customers"), "{named}");
        assert!(named.contains(&id.to_string()), "{named}");
        assert!(!named.contains("not encrypted"), "{named}");
        assert_eq!(
            counted,
            "customers: rows looked at: 2, and that do not count: 1"
        );

        // It is what `off` writes, so with `off` it counts.
        let off = Encryption::for_tests().with_mode(EncryptionMode::Off);
        let database = pool.clone().into();
        let off = ModuleKeys::unread("customers", database, &[PHONE][..], &off);
        let (said, done) = call(Keys::Check(customers()), &[off]).await;
        done.expect("every row counts while it is off");
        assert_eq!(
            said,
            [
                "customers: rows looked at: 2, and that are not as they were encrypted or \
                 signed: 0",
                "customers: rows that nothing has encrypted or signed, which count until \
                 APP_ENCRYPTION is `on`: 1",
            ]
        );
        assert_eq!(versions(&pool).await, [1, 0], "nothing is changed");

        // One module that cannot be checked holds up no other.
        let tickets = unread_module_keys(&pool, "tickets", &[TICKETS][..]);
        let keys = [tickets, customers_key(&pool)];
        let (said, done) = call(Keys::Check(Which::All), &keys).await;
        assert_eq!(done.expect_err("one failed").code(), "internal");
        assert_eq!(said.len(), 3, "{said:?}");
        let failed = "tickets: rows looked at before it failed: 0, and that do not count: 0";
        assert_eq!(said[0], failed);
        assert!(said[1].starts_with(table), "{said:?}");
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
