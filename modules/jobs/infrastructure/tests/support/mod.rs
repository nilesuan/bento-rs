//! What the tests of brokers share: messages of their own, and for RabbitMQ
//! the broker of `docker-compose.yml`, and queues of their own on it. A quorum
//! queue is kept on disk, so each is deleted when its test ends, even one that
//! failed.

// Each test crate that includes this uses only part of it.
#![allow(dead_code)]

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use jobs_infrastructure::{ENCRYPTED, RabbitJobQueue};
use kernel::{Clock, SecondsFormat, TimeDelta, Timestamp};
use lapin::{Connection, ConnectionProperties, options::QueueDeleteOptions};
use platform::{
    config::EncryptionMode,
    crypto::ModuleKeys,
    testing::{in_mode, module_keys_without_a_database, unread_module_keys},
};
use sqlx::postgres::PgPoolOptions;
use uuid::Uuid;

/// The RabbitMQ of `docker-compose.yml`, as the user that it has in every
/// project: `guest`, which a URL that names none signs in as.
pub const RABBITMQ: &str = "amqp://localhost:5672";

/// A key of the module, with `APP_ENCRYPTION` set to `mode`, for a queue on a
/// broker: it needs no database.
pub fn keys(mode: EncryptionMode) -> ModuleKeys {
    in_mode(&module_keys_without_a_database("jobs", ENCRYPTED), mode)
}

/// A key of the module that this instance has not read, and cannot read now:
/// its database is away.
pub fn unread_keys() -> ModuleKeys {
    let nowhere = PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(100))
        .connect_lazy("postgres://localhost:1/nowhere");
    unread_module_keys(&nowhere.expect("a database's URL"), "jobs", ENCRYPTED)
}

/// The message of a job due at `run_at`, whose payload is readable, or which no
/// instance opens: it is encrypted, and names no version of the key.
pub fn message(id: Uuid, run_at: Timestamp, opens: bool) -> String {
    let run_at = run_at.to_rfc3339_opts(SecondsFormat::Millis, true);
    let (kind, tries) = ("files:DeleteContent", 0);
    let message = if opens {
        serde_json::json!({
            "id": id, "kind": kind, "payload": "{}",
            "runAt": run_at, "tries": tries, "enqueuedAt": run_at,
        })
    } else {
        serde_json::json!({
            "id": id, "kind": kind, "encryptedPayload": "", "keyVersion": 0,
            "runAt": run_at, "tries": tries, "enqueuedAt": run_at,
        })
    };
    message.to_string()
}

/// `message` without the count of how often its job was set aside, and that
/// count.
pub fn without_count(message: &[u8]) -> (String, u64) {
    let mut message: serde_json::Value = serde_json::from_slice(message).expect("JSON");
    let fields = message.as_object_mut().expect("an object");
    let count = fields.remove("setAside").and_then(|count| count.as_u64());
    (message.to_string(), count.unwrap_or_default())
}

/// A clock that goes on by a second each time that somebody looks at it.
pub struct Hurrying(Mutex<Timestamp>);

impl Hurrying {
    pub fn from(now: Timestamp) -> Arc<Self> {
        Arc::new(Self(Mutex::new(now)))
    }
}

impl Clock for Hurrying {
    fn now(&self) -> Timestamp {
        let mut now = self.0.lock().expect("no test holds it and panics");
        *now += TimeDelta::seconds(1);
        *now
    }
}

/// A queue of its own on the RabbitMQ of `docker-compose.yml`, named after
/// `test`, and what deletes it.
pub async fn rabbitmq_queue(
    test: &str,
    clock: Arc<dyn Clock>,
    keys: ModuleKeys,
) -> (RabbitJobQueue, Scratch) {
    let name = format!("{test}-{}", Uuid::now_v7());
    let queue = RabbitJobQueue::connect("tests", RABBITMQ, name.clone(), clock, keys)
        .await
        .expect("a queue on the RabbitMQ at localhost:5672 (docker compose up -d)");
    (queue, Scratch(name))
}

/// Deletes the queue it names, when dropped.
pub struct Scratch(pub String);

impl Drop for Scratch {
    fn drop(&mut self) {
        let name = std::mem::take(&mut self.0);
        // On a thread and a runtime of its own, as the test's may be ending.
        // A queue that is left behind fails no test.
        let _ = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .ok()?;
            runtime.block_on(async {
                let connection = Connection::connect(RABBITMQ, ConnectionProperties::default())
                    .await
                    .ok()?;
                let channel = connection.create_channel().await.ok()?;
                channel
                    .queue_delete(name.as_str().into(), QueueDeleteOptions::default())
                    .await
                    .ok()?;
                connection.close(200, "".into()).await.ok()
            })
        })
        .join();
    }
}
