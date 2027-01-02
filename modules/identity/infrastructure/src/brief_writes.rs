//! Writes of a few rows to the module's unlogged tables, the list of revoked
//! tokens and the counts of attempts: each waits for nobody for long, and is
//! done even when whoever asked for it no longer waits.

use std::time::Duration;

use kernel::AppError;
use platform::{
    busy::OutOfTime,
    database::Database,
    telemetry,
    tenants::{Whom, working_for},
};
use sqlx::{PgTransaction, Postgres, postgres::PgArguments, query::Query};
use tracing::{Instrument, instrument::WithSubscriber};

/// Postgres ends such a transaction by itself once a statement of it has
/// taken 2 seconds, as when somebody holds the table's lock, or once nothing
/// has followed for 2, as when its instance is gone. Given up on from here
/// alone, a statement would keep its connection for as long as that lock
/// lasts, as would each one after it, until the pool had none left for any
/// module.
const BEGIN: &str = "BEGIN; \
     SET LOCAL statement_timeout = '2s'; \
     SET LOCAL idle_in_transaction_session_timeout = '2s'";

/// How long what [`to_its_end`] runs may take, the wait for a connection
/// included.
const LONGEST: Duration = Duration::from_secs(5);

/// Begins one, on the writer.
pub(crate) async fn begin(database: &Database) -> Result<PgTransaction<'static>, AppError> {
    let begun = database.writer().begin_with(BEGIN).await;
    begun.map_err(AppError::internal)
}

/// Runs `statement` in one of its own, and returns how many rows it wrote.
pub(crate) async fn write(
    database: &Database,
    statement: Query<'static, Postgres, PgArguments>,
) -> Result<u64, AppError> {
    let mut tx = begin(database).await?;
    let done = statement.execute(&mut *tx).await;
    let done = done.map_err(AppError::internal)?;
    tx.commit().await.map_err(AppError::internal)?;
    Ok(done.rows_affected())
}

/// Runs `work` in a task of its own, to its end, even when whoever asked for
/// it leaves before, as a client does that hangs up: dropped, a transaction
/// is undone. It gives up after [`LONGEST`], so that the tasks of clients
/// that left do not pile up while the database hangs.
///
/// A task of its own has to say whom it works for: the deployment, whose both
/// tables are.
pub(crate) async fn to_its_end<T: Send + 'static>(
    work: impl Future<Output = Result<T, AppError>> + Send + 'static,
) -> Result<T, AppError> {
    let work = async {
        tokio::time::timeout(LONGEST, work)
            .await
            .unwrap_or_else(|_| {
                let cause =
                    format!("the identity module's database did not answer within {LONGEST:?}");
                Err(AppError::internal(OutOfTime(cause)))
            })
    };
    let work = working_for(Whom::Deployment, work);
    let work = telemetry::in_current_reports(work)
        .in_current_span()
        .with_current_subscriber();
    tokio::spawn(work).await.map_err(AppError::internal)?
}

#[cfg(test)]
mod tests {
    use kernel::TenantId;
    use platform::{busy::is_busy, tenants::works_for};
    use tokio::time::Instant;

    use super::*;

    #[tokio::test(start_paused = true)]
    async fn what_gets_no_answer_is_given_up_as_by_a_server_that_is_busy() {
        let began = Instant::now();

        let given_up = to_its_end(std::future::pending::<Result<(), AppError>>()).await;

        assert_eq!(began.elapsed(), LONGEST);
        let err = given_up.unwrap_err();
        assert!(is_busy(&err), "a request gets a 503: {err:?}");
    }

    #[tokio::test]
    async fn what_it_runs_works_for_the_deployment_whoever_asked() {
        let asked = async || to_its_end(async { Ok(works_for()) }).await.unwrap();
        assert_eq!(asked().await, Some(Whom::Deployment));
        let acme = TenantId::generate();
        assert_eq!(working_for(acme, asked()).await, Some(Whom::Deployment));
    }
}
