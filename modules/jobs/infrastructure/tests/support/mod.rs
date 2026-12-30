//! What the RabbitMQ tests share: the broker of `docker-compose.yml`, and
//! queues of their own on it. A quorum queue is kept on disk, so each is
//! deleted when its test ends, even one that failed.

// Each test crate that includes this uses only part of it.
#![allow(dead_code)]

use std::sync::Arc;

use jobs_infrastructure::RabbitJobQueue;
use kernel::Clock;
use lapin::{Connection, ConnectionProperties, options::QueueDeleteOptions};
use uuid::Uuid;

/// The RabbitMQ of `docker-compose.yml`, as the user that it has in every
/// project: `guest`, which a URL that names none signs in as.
pub const RABBITMQ: &str = "amqp://localhost:5672";

/// A queue of its own on the RabbitMQ of `docker-compose.yml`, named after
/// `test`, and what deletes it.
pub async fn rabbitmq_queue(test: &str, clock: Arc<dyn Clock>) -> (RabbitJobQueue, Scratch) {
    let name = format!("{test}-{}", Uuid::now_v7());
    let queue = RabbitJobQueue::connect("tests", RABBITMQ, name.clone(), clock)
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
