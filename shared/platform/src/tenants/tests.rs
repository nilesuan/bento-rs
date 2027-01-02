use std::{sync::RwLock, time::Duration};

use sqlx::{Error, Executor as _, postgres::PgPoolOptions};

use super::*;

fn tenants<const N: usize>() -> [TenantId; N] {
    std::array::from_fn(|_| TenantId::generate())
}

#[test]
fn whom_a_task_works_for_is_a_tenant_or_the_deployment() {
    let [acme] = tenants();

    assert_eq!(Whom::from(None), Whom::Deployment);
    assert_eq!(Whom::from(Some(acme)), Whom::from(acme));
    assert_eq!(Whom::from(acme).tenant(), Some(acme));
    assert_eq!(Whom::Deployment.tenant(), None);
}

#[tokio::test]
async fn a_task_works_for_whom_it_was_told_and_one_that_it_spawns_for_nobody_known() {
    let [acme, globex] = tenants();
    assert_eq!(works_for(), None, "nobody said");

    working_for(acme, async {
        assert_eq!(works_for(), Some(Whom::Tenant(acme)));
        let inner = working_for(globex, async { works_for() }).await;
        assert_eq!(inner, Some(Whom::Tenant(globex)));
        let own = working_for(None, async { works_for() }).await;
        assert_eq!(own, Some(Whom::Deployment));
        assert_eq!(works_for(), Some(Whom::Tenant(acme)), "as before");
        let spawned = tokio::spawn(async { works_for() }).await.unwrap();
        assert_eq!(spawned, None);
    })
    .await;

    assert_eq!(works_for(), None);
}

/// A database that nobody answers for: what is sent to it waits a moment for
/// a connection.
fn unreachable() -> Database {
    let pool = PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(5))
        .connect_lazy("postgres://nobody@127.0.0.1:1/app");
    pool.expect("a valid URL").into()
}

#[tokio::test]
async fn nothing_is_sent_where_nobody_said_whom_the_task_works_for() {
    let database = unreachable().with_tenants();
    let refused = |error: Error| {
        let said = matches!(&error, Error::InvalidArgument(why) if why.contains("working_for"));
        assert!(said, "{error:?}");
    };

    for side in [database.writer(), database.reader()] {
        refused(side.begin().await.unwrap_err());
        refused(side.acquire().await.unwrap_err());
        refused(side.execute("SELECT 1").await.unwrap_err());
        refused(side.fetch_all("SELECT 1").await.unwrap_err());
        refused(side.fetch_optional("SELECT 1").await.unwrap_err());
    }

    // Told, each is sent.
    let sent = |error: Error| assert!(matches!(error, Error::PoolTimedOut), "{error:?}");
    let [acme] = tenants();
    working_for(acme, async {
        sent(database.writer().begin().await.unwrap_err())
    })
    .await;
    working_for(None, async {
        sent(database.writer().begin().await.unwrap_err())
    })
    .await;
    for told in [
        database.of_the_deployment(),
        database.of_tenant(acme),
        database.across_tenants(),
        unreachable(),
    ] {
        sent(told.writer().fetch_all("SELECT 1").await.unwrap_err());
        sent(told.reader().fetch_optional("SELECT 1").await.unwrap_err());
    }
}

#[tokio::test]
async fn an_adapter_in_memory_keeps_a_store_for_each_tenant() {
    let kept: Apart<RwLock<Vec<&str>>> = Apart::default();
    let [acme, globex] = tenants();
    let keep = |note| kept.own().write().unwrap().push(note);
    let notes = || kept.own().read().unwrap().clone();

    keep("the deployment's");
    working_for(acme, async { keep("Acme's") }).await;

    assert_eq!(notes(), ["the deployment's"]);
    let in_acme = working_for(acme, async { notes() }).await;
    assert_eq!(in_acme, ["Acme's"]);
    let in_globex = working_for(globex, async { notes() }).await;
    assert!(in_globex.is_empty(), "{in_globex:?}");
    let of_none = working_for(None, async { notes() }).await;
    assert_eq!(of_none, ["the deployment's"]);
    let everybodys: HashMap<_, _> = kept
        .across_tenants()
        .into_iter()
        .map(|(whom, notes)| (whom, notes.read().unwrap().len()))
        .collect();
    assert_eq!(
        everybodys,
        HashMap::from([
            (Whom::Deployment, 1),
            (Whom::Tenant(acme), 1),
            (Whom::Tenant(globex), 0),
        ])
    );
}

#[test]
fn a_list_says_whose_rows_each_table_holds() {
    let orders = Table::of_tenants("orders.orders");
    let roles = Table::of_tenants("access.roles").looked_up_across();
    let users = Table::of_the_deployment("users.users", "one account for all tenants");

    assert_eq!(orders.name(), "orders.orders");
    assert!(orders.is_of_tenants() && !orders.is_looked_up_across());
    assert!(roles.is_of_tenants() && roles.is_looked_up_across());
    assert!(!users.is_of_tenants());
    assert_eq!(users.because(), Some("one account for all tenants"));
    assert_eq!((orders.because(), roles.because()), (None, None));
    assert_eq!(users.looked_up_across(), users, "nothing hides them");
}

mod postgres;
