# Take webhooks from other systems

A **webhook** is a request that another system sends here as something happens there: a parcel arrived, a payment failed, somebody pushed to a repository. A module of yours declares it in a few lines, as it does a feature or a kind of job. Bento has the route, checks who sent each request, takes the same one once, and queues the job that your module names.

```mermaid
sequenceDiagram
    participant C as Carrier
    participant A as API (bento)
    participant W as Worker
    C->>A: POST /api/v1/incoming-webhooks/orders:ParcelNews, signed
    Note over A: Is it on? Signed with its secret? Is it new?
    A->>W: queue orders:RefreshParcel, for parcel 7
    A-->>C: 200 accepted
    W->>C: how is parcel 7 doing?
    C-->>W: it arrived
```

**The webhook only says "look now".** The job asks the sender how things are, and goes by that. So it does no harm if a request is late, comes twice or comes in the wrong order, or if somebody wrote nonsense into a comment there that the sender then passes on. The design is in [ADR 0227](../adr/0227-take-webhooks-from-other-systems.md), and how a delivery is taken once in [ADR 0228](../adr/0228-remember-each-delivery-of-a-webhook.md).

Here, `orders` hears from a carrier. Nothing of it is in this repository: each step was built, and run on a real server, on 2027-01-01.

## 1. Declare it

`modules/orders/domain/src/webhooks.rs`, with `pub mod webhooks;` in `lib.rs`, and `serde.workspace = true` in the crate's `Cargo.toml`:

```rust
use kernel::{
    AppError, Feature, NewJob,
    webhooks::{Check, Delivery, IncomingWebhook},
};
use serde::Deserialize;

use crate::jobs::{ParcelToRefresh, REFRESH_PARCEL};

const PARCEL_NEWS: Feature = Feature::new(
    "orders:ParcelNews",
    "Hears from the carrier when a parcel arrives.",
);

/// Every webhook that the module takes, for its manifest.
pub const WEBHOOKS: &[IncomingWebhook] = &[IncomingWebhook::new(
    PARCEL_NEWS,
    Check::StandardWebhooks,
    parcel_news,
)];

/// What the carrier sends, as far as the module needs it.
#[derive(Deserialize)]
#[serde(tag = "event")]
enum News {
    #[serde(rename = "parcel.delivered")]
    Delivered { parcel_id: u64 },
    #[serde(other)]
    Other,
}

/// The job to queue for what the carrier sent, or none.
fn parcel_news(delivery: &Delivery<'_>) -> Result<Option<NewJob>, AppError> {
    match delivery.json()? {
        News::Delivered { parcel_id } => {
            NewJob::new(REFRESH_PARCEL, &ParcelToRefresh { id: parcel_id }).map(Some)
        }
        News::Other => Ok(None),
    }
}
```

- **The feature names the webhook**, and turns it on. It is listed here, and not in `FEATURES`. It is [lasting, all or nothing, and unlisted](../architecture.md#feature-flags), whatever its declaration says.
- **The check** says how the sender signs: [which one to take](#5-set-it-up-at-the-sender).
- **The function only reads**, once the request is known to be the sender's. Whatever takes longer is the job's.
- **Return `Ok(None)` for news that the module does not need**, as `Other` does here, and never an error. Senders count an error against the webhook, and GitLab stops sending for a while after four in a row.
- **Take ids out of it, and nothing else.** Never call an address that is in there: it could lead into your own network. A number can hold nothing but a number. Where an id is text, check its form before you put it in an address.

A request may have 64 KiB, and a delivery is remembered for 7 days. For a sender that needs more, add `.with_max_body(256 * 1024)`, up to 1 MiB, or `.remembered_for_days(30)`, up to 365, behind `IncomingWebhook::new(…)`.

## 2. Do the work in a job

The kind of job, and what it carries, in `modules/orders/domain/src/jobs.rs`:

```rust
use kernel::JobKind;
use serde::{Deserialize, Serialize};

/// Asks the carrier how a parcel is doing. It carries a [`ParcelToRefresh`].
pub const REFRESH_PARCEL: JobKind = JobKind::new("orders:RefreshParcel");

/// Every kind of job the module runs, for its manifest.
pub const JOBS: &[JobKind] = &[REFRESH_PARCEL];

/// What an `orders:RefreshParcel` job carries: which parcel, and no more.
#[derive(Debug, Serialize, Deserialize)]
pub struct ParcelToRefresh {
    pub id: u64,
}
```

Its handler, in `modules/orders/application/src/refresh_parcel.rs`:

```rust
#[async_trait]
impl JobHandler for RefreshParcel {
    async fn handle(&self, job: &Job) -> Result<(), AppError> {
        let ParcelToRefresh { id } = job.payload()?;
        // What the carrier answers now counts, not what its webhook said.
        let parcel = self.carrier.parcel(id).await?;
        self.parcels.save(&parcel).await
    }
}
```

`carrier` and `parcels` are ports of the module, as any other. The adapter of the first calls the carrier's API, at an address that a setting holds. [Run work in the background](run-work-in-the-background.md) has the rest: what makes a handler safe to run twice, and which errors are worth another try.

Then tell the program of both, in `server/src/orders.rs`:

```rust
fn manifest(&self) -> Manifest {
    Manifest::new("orders")
        // …
        .jobs(orders_domain::jobs::JOBS)
        .incoming_webhooks(orders_domain::webhooks::WEBHOOKS)
}
```

and, on the parts that `build` returns, `.job_handlers(use_cases.job_handlers())`. That is all: no route, no use case and no policy.

**Think twice before you make the job [unique by a key](run-work-in-the-background.md#a-job-unique-by-a-key)**, such as the parcel's id. It saves work when ten webhooks of one parcel come at once. But news that comes while the job already runs is dropped then, though the job may have asked the carrier a moment too early. On SQS and RabbitMQ, so is what comes in the hour after a worker stopped just as it ended that job, before it freed the key. The sender gets `accepted` all the same, and does not send it again.

## 3. Test it

`kernel::testing::webhook_headers` signs as each sender does. In `server/tests/api/`:

```rust
/// A secret of this test's own: `whsec_`, and 24 bytes or more in base64.
const SECRET: &str = "whsec_b25seSBmb3IgdGhpcyB0ZXN0LCBzbyBub3QgYSByZWFsIG9uZQ==";

/// Sends what the carrier would: `news`, as the delivery `id`.
async fn deliver(app: &TestApp, id: &str, news: Value) -> TestResponse {
    let (webhook, text) = (&WEBHOOKS[0], news.to_string());
    let headers = webhook_headers(webhook.check(), SECRET, id, app.now(), &text);
    let headers: Vec<_> = headers
        .into_iter()
        .map(|(name, value)| (HeaderName::from_static(name), value))
        .collect();
    let route = "/api/v1/incoming-webhooks/orders:ParcelNews";
    app.send_with(Method::POST, route, Some(text), &headers).await
}

#[tokio::test]
async fn a_parcel_that_arrived_is_looked_up_once() {
    let options = Options {
        settings: Settings {
            environment: Environment::of([("ORDERS_PARCEL_NEWS_WEBHOOK_SECRETS", SECRET)]),
            ..Settings::for_tests()
        },
        ..Options::default()
    };
    let app = TestApp::with(&server::program(), options).await;
    app.turn_on("orders:ParcelNews").await;
    let news = json!({ "event": "parcel.delivered", "parcel_id": 7 });

    let first = deliver(&app, "msg_1", news.clone()).await;
    let again = deliver(&app, "msg_1", news).await;

    assert_eq!(first.status, StatusCode::OK, "{first:?}");
    assert_eq!(first.body["outcome"], "accepted");
    assert_eq!(again.body["outcome"], "repeated");
    assert_eq!(app.run_jobs().await, 1);
}
```

`Environment` and `Settings` are the framework's, and `Options`, `TestApp` and `TestResponse` are from `testing`. `webhook_headers` needs `kernel = { workspace = true, features = ["testing"] }` among the `[dev-dependencies]` of `server/Cargo.toml`. What the function makes of a request, such as `None` for a parcel that was only scanned, is a test of the domain, with no server: `Delivery::new(&Headers::new([]), text.as_bytes())` is what it gets.

## 4. Turn it on

Nothing gets in until two things are there, in whichever order:

1. **Its secret**, in the settings, and a restart. The variable is the webhook's name: `orders:ParcelNews` reads `ORDERS_PARCEL_NEWS_WEBHOOK_SECRETS`. Keep it in your secret store, as any other. The sender gives you one, or you make one for both, as here for Standard Webhooks:

   ```sh
   echo "ORDERS_PARCEL_NEWS_WEBHOOK_SECRETS=whsec_$(openssl rand -base64 32)" >> .env
   ```

   One of fewer than 24 characters stops the start, as does one that the sender cannot have made. The error names the variable, and never its value.
2. **Its feature**, which needs no restart. An admin turns it on with `PUT /api/v1/features/orders:ParcelNews`, or an operator from a shell, and off in the same way, such as when the secret leaked:

   ```sh
   bento set-rollout orders:ParcelNews '{"everyone": true}'
   ```

Each start logs a `WARN` for a webhook that is on and has no secret.

**Try it without the sender.** This signs a request as Standard Webhooks does, and sends it to your own machine:

```sh
SECRET=whsec_…
ID=msg_1
BODY='{"event": "parcel.delivered", "parcel_id": 7}'

AT=$(date +%s)
KEY=$(printf %s "${SECRET#whsec_}" | openssl base64 -d -A | od -An -v -tx1 | tr -d ' \n')
SIGNATURE=$(printf %s "$ID.$AT.$BODY" | openssl dgst -sha256 -mac HMAC -macopt "hexkey:$KEY" -binary | openssl base64 -A)
curl -s http://localhost:8080/api/v1/incoming-webhooks/orders:ParcelNews \
  -H 'Content-Type: application/json' --data-raw "$BODY" \
  -H "webhook-id: $ID" -H "webhook-timestamp: $AT" -H "webhook-signature: v1,$SIGNATURE"
# {"outcome":"accepted"}, and the same ID again: {"outcome":"repeated"}
```

## 5. Set it up at the sender

Give it the address, `https://api.example.com/api/v1/incoming-webhooks/orders:ParcelNews`, and only the events that the module needs. Where `APP_ALLOWED_HOSTS` lists the hosts that the server answers for, have it list this one too. What the sender's page says as of 2027-01-01:

| Sender | Check | What to set there |
| --- | --- | --- |
| [GitLab](https://docs.gitlab.com/user/project/integrations/webhooks/), from 19.1 on | `StandardWebhooks` | **Settings > Webhooks > Add new webhook**, and **Generate signing token**. GitLab shows the token once: it is the secret, with its `whsec_` |
| GitLab, from 17.4 on | `GITLAB_TOKEN` | The same page, with a **Secret token** that you make: `openssl rand -base64 32`. It signs nothing, and whoever reads one request on its way can write others, so move to a signing token once you can |
| [GitHub](https://docs.github.com/en/webhooks/using-webhooks/creating-webhooks) | `GitHub` | **Settings > Webhooks > Add webhook**, with the **Content type** `application/json`, and a **Secret** that you make: `openssl rand -base64 32` |
| [Stripe](https://docs.stripe.com/webhooks) | `Stripe` | **Create an event destination**, in the **Webhooks** tab of Workbench, of the type **Webhook endpoint**. **Reveal secret** shows the secret, with its `whsec_`. Thin events fit best: each is little more than an id |
| [Slack](https://docs.slack.dev/authentication/verifying-requests-from-slack) | `Slack` | The request URL of a slash command, or of **Interactivity**. The secret is the **Signing Secret**, under **Basic Information**. These requests are forms, not JSON: read `delivery.text()`. Slack's 200 has no text, since Slack would show one to whoever gave the command. What they are to see, your job posts with Slack's API, to the channel whose id the request holds. Slack's events do not work yet: as you save their address, Slack sends a question (`url_verification`) that Bento does not answer |
| Any other that follows [Standard Webhooks](https://www.standardwebhooks.com) | `StandardWebhooks` | Its secret begins with `whsec_` |
| One that puts a secret in a header | `SecretIn { header, delivery }` | Both names in lower case. `delivery` is the header that names the delivery, and that stays the same when it is sent again |
| One that signs in another way | `Own(&…)` | Write the check: [`OwnCheck`](../../shared/kernel/src/webhooks/check.rs) has an example |

What they do that your function may have to know:

- **GitHub sends a `ping` at once**, and names the event in the header `X-GitHub-Event` alone. Read it with `delivery.header("X-GitHub-Event")`, to tell events apart, and never to decide what somebody may do: it is not signed.
- **GitHub signs the text alone**, and neither a time nor its id of the delivery. So whoever recorded a request can have it taken again, under another id. Each time costs a look at GitHub, and no more. To end it, [change the secret](#9-change-the-secret).
- **Every other counts for 5 minutes** from the time that it was signed. Keep the clock of your servers right.

## 6. Look regularly too

A webhook can be lost. GitHub sends each one once. GitLab stops for a while after four failures in a row, and for good after 40. Stripe gives up after three days.

- **Where the news matters, also look by yourself**, such as each night: ask the sender what changed since the last time, and do for each what the webhook's job does. Bento has no schedule for jobs yet ([not included](../architecture.md#not-included-yet)). Until it has one, let a cron job call a use case of yours that queues such a look, as a [service account](call-the-api-from-another-service.md).
- **After a failure, a person can have it sent again** from the list of deliveries that GitLab, GitHub and Stripe keep: **Resend Request**, **Redeliver** or **Resend**. A delivery whose job is queued or done is not taken twice. One whose job [died](run-work-in-the-background.md#when-a-job-dies) is taken again, and gets a new job.
- **Retry a dead job rather than delete it.** With the dead job gone, nothing says any more that it failed, so its delivery counts as taken until its days end.

## 7. When it does not work

The sender's page shows what it got:

| Answer | What it says |
| --- | --- |
| 200 `accepted` | Its job is queued |
| 200 `repeated` | The same delivery came before, and its job is queued or done |
| 200 `ignored` | The function returned `None` |
| 401 `jobs.webhook_refused` | It is not signed with a secret that is set, or its time is more than 5 minutes off. The answer never says which. The log does, in the `reason` of `a webhook's request was refused`, at most once every 5 seconds for each webhook and reason |
| 401 `authentication.required` | The signature was not even looked at: no policy lets this caller send ([below](#8-decide-who-may-send)) |
| 404 `feature.unavailable` | The webhook is off, or has no secret, or its module is off, or no module declares one of this name |
| 413 `request.too_large` | It is larger than the webhook takes |
| 421 `request.unknown_host` | `APP_ALLOWED_HOSTS` does not list the host of the address |
| 422 `jobs.webhook_unreadable` | The function could not read it. The log has the error's code, and nothing of what was sent |
| 429 | Too many requests from this address ([limits](../architecture.md#configuration)), or with `jobs.too_many_large_webhooks`, more than four at once that are larger than 64 KiB |
| 500, 503 | The database or the queue did not answer, or with `jobs.webhooks_at_capacity`, this process already reads 16 large requests. The sender should try again |

The counter `jobs.webhook.requests` has each by `webhook.name` and `webhook.outcome` ([observability](observability.md#what-is-recorded)). Worth an alert: `refused` that goes on, which is a secret that was changed on one side alone, or somebody guessing.

## 8. Decide who may send

Whoever has the secret may send, from anywhere: the built-in policy `JobsReceiveWebhooks` allows `jobs:ReceiveWebhook` to everybody, as senders have no account here. Where a sender publishes the addresses that it sends from, ask for those as well. Save a policy of your own, attach it, and only then detach the built-in one:

```sh
curl -X PUT "$API/policies/ParcelNewsFromTheCarrier" -H "Authorization: Bearer $ADMIN_TOKEN" \
  -H 'Content-Type: application/json' -d '{
    "description": "The carrier sends from its own addresses.",
    "document": {"Statement": {"Effect": "Allow", "Action": "jobs:ReceiveWebhook",
                               "Resource": "urn:bento::jobs:incoming-webhook/orders:ParcelNews",
                               "Condition": {"IpAddress": {"request:SourceIp": ["203.0.113.0/24"]}}}}}'
curl -X PUT "$API/roles/anonymous/policies/ParcelNewsFromTheCarrier" -H "Authorization: Bearer $ADMIN_TOKEN"
for role in anonymous authenticated service; do
  curl -X DELETE "$API/roles/$role/policies/JobsReceiveWebhooks" -H "Authorization: Bearer $ADMIN_TOKEN"
done
```

From then on, each webhook needs a policy that allows it. Behind a proxy, the address is the sender's only once `APP_CLIENT_IP_HEADER` names the header that holds it.

**If you limit requests** (`APP_RATE_LIMIT_PER_ADDRESS`), a busy sender soon meets a limit that suits people, since it sends from few addresses. Give the route one of its own, in `server/src/lib.rs`, with `Bento::route_limits`: the method is `POST`, and the route `/api/v1/incoming-webhooks/{name}`.

## 9. Change the secret

Two secrets count at once, so no request is lost on the way from one to the other:

1. Put the new one in front of the old one, `ORDERS_PARCEL_NEWS_WEBHOOK_SECRETS=<new>,<old>`, and restart every instance.
2. Set the new one at the sender. Stripe makes it there, with **Roll secret**, and signs with both for up to 7 days: begin with this step then.
3. Take the old one out, and restart again.

If the old one leaked, turn the feature off first: until step 3, whoever has it can send. What they can do with it is have the module look once more.

## What is kept

Nothing of a request but what your function puts in the job, and that is [encrypted](encrypt-sensitive-data.md) as in every job. What names the delivery is kept as a code that only the jobs module can make, for as long as it is remembered, and a day more. No log, trace or metric holds the text, the signature or a secret.
