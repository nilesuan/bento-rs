//! Whose rows a task reads and writes, and how Postgres keeps them apart
//! ([ADR 0220](../../../docs/adr/0220-keep-each-tenants-rows-apart.md)).
//!
//! - [`working_for`] says whom a task works for: a tenant, or the deployment
//!   itself. What the task reads and writes through a [`Database`] is theirs.
//! - [`Table`] says whose rows a table holds. Each module lists its own.
//! - [`keep_apart`] has Postgres hide a tenant's rows from everybody else, by
//!   those lists, and [`check_apart`] stops a server from which it hides none.
//! - [`Apart`] is what an adapter in memory keeps them apart with.
//!
//! None of it does anything while tenants are off.

use std::{
    collections::HashMap,
    fmt,
    sync::{Arc, Mutex, PoisonError},
};

use kernel::TenantId;
use sqlx::{AssertSqlSafe, PgPool};

use crate::database::Database;

/// Whom a task works for, and so whose rows it reads and writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Whom {
    /// The deployment itself: whoever is in no tenant, and what the server
    /// does of its own accord.
    Deployment,
    Tenant(TenantId),
}

impl Whom {
    /// The tenant, or `None` for the deployment.
    pub fn tenant(self) -> Option<TenantId> {
        match self {
            Self::Deployment => None,
            Self::Tenant(tenant) => Some(tenant),
        }
    }
}

impl From<Option<TenantId>> for Whom {
    fn from(tenant: Option<TenantId>) -> Self {
        tenant.map_or(Self::Deployment, Self::Tenant)
    }
}

impl From<TenantId> for Whom {
    fn from(tenant: TenantId) -> Self {
        Self::Tenant(tenant)
    }
}

tokio::task_local! {
    /// Set while a task runs within [`working_for`].
    static WORKS_FOR: Whom;
}

/// Runs `future` for `whom`: what it reads and writes through a [`Database`],
/// a module's cache or an adapter in memory is theirs alone. `framework` runs
/// each request and each job so, by the caller's token or by what the job
/// says, and never by anything else that a request holds.
///
/// It holds in the future's own task, and in none that the future spawns: a
/// statement there fails while tenants are on, until the task says it again.
///
/// Whose rows a [`Database`] gives is settled as `writer()` or `reader()` is
/// called, and not as the statement runs. So call them within the future:
///
/// ```
/// # use kernel::TenantId;
/// # use platform::{database::Database, tenants::working_for};
/// # async fn count(database: &Database, acme: TenantId) -> Result<i64, sqlx::Error> {
/// working_for(acme, async {
///     sqlx::query_scalar("SELECT count(*) FROM orders.orders")
///         .fetch_one(database.reader())
///         .await
/// })
/// .await
/// # }
/// ```
pub async fn working_for<F: Future>(whom: impl Into<Whom>, future: F) -> F::Output {
    WORKS_FOR.scope(whom.into(), future).await
}

/// Whom the task works for, or `None` where nobody said, as in one that a
/// request spawned.
pub fn works_for() -> Option<Whom> {
    WORKS_FOR.try_with(|whom| *whom).ok()
}

/// What stands for everybody in `bento.tenant`, the setting of a transaction
/// that names whose rows it sees.
pub(crate) const EVERY_TENANT: &str = "*";

/// `bento.tenant`, as text: the deployment's zeros where the transaction says
/// nothing. Postgres answers an empty text, and not a null, once a session has
/// set it.
macro_rules! named {
    () => {
        "coalesce(nullif(current_setting('bento.tenant', true), ''), \
         '00000000-0000-0000-0000-000000000000')"
    };
}

/// Whose rows a table of a module's holds. A module lists every table of its
/// schema, as the `TABLES` of its `infrastructure` crate, which its manifest
/// names, and a test of its own compares the list with the schema
/// (`platform::testing::tables_are_listed`):
///
/// ```
/// use platform::tenants::Table;
///
/// pub const TABLES: &[Table] = &[
///     Table::of_tenants("orders.orders"),
///     Table::of_tenants("orders.changes"),
/// ];
/// ```
///
/// A table of tenants' has a column, and an index that begins with it, from
/// the migration that makes it on:
///
/// ```sql
/// tenant_id UUID NOT NULL DEFAULT '00000000-0000-0000-0000-000000000000'
/// ```
///
/// All zeros stand for the deployment itself. Nothing else is there while
/// tenants are off, and no statement names the column: once they are on,
/// [`keep_apart`] has each row get the tenant of the transaction that writes
/// it, and has Postgres hide it from every other.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Table {
    name: &'static str,
    holds: Holds,
    replaces: Option<&'static str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Holds {
    /// Rows of tenants, each hidden outside its own.
    Tenants,
    /// The same, unless the code asks for everybody's.
    TenantsLookedUpAcross,
    /// Rows that are nobody's but the deployment's.
    Deployments { because: &'static str },
}

impl Table {
    /// A table, such as `orders.orders`, whose rows are each a tenant's, or
    /// the deployment's own.
    pub const fn of_tenants(name: &'static str) -> Self {
        Self {
            name,
            holds: Holds::Tenants,
            replaces: None,
        }
    }

    /// A table whose rows are nobody's but the deployment's, `because` of
    /// what this says to a reader. Postgres hides none of them, whoever is
    /// served: a tenant that they are about is a column like any other.
    pub const fn of_the_deployment(name: &'static str, because: &'static str) -> Self {
        Self {
            name,
            holds: Holds::Deployments { because },
            replaces: None,
        }
    }

    /// The same table of tenants', whose rows are looked up across them too,
    /// with [`Database::across_tenants`]: as one that is encrypted or signed
    /// is, whose key changes for everybody. Asking any other table for that is
    /// an error.
    ///
    /// Have each list of its rows name its tenant,
    /// `WHERE tenant_id = $1`: without it, Postgres sorts all that the tenant
    /// has to find the newest twenty.
    #[must_use]
    pub const fn looked_up_across(self) -> Self {
        Self {
            holds: match self.holds {
                Holds::Tenants | Holds::TenantsLookedUpAcross => Holds::TenantsLookedUpAcross,
                Holds::Deployments { because } => Holds::Deployments { because },
            },
            ..self
        }
    }

    /// The same table, whose `constraint` goes once tenants are on: one that
    /// made a name unique in the whole deployment, where a newer index makes
    /// it unique in its tenant.
    #[must_use]
    pub const fn without_once_on(self, constraint: &'static str) -> Self {
        Self {
            replaces: Some(constraint),
            ..self
        }
    }

    /// Its name, with its schema's: `orders.orders`.
    pub const fn name(&self) -> &'static str {
        self.name
    }

    /// Whether its rows are tenants'.
    pub const fn is_of_tenants(&self) -> bool {
        !matches!(self.holds, Holds::Deployments { .. })
    }

    /// Whether its rows are tenants', and looked up across them too.
    pub const fn is_looked_up_across(&self) -> bool {
        matches!(self.holds, Holds::TenantsLookedUpAcross)
    }

    /// Why its rows are nobody's but the deployment's, if they are.
    pub const fn because(&self) -> Option<&'static str> {
        match self.holds {
            Holds::Deployments { because } => Some(because),
            Holds::Tenants | Holds::TenantsLookedUpAcross => None,
        }
    }

    /// The name of the policy that hides its rows, and which rows it shows.
    /// The name says which of the two it is, so that one look at the names
    /// tells whether a table has the right one: a new text needs a new name.
    fn policy(&self) -> Option<(&'static str, &'static str)> {
        match self.holds {
            Holds::Deployments { .. } => None,
            // An error, and no empty answer, where the transaction asks for
            // everybody's: `*` is no UUID.
            Holds::Tenants => Some(("tenant_only", concat!("tenant_id = ", named!(), "::uuid"))),
            // As a range, which is the tenant's own at both ends, or
            // everything. An index that begins with the tenant answers it, as
            // it does not answer "or everybody's".
            Holds::TenantsLookedUpAcross => Some((
                "tenant_or_all",
                concat!(
                    "tenant_id BETWEEN replace(",
                    named!(),
                    ", '*', '00000000-0000-0000-0000-000000000000')::uuid AND replace(",
                    named!(),
                    ", '*', 'ffffffff-ffff-ffff-ffff-ffffffffffff')::uuid"
                ),
            )),
        }
    }
}

/// Has Postgres hide the rows of `tables` from everybody but their tenant, and
/// give each new row the tenant of the transaction that writes it. It takes
/// the login that owns them, as migrations do, and runs after those, while
/// tenants are on. Returns the tables that it changed: none, the next time.
///
/// Servers may go on meanwhile, those without tenants among them. Theirs are
/// the deployment's own rows, which is what a transaction that names no tenant
/// sees. Each table is locked for a moment, and after five seconds of waiting
/// for that this fails, and can be run again.
///
/// Policies that a project made itself stay: [`check_apart`] says whether they
/// show a server more than they may.
pub async fn keep_apart(pool: &PgPool, tables: &[Table]) -> Result<Vec<&'static str>, sqlx::Error> {
    let mut changed = Vec::new();
    for table in tables {
        let Some((policy, shows)) = table.policy() else {
            continue;
        };
        let is_done: bool = sqlx::query_scalar(
            "SELECT relrowsecurity \
                 AND ARRAY[$2] = ARRAY( \
                     SELECT polname::text FROM pg_policy \
                     WHERE polrelid = c.oid AND polname IN ('tenant_only', 'tenant_or_all')) \
                 AND NOT EXISTS ( \
                     SELECT 1 FROM pg_constraint WHERE conrelid = c.oid AND conname = $3) \
             FROM pg_class AS c WHERE oid = $1::regclass",
        )
        .bind(table.name)
        .bind(policy)
        .bind(table.replaces)
        .fetch_one(pool)
        .await?;
        if is_done {
            continue;
        }
        let name = table.name;
        // Names and conditions from code alone.
        let mut hide = format!(
            "SET LOCAL lock_timeout = '5s'; \
             ALTER TABLE {name} ALTER COLUMN tenant_id SET DEFAULT {own}::uuid; \
             DROP POLICY IF EXISTS tenant_only ON {name}; \
             DROP POLICY IF EXISTS tenant_or_all ON {name}; \
             CREATE POLICY {policy} ON {name} USING ({shows}); \
             ALTER TABLE {name} ENABLE ROW LEVEL SECURITY;",
            own = named!(),
        );
        if let Some(constraint) = table.replaces {
            hide += &format!(" ALTER TABLE {name} DROP CONSTRAINT IF EXISTS {constraint};");
        }
        let mut tx = pool.begin().await?;
        sqlx::raw_sql(AssertSqlSafe(hide)).execute(&mut *tx).await?;
        tx.commit().await?;
        changed.push(name);
    }
    Ok(changed)
}

/// Why a server with tenants may not start on a database.
#[derive(Debug, thiserror::Error)]
pub enum NotApart {
    #[error(
        "Postgres hides no tenant's rows from the login {login:?} in {}. Either the tables were \
         not made ready, which `migrate` does once tenants are on, or the login skips what hides \
         them: it owns the tables, is a superuser or has BYPASSRLS. Have the server sign in with \
         a login that does not own them: {}",
        .tables.join(", "),
        kernel::document!("docs/product/build-and-deployment.md#two-database-roles")
    )]
    Shown { login: String, tables: Vec<String> },
    #[error(
        "policies that are not Bento's hold for the login {login:?}: {}. One that is PERMISSIVE \
         shows it other tenants' rows, and a RESTRICTIVE one may hide rows from a change of keys, \
         which then leaves them behind. Drop them, or give them to another login",
        .policies.join(", ")
    )]
    OtherPolicies {
        login: String,
        policies: Vec<String>,
    },
    #[error("asking Postgres whose rows it hides: {0}")]
    Unknown(#[from] sqlx::Error),
}

/// Asks Postgres, of each of `tables` that holds tenants' rows, whether it
/// hides those of others from the logins of `database`. The first question
/// covers a superuser, a login that owns the tables or may skip what hides
/// their rows, and a table that [`keep_apart`] has not seen; the second, a
/// policy that somebody added and that shows the login more, and one of
/// Bento's that the table should not have.
///
/// One that shows the login less (`RESTRICTIVE`) is a project's own to have,
/// though not on a table that is looked up across tenants: a change of its
/// module's key would leave out what the policy hides, and nobody could tell.
/// A policy for another login is no matter: a report over everybody's rows
/// may have one.
pub async fn check_apart(database: &Database, tables: &[Table]) -> Result<(), NotApart> {
    let (names, (policies, across)): (Vec<_>, (Vec<_>, Vec<_>)) = tables
        .iter()
        .filter_map(|table| Some((table.name, (table.policy()?.0, table.is_looked_up_across()))))
        .unzip();
    // A replica may be read with a login of its own.
    for pool in [database.writer().pool(), database.reader().pool()] {
        let (login, shown): (String, Vec<String>) = sqlx::query_as(
            "SELECT current_user::text, ARRAY( \
                 SELECT name FROM unnest($1::text[]) AS name \
                 WHERE to_regclass(name) IS NULL \
                     OR NOT row_security_active(to_regclass(name)))",
        )
        .bind(&names)
        .fetch_one(pool)
        .await?;
        if !shown.is_empty() {
            return Err(NotApart::Shown {
                login,
                tables: shown,
            });
        }
        // 0 stands for every login.
        let policies: Vec<String> = sqlx::query_scalar(
            "SELECT format('%s of %s', polname, name) \
             FROM unnest($1::text[], $2::text[], $3::bool[]) AS listed (name, policy, across) \
             JOIN pg_policy ON polrelid = to_regclass(name) \
             WHERE (polpermissive OR across) AND polname <> policy \
                 AND EXISTS (SELECT 1 FROM unnest(polroles) AS login \
                     WHERE login = 0 OR pg_has_role(login, 'USAGE')) \
             ORDER BY 1",
        )
        .bind(&names)
        .bind(&policies)
        .bind(&across)
        .fetch_all(pool)
        .await?;
        if !policies.is_empty() {
            return Err(NotApart::OtherPolicies { login, policies });
        }
    }
    Ok(())
}

/// What a module's list of tables leaves out, or gets wrong.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unlisted(Vec<String>);

impl fmt::Display for Unlisted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0.join("; "))
    }
}

impl std::error::Error for Unlisted {}

/// Compares `tables`, the list of a module, with what its `schema` holds, and
/// says what is wrong: a table that the list leaves out, or that is not there;
/// one of tenants' without the column that says whose each row is, or without
/// an index that begins with it; and a view that shows everybody's rows, as
/// one does that runs with its owner's rights.
pub async fn check_listed(
    pool: &PgPool,
    schema: &str,
    tables: &[Table],
) -> Result<Result<(), Unlisted>, sqlx::Error> {
    // Partitions are read through their table.
    let found: Vec<(String, bool, bool, bool, bool)> = sqlx::query_as(
        "SELECT format('%s.%s', n.nspname, c.relname), \
             c.relkind = 'v', \
             coalesce('security_invoker=true' = ANY(c.reloptions), false), \
             EXISTS (SELECT 1 FROM pg_attribute AS a \
                 WHERE a.attrelid = c.oid AND a.attname = 'tenant_id' AND a.attnotnull \
                     AND a.atthasdef AND a.atttypid = 'uuid'::regtype), \
             EXISTS (SELECT 1 FROM pg_index AS i \
                 JOIN pg_attribute AS a ON a.attrelid = c.oid AND a.attnum = i.indkey[0] \
                 WHERE i.indrelid = c.oid AND a.attname = 'tenant_id') \
         FROM pg_class AS c JOIN pg_namespace AS n ON n.oid = c.relnamespace \
         WHERE n.nspname = $1 AND c.relkind IN ('r', 'p', 'f', 'm', 'v') \
             AND NOT c.relispartition AND c.relname <> '_sqlx_migrations' \
         ORDER BY 1",
    )
    .bind(schema)
    .fetch_all(pool)
    .await?;
    let mut wrong = Vec::new();
    for (name, is_view, as_the_caller, has_column, has_index) in &found {
        match tables.iter().find(|table| table.name == name) {
            // It hides what its tables hide.
            None if *is_view && *as_the_caller => {}
            None if *is_view => wrong.push(format!(
                "the view {name} shows everybody's rows, since it reads as its owner does: make \
                 it WITH (security_invoker = true)"
            )),
            None => wrong.push(format!(
                "no list says whose rows {name} holds: add it to TABLES, with \
                 Table::of_tenants, or with Table::of_the_deployment and the reason"
            )),
            Some(table) if table.is_of_tenants() => {
                if !has_column {
                    wrong.push(format!(
                        "{name} does not say whose each row is: give it tenant_id UUID NOT NULL \
                         DEFAULT '00000000-0000-0000-0000-000000000000'"
                    ));
                }
                if !has_index {
                    wrong.push(format!("{name} has no index that begins with tenant_id"));
                }
            }
            Some(_) => {}
        }
    }
    for table in tables {
        if !found.iter().any(|(name, ..)| name == table.name) {
            wrong.push(format!("{} is on the list, and not there", table.name));
        }
    }
    Ok(if wrong.is_empty() {
        Ok(())
    } else {
        Err(Unlisted(wrong))
    })
}

/// What an adapter in memory keeps, apart for each tenant and for the
/// deployment, as Postgres keeps their rows apart behind a [`Database`].
///
/// ```
/// # use std::sync::{Arc, RwLock};
/// # use platform::tenants::Apart;
/// #[derive(Clone, Default)]
/// pub struct InMemoryNotes {
///     notes: Arc<Apart<RwLock<Vec<String>>>>,
/// }
///
/// impl InMemoryNotes {
///     fn count(&self) -> usize {
///         self.notes.own().read().unwrap().len()
///     }
/// }
/// ```
#[derive(Debug)]
pub struct Apart<T>(Mutex<HashMap<Whom, Arc<T>>>);

impl<T> Default for Apart<T> {
    fn default() -> Self {
        Self(Mutex::default())
    }
}

impl<T: Default> Apart<T> {
    /// What it keeps for whom the task works for: for the deployment, where
    /// nobody said whom, as in most tests.
    pub fn own(&self) -> Arc<T> {
        self.of(works_for().unwrap_or(Whom::Deployment))
    }

    /// What it keeps for `whom`.
    pub fn of(&self, whom: Whom) -> Arc<T> {
        let mut kept = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        Arc::clone(kept.entry(whom).or_default())
    }

    /// What it keeps for everybody, as [`Database::across_tenants`] gives
    /// everybody's rows.
    pub fn across_tenants(&self) -> Vec<(Whom, Arc<T>)> {
        let kept = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        kept.iter()
            .map(|(whom, store)| (*whom, Arc::clone(store)))
            .collect()
    }
}

#[cfg(test)]
mod tests;
