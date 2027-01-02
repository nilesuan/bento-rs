//! Tenants: several organizations that one deployment serves, each with its
//! data kept apart ([ADR 0220](../../docs/adr/0220-keep-each-tenants-rows-apart.md)).
//!
//! Each module says whose rows its tables hold ([`Manifest::tables`]), and
//! each request and each job says whom it works for. Here the two meet: what
//! the program has Postgres do with the lists, what it checks before it
//! starts, and what it gives each module to keep its data in.
//!
//! [`Manifest::tables`]: crate::Manifest::tables

use std::sync::Arc;

use anyhow::{Context as _, ensure};
use async_trait::async_trait;
use kernel::{AccessRequest, AppError, Change, ChangeFilter, ChangeRecords, Page, PageRequest};
use platform::{
    resources::Resources,
    tenants::{self, Table, Whom, check_apart, check_listed, keep_apart, works_for},
};

use crate::{Program, invoked_as::invoked_as, modules::own_manifests, switches::OffModules};

/// The module that keeps the tenants. There are some once it is on.
pub(crate) const TENANTS: &str = "tenants";

impl Program {
    /// Whether the deployment has tenants.
    pub(crate) fn has_tenants(&self, off: &OffModules) -> bool {
        // A project may have a module of this name until Bento has its own.
        let mut own = own_manifests().into_iter();
        own.any(|manifest| manifest.name == TENANTS) && off.is_on(TENANTS)
    }

    /// `resources` as [`postgres`](Self::postgres) takes them while the
    /// modules in `off` are off. Where the deployment has tenants, what a
    /// module keeps is that of whom a task works for, and a module whose
    /// tables are all the deployment's serves everybody the same.
    pub fn resources(&self, resources: Resources, off: &OffModules) -> Resources {
        if self.has_tenants(off) {
            resources.with_tenants(|module| self.is_the_deployments(module))
        } else {
            resources
        }
    }

    /// Whether all that `module` keeps is the deployment's. Not so where it
    /// lists no table: then nobody knows.
    pub(crate) fn is_the_deployments(&self, module: &str) -> bool {
        let tables = self.tables_of(module);
        !tables.is_empty() && !tables.iter().any(Table::is_of_tenants)
    }

    /// The tables that `module` lists: none for one that says nothing.
    fn tables_of(&self, module: &str) -> &'static [Table] {
        let mut manifests = self.manifests().into_iter();
        let manifest = manifests.find(|manifest| manifest.name == module);
        manifest.map_or(&[], |manifest| manifest.tables)
    }

    /// Has Postgres hide the rows of each tenant from every other, by the
    /// lists of the modules that are built. It changes the tables, so that it
    /// runs where migrations do, after them.
    pub(crate) async fn keep_tenants_apart(
        &self,
        off: &OffModules,
        resources: &Resources,
    ) -> anyhow::Result<()> {
        self.check_lists(off, resources).await?;
        for (module, _) in self.migrations_without(off) {
            let database = resources.module(module)?.database;
            let ready = keep_apart(database.writer().pool(), self.tables_of(module)).await;
            let tables = ready.with_context(|| {
                format!("having Postgres keep the rows of the {module} module's tenants apart")
            })?;
            if !tables.is_empty() {
                tracing::info!(
                    module,
                    tables = tables.join(", "),
                    "Postgres now hides each tenant's rows in these tables from every other"
                );
            }
        }
        Ok(())
    }

    /// Fails unless Postgres hides the rows of each tenant from every other,
    /// and from the login that asks it. Everything that reaches the modules'
    /// tables starts with it, so that no wrong login, and no table that was
    /// forgotten, shows one tenant's rows to another.
    pub(crate) async fn check_tenants_apart(
        &self,
        off: &OffModules,
        resources: &Resources,
    ) -> anyhow::Result<()> {
        self.check_lists(off, resources).await?;
        for (module, _) in self.migrations_without(off) {
            let database = resources.module(module)?.database;
            let apart = check_apart(&database, self.tables_of(module)).await;
            apart.with_context(|| {
                format!(
                    "the {module} module's database does not keep tenants apart: run `{} migrate` \
                     with the same switches, as the login that owns the tables",
                    invoked_as()
                )
            })?;
        }
        Ok(())
    }

    /// Fails where a module that is built says of one of its tables not whose
    /// rows it holds.
    async fn check_lists(&self, off: &OffModules, resources: &Resources) -> anyhow::Result<()> {
        let mut wrong = Vec::new();
        for (module, _) in self.migrations_without(off) {
            let database = resources.module(module)?.database;
            let listed =
                check_listed(database.writer().pool(), module, self.tables_of(module)).await;
            let listed = listed.with_context(|| format!("reading the tables of {module}"))?;
            if let Err(unlisted) = listed {
                wrong.push(format!("{module}: {unlisted}"));
            }
        }
        ensure!(
            wrong.is_empty(),
            "a program with tenants has to know whose rows each table holds (Manifest::tables). {}",
            wrong.join(". ")
        );
        Ok(())
    }

    /// `records` as a tenant's admin may read them: where the table of them
    /// holds the deployment's alone, they are none of theirs.
    pub(crate) fn records_of(
        &self,
        module: &str,
        records: Arc<dyn ChangeRecords>,
    ) -> Arc<dyn ChangeRecords> {
        if self.is_the_deployments(module) {
            Arc::new(DeploymentsRecords(records))
        } else {
            records
        }
    }
}

/// The records of a module that keeps nothing of tenants': the deployment
/// reads them, and a tenant finds none.
struct DeploymentsRecords(Arc<dyn ChangeRecords>);

#[async_trait]
impl ChangeRecords for DeploymentsRecords {
    async fn list_changes(
        &self,
        filter: &ChangeFilter,
        page: &PageRequest,
    ) -> Result<Page<Change>, AppError> {
        match works_for() {
            Some(Whom::Tenant(_)) => page.read([], Change::sort_key),
            Some(Whom::Deployment) | None => self.0.list_changes(filter, page).await,
        }
    }

    fn own_list(&self) -> Option<AccessRequest> {
        self.0.own_list()
    }
}

/// Runs `work` for the deployment itself, as what the server does of its own
/// accord is.
pub(crate) async fn for_the_deployment<F: Future>(work: F) -> F::Output {
    tenants::working_for(Whom::Deployment, work).await
}

#[cfg(test)]
mod tests {
    use kernel::{Action, Actor, Clock as _, SystemClock, TenantId, testing::FakeChangeRecords};

    use super::*;
    use crate::testing::program;

    /// What a module says of its tables decides whose its database and its
    /// cache are. One that says nothing is asked before the start.
    #[test]
    fn a_module_is_the_deployments_where_no_table_of_its_is_a_tenants() {
        let program = program().build();
        for module in ["users", "features", "notifications", "jobs"] {
            assert!(program.is_the_deployments(module), "{module}");
        }
        for module in ["files", "audit", "nobody"] {
            assert!(!program.is_the_deployments(module), "{module}");
        }
    }

    #[tokio::test]
    async fn a_tenant_reads_no_record_of_what_is_the_deployments() {
        let program = program().build();
        let actor = Actor::user(uuid::Uuid::now_v7());
        let record = Change::new(
            &actor,
            Action::new("testing:Change"),
            "urn:bento::testing:thing/1",
            SystemClock.now(),
        );
        let read = async |module: &str, whom: Option<Whom>| {
            let records = Arc::new(FakeChangeRecords::new([record.clone()]));
            let records = program.records_of(module, records);
            let (filter, page) = (ChangeFilter::default(), PageRequest::default());
            let list = records.list_changes(&filter, &page);
            let listed = match whom {
                Some(whom) => tenants::working_for(whom, list).await,
                None => list.await,
            };
            listed.unwrap().items().len()
        };

        let acme = Some(Whom::Tenant(TenantId::generate()));
        for (module, whom, seen) in [
            ("users", acme, 0),
            ("users", Some(Whom::Deployment), 1),
            ("users", None, 1),
            // Postgres shows a tenant its own there, and no others.
            ("files", acme, 1),
            ("files", Some(Whom::Deployment), 1),
        ] {
            assert_eq!(read(module, whom).await, seen, "{module} {whom:?}");
        }
    }

    mod postgres {
        use platform::{database, resources::Opening, testing::with_tenants};
        use sqlx::{ConnectOptions as _, PgPool};

        use super::*;
        use crate::{Off, testing::config};

        /// What a program with tenants has of `pool`'s database: with the
        /// tests' own login, or as `login`.
        fn resources_of(program: &Program, pool: &PgPool, login: Option<&str>) -> Resources {
            let mut url = pool.connect_options().to_url_lossy();
            if let Some(login) = login {
                url.query_pairs_mut().append_pair("options[role]", login);
            }
            let config = config(&[("DATABASE_URL", url.as_str())]).unwrap();
            let resources = Resources::new(&config, Opening::OnFirstUse).unwrap();
            resources.with_tenants(|module| program.is_the_deployments(module))
        }

        /// As an operator turns tenants on: `bento migrate` with the switch,
        /// then the server, with a login that does not own the tables.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn a_server_with_tenants_starts_once_migrate_has_had_their_rows_hidden(pool: PgPool) {
            let program = program().build();
            // Their lists come with the tenants themselves.
            let off = OffModules::default()
                .and("access", Off::NeverRan)
                .and("identity", Off::NeverRan);
            for (_, migrator) in program.migrations_without(&off) {
                database::migrate(&pool, &[migrator]).await.unwrap();
            }
            let owner = resources_of(&program, &pool, None);
            let all: Vec<Table> = program
                .migrations_without(&off)
                .iter()
                .flat_map(|(module, _)| program.tables_of(module))
                .copied()
                .collect();
            let refused = async |resources: &Resources| {
                let checked = program.check_tenants_apart(&off, resources).await;
                checked.err().map(|error| format!("{error:#}"))
            };

            let early = refused(&owner).await.expect("nothing is hidden yet");
            assert!(early.contains("the files module's database"), "{early}");
            assert!(early.contains("migrate"), "{early}");

            program.keep_tenants_apart(&off, &owner).await.unwrap();
            let owns = refused(&owner).await.expect("its login owns the tables");
            assert!(owns.contains("files.files, files.changes"), "{owns}");

            // Which finds all of it done.
            let server = with_tenants(&pool, &all).await;
            let login: String = sqlx::query_scalar("SELECT current_user::text")
                .fetch_one(server.writer().pool())
                .await
                .unwrap();
            let server = resources_of(&program, &pool, Some(&login));
            assert_eq!(refused(&server).await, None);

            // And a table that nobody said anything about stops it.
            let forgotten = sqlx::raw_sql("CREATE TABLE files.covers (id UUID PRIMARY KEY)");
            forgotten.execute(&pool).await.unwrap();
            let unlisted = refused(&server).await.expect("whose are its rows?");
            assert!(unlisted.contains("files.covers"), "{unlisted}");
            assert!(unlisted.contains("files: "), "{unlisted}");
            let kept = program.keep_tenants_apart(&off, &owner).await;
            let kept = kept.expect_err("migrate says so too").to_string();
            assert!(kept.contains("files.covers"), "{kept}");
        }
    }
}
