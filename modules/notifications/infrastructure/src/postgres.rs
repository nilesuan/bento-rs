use std::time::Duration;

use async_trait::async_trait;
use kernel::{AppError, TimeDelta, Timestamp};
use notifications_domain::{
    Backlog, Claim, DeliveryHold, Email, EmailAddress, EmailRecord, Message, Notification,
    NotificationError, NotificationId, NotificationRepository, NotificationStatus, Subject,
    WhichEmails,
};
use platform::{
    crypto::{
        EncryptedColumn, InPlace, KeysError, Mark, ModuleKeys, Opener, RowOpener, RowSealer, Same,
        Tie, Unopened,
    },
    database::{Database, PgTimestamp, SureWrites},
};
use sqlx::{Postgres, postgres::PgArguments, query::Query};
use uuid::Uuid;

/// The module's one table with something encrypted.
const TABLE: &str = "notifications.notifications";

/// An email's body, while it waits to be sent: it may hold a link with a
/// token in it. So it opens only beside whom the email is to and what it is
/// about: whoever can write to the database could have put another address
/// there, which an instance with `both` then encrypts.
const BODY: EncryptedColumn = EncryptedColumn::new(TABLE, "encrypted_body")
    .in_place_of("body")
    .marked(&Mark {
        column: "channel",
        readable: EMAIL,
        encrypted: ENCRYPTED_EMAIL,
    })
    .tied_to(&["recipient", "subject"]);

/// Whom an email is to. The emails to an address are found by it, in any
/// letter case, since the modules that queue them keep to none.
const RECIPIENT: EncryptedColumn = EncryptedColumn::new(TABLE, "encrypted_recipient")
    .in_place_of("recipient")
    .found_by("recipient_fingerprint", Same::AnyCase);

const SUBJECT: EncryptedColumn =
    EncryptedColumn::new(TABLE, "encrypted_subject").in_place_of_nullable("subject");

/// Why the last try failed, as the mail server said it, which often repeats
/// the address.
const LAST_ERROR: EncryptedColumn =
    EncryptedColumn::new(TABLE, "encrypted_last_error").in_place_of_nullable("last_error");

/// The channel of an email whose text is readable, as it is while
/// `APP_ENCRYPTION` is `both` or `off`, and in a row of a release that knew
/// of nothing else; and of one that has no text any more.
const EMAIL: &str = "email";

/// The channel of an email whose text is encrypted alone. A release from
/// before ADR 0180 would find no text in it, and send it without one. It
/// leaves an email on a channel that it does not know for one that does.
const ENCRYPTED_EMAIL: &str = "encrypted_email";

/// The columns that the module encrypts (ADR 0180, ADR 0184).
pub const ENCRYPTED: &[EncryptedColumn] = &[BODY, RECIPIENT, SUBJECT, LAST_ERROR];

/// The first instant that no [`Timestamp`] holds. A column may, `infinity`
/// among others: somebody else wrote it.
macro_rules! no_time {
    () => {
        "'10000-01-01 00:00:00+00'"
    };
}

/// A column's time, or the nearest that a [`Timestamp`] holds: one past
/// those would fail whatever is read or counted with it.
macro_rules! within {
    ($column:literal) => {
        concat!(
            "CASE WHEN ",
            $column,
            " >= ",
            no_time!(),
            " THEN '9999-12-31 23:59:59.999999+00' WHEN ",
            $column,
            " = '-infinity' THEN '0001-01-01 00:00:00+00' ELSE ",
            $column,
            " END"
        )
    };
}

/// [`within`], under the column's own name.
macro_rules! held {
    ($column:literal) => {
        concat!(within!($column), " AS ", $column)
    };
}

/// What a [`RecordRow`] is read from: all but an email's text. A macro so
/// queries can `concat!` it and stay static strings, which sqlx requires.
macro_rules! record {
    () => {
        concat!(
            "id, channel, recipient, subject, status, attempts, last_error, ",
            held!("created_at"),
            ", ",
            held!("next_attempt_at"),
            ", ",
            held!("sent_at"),
            ", account_id, encrypted_recipient, encrypted_subject, encrypted_last_error, \
             key_version"
        )
    };
}

/// What [`Values::bind`] binds, as `$1` to `$11`.
macro_rules! values {
    () => {
        "channel, body, encrypted_body, recipient, encrypted_recipient, recipient_fingerprint, \
         subject, encrypted_subject, last_error, encrypted_last_error, key_version"
    };
}

/// [`NotificationRepository`] backed by the `notifications.notifications`
/// table.
#[derive(Debug, Clone)]
pub struct PgNotificationRepository {
    db: Database,
    keys: ModuleKeys,
    writes: SureWrites,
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
            writes: SureWrites::new("the outbox"),
        }
    }

    /// Gives up on the email of `row`, which cannot be read, for `reason`, so
    /// that it does not come back each time its lease ends. Only while this
    /// claim holds it, as [`update`](NotificationRepository::update) requires:
    /// a worker that stalled past its lease must not overwrite what another
    /// recorded since.
    ///
    /// What `keys` open of it stays, for whoever looks for it. The rest is
    /// dropped, as its text is: nobody can read it.
    async fn give_up(
        &self,
        row: &RecordRow,
        keys: &Opener,
        reason: &str,
        lease_until: Timestamp,
    ) -> Result<(), AppError> {
        let recipient = row.recipient(keys).ok().flatten();
        let subject = row.subject(keys).ok().flatten();
        let reason = format!("unreadable: {reason}");
        let key = self.keys.to_write().await?;
        let values = Values::new(
            &key.row(row.id),
            None,
            recipient.as_deref(),
            subject.as_deref(),
            Some(&reason),
        )?;
        let give_up = sqlx::query(concat!(
            "UPDATE notifications.notifications SET (",
            values!(),
            ") = ROW($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11), status = 'failed' \
             WHERE id = $12 AND status = 'pending' AND next_attempt_at = $13 \
               AND next_attempt_at > clock_timestamp()",
        ));
        let give_up = values
            .bind(give_up)
            .bind(row.id)
            .bind(PgTimestamp::from(lease_until));
        self.save(give_up).await?;
        Ok(())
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
/// seconds, as when it waits for a lock, for which the session allows less
/// ([`LOCK_WAIT`](platform::database::LOCK_WAIT)), or once nothing has
/// followed for as long, as when its instance is gone. Given up on from here
/// alone, a statement would keep its connection for as long as the lock
/// lasts, as would that of each later try, until the pool had none left for
/// any module.
const BEGIN_CLAIM: &str = "BEGIN; \
     SET LOCAL lock_timeout = 0; \
     SET LOCAL statement_timeout = '3s'; \
     SET LOCAL idle_in_transaction_session_timeout = '3s'";

/// As [`BEGIN_CLAIM`], for saving a try, which has nearly all the time that
/// an answer may take. A claim that fails costs nothing, but an email whose
/// send's outcome is not saved goes out again. And a migration that changes
/// the table waits 5 seconds for its lock, with every later statement
/// behind it.
const BEGIN_SAVE: &str = "BEGIN; \
     SET LOCAL lock_timeout = 0; \
     SET LOCAL statement_timeout = '8s'; \
     SET LOCAL idle_in_transaction_session_timeout = '8s'";

/// As [`BEGIN_CLAIM`], for holding an email. The hold itself has no limit:
/// while a worker is stuck in a send, no other may send the email.
const BEGIN_HOLD: &str = "BEGIN; \
     SET LOCAL lock_timeout = 0; \
     SET LOCAL statement_timeout = '3s'";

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

/// What the text of an email to `recipient` about `subject` is tied to, as
/// [`BODY`] lists it.
fn ties<'t>(recipient: Option<&'t str>, subject: Option<&'t str>) -> [Tie<'t>; 2] {
    let bytes = |value: Option<&'t str>| value.map(str::as_bytes);
    [("recipient", bytes(recipient)), ("subject", bytes(subject))]
}

/// What a row holds for the values of its email. Whoever writes one of them
/// writes all, since a row has one version of the key.
#[derive(Clone)]
struct Values<'v> {
    body: InPlace<'v>,
    recipient: InPlace<'v>,
    subject: InPlace<'v>,
    last_error: InPlace<'v>,
    version: i32,
}

impl<'v> Values<'v> {
    /// The row that `row` seals holds no value where one is `None`.
    fn new(
        row: &RowSealer<'_>,
        body: Option<&'v str>,
        recipient: Option<&'v str>,
        subject: Option<&'v str>,
        last_error: Option<&'v str>,
    ) -> Result<Self, AppError> {
        let ties = ties(recipient, subject);
        let row = row.tied_to(&ties);
        let sealed = |column, value: Option<&'v str>| match value {
            Some(value) => row.seal_in_place(column, value),
            None => Ok(InPlace {
                readable: None,
                sealed: None,
                fingerprint: None,
                mark: None,
            }),
        };
        Ok(Self {
            body: sealed(&BODY, body)?,
            recipient: sealed(&RECIPIENT, recipient)?,
            subject: sealed(&SUBJECT, subject)?,
            last_error: sealed(&LAST_ERROR, last_error)?,
            version: row.version(),
        })
    }

    /// Those of `notification`. The domain drops the text once nothing will
    /// send the email again. Without one, it is on the channel that a release
    /// from before knows, which finds it there to erase it with its account.
    fn of(notification: &'v Notification, row: &RowSealer<'_>) -> Result<Self, AppError> {
        let Message::Email(email) = notification.message();
        let waits = notification.status() == NotificationStatus::Pending;
        Self::new(
            row,
            waits.then(|| email.body()),
            Some(email.to().as_str()),
            Some(email.subject().as_str()),
            notification.last_error(),
        )
    }

    /// Binds them to `query`, in the order of `values!`, before any other.
    fn bind(self, query: Query<'v, Postgres, PgArguments>) -> Query<'v, Postgres, PgArguments> {
        query
            .bind(self.body.mark.unwrap_or(EMAIL))
            .bind(self.body.readable.unwrap_or_default())
            .bind(self.body.sealed)
            .bind(self.recipient.readable.unwrap_or_default())
            .bind(self.recipient.sealed)
            .bind(self.recipient.fingerprint)
            .bind(self.subject.readable)
            .bind(self.subject.sealed)
            .bind(self.last_error.readable)
            .bind(self.last_error.sealed)
            .bind(self.version)
    }
}

/// A row, but for the text of its email.
#[derive(sqlx::FromRow)]
struct RecordRow {
    id: Uuid,
    channel: String,
    recipient: String,
    subject: Option<String>,
    status: String,
    attempts: i32,
    last_error: Option<String>,
    #[sqlx(try_from = "PgTimestamp")]
    created_at: Timestamp,
    #[sqlx(try_from = "PgTimestamp")]
    next_attempt_at: Timestamp,
    sent_at: Option<PgTimestamp>,
    account_id: Option<Uuid>,
    encrypted_recipient: Option<Vec<u8>>,
    encrypted_subject: Option<Vec<u8>>,
    encrypted_last_error: Option<Vec<u8>>,
    key_version: Option<i32>,
}

#[derive(sqlx::FromRow)]
struct NotificationRow {
    #[sqlx(flatten)]
    record: RecordRow,
    body: String,
    encrypted_body: Option<Vec<u8>>,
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

fn corrupt(field: &str) -> Unreadable {
    Unreadable::Corrupt(format!("invalid {field}"))
}

impl RecordRow {
    /// Fails unless its id is one of `ids`, which the query asked for.
    /// Whoever can create an operator in the database chooses what a query
    /// finds there (ADR 0182).
    fn asked_for(&self, ids: &[Uuid]) -> Result<(), KeysError> {
        if ids.contains(&self.id) {
            return Ok(());
        }
        Err(KeysError::AnotherRow { table: TABLE })
    }

    fn opener<'o>(&self, keys: &'o Opener) -> RowOpener<'o> {
        keys.row(self.id, self.key_version)
    }

    fn recipient(&self, keys: &Opener) -> Result<Option<String>, Unopened> {
        let sealed = self.encrypted_recipient.as_deref();
        let row = self.opener(keys);
        row.open_in_place(&RECIPIENT, sealed, Some(&self.recipient))
    }

    fn subject(&self, keys: &Opener) -> Result<Option<String>, Unopened> {
        let sealed = self.encrypted_subject.as_deref();
        let row = self.opener(keys);
        row.open_in_place(&SUBJECT, sealed, self.subject.as_deref())
    }

    fn last_error(&self, keys: &Opener) -> Result<Option<String>, Unopened> {
        let sealed = self.encrypted_last_error.as_deref();
        let row = self.opener(keys);
        row.open_in_place(&LAST_ERROR, sealed, self.last_error.as_deref())
    }

    fn status(&self) -> Result<NotificationStatus, Unreadable> {
        match self.status.as_str() {
            "pending" => Ok(NotificationStatus::Pending),
            "sent" => Ok(NotificationStatus::Sent),
            "failed" => Ok(NotificationStatus::Failed),
            _ => Err(corrupt("status")),
        }
    }

    fn attempts(&self) -> Result<u32, Unreadable> {
        u32::try_from(self.attempts).map_err(|_| corrupt("attempts"))
    }

    /// The row as an operator sees it, who is to find a broken one too.
    fn into_record(self, keys: &Opener) -> Result<EmailRecord, Unreadable> {
        let shown = |value: Result<Option<String>, Unopened>| match value {
            Ok(Some(value)) => Ok(value),
            Ok(None) => Err("is not there: it could not be read, and was dropped".to_owned()),
            Err(unopened) => Err(unopened.to_string()),
        };
        Ok(EmailRecord {
            id: NotificationId::from_uuid(self.id),
            account_id: self.account_id,
            status: self.status()?,
            attempts: self.attempts()?,
            to: shown(self.recipient(keys)),
            subject: shown(self.subject(keys)),
            last_error: match self.last_error(keys) {
                Ok(None) => None,
                last_error => Some(shown(last_error)),
            },
            created_at: self.created_at,
            next_attempt_at: self.next_attempt_at,
            sent_at: self.sent_at.map(Timestamp::from),
        })
    }
}

impl NotificationRow {
    /// Rows are validated on the way in, and a subject is read as any
    /// release may have stored it, so a row that does not parse is corrupt,
    /// or was written by a later build. So is one with a value that `keys` do
    /// not open. The error names the field, and holds nothing from the row.
    fn notification(&self, keys: &Opener) -> Result<Notification, Unreadable> {
        let row = &self.record;
        let message = match row.channel.as_str() {
            EMAIL | ENCRYPTED_EMAIL => {
                let recipient = row.recipient(keys)?.unwrap_or_default();
                let to = EmailAddress::parse(&recipient).map_err(|_| corrupt("recipient"))?;
                // Every release stores one: where there is none, somebody took it out.
                let about = row.subject(keys)?.ok_or_else(|| corrupt("subject"))?;
                let subject = Subject::from_stored(&about).map_err(|_| corrupt("subject"))?;
                let sealed = self.encrypted_body.as_deref();
                let body = row
                    .opener(keys)
                    .tied_to(&ties(Some(&recipient), Some(&about)))
                    .open_in_place(&BODY, sealed, Some(&self.body))?;
                let body = body.ok_or_else(|| corrupt("body"))?;
                Message::Email(Email::new(to, subject, body))
            }
            _ => return Err(corrupt("channel")),
        };
        Ok(Notification::restore(
            NotificationId::from_uuid(row.id),
            message,
            row.status()?,
            row.attempts()?,
            // Nobody waits for an email since what was said of a try before
            // cannot be read. The next try writes it anew.
            row.last_error(keys).ok().flatten(),
            row.created_at,
            row.next_attempt_at,
            row.sent_at.map(Timestamp::from),
        )
        .for_account(row.account_id))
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
        let key = self.keys.to_write().await?;
        let row = key.row(notification.id().as_uuid());
        let values = Values::of(notification, &row)?;
        let attempts = attempts(notification)?;
        let insert = || {
            let insert = sqlx::query(concat!(
                "INSERT INTO notifications.notifications (",
                values!(),
                ", id, status, attempts, created_at, next_attempt_at, sent_at, account_id) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, \
                         $17, $18)"
            ));
            let values = values.clone().bind(insert);
            values
                .bind(notification.id().as_uuid())
                .bind(status_name(notification.status()))
                .bind(attempts)
                .bind(PgTimestamp::from(notification.created_at()))
                .bind(PgTimestamp::from(notification.next_attempt_at()))
                .bind(notification.sent_at().map(PgTimestamp::from))
                .bind(notification.account_id())
        };
        // What the email is about is saved by now, such as a new account.
        self.writes.write(self.db.writer(), insert).await?;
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
            record!(),
            ", body, encrypted_body"
        ))
        .bind(id.as_uuid())
        .bind(PgTimestamp::from(now))
        .bind(PgTimestamp::from(lease_until));
        // Why it is not due, if it is not.
        let look = sqlx::query_as::<_, (String, PgTimestamp)>(concat!(
            "SELECT status, ",
            held!("next_attempt_at"),
            " FROM notifications.notifications \
             WHERE id = $1 AND channel IN ('email', 'encrypted_email')",
        ))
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
                // row does not count as things are, nobody holds the email.
                // It waits for an instance that reads it.
                Some(row) => {
                    let version = row.record.key_version;
                    let keys = match row.record.asked_for(&[id.as_uuid()]) {
                        Ok(()) => self.keys.to_read_on(&mut tx, [version]).await,
                        Err(another) => Err(another.into()),
                    };
                    let read = match keys {
                        Ok(keys) => match row.notification(&keys) {
                            Err(Unreadable::ForNow(error)) => Err(error),
                            Err(Unreadable::Corrupt(reason)) => Ok(Err((reason, row.record, keys))),
                            Ok(notification) => Ok(Ok(notification)),
                        },
                        Err(error) => Err(error),
                    };
                    match read {
                        Ok(read) => (Some(read), None),
                        Err(error) => {
                            // Dropped, it would hold the row until its
                            // connection is next used, and the next claim
                            // would pass over it. This error says more than
                            // one of the rollback.
                            tx.rollback().await.ok();
                            return Err(error);
                        }
                    }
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
            Err((reason, row, keys)) => {
                tracing::error!(
                    notification = %id,
                    error = %reason,
                    "an outbox row cannot be read; it is marked failed"
                );
                self.give_up(&row, &keys, &reason, lease_until).await?;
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
        // by a newer release during a rollout, waits for it. What it reckons
        // with is as Bento reads it: Postgres has no answer to how long it
        // is from `infinity`, and one such email would stop every sweep.
        let ids: Vec<Uuid> = sqlx::query_scalar(concat!(
            "WITH overdue AS ( \
                 SELECT id AS overdue_id FROM notifications.notifications \
                 WHERE status = 'pending' AND next_attempt_at <= $1 \
                   AND channel IN ('email', 'encrypted_email') \
                   AND $2 - ",
            within!("next_attempt_at"),
            " >= ",
            within!("next_attempt_at"),
            " - ",
            within!("created_at"),
            " \
                 ORDER BY next_attempt_at, id \
                 LIMIT $3 \
                 FOR UPDATE SKIP LOCKED \
             ) \
             UPDATE notifications.notifications SET next_attempt_at = $2 \
             FROM overdue WHERE id = overdue.overdue_id \
             RETURNING id",
        ))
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
        // Never later than it was: one from `infinity` would not be due again.
        sqlx::query(
            "UPDATE notifications.notifications \
             SET next_attempt_at = LEAST(created_at, next_attempt_at) \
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
        // With the key at hand, for as long as an answer may take in all: it
        // is read again once a minute, through the pool.
        answer(async {
            let key = self.keys.to_write().await?;
            let row = key.row(notification.id().as_uuid());
            let update = sqlx::query(concat!(
                "UPDATE notifications.notifications SET (",
                values!(),
                ") = ROW($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11), \
                 status = $12, attempts = $13, next_attempt_at = $14, sent_at = $15 \
                 WHERE id = $16 AND status = 'pending' AND next_attempt_at = $17 \
                   AND next_attempt_at > GREATEST($18, clock_timestamp())",
            ));
            let update = Values::of(notification, &row)?
                .bind(update)
                .bind(status_name(notification.status()))
                .bind(attempts(notification)?)
                .bind(PgTimestamp::from(notification.next_attempt_at()))
                .bind(notification.sent_at().map(PgTimestamp::from))
                .bind(notification.id().as_uuid())
                .bind(PgTimestamp::from(lease_until))
                .bind(PgTimestamp::from(now));
            Ok(self.save(update).await? == 1)
        })
        .await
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
        // Before the statement, which holds a connection. Only emails have an
        // address.
        let to_the_address = self.keys.find(&RECIPIENT, address).await?;
        // Nobody has the address since a time that Bento never writes, so an
        // email from then is no reason to keep it.
        //
        // A worker holds an email that it sends, for less than a minute, and a
        // session gives up on a lock after 2 seconds (LOCK_WAIT). The statement
        // itself says that it waits for longer, in no transaction around it: an
        // erasure goes on to its next step after a few seconds, and drops this.
        // A transaction would be undone then. This goes through all the same,
        // once the send has ended.
        let result = sqlx::query(concat!(
            "WITH patience AS MATERIALIZED ( \
                 SELECT set_config('lock_timeout', '1min', true) \
             ) \
             DELETE FROM notifications.notifications USING patience \
             WHERE channel IN ('email', 'encrypted_email') \
               AND (account_id = $1 \
                    OR (account_id IS NULL AND id = ANY($2) \
                        AND (created_at <= $3 OR created_at >= ",
            no_time!(),
            ")))",
        ))
        .bind(account_id)
        .bind(to_the_address)
        .bind(PgTimestamp::from(until))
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
        let count = sqlx::query_as::<_, (i64, Option<PgTimestamp>)>(concat!(
            "SELECT count(*), min(created_at) FROM ( \
                 SELECT ",
            held!("created_at"),
            " FROM notifications.notifications \
                 WHERE status = 'pending' AND channel IN ('email', 'encrypted_email') \
                 ORDER BY next_attempt_at \
                 LIMIT 100000 \
             ) AS pending",
        ));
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
            longest_wait: first
                .map_or(TimeDelta::zero(), |first| now - Timestamp::from(first))
                .max(TimeDelta::zero()),
        })
    }

    async fn latest(&self, which: &WhichEmails, limit: u32) -> Result<Vec<EmailRecord>, AppError> {
        let ids = match which {
            WhichEmails::WithId(id) => Some(vec![id.as_uuid()]),
            WhichEmails::To(address) => Some(self.keys.find(&RECIPIENT, address.as_str()).await?),
            WhichEmails::Failing => None,
        };
        let query = match &ids {
            Some(ids) => sqlx::query_as(concat!(
                "SELECT ",
                record!(),
                " FROM notifications.notifications \
                 WHERE id = ANY($2) AND channel IN ('email', 'encrypted_email') \
                 ORDER BY created_at DESC, id DESC LIMIT $1"
            ))
            .bind(i64::from(limit))
            .bind(ids),
            // It reads the whole outbox, once, for an operator's command.
            None => sqlx::query_as(concat!(
                "SELECT ",
                record!(),
                " FROM notifications.notifications \
                 WHERE (last_error IS NOT NULL OR encrypted_last_error IS NOT NULL) \
                   AND channel IN ('email', 'encrypted_email') \
                 ORDER BY created_at DESC, id DESC LIMIT $1"
            ))
            .bind(i64::from(limit)),
        };
        let rows: Vec<RecordRow> = query
            .fetch_all(self.db.writer())
            .await
            .map_err(AppError::internal)?;
        if let Some(ids) = &ids {
            rows.iter().try_for_each(|row| row.asked_for(ids))?;
        }
        let versions = rows.iter().map(|row| row.key_version);
        let keys = self.keys.to_read(versions).await?;
        rows.into_iter()
            .map(|row| {
                row.into_record(&keys)
                    .map_err(|unreadable| match unreadable {
                        Unreadable::Corrupt(reason) => AppError::internal(reason),
                        Unreadable::ForNow(error) => error,
                    })
            })
            .collect()
    }
}
