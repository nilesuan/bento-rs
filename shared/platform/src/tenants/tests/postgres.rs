//! What only Postgres can show: whose rows it gives, and to which login.

use futures_util::{FutureExt as _, StreamExt as _, TryStreamExt as _, future::join_all};
use sqlx::{postgres::PgPoolOptions, types::Uuid};

use super::*;
use crate::testing::with_tenants;

/// A module called shop: a table of tenants', one that is looked up across
/// them too, and one of the deployment's.
const TABLES: &[Table] = &[
    Table::of_tenants("shop.orders"),
    Table::of_tenants("shop.roles")
        .looked_up_across()
        .without_once_on("roles_name_key"),
    Table::of_the_deployment("shop.accounts", "one account for all tenants"),
];

const MADE: &str = "\
    CREATE SCHEMA shop; \
    CREATE TABLE shop.orders (id UUID PRIMARY KEY DEFAULT gen_random_uuid(), item TEXT NOT NULL); \
    CREATE TABLE shop.roles (id UUID PRIMARY KEY DEFAULT gen_random_uuid(), \
        name TEXT NOT NULL UNIQUE); \
    CREATE TABLE shop.accounts (id UUID PRIMARY KEY DEFAULT gen_random_uuid(), \
        email TEXT NOT NULL UNIQUE); \
    INSERT INTO shop.orders (item) VALUES ('from before'); \
    ALTER TABLE shop.orders ADD COLUMN tenant_id UUID NOT NULL \
        DEFAULT '00000000-0000-0000-0000-000000000000'; \
    CREATE INDEX orders_tenant_id_idx ON shop.orders (tenant_id, id); \
    ALTER TABLE shop.roles ADD COLUMN tenant_id UUID NOT NULL \
        DEFAULT '00000000-0000-0000-0000-000000000000'; \
    CREATE UNIQUE INDEX roles_tenant_id_name_key ON shop.roles (tenant_id, name);";

/// `pool`'s database, with the tables, as a server with tenants has it.
async fn shop(pool: &PgPool) -> Database {
    run(pool, MADE).await.expect("the tables");
    with_tenants(pool, TABLES).await
}

async fn run(pool: &PgPool, statements: &'static str) -> Result<(), Error> {
    sqlx::raw_sql(statements).execute(pool).await.map(drop)
}

async fn order(database: &Database, item: &str) {
    let placed = sqlx::query("INSERT INTO shop.orders (item) VALUES ($1)")
        .bind(item)
        .execute(database.writer())
        .await;
    assert_eq!(placed.expect("an order").rows_affected(), 1);
}

/// What is ordered, as a list that names no tenant finds it.
async fn ordered(database: &Database) -> Vec<String> {
    sqlx::query_scalar("SELECT item FROM shop.orders ORDER BY item")
        .fetch_all(database.reader())
        .await
        .expect("the orders")
}

async fn role(database: &Database, name: &str) -> Result<(), Error> {
    sqlx::query("INSERT INTO shop.roles (name) VALUES ($1)")
        .bind(name)
        .execute(database.writer())
        .await
        .map(drop)
}

fn code(error: &Error) -> Option<String> {
    let code = error.as_database_error()?.code()?;
    Some(code.into_owned())
}

#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn each_kind_of_statement_reads_and_writes_the_rows_of_whom_the_task_works_for(pool: PgPool) {
    let database = shop(&pool).await;
    let [acme, globex] = tenants();
    for (whom, item) in [
        (Some(acme), "anvil"),
        (Some(globex), "bolt"),
        (None, "cable"),
    ] {
        working_for(whom, order(&database, item)).await;
    }

    for (whom, items) in [
        (Some(acme), vec!["anvil"]),
        (Some(globex), vec!["bolt"]),
        (None, vec!["cable", "from before"]),
    ] {
        working_for(whom, async {
            assert_eq!(ordered(&database).await, items);
            let all = "SELECT item FROM shop.orders ORDER BY item";
            let count = "SELECT count(*) FROM shop.orders";
            let many = i64::try_from(items.len()).unwrap();
            for side in [database.writer(), database.reader()] {
                let one: i64 = sqlx::query_scalar(count).fetch_one(side).await.unwrap();
                assert_eq!(one, many);
                let first: Option<String> =
                    sqlx::query_scalar(all).fetch_optional(side).await.unwrap();
                assert_eq!(first.as_deref(), Some(items[0]));
                let streamed: Vec<String> = sqlx::query_scalar(all)
                    .fetch(side)
                    .try_collect()
                    .await
                    .unwrap();
                assert_eq!(streamed, items);

                let mut tx = side.begin_with("BEGIN READ ONLY").await.unwrap();
                let within: Vec<String> =
                    sqlx::query_scalar(all).fetch_all(&mut *tx).await.unwrap();
                assert_eq!(within, items);

                let mut held = side.acquire().await.unwrap();
                for _ in 0..2 {
                    let on_one: i64 = sqlx::query_scalar(count)
                        .fetch_one(&mut *held)
                        .await
                        .unwrap();
                    assert_eq!(on_one, many);
                }
                held.done().await.unwrap();
            }
            // Without a word of whose: it changes its own alone.
            let changed = sqlx::query("UPDATE shop.orders SET item = item || '!'")
                .execute(database.writer())
                .await
                .unwrap();
            assert_eq!(changed.rows_affected(), u64::try_from(many).unwrap());
        })
        .await;
    }

    let whose: Vec<(Uuid, String)> =
        sqlx::query_as("SELECT tenant_id, item FROM shop.orders ORDER BY item")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(
        whose,
        [
            (acme.as_uuid(), "anvil!".to_owned()),
            (globex.as_uuid(), "bolt!".to_owned()),
            (Uuid::nil(), "cable!".to_owned()),
            (Uuid::nil(), "from before!".to_owned()),
        ]
    );
}

#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn what_several_statements_do_on_one_connection_stays_once_it_is_done(pool: PgPool) {
    let database = shop(&pool).await;
    let [acme] = tenants();
    let insert = "INSERT INTO shop.orders (item) VALUES ('anvil')";

    working_for(acme, async {
        let mut left = database.writer().acquire().await.unwrap();
        left.execute(insert).await.unwrap();
        drop(left);
        assert!(ordered(&database).await.is_empty(), "never done");

        let mut held = database.writer().acquire().await.unwrap();
        held.execute(insert).await.unwrap();
        held.done().await.unwrap();
        assert_eq!(ordered(&database).await, ["anvil"]);
    })
    .await;
}

#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn nobody_writes_a_row_for_another_tenant_or_gives_it_one(pool: PgPool) {
    let database = shop(&pool).await;
    let [acme, globex] = tenants();
    working_for(acme, order(&database, "anvil")).await;

    working_for(acme, async {
        for whose in [globex.as_uuid(), Uuid::nil()] {
            for statement in [
                "INSERT INTO shop.orders (tenant_id, item) VALUES ($1, 'theirs')",
                "UPDATE shop.orders SET tenant_id = $1",
            ] {
                let refused = sqlx::query(statement)
                    .bind(whose)
                    .execute(database.writer())
                    .await
                    .expect_err("Postgres refuses it");
                assert_eq!(code(&refused).as_deref(), Some("42501"), "{refused}");
            }
        }
        assert_eq!(ordered(&database).await, ["anvil"]);
    })
    .await;
}

#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn only_a_table_that_says_so_is_looked_up_across_tenants(pool: PgPool) {
    let database = shop(&pool).await;
    let [acme, globex] = tenants();
    for whom in [Some(acme), Some(globex), None] {
        let named = working_for(whom, role(&database, "admin")).await;
        named.expect("a name is unique in its tenant alone");
    }
    let again = working_for(acme, role(&database, "admin")).await;
    assert_eq!(code(&again.unwrap_err()).as_deref(), Some("23505"));

    let count = async |database: &Database, table: &'static str| {
        sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(format!("SELECT count(*) FROM {table}")))
            .fetch_one(database.reader())
            .await
    };
    working_for(acme, async {
        assert_eq!(count(&database, "shop.roles").await.unwrap(), 1);
        let across = database.across_tenants();
        assert_eq!(count(&across, "shop.roles").await.unwrap(), 3);
        let refused = count(&across, "shop.orders").await.unwrap_err();
        assert_eq!(code(&refused).as_deref(), Some("22P02"), "{refused}");
        let nobodys = role(&across, "nobody's").await.unwrap_err();
        assert_eq!(code(&nobodys).as_deref(), Some("22P02"), "{nobodys}");

        // Whomever the task works for.
        assert_eq!(
            count(&database.of_tenant(globex), "shop.roles")
                .await
                .unwrap(),
            1
        );
        let own = database.of_the_deployment();
        assert_eq!(count(&own, "shop.orders").await.unwrap(), 1);
        assert_eq!(count(&database, "shop.accounts").await.unwrap(), 0);
    })
    .await;
}

#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn a_transaction_goes_on_with_others_rows_and_back(pool: PgPool) {
    let database = shop(&pool).await;
    let [acme, globex] = tenants();
    for whom in [Some(globex), None] {
        let named = working_for(whom, role(&database, "admin")).await;
        named.expect("a name is unique in its tenant alone");
    }
    let add = "INSERT INTO shop.roles (name) VALUES ('of whom it goes on with')";
    let count = "SELECT count(*) FROM shop.roles";

    working_for(acme, async {
        let mut tx = database.writer().begin().await.unwrap();
        for (on, before) in [
            (database.clone(), 0),
            (database.of_the_deployment(), 1),
            (database.of_tenant(globex), 1),
        ] {
            on.go_on_with(&mut tx).await.unwrap();
            let found: i64 = sqlx::query_scalar(count).fetch_one(&mut *tx).await.unwrap();
            assert_eq!(found, before, "{on:?}");
            sqlx::query(add).execute(&mut *tx).await.unwrap();
        }
        let across = database.across_tenants();
        across.go_on_with(&mut tx).await.unwrap();
        let found: i64 = sqlx::query_scalar(count).fetch_one(&mut *tx).await.unwrap();
        assert_eq!(found, 5);
        database.go_on_with(&mut tx).await.unwrap();
        let found: i64 = sqlx::query_scalar(count).fetch_one(&mut *tx).await.unwrap();
        assert_eq!(found, 1);
        tx.commit().await.unwrap();
    })
    .await;

    let whose: Vec<Uuid> = sqlx::query_scalar(
        "SELECT tenant_id FROM shop.roles WHERE name <> 'admin' ORDER BY tenant_id",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    let mut each = [Uuid::nil(), acme.as_uuid(), globex.as_uuid()];
    each.sort_unstable();
    assert_eq!(whose, each);

    // Nobody said whom this task works for.
    let mut tx = database.of_tenant(acme).writer().begin().await.unwrap();
    let refused = database.go_on_with(&mut tx).await.unwrap_err();
    assert!(
        refused.to_string().contains("nobody said whom"),
        "{refused}"
    );
}

#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn without_tenants_a_transaction_goes_on_as_it_is(pool: PgPool) {
    let database = Database::from(pool);
    let mut tx = database.writer().begin().await.unwrap();
    for on in [
        database.across_tenants(),
        database.of_tenant(TenantId::generate()),
        database.clone(),
    ] {
        on.go_on_with(&mut tx).await.unwrap();
    }
    let tenant: Option<String> = sqlx::query_scalar("SELECT current_setting('bento.tenant', true)")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(tenant.unwrap_or_default(), "");
}

#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn a_connection_keeps_nothing_of_whom_it_worked_for(pool: PgPool) {
    let database = shop(&pool).await;
    let options = (*database.writer().pool().connect_options()).clone();
    let one = PgPoolOptions::new()
        .max_connections(1)
        .connect_lazy_with(options);
    let one = Database::from(one).with_tenants();
    let [acme] = tenants();
    let own = async |after: &str| {
        let items = working_for(None, ordered(&one)).await;
        assert_eq!(items, ["from before"], "after {after}");
    };
    working_for(acme, async {
        for item in ["anvil", "bolt", "cable"] {
            order(&one, item).await;
        }
    })
    .await;
    own("what went well").await;

    working_for(acme, async {
        let failed = one.writer().execute("SELECT 1 / 0").await;
        assert_eq!(code(&failed.unwrap_err()).as_deref(), Some("22012"));
    })
    .await;
    own("an error").await;

    working_for(acme, async {
        let mut read = one.reader().fetch("SELECT item FROM shop.orders");
        assert!(read.next().await.unwrap().is_ok());
    })
    .await;
    own("a list that was read in part").await;

    working_for(acme, async {
        let sleep = one.writer().execute("SELECT pg_sleep(0.05)");
        let left = tokio::time::timeout(std::time::Duration::from_millis(10), sleep).await;
        assert!(left.is_err(), "its caller went away");
    })
    .await;
    own("a caller who went away").await;

    working_for(acme, async {
        let asked = one.writer().begin().now_or_never();
        assert!(asked.is_none(), "it was dropped before it was answered");
    })
    .await;
    own("a transaction that nobody waited for").await;
}

#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn many_at_once_on_few_connections_each_read_their_own(pool: PgPool) {
    let database = shop(&pool).await;
    let everybody: Vec<TenantId> = tenants::<4>().into();
    for tenant in &everybody {
        working_for(*tenant, order(&database, &tenant.to_string())).await;
    }

    let asked = (0..400).map(|turn| {
        let tenant = everybody[turn % everybody.len()];
        let database = database.clone();
        tokio::spawn(working_for(tenant, async move {
            assert_eq!(ordered(&database).await, [tenant.to_string()]);
        }))
    });
    for answered in join_all(asked).await {
        answered.expect("each its own");
    }
}

#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn servers_without_tenants_go_on_and_see_what_there_was(pool: PgPool) {
    let with = shop(&pool).await;
    let [acme] = tenants();
    working_for(acme, order(&with, "anvil")).await;
    // As the release before, and one whose switch is off.
    let without = Database::new(with.writer().pool().clone(), with.reader().pool().clone());
    assert!(with.has_tenants() && !without.has_tenants());

    for database in [
        &without,
        &without.across_tenants(),
        &without.of_tenant(acme),
    ] {
        assert_eq!(ordered(database).await, ["from before"]);
        let within = working_for(acme, ordered(database)).await;
        assert_eq!(within, ["from before"], "nothing is said of a tenant");
    }
    order(&without, "bolt").await;
    let whose: Uuid = sqlx::query_scalar("SELECT tenant_id FROM shop.orders WHERE item = 'bolt'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(whose.is_nil());
}

#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn tables_are_made_ready_once_and_again_when_something_is_missing(pool: PgPool) {
    run(&pool, MADE).await.unwrap();
    let ready = async || keep_apart(&pool, TABLES).await.unwrap();

    assert_eq!(ready().await, ["shop.orders", "shop.roles"]);
    assert!(ready().await.is_empty(), "there is nothing left to do");
    for undone in [
        "ALTER TABLE shop.roles DISABLE ROW LEVEL SECURITY",
        "DROP POLICY tenant_or_all ON shop.roles",
        "CREATE POLICY tenant_only ON shop.roles USING (true)",
        "ALTER TABLE shop.roles ADD CONSTRAINT roles_name_key UNIQUE (name)",
    ] {
        run(&pool, undone).await.unwrap();
        assert_eq!(ready().await, ["shop.roles"], "{undone}");
        assert!(ready().await.is_empty(), "{undone}");
    }
    run(&pool, "CREATE POLICY reports ON shop.roles USING (true)")
        .await
        .unwrap();
    assert!(
        ready().await.is_empty(),
        "it is the project's own, and stays"
    );
    // Once its list says that it is looked up across tenants.
    let across = [Table::of_tenants("shop.orders").looked_up_across()];
    assert_eq!(keep_apart(&pool, &across).await.unwrap(), ["shop.orders"]);
    assert_eq!(ready().await, ["shop.orders"], "and back");
}

#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn a_server_starts_only_where_every_rows_is_hidden_from_its_login(pool: PgPool) {
    let database = shop(&pool).await;
    check_apart(&database, TABLES)
        .await
        .expect("both sides are");

    let shown = async |database: &Database| match check_apart(database, TABLES).await {
        Err(NotApart::Shown { tables, .. }) => tables,
        other => panic!("{other:?}"),
    };
    let both = ["shop.orders", "shop.roles"];
    // The tests' own login owns the tables, and is a superuser.
    let owner = Database::from(pool.clone()).with_tenants();
    assert_eq!(shown(&owner).await, both);
    let replica = Database::new(database.writer().pool().clone(), pool.clone()).with_tenants();
    assert_eq!(shown(&replica).await, both, "a replica is asked too");

    run(&pool, "ALTER TABLE shop.orders DISABLE ROW LEVEL SECURITY")
        .await
        .unwrap();
    assert_eq!(shown(&database).await, ["shop.orders"]);
    let missing = [Table::of_tenants("shop.gone")];
    let missing = check_apart(&database, &missing).await.unwrap_err();
    assert!(missing.to_string().contains("shop.gone"), "{missing}");
}

#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn a_server_starts_only_where_no_other_policy_shows_its_login_more_or_hides_what_it_goes_over(
    pool: PgPool,
) {
    let database = shop(&pool).await;
    let others = async |tables: &[Table]| match check_apart(&database, tables).await {
        Ok(()) => Vec::new(),
        Err(NotApart::OtherPolicies { policies, .. }) => policies,
        other => panic!("{other:?}"),
    };

    // One for another login, and one that shows less.
    run(
        &pool,
        "CREATE POLICY reports ON shop.orders TO pg_read_all_data USING (true); \
         CREATE POLICY no_drafts ON shop.orders AS RESTRICTIVE USING (item <> 'draft');",
    )
    .await
    .unwrap();
    assert!(others(TABLES).await.is_empty());

    // What goes over every tenant's rows, such as a change of keys, would
    // miss those that one like it hides, and not know.
    run(
        &pool,
        "CREATE POLICY no_owner ON shop.roles AS RESTRICTIVE USING (name <> 'owner')",
    )
    .await
    .unwrap();
    assert_eq!(others(TABLES).await, ["no_owner of shop.roles"]);
    run(&pool, "DROP POLICY no_owner ON shop.roles")
        .await
        .unwrap();

    run(
        &pool,
        "CREATE POLICY everything ON shop.orders USING (true)",
    )
    .await
    .unwrap();
    assert_eq!(others(TABLES).await, ["everything of shop.orders"]);
    run(&pool, "DROP POLICY everything ON shop.orders")
        .await
        .unwrap();
    // Its list says since that nobody looks it up across tenants.
    let narrower = [Table::of_tenants("shop.roles")];
    assert_eq!(others(&narrower).await, ["tenant_or_all of shop.roles"]);
}

#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn a_list_that_leaves_something_out_is_told_what(pool: PgPool) {
    run(&pool, MADE).await.unwrap();
    let wrong = async |tables: &[Table]| {
        let listed = check_listed(&pool, "shop", tables).await.unwrap();
        listed.map_or_else(|wrong| wrong.0, |()| Vec::new())
    };
    assert_eq!(wrong(TABLES).await, Vec::<String>::new());

    let left_out = wrong(&TABLES[1..]).await;
    assert_eq!(left_out.len(), 1, "{left_out:?}");
    assert!(
        left_out[0].contains("whose rows shop.orders holds"),
        "{left_out:?}"
    );
    let gone = [TABLES, &[Table::of_tenants("shop.gone")]].concat();
    assert_eq!(
        wrong(&gone).await,
        ["shop.gone is on the list, and not there"]
    );

    run(
        &pool,
        "CREATE TABLE shop.notes (id UUID PRIMARY KEY); \
         CREATE VIEW shop.all_orders AS SELECT item FROM shop.orders; \
         CREATE VIEW shop.own_orders WITH (security_invoker = true) AS \
             SELECT item FROM shop.orders;",
    )
    .await
    .unwrap();
    let with_notes = [TABLES, &[Table::of_tenants("shop.notes")]].concat();
    let found = wrong(&with_notes).await;
    let [view, column, index] = &found[..] else {
        panic!("{found:?}");
    };
    assert!(
        view.contains("the view shop.all_orders shows everybody's rows"),
        "{view}"
    );
    assert!(
        column.contains("shop.notes does not say whose each row is"),
        "{column}"
    );
    assert!(
        index.contains("shop.notes has no index that begins with tenant_id"),
        "{index}"
    );
}
