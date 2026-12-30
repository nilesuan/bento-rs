use std::time::Duration;

use async_trait::async_trait;
use kernel::{AppError, TimeDelta, Timestamp};
use notifications_domain::{
    Backlog, Claim, DeliveryHold, Email, EmailAddress, Message, Notification, NotificationError,
    NotificationId, NotificationRepository, NotificationStatus, Subject,
};
use platform::{
    crypto::{EncryptedColumn, Mark, ModuleKeys, Opener, Tie, Unopened},
    database::{Database, PgTimestamp},
};
use sqlx::{Postgres, postgres::PgArguments, query::Query};
use uuid::Uuid;

/// An email's body, while it waits to be sent: it may hold a link with a
/// token in it. Tied to the address that it goes to, or whoever can write to
/// the database would have it sent to one of their own; and to the subject,
/// so that nobody puts another text over it.
const BODY: EncryptedColumn = EncryptedColumn::new("notifications.notifications", "encrypted_body")
    .in_place_of("body")
    .marked(&Mark {
        column: "channel",
        readable: EMAIL,
        encrypted: ENCRYPTED_EMAIL,
    })
    .tied_to(&["recipient", "subject"]);

/// What [`BODY`] is tied to, as the row holds it.
fn ties<'v>(recipient: &'v str, subject: Option<&'v str>) -> [Tie<'v>; 2] {
    [
        ("recipient", Some(recipient.as_bytes())),
        ("subject", subject.map(str::as_bytes)),
    ]
}

/// The channel of an email whose text is readable, as it is while
/// `APP_ENCRYPTION` is `both` or `off`, and in a row of a release that knew
/// of nothing else.
const EMAIL: &str = "email";

/// The channel of an email whose text is encrypted alone. A release from
/// before ADR 0180 would find no text in it, and send it without one. It
/// leaves an email on a channel that it does not know for one that does.
const ENCRYPTED_EMAIL: &str = "encrypted_email";

/// The columns that the module encrypts.
pub const ENCRYPTED: &[EncryptedColumn] = &[BODY];

/// [`NotificationRepository`] backed by the `notifications.notifications`
/// table.
#[derive(Debug, Clone)]
pub struct PgNotificationRepository {
    db: Database,
    keys: ModuleKeys,
}

impl PgNotificationRepository {
    /// How long the database may take to answer each thing that a try at
    /// sending an email asks of it, the wait for a connection included:
    /// then it fails. A little longer than the 5 seconds that the pool
    /// waits for a connection and the 8 that Postgres gives a statement at
    /// most, whose own errors say what is wrong. `SendEmail`'s tests check
    /// that a try has time for it.
    pub const ANSWERS_WITHIN: Duration = Duration::from_millis(8_500);

    /// The outbox in `db`, whose emails `keys` encrypt: the module's own,
    /// for the columns of [`ENCRYPTED`].
    pub fn new(db: impl Into<Database>, keys: ModuleKeys) -> Self {
        Self {
            db: db.into(),
            keys,
        }
    }

    /// Runs `save`, one statement, and returns how many rows it changed.
    async fn save(&self, save: Query<'_, Postgres, PgArguments>) -> Result<u64, AppError> {
        answer(async {
            let writer = self.db.writer();
            let mut tx = writer
                .begin_with(BEGIN_SAVE)
                .await
                .map_err(AppError::internal)?;
            let saved = save.execute(&mut *tx).await.map_err(AppError::internal)?;
            tx.commit().await.map_err(AppError::internal)?;
            Ok(saved.rows_affected())
        })
        .await
    }
}

/// Begins a claim. Postgres ends it by itself once a statement has taken 3
/// seconds, as when it waits for a lock, or once nothing has followed for as
/// long, as when its instance is gone. Given up on from here alone, a
/// statement would keep its connection for as long as the lock lasts, as
/// would that of each later try, until the pool had none left for any
/// module.
const BEGIN_CLAIM: &str = "BEGIN; \
     SET LOCAL statement_timeout = '3s'; \
     SET LOCAL idle_in_transaction_session_timeout = '3s'";

/// As [`BEGIN_CLAIM`], for saving a try, which has nearly all the time that
/// an answer may take. A claim that fails costs nothing, but an email whose
/// send's outcome is not saved goes out again. And a migration that changes
/// the table waits 5 seconds for its lock, with every later statement
/// behind it.
const BEGIN_SAVE: &str = "BEGIN; \
     SET LOCAL statement_timeout = '8s'; \
     SET LOCAL idle_in_transaction_session_timeout = '8s'";

/// As [`BEGIN_CLAIM`], for holding an email. The hold itself has no limit:
/// while a worker is stuck in a send, no other may send the email.
const BEGIN_HOLD: &str = "BEGIN; SET LOCAL statement_timeout = '3s'";

/// As [`BEGIN_CLAIM`], for a count, which nothing waits for.
const BEGIN_COUNT: &str = "BEGIN READ ONLY; \
     SET LOCAL statement_timeout = '2s'; \
     SET LOCAL idle_in_transaction_session_timeout = '2s'";

/// What the database answers to a try, or an error once it has taken
/// [`PgNotificationRepository::ANSWERS_WITHIN`], as when a failover leaves
/// its connection silent. Waiting on would take the try's own time, and end
/// it as a failed one.
async fn answer<T>(asked: impl Future<Output = Result<T, AppError>>) -> Result<T, AppError> {
    let limit = PgNotificationRepository::ANSWERS_WITHIN;
    tokio::time::timeout(limit, asked).await.map_err(|_| {
        AppError::internal(format!(
            "the outbox's database did not answer within {limit:?}"
        ))
    })?
}

/// The table's columns, in [`NotificationRow`] order. A macro so queries
/// can `concat!` it and stay static strings, which sqlx requires.
macro_rules! columns {
    () => {
        "id, channel, recipient, subject, body, status, attempts, last_error, \
         created_at, next_attempt_at, sent_at, account_id, encrypted_body, key_version"
    };
}

#[derive(sqlx::FromRow)]
struct NotificationRow {
    id: Uuid,
    channel: String,
    recipient: String,
    subject: Option<String>,
    body: String,
    status: String,
    attempts: i32,
    last_error: Option<String>,
    #[sqlx(try_from = "PgTimestamp")]
    created_at: Timestamp,
    #[sqlx(try_from = "PgTimestamp")]
    next_attempt_at: Timestamp,
    sent_at: Option<PgTimestamp>,
    account_id: Option<Uuid>,
    encrypted_body: Option<Vec<u8>>,
    key_version: Option<i32>,
}

/// Why a row does not make a notification. It holds nothing from the row.
enum Unreadable {
    /// It never will: the row is corrupt, or was changed.
    Corrupt(String),
    /// Not as things are. It may with another `APP_ENCRYPTION`, or once a
    /// lost key is back.
    ForNow(AppError),
}

impl From<Unopened> for Unreadable {
    fn from(unopened: Unopened) -> Self {
        if unopened.is_for_good() {
            Self::Corrupt(unopened.to_string())
        } else {
            Self::ForNow(unopened.into())
        }
    }
}

impl NotificationRow {
    /// Rows are validated on the way in, and a subject is read as any
    /// release may have stored it, so a row that does not parse is corrupt,
    /// or was written by a later build. So is one whose body `keys` do not
    /// open. The error names the field, and holds nothing from the row.
    fn into_notification(self, keys: &Opener) -> Result<Notification, Unreadable> {
        let corrupt = |field: &str| Unreadable::Corrupt(format!("invalid {field}"));
        let message = match self.channel.as_str() {
            EMAIL | ENCRYPTED_EMAIL => {
                let to = EmailAddress::parse(&self.recipient).map_err(|_| corrupt("recipient"))?;
                let subject = Subject::from_stored(self.subject.as_deref().unwrap_or_default())
                    .map_err(|_| corrupt("subject"))?;
                let ties = ties(&self.recipient, self.subject.as_deref());
                let row = keys.row(self.id, self.key_version).tied_to(&ties);
                let body =
                    row.open_in_place(&BODY, self.encrypted_body.as_deref(), Some(&self.body))?;
                let body = body.ok_or_else(|| match self.key_version {
                    // An email without a text, from while such emails counted.
                    None | Some(0) => Unreadable::ForNow(AppError::internal(format!(
                        "the email {} has no text, and none that was encrypted, which does not \
                         count while APP_ENCRYPTION is on",
                        self.id
                    ))),
                    Some(_) => corrupt("body"),
                })?;
                Message::Email(Email::new(to, subject, body))
            }
            _ => return Err(corrupt("channel")),
        };
        let status = match self.status.as_str() {
            "pending" => NotificationStatus::Pending,
            "sent" => NotificationStatus::Sent,
            "failed" => NotificationStatus::Failed,
            _ => return Err(corrupt("status")),
        };
        Ok(Notification::restore(
            NotificationId::from_uuid(self.id),
            message,
            status,
            u32::try_from(self.attempts).map_err(|_| corrupt("attempts"))?,
            self.last_error,
            self.created_at,
            self.next_attempt_at,
            self.sent_at.map(Timestamp::from),
        )
        .for_account(self.account_id))
    }
}

fn status_name(status: NotificationStatus) -> &'static str {
    match status {
        NotificationStatus::Pending => "pending",
        NotificationStatus::Sent => "sent",
        NotificationStatus::Failed => "failed",
    }
}

fn attempts(notification: &Notification) -> Result<i32, AppError> {
    i32::try_from(notification.attempts()).map_err(AppError::internal)
}

#[async_trait]
impl NotificationRepository for PgNotificationRepository {
    async fn insert(&self, notification: &Notification) -> Result<(), AppError> {
        let Message::Email(email) = notification.message();
        let ties = ties(email.to().as_str(), Some(email.subject().as_str()));
        let key = self.keys.to_write().await?;
        let row = key.row(notification.id().as_uuid()).tied_to(&ties);
        let body = row.seal_in_place(&BODY, email.body())?;
        sqlx::query(concat!(
            "INSERT INTO notifications.notifications (",
            columns!(),
            ") VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)"
        ))
        .bind(notification.id().as_uuid())
        .bind(body.mark)
        .bind(email.to().as_str())
        .bind(email.subject().as_str())
        .bind(body.readable)
        .bind(status_name(notification.status()))
        .bind(attempts(notification)?)
        .bind(notification.last_error())
        .bind(PgTimestamp::from(notification.created_at()))
        .bind(PgTimestamp::from(notification.next_attempt_at()))
        .bind(notification.sent_at().map(PgTimestamp::from))
        .bind(notification.account_id())
        .bind(body.sealed)
        .bind(row.version())
        .execute(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        Ok(())
    }

    async fn claim(
        &self,
        id: NotificationId,
        now: Timestamp,
        lease_until: Timestamp,
    ) -> Result<Claim, AppError> {
        // SKIP LOCKED: another worker, a sweep or an erasure may hold the
        // row at this moment, and none is waited for. Moving next_attempt_at
        // is the lease. Only the channel that the job sends.
        let claim = sqlx::query_as::<_, NotificationRow>(concat!(
            "WITH due AS ( \
                 SELECT id AS due_id FROM notifications.notifications \
                 WHERE id = $1 AND status = 'pending' AND next_attempt_at <= $2 \
                   AND channel IN ('email', 'encrypted_email') \
                 FOR UPDATE SKIP LOCKED \
             ) \
             UPDATE notifications.notifications SET next_attempt_at = $3 \
             FROM due WHERE id = due.due_id \
             RETURNING ",
            columns!()
        ))
        .bind(id.as_uuid())
        .bind(PgTimestamp::from(now))
        .bind(PgTimestamp::from(lease_until));
        // Why it is not due, if it is not.
        let look = sqlx::query_as::<_, (String, PgTimestamp)>(
            "SELECT status, next_attempt_at FROM notifications.notifications \
             WHERE id = $1 AND channel IN ('email', 'encrypted_email')",
        )
        .bind(id.as_uuid());
        let (claimed, found) = answer(async {
            let writer = self.db.writer();
            let mut tx = writer
                .begin_with(BEGIN_CLAIM)
                .await
                .map_err(AppError::internal)?;
            let row = claim
                .fetch_optional(&mut *tx)
                .await
                .map_err(AppError::internal)?;
            let answered = match row {
                // Before the claim is saved: without the key, or while the
                // body does not count as things are, nobody holds the email.
                // It waits for an instance that reads it.
                Some(row) => {
                    let keys = self.keys.to_read_on(&mut tx, [row.key_version]).await?;
                    let read = match row.into_notification(&keys) {
                        Err(Unreadable::ForNow(error)) => return Err(error),
                        Err(Unreadable::Corrupt(reason)) => Err(reason),
                        Ok(notification) => Ok(notification),
                    };
                    (Some(read), None)
                }
                None => {
                    let found = look
                        .fetch_optional(&mut *tx)
                        .await
                        .map_err(AppError::internal)?;
                    (None, found)
                }
            };
            tx.commit().await.map_err(AppError::internal)?;
            Ok(answered)
        })
        .await?;
        let Some(claimed) = claimed else {
            return Ok(match found {
                Some((status, at)) if status == "pending" => Claim::NotBefore(at.into()),
                Some((status, _)) if status == "failed" => Claim::GivenUp,
                _ => Claim::Settled,
            });
        };
        match claimed {
            Ok(notification) => Ok(Claim::Due(notification)),
            Err(err) => {
                // Given up on, with the reason, so that it does not come
                // back each time its lease ends. Only while this claim holds
                // it, as `update` requires: a worker that stalled past its
                // lease must not overwrite what another recorded since.
                tracing::error!(
                    notification = %id,
                    error = %err,
                    "an outbox row cannot be read; it is marked failed"
                );
                let give_up = sqlx::query(
                    "UPDATE notifications.notifications \
                     SET status = 'failed', last_error = $2, body = '', \
                         encrypted_body = NULL, key_version = NULL, channel = 'email' \
                     WHERE id = $1 AND status = 'pending' AND next_attempt_at = $3 \
                       AND next_attempt_at > clock_timestamp()",
                )
                .bind(id.as_uuid())
                .bind(format!("unreadable: {err}"))
                .bind(PgTimestamp::from(lease_until));
                self.save(give_up).await?;
                Err(NotificationError::GivenUp(id).into())
            }
        }
    }

    async fn take_overdue(
        &self,
        due_before: Timestamp,
        now: Timestamp,
        limit: u32,
    ) -> Result<Vec<NotificationId>, AppError> {
        // On notifications_due_idx. The rule is Notification::is_overdue's.
        // SKIP LOCKED: sweeps that run at once each take different rows.
        // Only the channels this build has a job for: a later one, written
        // by a newer release during a rollout, waits for it.
        let ids: Vec<Uuid> = sqlx::query_scalar(
            "WITH overdue AS ( \
                 SELECT id AS overdue_id FROM notifications.notifications \
                 WHERE status = 'pending' AND next_attempt_at <= $1 \
                   AND channel IN ('email', 'encrypted_email') \
                   AND $2 - next_attempt_at >= next_attempt_at - created_at \
                 ORDER BY next_attempt_at, id \
                 LIMIT $3 \
                 FOR UPDATE SKIP LOCKED \
             ) \
             UPDATE notifications.notifications SET next_attempt_at = $2 \
             FROM overdue WHERE id = overdue.overdue_id \
             RETURNING id",
        )
        .bind(PgTimestamp::from(due_before))
        .bind(PgTimestamp::from(now))
        .bind(i64::from(limit))
        .fetch_all(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        Ok(ids.into_iter().map(NotificationId::from_uuid).collect())
    }

    async fn give_back_overdue(
        &self,
        ids: &[NotificationId],
        taken_at: Timestamp,
    ) -> Result<(), AppError> {
        let ids: Vec<Uuid> = ids.iter().map(|id| id.as_uuid()).collect();
        sqlx::query(
            "UPDATE notifications.notifications SET next_attempt_at = created_at \
             WHERE id = ANY($1) AND status = 'pending' AND next_attempt_at = $2",
        )
        .bind(ids)
        .bind(PgTimestamp::from(taken_at))
        .execute(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        Ok(())
    }

    async fn update(
        &self,
        notification: &Notification,
        lease_until: Timestamp,
        now: Timestamp,
    ) -> Result<bool, AppError> {
        // The domain drops the body once nothing will send it again. Until
        // then it does not change, and is not encrypted once more. Without
        // one, the row needs no version of the key, and no channel that a
        // release from before does not know: it erases what it finds of an
        // address.
        let settled = notification.status() != NotificationStatus::Pending;
        let save = sqlx::query(
            "UPDATE notifications.notifications \
             SET status = $2, attempts = $3, last_error = $4, next_attempt_at = $5, sent_at = $6, \
                 body = CASE WHEN $9 THEN '' ELSE body END, \
                 encrypted_body = CASE WHEN $9 THEN NULL ELSE encrypted_body END, \
                 key_version = CASE WHEN $9 THEN NULL ELSE key_version END, \
                 channel = CASE WHEN $9 THEN 'email' ELSE channel END \
             WHERE id = $1 AND status = 'pending' AND next_attempt_at = $7 \
               AND next_attempt_at > GREATEST($8, clock_timestamp())",
        )
        .bind(notification.id().as_uuid())
        .bind(status_name(notification.status()))
        .bind(attempts(notification)?)
        .bind(notification.last_error())
        .bind(PgTimestamp::from(notification.next_attempt_at()))
        .bind(notification.sent_at().map(PgTimestamp::from))
        .bind(PgTimestamp::from(lease_until))
        .bind(PgTimestamp::from(now))
        .bind(settled);
        Ok(self.save(save).await? == 1)
    }

    async fn hold_claimed(
        &self,
        id: NotificationId,
        lease_until: Timestamp,
        now: Timestamp,
        send: TimeDelta,
    ) -> Result<Option<DeliveryHold>, AppError> {
        // FOR UPDATE: a deletion that holds the row is waited for, and then
        // the row is gone. The lock lasts as long as the transaction, which
        // the hold is: a deletion of the row waits until the worker drops
        // it, after the send. Dropped, the transaction rolls back, which
        // lets go of the row as its connection goes back to the pool.
        let claimed = sqlx::query(
            "SELECT 1 FROM notifications.notifications \
             WHERE id = $1 AND status = 'pending' AND next_attempt_at = $2 \
               AND GREATEST($3, clock_timestamp()) < $4 \
             FOR UPDATE",
        )
        .bind(id.as_uuid())
        .bind(PgTimestamp::from(lease_until))
        .bind(PgTimestamp::from(now))
        .bind(PgTimestamp::from(lease_until - send));
        let held = answer(async {
            let writer = self.db.writer();
            let mut held = writer
                .begin_with(BEGIN_HOLD)
                .await
                .map_err(AppError::internal)?;
            let claimed = claimed
                .fetch_optional(&mut *held)
                .await
                .map_err(AppError::internal)?;
            Ok(claimed.map(|_| held))
        })
        .await?;
        Ok(held.map(|held| Box::new(held) as DeliveryHold))
    }

    async fn delete_addressed_to(
        &self,
        account_id: Uuid,
        address: &str,
        until: Timestamp,
    ) -> Result<u64, AppError> {
        // On notifications_account_idx and notifications_recipient_idx. Only
        // emails have an address.
        let result = sqlx::query(
            "DELETE FROM notifications.notifications \
             WHERE channel IN ('email', 'encrypted_email') \
               AND (account_id = $3 \
                    OR (account_id IS NULL AND lower(recipient) = lower($1) AND created_at <= $2))",
        )
        .bind(address)
        .bind(PgTimestamp::from(until))
        .bind(account_id)
        .execute(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        Ok(result.rows_affected())
    }

    async fn delete_settled(&self, before: Timestamp, limit: u32) -> Result<u64, AppError> {
        // A settled notification's next_attempt_at is the end of its last
        // lease (Notification::settled_by), which notifications_settled_idx
        // orders. The status test is the index's, word for word.
        let deleted = sqlx::query(
            "WITH settled AS ( \
                 SELECT id FROM notifications.notifications \
                 WHERE status IN ('sent', 'failed') AND next_attempt_at < $1 \
                 ORDER BY next_attempt_at \
                 LIMIT $2 \
                 FOR UPDATE SKIP LOCKED \
             ) \
             DELETE FROM notifications.notifications USING settled \
             WHERE notifications.notifications.id = settled.id",
        )
        .bind(PgTimestamp::from(before))
        .bind(i64::from(limit))
        .execute(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        Ok(deleted.rows_affected())
    }

    async fn backlog(&self, now: Timestamp) -> Result<Backlog, AppError> {
        // On notifications_due_idx, in its order. Only the channels this
        // build sends, as in take_overdue. From the writer: a replica that
        // lags would show emails that were sent since as emails that wait.
        // It stops at 100,000, since every process counts at each export of
        // its metrics. The number is not bound: from a connection's sixth
        // count on, Postgres would plan without knowing it, and fetch the
        // emails one by one, where it is quicker to read them all and sort
        // them. When far more wait, it fetches them one by one either way:
        // until they are in memory, a count may then run out of time.
        let count = sqlx::query_as::<_, (i64, Option<PgTimestamp>)>(
            "SELECT count(*), min(created_at) FROM ( \
                 SELECT created_at FROM notifications.notifications \
                 WHERE status = 'pending' AND channel IN ('email', 'encrypted_email') \
                 ORDER BY next_attempt_at \
                 LIMIT 100000 \
             ) AS pending",
        );
        let writer = self.db.writer();
        let mut tx = writer
            .begin_with(BEGIN_COUNT)
            .await
            .map_err(AppError::internal)?;
        let (pending, first) = count
            .fetch_one(&mut *tx)
            .await
            .map_err(AppError::internal)?;
        tx.commit().await.map_err(AppError::internal)?;
        Ok(Backlog {
            pending: u64::try_from(pending).map_err(AppError::internal)?,
            longest_wait: first.map_or(TimeDelta::zero(), |first| now - Timestamp::from(first)),
        })
    }
}
