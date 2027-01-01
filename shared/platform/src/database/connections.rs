//! What a [`Database`](super::Database) gives adapters to run their
//! statements on, in the place of sqlx's pool.

use std::{
    fmt,
    future::poll_fn,
    ops::{Deref, DerefMut},
    pin::Pin,
    sync::{Arc, Mutex, PoisonError},
    task::Poll,
};

use futures_util::{
    StreamExt as _, TryStreamExt as _,
    future::BoxFuture,
    stream::{self, BoxStream},
};
use kernel::TenantId;
use sqlx::{
    AssertSqlSafe, Describe, Either, Error, Execute, Executor, PgConnection, PgPool, Postgres,
    SqlStr, Transaction,
    pool::PoolConnection,
    postgres::{PgQueryResult, PgRow, PgStatement, PgTypeInfo},
    types::Uuid,
};

use crate::tenants::EVERY_TENANT;

/// Connections to a module's database, which take the calls that sqlx's
/// `&PgPool` does: `query.fetch_all(self.db.reader())`,
/// `self.db.writer().begin()`.
///
/// While tenants are on, what runs on them reads and writes the rows of
/// whom the task worked for when [`Database::writer`](super::Database::writer)
/// or `reader` was called, and no other: each transaction begins by telling
/// Postgres, which hides the others' rows
/// ([ADR 0220](../../../../docs/adr/0220-keep-each-tenants-rows-apart.md)).
/// A statement that runs on them by itself gets a transaction of its own,
/// so it takes two more round trips. Where nobody has said whom the task
/// works for, it fails before anything is sent.
///
/// While tenants are off, and for rows of the deployment's own, they do what
/// the pool does.
#[derive(Clone, Copy)]
pub struct Connections<'a> {
    pool: &'a PgPool,
    rows: Rows,
}

/// Whose rows a transaction reads and writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Rows {
    /// The deployment's own, which are all that there are without tenants.
    /// Postgres takes a transaction that says nothing for one of these.
    Deployments,
    Tenants(TenantId),
    Everyones,
    /// Nobody said whose.
    Unsaid,
}

/// What a statement fails with in a task that works for nobody known.
const UNSAID: &str = "nobody said whom this task works for, so that whose rows it is about is \
     unknown: run it within platform::tenants::working_for, as framework runs each request and \
     each job. A task that one of those spawns has to say it again";

impl fmt::Debug for Connections<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Connections")
            .field("rows", &self.rows)
            .finish_non_exhaustive()
    }
}

impl<'a> Connections<'a> {
    pub(super) const fn new(pool: &'a PgPool, rows: Rows) -> Self {
        Self { pool, rows }
    }

    /// The pool itself, for what is about connections and not about rows:
    /// running migrations, opening connections, counting them. A statement
    /// that runs on it tells Postgres of no tenant, and so sees the
    /// deployment's own rows alone.
    pub const fn pool(self) -> &'a PgPool {
        self.pool
    }

    /// One connection for several statements in a row, each on its own while
    /// tenants are off, and all in one transaction while they are on, since
    /// Postgres is told of a tenant for one transaction at a time. Call
    /// [`Held::done`] after the last.
    pub async fn acquire(self) -> Result<Held, Error> {
        Ok(Held(if self.rows == Rows::Deployments {
            Holding::Connection(self.pool.acquire().await?)
        } else {
            Holding::Transaction(self.begin().await?)
        }))
    }

    /// Begins a transaction. Dropped without a commit, it rolls back.
    pub async fn begin(self) -> Result<Transaction<'static, Postgres>, Error> {
        self.begin_with("BEGIN").await
    }

    /// Begins a transaction with `begin`, such as `BEGIN READ ONLY`, or
    /// `BEGIN; SET LOCAL statement_timeout = '2s'`.
    pub async fn begin_with(
        self,
        begin: &'static str,
    ) -> Result<Transaction<'static, Postgres>, Error> {
        if self.rows == Rows::Deployments {
            return self.pool.begin_with(begin).await;
        }
        // In one message, so that it takes no round trip more.
        let begin = format!("{begin}; {}", self.rows.told()?);
        self.pool.begin_with(AssertSqlSafe(begin)).await
    }
}

impl Rows {
    /// The statement that tells Postgres of them. It ends with the
    /// transaction (`SET LOCAL`), so a pooler may give the connection to
    /// somebody else after that.
    fn told(self) -> Result<String, Error> {
        let tenant = match self {
            Self::Deployments => Uuid::nil().to_string(),
            Self::Tenants(tenant) => tenant.to_string(),
            Self::Everyones => EVERY_TENANT.to_owned(),
            Self::Unsaid => return Err(Error::InvalidArgument(UNSAID.to_owned())),
        };
        // A UUID, or `*`.
        Ok(format!("SET LOCAL bento.tenant = '{tenant}'"))
    }

    /// Has the rest of `tx` read and write these.
    pub(super) async fn go_on(self, tx: &mut Transaction<'_, Postgres>) -> Result<(), Error> {
        let told = sqlx::raw_sql(AssertSqlSafe(self.told()?));
        told.execute(&mut **tx).await.map(drop)
    }
}

impl<'c> Executor<'c> for Connections<'_> {
    type Database = Postgres;

    fn fetch_many<'e, 'q: 'e, E>(
        self,
        query: E,
    ) -> BoxStream<'e, Result<Either<PgQueryResult, PgRow>, Error>>
    where
        'c: 'e,
        E: 'q + Execute<'q, Postgres>,
    {
        if self.rows == Rows::Deployments {
            return self.pool.fetch_many(query);
        }
        let (pool, rows) = (self.pool.clone(), self.rows);
        handed_over(move |hand| async move {
            // It commits once the last row was taken, and rolls back where
            // the stream is dropped before.
            let mut tx = Connections::new(&pool, rows).begin().await?;
            {
                let mut answers = tx.fetch_many(query);
                while let Some(answer) = answers.try_next().await? {
                    hand.over(answer).await;
                }
            }
            tx.commit().await
        })
    }

    fn fetch_optional<'e, 'q: 'e, E>(self, query: E) -> BoxFuture<'e, Result<Option<PgRow>, Error>>
    where
        'c: 'e,
        E: 'q + Execute<'q, Postgres>,
    {
        if self.rows == Rows::Deployments {
            return self.pool.fetch_optional(query);
        }
        let (pool, rows) = (self.pool.clone(), self.rows);
        Box::pin(async move {
            let mut tx = Connections::new(&pool, rows).begin().await?;
            let row = tx.fetch_optional(query).await?;
            tx.commit().await?;
            Ok(row)
        })
    }

    // What a statement is, and not what it finds: no tenant is asked for.
    fn prepare_with<'e>(
        self,
        sql: SqlStr,
        parameters: &'e [PgTypeInfo],
    ) -> BoxFuture<'e, Result<PgStatement, Error>>
    where
        'c: 'e,
    {
        self.pool.prepare_with(sql, parameters)
    }

    fn describe<'e>(self, sql: SqlStr) -> BoxFuture<'e, Result<Describe<Postgres>, Error>>
    where
        'c: 'e,
    {
        self.pool.describe(sql)
    }
}

/// A connection that [`Connections::acquire`] gives. It stands for
/// sqlx's: `query.execute(&mut *held)`.
#[derive(Debug)]
pub struct Held(Holding);

#[derive(Debug)]
enum Holding {
    Connection(PoolConnection<Postgres>),
    Transaction(Transaction<'static, Postgres>),
}

impl Held {
    /// Saves what the statements did, where they ran in a transaction, and
    /// gives the connection back. Dropped without it, as on an error, what
    /// they did in a transaction is undone.
    pub async fn done(self) -> Result<(), Error> {
        match self.0 {
            Holding::Connection(_) => Ok(()),
            Holding::Transaction(tx) => tx.commit().await,
        }
    }
}

impl Deref for Held {
    type Target = PgConnection;

    fn deref(&self) -> &PgConnection {
        match &self.0 {
            Holding::Connection(connection) => connection,
            Holding::Transaction(tx) => tx,
        }
    }
}

impl DerefMut for Held {
    fn deref_mut(&mut self) -> &mut PgConnection {
        match &mut self.0 {
            Holding::Connection(connection) => connection,
            Holding::Transaction(tx) => tx,
        }
    }
}

/// The stream of what `run` hands over, one after the other, and of its
/// error, if it ends with one. Nothing runs while nobody asks for the next,
/// and dropping the stream drops `run` where it stands.
///
/// It is what sqlx's own streams are made of: a transaction and the answers
/// that borrow it can live in one future, and in no struct.
fn handed_over<'e, T, Run, Running>(run: Run) -> BoxStream<'e, Result<T, Error>>
where
    T: Send + 'e,
    Run: FnOnce(Hand<T>) -> Running,
    Running: Future<Output = Result<(), Error>> + Send + 'e,
{
    let hand = Hand(Arc::default());
    let taken = Hand(Arc::clone(&hand.0));
    let mut running: Option<Pin<Box<Running>>> = Some(Box::pin(run(hand)));
    stream::poll_fn(move |context| {
        let Some(run) = running.as_mut() else {
            return Poll::Ready(None);
        };
        let polled = run.as_mut().poll(context);
        if let Some(item) = taken.take() {
            return Poll::Ready(Some(Ok(item)));
        }
        polled.map(|ended| {
            running = None;
            ended.err().map(Err)
        })
    })
    .boxed()
}

/// Where the future of [`handed_over`] puts what the stream then gives.
struct Hand<T>(Arc<Mutex<Option<T>>>);

impl<T> Hand<T> {
    /// Goes on once the stream gave `item`, and is asked for the next.
    async fn over(&self, item: T) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(item);
        let mut given = false;
        poll_fn(|_| {
            if std::mem::replace(&mut given, true) {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        })
        .await;
    }

    fn take(&self) -> Option<T> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).take()
    }
}
