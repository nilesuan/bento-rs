//! What the SQS queue does that the contract cannot show: a job due after
//! the longest delay SQS takes, which arrives early, and a message that
//! holds no job. Run against the ElasticMQ of `docker-compose.yml`, each in
//! a queue of its own, and ignored by default like the contract's SQS checks.

use std::sync::Arc;

use aws_sdk_sqs::{
    Client,
    config::{BehaviorVersion, Credentials, Region},
};
use chrono::{SecondsFormat, TimeDelta};
use jobs_domain::JobQueue;
use jobs_infrastructure::SqsJobQueue;
use kernel::{Clock, SystemClock};
use uuid::Uuid;

// The tests are in a module named after the integration whose service
// they need, which CI selects them by (xtask/src/integrations.rs).
mod sqs {
    use super::*;

    /// A queue of its own on ElasticMQ, and a client to send to it as anyone
    /// else could.
    async fn queue() -> (SqsJobQueue, Client, String) {
        let config = aws_sdk_sqs::Config::builder()
            .behavior_version(BehaviorVersion::latest())
            .endpoint_url("http://localhost:9324")
            .region(Region::new("elasticmq"))
            .credentials_provider(Credentials::new("x", "x", None, None, "sqs-tests"))
            .build();
        let client = Client::from_conf(config);
        let created = client
            .create_queue()
            .queue_name(format!("sqs-{}", Uuid::now_v7()))
            .send()
            .await
            .expect("a queue on the ElasticMQ at localhost:9324 (docker compose up -d)");
        let url = created.queue_url().expect("the queue's URL").to_owned();
        let queue = SqsJobQueue::new(client.clone(), url.clone(), Arc::new(SystemClock));
        (queue, client, url)
    }

    async fn send(client: &Client, url: &str, body: &str) {
        client
            .send_message()
            .queue_url(url)
            .message_body(body)
            .send()
            .await
            .expect("send");
    }

    #[tokio::test]
    #[ignore = "needs ElasticMQ on localhost:9324 (docker compose up -d); run with --include-ignored"]
    async fn a_job_that_arrives_early_waits_out_the_rest_of_its_time_without_a_try() {
        let (queue, client, url) = queue().await;
        let now = SystemClock.now();
        let run_at = (now + TimeDelta::seconds(2)).to_rfc3339_opts(SecondsFormat::Millis, true);
        // As SQS hands out a job due after 15 minutes: before its time.
        let id = Uuid::now_v7();
        send(
        &client,
        &url,
        &format!(
            r#"{{"id":"{id}","kind":"files:DeleteContent","payload":"{{}}","runAt":"{run_at}","tries":0,"enqueuedAt":"{run_at}"}}"#
        ),
    )
    .await;

        let early = queue
            .claim(now, now + TimeDelta::minutes(1), 10)
            .await
            .expect("claim");
        assert!(early.is_empty(), "not due yet");

        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        let now = SystemClock.now();
        let due = queue
            .claim(now, now + TimeDelta::minutes(1), 10)
            .await
            .expect("claim");
        assert_eq!(due.len(), 1, "sent again for the rest of its wait");
        assert_eq!(due[0].job().id().as_uuid(), id);
        assert_eq!(due[0].job().attempts(), 1, "arriving early was no try");
    }

    #[tokio::test]
    #[ignore = "needs ElasticMQ on localhost:9324 (docker compose up -d); run with --include-ignored"]
    async fn a_message_that_holds_no_job_is_left_for_the_redrive_policy() {
        let (queue, client, url) = queue().await;
        send(&client, &url, "not a job").await;
        let now = SystemClock.now();

        let claimed = queue
            .claim(now, now + TimeDelta::seconds(1), 10)
            .await
            .expect("a message that holds no job is no error");

        assert!(claimed.is_empty());
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        let left = client
            .receive_message()
            .queue_url(&url)
            .wait_time_seconds(1)
            .send()
            .await
            .expect("receive");
        assert_eq!(
            left.messages()
                .iter()
                .filter_map(|message| message.body())
                .collect::<Vec<_>>(),
            ["not a job"],
            "kept, not deleted"
        );
    }
}
