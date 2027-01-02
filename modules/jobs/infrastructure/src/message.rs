//! A job, as the message that carries it through a broker holds it: the
//! body of an SQS or a RabbitMQ message, in JSON. A message cannot change
//! once sent, so giving a job back sends a new one.
//!
//! What the job carries, and why it failed, is encrypted with the module's key
//! (ADR 0184): in place of what is readable, or beside it while
//! `APP_ENCRYPTION` is `both`, for a release from before, which passes over a
//! field that it does not know. A message is read in either form, whatever
//! this instance writes: it may have waited since before, or for a release
//! that this one takes the place of.

use std::fmt::Write as _;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use jobs_domain::{ClaimedJob, JobId, QueuedJob, UniqueKey, clip_error};
use kernel::{AppError, TenantId, Timestamp};
use platform::{
    config::EncryptionMode,
    crypto::{ModuleKeys, Opener},
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    keys::{Closed, LAST_ERROR, PAYLOAD, as_kept, ties},
    patience::Patience,
};

/// A job, as its message holds it.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Message {
    id: Uuid,
    kind: String,
    /// Absent where it is encrypted alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    payload: Option<String>,
    run_at: Timestamp,
    /// The tries made before the message was sent. The broker counts those
    /// since.
    tries: u32,
    enqueued_at: Timestamp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    trace: Option<String>,
    /// Absent from the messages of a release that does not pass jobs over,
    /// and ignored by one: serde skips a field it does not know.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    passed_over_at: Option<Timestamp>,
    /// The hash of the key the job is unique by, in hex: never the key.
    /// Absent for a job unique by nothing, and from the messages of a
    /// release that keeps no keys, which ignores it; and where only its code
    /// is kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    unique_key: Option<String>,
    /// The payload, encrypted, in base64.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    encrypted_payload: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    encrypted_last_error: Option<String>,
    /// The version of the module's key that encrypted both. Absent where
    /// neither is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    key_version: Option<i32>,
    /// The code of the key the job is unique by, in hex.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    unique_code: Option<String>,
    /// How often in a row the job was set aside, since no instance opens it.
    /// Absent from the messages of a job that opened, and ignored by a
    /// release that sets none aside.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    set_aside: Option<u32>,
    /// The tenant that the job works for. Absent from the messages of the
    /// deployment's own jobs. What the job carries is tied to it, so that a
    /// release that does not know it opens none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tenant_id: Option<Uuid>,
}

/// Why a message brings no job.
#[derive(Debug)]
pub(crate) enum Unread {
    /// It holds none.
    NoJob,
    /// It holds one, of this id and kind, that does not open.
    Closed {
        id: Uuid,
        kind: String,
        why: Box<Closed>,
    },
}

/// What a message brings the claim that takes it.
pub(crate) enum Taken {
    /// Boxed: a job is far larger than the other answers.
    Job(Box<ClaimedJob>),
    /// The job of this id, which no instance opens, and which was set aside.
    Closed(Uuid),
    /// A job that came before its time, sent again.
    Early,
    /// No job, or one that was set aside for another instance.
    Nothing,
}

impl Taken {
    /// The job `id`, which was set aside for `why`.
    pub(crate) fn aside(id: Uuid, why: &Closed) -> Self {
        if why.only_here {
            Self::Nothing
        } else {
            Self::Closed(id)
        }
    }
}

/// `message`, which holds a job, for a new message: as it is, but for the
/// `tries_since` that the broker counted, since it counts again from nothing
/// for each message.
pub(crate) fn again(message: &[u8], tries_since: u32) -> Vec<u8> {
    with_more(message, &[("tries", tries_since)])
}

/// The same for a job that is set aside for `why`, which counts how often in a
/// row no instance opened it.
pub(crate) fn aside(message: &[u8], tries_since: u32, why: &Closed) -> Vec<u8> {
    let times = u32::from(!why.only_here);
    with_more(message, &[("tries", tries_since), ("setAside", times)])
}

/// `message` with so much more in each of these `counts`. Every other field
/// stays, also one that this release does not know.
fn with_more(message: &[u8], counts: &[(&str, u32)]) -> Vec<u8> {
    let as_it_is = || message.to_vec();
    let mut counts = counts.iter().filter(|(_, more)| *more > 0).peekable();
    if counts.peek().is_none() {
        return as_it_is();
    }
    let fields = serde_json::from_slice(message);
    let Ok(mut fields): Result<serde_json::Map<_, _>, _> = fields else {
        return as_it_is();
    };
    for (name, more) in counts {
        let count = fields.get(*name).and_then(serde_json::Value::as_u64);
        let count = u32::try_from(count.unwrap_or_default()).unwrap_or(u32::MAX);
        fields.insert((*name).to_owned(), count.saturating_add(*more).into());
    }
    serde_json::to_vec(&fields).unwrap_or_else(|_| as_it_is())
}

/// A job on its way through a broker.
pub(crate) struct Body {
    id: Uuid,
    kind: String,
    payload: String,
    pub(crate) run_at: Timestamp,
    tries: u32,
    enqueued_at: Timestamp,
    last_error: Option<String>,
    trace: Option<String>,
    passed_over_at: Option<Timestamp>,
    unique_key: Option<UniqueKey>,
    tenant: Option<TenantId>,
}

impl Body {
    /// `job`, due at `run_at` after the tries it has had.
    pub(crate) fn of(job: &QueuedJob, run_at: Timestamp, last_error: Option<&str>) -> Self {
        Self {
            id: job.id().as_uuid(),
            kind: job.kind().to_owned(),
            payload: job.payload().to_owned(),
            run_at,
            tries: job.attempts(),
            enqueued_at: job.enqueued_at(),
            last_error: last_error.map(str::to_owned),
            trace: job.trace().map(str::to_owned),
            passed_over_at: job.passed_over_at(),
            unique_key: job.unique_key(),
            tenant: job.tenant(),
        }
    }

    /// `job` after a try that failed with `error`, due again at `run_at`.
    /// A worker that knows its kind has tried it, so it is no longer passed
    /// over.
    pub(crate) fn retried(job: &QueuedJob, run_at: Timestamp, error: &str) -> Self {
        Self {
            passed_over_at: None,
            ..Self::of(job, run_at, Some(error))
        }
    }

    /// `job`, given back untried, due again at `run_at`: without the try the
    /// claim counted, and passed over since `since`, if at all.
    pub(crate) fn passed_over(
        job: &QueuedJob,
        run_at: Timestamp,
        since: Option<Timestamp>,
    ) -> Self {
        Self {
            tries: job.attempts().saturating_sub(1),
            passed_over_at: since,
            ..Self::of(job, run_at, job.last_error())
        }
    }

    pub(crate) fn id(&self) -> Uuid {
        self.id
    }

    /// The same job after `tries_since` tries that the broker counted: what
    /// a new message for it holds, since the broker counts again from
    /// nothing for each message.
    pub(crate) fn tried(mut self, tries_since: u32) -> Self {
        self.tries = self.tries.saturating_add(tries_since);
        self
    }

    /// The message to send, encrypted with `keys` as `APP_ENCRYPTION` says.
    pub(crate) async fn to_message(&self, keys: &ModuleKeys) -> Result<String, AppError> {
        let tenant = self.tenant.map(TenantId::as_uuid);
        let ties = ties(&self.kind, tenant.as_ref());
        let sealer = keys.to_write().await?;
        let row = sealer.row(self.id).tied_to(&ties);
        let payload = row.seal_in_place(&PAYLOAD, &self.payload)?;
        let last_error = self.last_error.as_deref();
        let last_error = last_error.map(|error| row.seal_in_place(&LAST_ERROR, error));
        let last_error = last_error.transpose()?;
        let (last_error, encrypted_last_error) = match last_error {
            Some(error) => (error.readable, error.sealed),
            None => (None, None),
        };
        let unique_key = as_kept(keys, &self.kind, self.unique_key).await?;
        let message = Message {
            id: self.id,
            kind: self.kind.clone(),
            payload: payload.readable.map(str::to_owned),
            run_at: self.run_at,
            tries: self.tries,
            enqueued_at: self.enqueued_at,
            last_error: last_error.map(str::to_owned),
            trace: self.trace.clone(),
            passed_over_at: self.passed_over_at,
            unique_key: unique_key.and_then(|key| key.hash().map(|hash| hex(hash))),
            key_version: payload.sealed.is_some().then(|| row.version()),
            encrypted_payload: payload.sealed.map(|sealed| STANDARD.encode(sealed)),
            encrypted_last_error: encrypted_last_error.map(|sealed| STANDARD.encode(sealed)),
            unique_code: unique_key.and_then(|key| key.code().map(|code| hex(code))),
            set_aside: None,
            tenant_id: tenant,
        };
        serde_json::to_string(&message).map_err(AppError::internal)
    }

    /// The job that `message` holds, for a claim with `patience`.
    ///
    /// Where it is encrypted, only that counts while `APP_ENCRYPTION` is `on`.
    /// Where nothing in it is encrypted, what is readable counts in every
    /// mode, or the jobs of a release from before would be lost: whoever can
    /// write to the queue can queue jobs, as ever.
    pub(crate) async fn read(message: &[u8], patience: &mut Patience<'_>) -> Result<Self, Unread> {
        let message: Message = serde_json::from_slice(message).map_err(|_| Unread::NoJob)?;
        let mode = patience.keys().mode();
        let opened = match message.key_version {
            Some(version) if !message.counts_as_readable(mode) => {
                let opener = patience.opener(Some(version)).await;
                // Whatever has become of the version since: nothing writes a
                // message anew when the key changes.
                let opener = opener.map(Opener::with_retired);
                opener.and_then(|opener| message.open(version, &opener))
            }
            _ => Ok((message.payload.clone(), message.last_error.clone())),
        };
        let (payload, last_error) = opened.map_err(|why| Unread::Closed {
            id: message.id,
            kind: message.kind.clone(),
            why: Box::new(why.after(message.set_aside.unwrap_or_default())),
        })?;
        // A key that is not 32 bytes in hex, which no release writes, is left
        // out: it then frees itself when it expires.
        let form = |text: Option<&str>| text.and_then(unhex);
        let hash = form(message.unique_key.as_deref());
        let code = form(message.unique_code.as_deref());
        Ok(Self {
            id: message.id,
            kind: message.kind,
            payload: payload.ok_or(Unread::NoJob)?,
            run_at: message.run_at,
            tries: message.tries,
            enqueued_at: message.enqueued_at,
            // A release before sent one with a NUL as it was, which no text
            // of a job may hold now: it could not go back to its queue.
            last_error: last_error.map(|error| clip_error(&error)),
            trace: message.trace,
            passed_over_at: message.passed_over_at,
            unique_key: UniqueKey::from_kept(hash.as_deref(), code.as_deref()),
            tenant: message.tenant_id.and_then(TenantId::from_uuid),
        })
    }

    /// The job, claimed until `lease_until`, after the tries its message
    /// holds and the `tries_since` that the broker counted, this one
    /// included.
    pub(crate) fn into_job(self, lease_until: Timestamp, tries_since: u32) -> QueuedJob {
        QueuedJob::restore(
            JobId::from_uuid(self.id),
            self.kind,
            self.payload,
            lease_until,
            self.tries.saturating_add(tries_since),
            self.enqueued_at,
            self.last_error,
            self.trace,
            self.passed_over_at,
        )
        .with_unique_key(self.unique_key)
        .in_tenant(self.tenant)
    }
}

impl Message {
    /// Whether what is readable in it counts, and is all that it holds: then
    /// it needs no key, and runs also while the jobs database is away. What is
    /// encrypted beside it is not compared, as it is in a table: no release
    /// changes a message, and whoever can write to the queue can send a job
    /// that is readable alone.
    fn counts_as_readable(&self, mode: EncryptionMode) -> bool {
        mode != EncryptionMode::On
            && self.payload.is_some()
            && (self.last_error.is_some() || self.encrypted_last_error.is_none())
    }

    /// The payload and the last error, which `version` of the key encrypted,
    /// opened with `opener`.
    fn open(
        &self,
        version: i32,
        opener: &Opener,
    ) -> Result<(Option<String>, Option<String>), Closed> {
        let ties = ties(&self.kind, self.tenant_id.as_ref());
        let row = opener.row(self.id, version).tied_to(&ties);
        // What is no base64 opens as little as what somebody has changed.
        let sealed = |text: &Option<String>| {
            let text = text.as_deref();
            text.map(|text| STANDARD.decode(text).unwrap_or_default())
        };
        let payload = sealed(&self.encrypted_payload);
        let payload = row.open_in_place(&PAYLOAD, payload.as_deref(), self.payload.as_deref())?;
        let error = sealed(&self.encrypted_last_error);
        let error = row.open_in_place(&LAST_ERROR, error.as_deref(), self.last_error.as_deref())?;
        Ok((payload, error))
    }
}

/// `bytes` in lowercase hex.
fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut text, byte| {
        // Writing to a String cannot fail.
        let _ = write!(text, "{byte:02x}");
        text
    })
}

/// The bytes that `text` holds in hex, if it does.
fn unhex(text: &str) -> Option<Vec<u8>> {
    // Checked first: from_str_radix takes a sign, as in "+f".
    if !text.len().is_multiple_of(2) || !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(text.get(at..at + 2)?, 16).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use std::{
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
        time::Duration,
    };

    use kernel::TimeDelta;
    use platform::{
        config::EncryptionMode::{self, Both, Off, On},
        testing::{
            changed, in_mode, module_keys_without_a_database, unread_module_keys,
            without_the_root_key,
        },
    };
    use sqlx::postgres::PgPoolOptions;
    use tokio::net::TcpListener;

    use super::*;
    use crate::ENCRYPTED;

    /// A key of the module's, of an instance whose `APP_ENCRYPTION` is `mode`.
    fn keys(mode: EncryptionMode) -> ModuleKeys {
        in_mode(&module_keys_without_a_database("jobs", ENCRYPTED), mode)
    }

    async fn text(body: Body, keys: &ModuleKeys) -> String {
        body.to_message(keys).await.expect("a message")
    }

    /// What a claim of its own finds in the message `text`.
    async fn found(text: &str, keys: &ModuleKeys) -> Result<Body, Unread> {
        Body::read(text.as_bytes(), &mut Patience::new(keys)).await
    }

    async fn read(text: &str, keys: &ModuleKeys) -> Body {
        let read = found(text, keys).await;
        read.expect("a message that holds a job")
    }

    /// The field `name` of the message `text`.
    fn field(text: &str, name: &str) -> Option<serde_json::Value> {
        let message: serde_json::Value = serde_json::from_str(text).expect("JSON");
        message.get(name).cloned()
    }

    /// `text` with the field `name` set to `value`, or without it.
    fn with(text: &str, name: &str, value: Option<serde_json::Value>) -> String {
        let mut message: serde_json::Value = serde_json::from_str(text).expect("JSON");
        let fields = message.as_object_mut().expect("an object");
        match value {
            Some(value) => fields.insert(name.to_owned(), value),
            None => fields.remove(name),
        };
        message.to_string()
    }

    /// A job of `kind` that failed once.
    fn failed(kind: &str) -> QueuedJob {
        QueuedJob::restore(
            JobId::generate(),
            kind.to_owned(),
            r#"{"key":"files/1"}"#.to_owned(),
            Timestamp::UNIX_EPOCH,
            1,
            Timestamp::UNIX_EPOCH,
            Some("the store is down".to_owned()),
            None,
            None,
        )
        .with_unique_key(Some(UniqueKey::of("ada@example.com")))
    }

    fn body(job: &QueuedJob) -> Body {
        Body::of(job, job.run_at(), job.last_error())
    }

    /// What `text` holds, as `keys` open it: its payload and its last error.
    async fn holds(text: &str, keys: &ModuleKeys) -> (String, Option<String>) {
        let read = read(text, keys).await;
        (read.payload, read.last_error)
    }

    #[tokio::test]
    async fn what_a_job_carries_is_encrypted_alone_with_on_and_in_both_forms_with_both() {
        let on = keys(On);
        let both = in_mode(&on, Both);
        let off = in_mode(&on, Off);
        let job = failed("files:DeleteContent");
        let expected = (
            job.payload().to_owned(),
            job.last_error().map(str::to_owned),
        );

        let alone = text(body(&job), &on).await;
        for readable in ["files/1", "the store is down"] {
            assert!(!alone.contains(readable), "{alone}");
        }
        for (name, there) in [
            ("payload", false),
            ("lastError", false),
            ("uniqueKey", false),
            ("encryptedPayload", true),
            ("encryptedLastError", true),
            ("keyVersion", true),
            ("uniqueCode", true),
        ] {
            assert_eq!(field(&alone, name).is_some(), there, "{name} with on");
        }
        let twice = text(body(&job), &both).await;
        for name in [
            "payload",
            "lastError",
            "uniqueKey",
            "encryptedPayload",
            "uniqueCode",
        ] {
            assert!(field(&twice, name).is_some(), "{name} with both");
        }
        let readable = text(body(&job), &off).await;
        for name in [
            "encryptedPayload",
            "encryptedLastError",
            "keyVersion",
            "uniqueCode",
        ] {
            assert_eq!(field(&readable, name), None, "{name} with off");
        }

        // Each instance reads what each other sent.
        for sent in [&alone, &twice, &readable] {
            for instance in [&on, &both, &off] {
                assert_eq!(holds(sent, instance).await, expected, "{sent}");
            }
        }
        // And after the key has changed, since nothing writes a message anew.
        assert_eq!(holds(&alone, &changed(&changed(&on))).await, expected);
    }

    /// As far as an instance with `on` goes: with `both`, an instance of the
    /// release before may have sent what is readable.
    #[tokio::test]
    async fn a_message_that_somebody_changed_does_not_open() {
        let on = keys(On);
        let sent = text(body(&failed("files:DeleteContent")), &on).await;
        let other = text(body(&failed("files:DeleteContent")), &on).await;
        let kind = |text: &str, kind: &str| with(text, "kind", Some(kind.into()));
        for (changed, minutes, only_here) in [
            // Into a job that deletes a person's data.
            (kind(&sent, "users:EraseUser"), 60, false),
            // Into one that works for a tenant.
            (
                with(&sent, "tenantId", Some(Uuid::now_v7().to_string().into())),
                60,
                false,
            ),
            // With what another job carries.
            (
                with(&sent, "encryptedPayload", field(&other, "encryptedPayload")),
                60,
                false,
            ),
            (
                with(&sent, "encryptedLastError", Some("no base64!".into())),
                60,
                false,
            ),
            // With something readable in its place.
            (
                with(
                    &with(&sent, "encryptedPayload", None),
                    "payload",
                    Some("{}".into()),
                ),
                1,
                false,
            ),
            // Of no version.
            (with(&sent, "keyVersion", Some(0.into())), 1, false),
            // Of one that another instance may know: this one's database is
            // away.
            (with(&sent, "keyVersion", Some(7.into())), 1, true),
        ] {
            let Some(Unread::Closed { why, .. }) = found(&changed, &on).await.err() else {
                panic!("it opens, or holds no job: {changed}");
            };
            let found = (why.aside_for.num_minutes(), why.only_here);
            assert_eq!(found, (minutes, only_here), "{changed}");
        }
        // Another key's, as where two databases share a queue.
        let other = found(&sent, &keys(On)).await.err();
        assert!(matches!(other, Some(Unread::Closed { .. })), "{other:?}");
        for no_job in ["", "{}", "[1]", r#"{"payload":"{}"}"#] {
            let found = found(no_job, &on).await.err();
            assert!(matches!(found, Some(Unread::NoJob)), "{no_job}");
        }
        let without = with(&sent, "keyVersion", None);
        let found = found(&without, &on).await.err();
        assert!(matches!(found, Some(Unread::NoJob)), "it has no payload");
    }

    /// A key of the module's whose database takes connections and says
    /// nothing, as after a failover, and how many it has taken.
    async fn with_a_silent_database() -> (ModuleKeys, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("a free port");
        let port = listener.local_addr().expect("its address").port();
        let taken = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&taken);
        tokio::spawn(async move {
            let mut open = Vec::new();
            while let Ok((connection, _)) = listener.accept().await {
                counted.fetch_add(1, Ordering::SeqCst);
                open.push(connection);
            }
        });
        let options = PgPoolOptions::new().acquire_timeout(Duration::from_millis(100));
        let pool = options.connect_lazy(&format!("postgres://127.0.0.1:{port}/jobs"));
        let keys = unread_module_keys(&pool.expect("its URL"), "jobs", ENCRYPTED);
        (keys, taken)
    }

    /// Else a claim of ten jobs would wait ten times for a database that is
    /// away, one time after the other.
    #[tokio::test]
    async fn a_claim_waits_for_a_version_that_cannot_be_read_once() {
        let sent = text(body(&failed("files:DeleteContent")), &keys(On)).await;
        let (unread, asked) = with_a_silent_database().await;
        let mut patience = Patience::new(&unread);

        for _ in 0..10 {
            let found = Body::read(sent.as_bytes(), &mut patience).await.err();
            let Some(Unread::Closed { why, .. }) = found else {
                panic!("it opens without its key");
            };
            assert_eq!(why.aside_for, TimeDelta::minutes(1));
        }

        assert_eq!(asked.load(Ordering::SeqCst), 1);
        // Nor does it wait twice to write one that came early, which is sent
        // on as it is: the versions at hand serve for ten minutes.
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(10 * 60)).await;
        tokio::time::resume();
        let early = Body::of(&failed("files:DeleteContent"), Timestamp::MAX, None);
        for _ in 0..10 {
            let message = patience.anew(&early, b"as it is".to_vec()).await;
            assert_eq!(message, b"as it is");
        }
        assert_eq!(asked.load(Ordering::SeqCst), 2);
        // The next claim asks again.
        let next = found(&sent, &unread).await;
        assert!(matches!(next, Err(Unread::Closed { .. })));
        assert_eq!(asked.load(Ordering::SeqCst), 3);
    }

    /// Else the jobs would wait for a database that they do not need.
    #[tokio::test]
    async fn what_is_readable_counts_without_the_key_with_both_and_off() {
        let on = keys(On);
        let job = failed("files:DeleteContent");
        let twice = text(body(&job), &in_mode(&on, Both)).await;
        let (unread, asked) = with_a_silent_database().await;

        for mode in [Both, Off] {
            let keys = in_mode(&unread, mode);
            let (payload, last_error) = holds(&twice, &keys).await;
            assert_eq!(
                (payload.as_str(), last_error.as_deref()),
                (job.payload(), job.last_error())
            );
            // It is asked where something is there encrypted alone.
            for name in ["payload", "lastError"] {
                let closed = found(&with(&twice, name, None), &keys).await;
                assert!(matches!(closed, Err(Unread::Closed { .. })), "{name}");
            }
        }
        assert_eq!(asked.load(Ordering::SeqCst), 4);
        // With `on`, what is encrypted alone counts.
        let closed = found(&twice, &unread).await;
        assert!(matches!(closed, Err(Unread::Closed { .. })));
    }

    #[tokio::test]
    async fn a_job_that_does_not_open_is_sent_again_as_it_is_with_the_tries_it_had() {
        let on = keys(On);
        let sent = text(body(&failed("files:DeleteContent")), &on).await;
        let sent = with(&sent, "ofALaterRelease", Some("kept".into()));
        assert_eq!(field(&sent, "tries"), Some(1.into()));

        assert_eq!(again(sent.as_bytes(), 0), sent.as_bytes(), "untouched");
        let nobody = Closed::for_now(AppError::internal("nobody opens it"));
        let set_aside = |text: &str, tries_since| {
            String::from_utf8(aside(text.as_bytes(), tries_since, &nobody)).expect("JSON")
        };
        let first = set_aside(&sent, 0);
        assert_eq!(first, with(&sent, "setAside", Some(1.into())));
        let later = set_aside(&first, 3);

        let expected = with(&first, "tries", Some(4.into()));
        assert_eq!(later, with(&expected, "setAside", Some(2.into())));
        let job = read(&later, &on).await.into_job(Timestamp::UNIX_EPOCH, 1);
        assert_eq!(job.attempts(), 5, "four before, and this one");
        assert!(job.unique_key().is_some(), "unique by the same key");
        let most = set_aside(&later, u32::MAX);
        assert_eq!(field(&most, "tries"), Some(u32::MAX.into()));
        // One that another instance may open is not counted as set aside.
        let here = Closed::here(AppError::internal("the database is away"));
        for (before, tries, after) in [
            (&sent, 0, sent.clone()),
            (&sent, 3, with(&sent, "tries", Some(4.into()))),
            (&first, 3, with(&first, "tries", Some(4.into()))),
        ] {
            let sent = aside(before.as_bytes(), tries, &here);
            assert_eq!(String::from_utf8(sent).expect("JSON"), after);
        }
    }

    /// The job that `text` holds, set aside seven times by an instance with
    /// `keys`: for how many minutes each time, and what is sent on then.
    async fn waits(text: &str, keys: &ModuleKeys) -> (Vec<i64>, String) {
        let mut text = text.to_owned();
        let mut waits = Vec::new();
        for _ in 0..7 {
            let Some(Unread::Closed { why, .. }) = found(&text, keys).await.err() else {
                panic!("it opens, or holds no job: {text}");
            };
            waits.push(why.aside_for.num_minutes());
            text = String::from_utf8(aside(text.as_bytes(), 0, &why)).expect("JSON");
        }
        (waits, text)
    }

    /// Else those that wait for a key, and come first each time, would leave
    /// the workers no time for other jobs once there are many.
    #[tokio::test]
    async fn a_job_waits_longer_each_time_that_it_does_not_open_until_it_does() {
        let on = keys(On);
        let sent = text(body(&failed("files:DeleteContent")), &on).await;
        let unknown = with(&sent, "keyVersion", Some(0.into()));
        let changed = with(&sent, "kind", Some("users:EraseUser".into()));
        let waits = async |text: &str| waits(text, &on).await;

        let (minutes, unknown) = waits(&unknown).await;

        assert_eq!(minutes, [1, 2, 4, 8, 15, 15, 15], "the key may come");
        assert_eq!(waits(&changed).await.0, [60; 7], "nothing will open it");
        // Once it opens, the count begins again.
        let found = with(&unknown, "keyVersion", field(&sent, "keyVersion"));
        assert_eq!(field(&found, "setAside"), Some(7.into()));
        let sent_on = text(read(&found, &on).await, &on).await;
        assert_eq!(field(&sent_on, "setAside"), None);
        let most = with(&unknown, "setAside", Some(u32::MAX.into()));
        assert_eq!(waits(&most).await.0, [15; 7]);
    }

    /// Else an instance that was left out when the root key was changed, or
    /// whose database is away, would put a job off for longer and longer that
    /// the others can run.
    #[tokio::test]
    async fn a_job_that_only_other_instances_open_is_back_after_a_minute_each_time() {
        let on = keys(On);
        let job = failed("files:DeleteContent");
        let sent = text(body(&job), &on).await;
        let counted = with(&sent, "setAside", Some(3.into()));
        let (unread, _) = with_a_silent_database().await;
        let locked = without_the_root_key(&on);
        let [with_both, with_off] = [Both, Off].map(|mode| in_mode(&locked, mode));

        for (keys, text) in [
            (&locked, &sent),
            (&locked, &counted),
            (&with_both, &counted),
            (&with_off, &counted),
            (&unread, &counted),
        ] {
            let mode = keys.mode();
            let (minutes, sent_on) = waits(text, keys).await;
            assert_eq!(minutes, [1; 7], "{mode:?}");
            assert_eq!(sent_on, *text, "as it was, {mode:?}");
            let Some(Unread::Closed { why, .. }) = found(text, keys).await.err() else {
                panic!("it opens without its key");
            };
            assert!(why.only_here, "{mode:?}");
        }
        assert_eq!(holds(&counted, &on).await.0, job.payload());
    }

    /// Else the job could go back to its queue no more, neither to be tried
    /// again nor for another release's worker.
    #[tokio::test]
    async fn an_error_with_a_nul_of_a_release_before_does_not_keep_a_job_from_going_back() {
        let sent = text(body(&failed("files:DeleteContent")), &keys(Off)).await;
        let sent = with(&sent, "lastError", Some("502: \u{0} gzip".into()));

        for mode in [On, Both, Off] {
            let keys = keys(mode);
            let job = read(&sent, &keys).await.into_job(Timestamp::UNIX_EPOCH, 1);

            let back = text(body(&job), &keys).await;

            let (_, error) = holds(&back, &keys).await;
            assert_eq!(error.as_deref(), Some("502: \u{fffd} gzip"), "{mode:?}");
        }
    }

    /// The largest payload in both forms, where each of its characters takes
    /// two in JSON, is within the smallest message that a service with SQS's
    /// API takes: 256 KiB.
    #[tokio::test]
    async fn the_largest_payload_fits_a_message_in_both_forms() {
        let at = Timestamp::UNIX_EPOCH;
        let payload = "\"".repeat(jobs_domain::MAX_PAYLOAD_BYTES);
        let job = QueuedJob::new(JobId::generate(), "files:Sweep", payload, at, at, None);
        let error = "\"".repeat(jobs_domain::MAX_ERROR_CHARS);

        let sent = text(Body::retried(&job, at, &error), &keys(Both)).await;
        // Also where it does not open, for as long as there have been brokers.
        let sent = with(&sent, "setAside", Some(1_000_000.into()));

        assert!(sent.len() < 256 * 1024, "{} bytes", sent.len());
    }

    #[tokio::test]
    async fn a_message_holds_the_job_and_its_tries() {
        // As every release has written it, where nothing is encrypted.
        let keys = keys(Off);
        let enqueued = Timestamp::UNIX_EPOCH;
        let job = QueuedJob::restore(
            JobId::from_uuid(Uuid::nil()),
            "files:DeleteContent".to_owned(),
            r#"{"key":"files/1"}"#.to_owned(),
            enqueued,
            3,
            enqueued,
            None,
            None,
            None,
        );

        let text = text(Body::of(&job, enqueued, Some("down")), &keys).await;

        assert_eq!(
            text,
            r#"{"id":"00000000-0000-0000-0000-000000000000","kind":"files:DeleteContent","payload":"{\"key\":\"files/1\"}","runAt":"1970-01-01T00:00:00Z","tries":3,"enqueuedAt":"1970-01-01T00:00:00Z","lastError":"down"}"#
        );
        let read = read(&text, &keys).await;
        let lease_until = enqueued + TimeDelta::minutes(2);
        let claimed = read.into_job(lease_until, 2);
        assert_eq!(
            (
                claimed.attempts(),
                claimed.last_error(),
                claimed.trace(),
                claimed.run_at()
            ),
            (5, Some("down"), None, lease_until),
            "three tries before it was sent, and two since"
        );
    }

    /// What names no tenant has no such field, as the releases before tenants
    /// wrote it ([`a_message_holds_the_job_and_its_tries`]).
    #[tokio::test]
    async fn a_message_says_which_tenant_its_job_works_for() {
        let acme = TenantId::generate();
        let job = failed("files:DeleteContent").in_tenant(Some(acme));
        for mode in [On, Both, Off] {
            let keys = keys(mode);

            let sent = text(body(&job), &keys).await;

            let named = field(&sent, "tenantId");
            assert_eq!(named, Some(acme.to_string().into()), "{mode:?}");
            let read = read(&sent, &keys).await;
            let again = read.into_job(Timestamp::UNIX_EPOCH, 0);
            assert_eq!(again.tenant(), Some(acme), "{mode:?}");
            assert_eq!(again.payload(), job.payload(), "{mode:?}");
        }
        let on = keys(On);
        let sent = text(body(&job), &on).await;
        let nobodys = with(&sent, "tenantId", None);
        let found = found(&nobodys, &on).await.err();
        assert!(matches!(found, Some(Unread::Closed { .. })), "{found:?}");
    }

    #[tokio::test]
    async fn a_message_holds_its_times_as_it_always_has() {
        let keys = keys(Off);
        // A message waits in the broker while a deploy runs, so a new time
        // type writes the same text, and reads what this one wrote: 0, 3, 6
        // or 9 digits, the fewest that hold the time (#114).
        let at = |nanos| Timestamp::from_timestamp(1_796_809_691, nanos).unwrap();
        let job = QueuedJob::restore(
            JobId::from_uuid(Uuid::nil()),
            "files:DeleteContent".to_owned(),
            "{}".to_owned(),
            at(0),
            1,
            at(120_000_000),
            None,
            None,
            None,
        );

        let passed = Body::passed_over(&job, at(123_456_789), Some(at(123_456_000)));
        let text = text(passed, &keys).await;

        assert_eq!(
            text,
            r#"{"id":"00000000-0000-0000-0000-000000000000","kind":"files:DeleteContent","payload":"{}","runAt":"2026-12-09T09:48:11.123456789Z","tries":0,"enqueuedAt":"2026-12-09T09:48:11.120Z","passedOverAt":"2026-12-09T09:48:11.123456Z"}"#
        );
        for (time, nanos) in [
            ("2026-12-09T09:48:11Z", 0),
            ("2026-12-09T09:48:11.120Z", 120_000_000),
            ("2026-12-09T09:48:11.123456Z", 123_456_000),
            ("2026-12-09T09:48:11.123456789Z", 123_456_789),
        ] {
            let text = format!(
                r#"{{"id":"00000000-0000-0000-0000-000000000000","kind":"files:DeleteContent","payload":"{{}}","runAt":"{time}","tries":0,"enqueuedAt":"{time}","passedOverAt":"{time}"}}"#
            );
            let read = read(&text, &keys).await;

            assert_eq!(
                (read.run_at, read.enqueued_at, read.passed_over_at),
                (at(nanos), at(nanos), Some(at(nanos))),
                "{time}"
            );
        }
    }

    #[test]
    fn a_job_sent_again_keeps_the_tries_the_broker_counted() {
        let at = Timestamp::UNIX_EPOCH;
        let job = QueuedJob::restore(
            JobId::from_uuid(Uuid::nil()),
            "files:DeleteContent".to_owned(),
            "{}".to_owned(),
            at,
            3,
            at,
            None,
            None,
            None,
        );

        let again = Body::of(&job, at, None).tried(2);

        assert_eq!(
            again.into_job(at, 1).attempts(),
            6,
            "three in the first message, two that the broker counted, and this one"
        );
    }

    #[tokio::test]
    async fn a_job_passed_over_is_sent_without_the_try_of_its_claim() {
        let keys = keys(On);
        let at = Timestamp::UNIX_EPOCH;
        let since = at + TimeDelta::seconds(30);
        let claimed = QueuedJob::restore(
            JobId::from_uuid(Uuid::nil()),
            "files:DeleteContent".to_owned(),
            "{}".to_owned(),
            at,
            3,
            at,
            Some("down".to_owned()),
            None,
            None,
        );

        let text = text(Body::passed_over(&claimed, at, Some(since)), &keys).await;
        let next = read(&text, &keys).await.into_job(at, 1);

        assert_eq!(
            (next.attempts(), next.last_error(), next.passed_over_at()),
            (3, Some("down"), Some(since)),
            "two tries before, none for the pass over, and this one"
        );
        let retried = Body::retried(&next, at, "still down").into_job(at, 1);
        assert_eq!(
            (retried.attempts(), retried.passed_over_at()),
            (4, None),
            "a worker that knows the kind tried it"
        );
    }

    #[tokio::test]
    async fn a_message_carries_the_hash_or_the_code_of_a_jobs_key_and_never_the_key() {
        let on = keys(On);
        let at = Timestamp::UNIX_EPOCH;
        let key = UniqueKey::of("ada@example.com");
        let hash = hex(key.hash().expect("its hash"));
        let job = QueuedJob::new(
            JobId::from_uuid(Uuid::nil()),
            "users:Resync",
            "{}",
            at,
            at,
            None,
        )
        .with_unique_key(Some(key));

        for (mode, has_hash, has_code) in
            [(On, false, true), (Both, true, true), (Off, true, false)]
        {
            let keys = in_mode(&on, mode);
            let text = text(Body::retried(&job, at, "down"), &keys).await;
            assert!(!text.contains("ada@"), "{text}");
            assert_eq!(text.contains(&hash), has_hash, "{mode:?}");
            assert_eq!(field(&text, "uniqueCode").is_some(), has_code, "{mode:?}");
            if has_hash {
                let its = format!(r#""uniqueKey":"{hash}""#);
                assert!(text.contains(&its), "{text}");
            }
            let read = read(&text, &keys).await.unique_key.expect("a key");
            assert_eq!(read.hash(), key.hash().filter(|_| has_hash), "{mode:?}");
            assert_eq!(read.code().is_some(), has_code, "{mode:?}");
        }

        let off = in_mode(&on, Off);
        let sent = text(Body::retried(&job, at, "down"), &off).await;
        let garbled = read(&sent.replace(&hash, "zz"), &off).await;
        assert_eq!(garbled.into_job(at, 1).unique_key(), None, "left out");
        assert_eq!(unhex("0aFf"), Some(vec![10, 255]));
        assert_eq!(unhex("0a0"), None);
        assert_eq!(unhex("+f"), None);
        assert_eq!(unhex("é0"), None);
    }

    #[tokio::test]
    async fn a_message_of_a_release_that_passes_nothing_over_reads_as_never_passed_over() {
        let text = r#"{"id":"00000000-0000-0000-0000-000000000000","kind":"files:DeleteContent","payload":"{}","runAt":"1970-01-01T00:00:00Z","tries":0,"enqueuedAt":"1970-01-01T00:00:00Z"}"#;

        let read = read(text, &keys(On)).await;
        let job = read.into_job(Timestamp::UNIX_EPOCH, 1);

        assert_eq!(job.passed_over_at(), None);
        assert_eq!(job.unique_key(), None, "nor unique by a key");
    }
}
