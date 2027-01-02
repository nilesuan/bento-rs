# 0227. Take the webhooks of other systems at one route, from a module's declaration, and only queue a job for each

- Status: accepted
- Date: 2027-01-01
- Amends [0004](0004-rest-and-graphql-share-use-cases.md): webhooks come over REST alone, as uploads do
- Amends [0013](0013-feature-flags.md): a feature's declaration can keep it out of the list of what is on for a caller, as each webhook's does; and while nobody can tell whether a webhook is on, its sender gets an error, where a request elsewhere takes the feature for off
- Amends [0134](0134-plug-modules-in-through-one-trait.md): a module's `Manifest` lists the webhooks that it takes
- Amends [0150](0150-store-uploads-as-they-arrive-a-limited-number-at-once.md): large requests to webhooks have places too, so what gives them out is in `web`, for the API of any module

## Context

Another system says that something happened there, such as that a parcel arrived or a payment failed, with a request to an address of the project's: a webhook (#467). Nothing in Bento took one. A module could write a route for it, and had to get all of this right by itself: check the signature over the exact bytes, compare it in a time that tells nothing, refuse a request that somebody recorded, take the same news once, answer within the 3 to 30 seconds that senders wait, and keep what strangers send out of the log. One part forgotten opens a door.

**What a request is good for.** It may come late, twice, or after a newer one. And whoever may write to the sender may have written what is in it, an address included.

**What anyone can do.** The route is open to everybody, and a signature covers the whole request, so all of it is in memory before anybody knows who sent it.

**Where it belongs.**

1. Checks as functions, and a guide. Each module writes its route, its use case, its policy and its refusal of repeats. This is the least work here, and the most in each project.
2. A module of its own that keeps every request, to show it and run it again. It would hold whatever other systems send, people's data included, and have to erase it. The senders keep such a list themselves.
3. The `jobs` module, from a declaration in code, as a feature or a kind of job has. A webhook is one more way to queue a job, beside a use case. That module has the queue, the unique keys and the dead jobs, and it always runs.

**Where the secret goes.** Any sender can be given an address that holds one. But addresses are in the logs of every proxy on the way, and in this server's spans.

## Decision

- **A module declares each webhook in its manifest**, as an `IncomingWebhook`: a feature, which gives it its name and turns it on, how its sender signs, and a function that reads a request and gives the job to queue for it, or none. It writes no route, no use case and no policy. Bento's own modules declare none.
- **The function only reads.** It gets the request and nothing else, so it can look nothing up. The [guide](../guides/take-webhooks-from-other-systems.md) has it take out the ids, and the job read the rest from the sender, at an address that the module knows. So a request only says "look now", and one that is late, old or out of order does no harm. Nothing of a request is kept but what the function puts in the job.
- **One route takes them all: `POST /api/v1/incoming-webhooks/{name}`**, over REST alone, since no sender speaks GraphQL.
- **The checks are in the kernel** (`kernel::webhooks`), which does no I/O, and where what signs later (#239) finds them too: [Standard Webhooks](https://www.standardwebhooks.com), which GitLab speaks from 19.1 on, GitHub, Stripe, Slack, a secret in a header, which is GitLab's older way, and a trait for a check of the project's own.
  - Codes are compared in a time that does not depend on where they differ, a secret in a header too.
  - Where the sender signs the time, a request counts for 5 minutes before and after it. GitHub signs none.
  - A header may hold several signatures, as while the sender changes its secret. One that fits is enough. One of a kind that the webhook does not take is passed over, whatever it says.
  - A header that is there twice counts as missing, since nothing says which of the two the sender wrote.
  - What finds the signatures in a header, and what reads and compares the time, is proved ([how](../guides/prove-a-function.md)).
- **Off until two things are there.** The feature, for everyone or for no one, which an admin turns on and off while the server runs, and which stays for good. And a secret, in the setting `<MODULE>_<NAME>_WEBHOOK_SECRETS`, `ORDERS_PARCEL_NEWS_WEBHOOK_SECRETS` for `orders:ParcelNews`. A webhook that is off, one without a secret and one that no module declares give the same 404, `feature.unavailable`, and the list of what is on for a caller, which everybody may ask for, leaves webhooks out (`Feature::unlisted`). Only while the flags cannot be read does one that has a secret, on or off, answer a 500 instead, so that its sender tries again. Whoever asks just then learns that a module declares it, and no more. Each start names those that are on and have no secret.
- **Two secrets count at once, and no more**, so that one can be changed without losing a request. One of fewer than 24 characters stops the start, as does any that its sender could not have given.
- **The use case asks in this order**: the secret, the feature, the policies, the headers, and only then for the request's text. So a request with a wrong secret in a header, or a time that has passed, is refused before it is read.
- **A policy can ask for more than the secret.** `jobs:ReceiveWebhook` is asked on `urn:bento::jobs:incoming-webhook/<name>`. The built-in `JobsReceiveWebhooks` allows it to everyone, signed in or not, and an admin can put one in its place that names the sender's own addresses (`request:SourceIp`).
- **The answer says what the sender should do.** 200 with `accepted`, `repeated` or `ignored` ends it. 401 `jobs.webhook_refused` and 422 `jobs.webhook_unreadable` will be the same the next time. A 5xx, as while the queue does not answer or nothing can tell whether the webhook is on, or a 429 asks for it again. The 401 never says why. The log does, by a reason that is fixed in the code, once in 5 seconds at most for each webhook and reason, so that a stranger's request cannot hide why the sender's is refused.
  - Slack gets its 200 without a text, because it acts on one: it shows it to [whoever gave a command](https://docs.slack.dev/interactivity/implementing-slash-commands), and has a [window that somebody filled in](https://docs.slack.dev/tools/java-slack-sdk/guides/modals) do what it says.
- **A request has 64 KiB at most, as on any route, or up to 1 MiB where its webhook says so.** Of those over 64 KiB, a process reads 16 at once, and 4 for one caller. One more waits for up to 5 seconds, unread, and then gets a 429, `jobs.too_many_large_webhooks`, if its caller has their share, or a 503, `jobs.webhooks_at_capacity`. A request takes its place once its headers are found right, so that nobody without the secret keeps out a sender that puts it there.
- **`jobs.webhook.requests` counts each request**, by webhook and by what became of it.
- How a delivery is taken only once is [ADR 0228](0228-remember-each-delivery-of-a-webhook.md)'s.

## Consequences

- A module takes a webhook in a few lines, and `kernel::testing::webhook_headers` signs a request as each sender does, for its tests.
- **A webhook can be lost**, as when this server is down for longer than the sender tries. GitHub tries once. So what depends on the news also looks by itself now and then, [on a schedule](0225-run-jobs-on-a-schedule.md).
- **Whoever has the secret can send anything.** A leaked one is changed as above, and its webhook turned off meanwhile, at once.
- **A secret in a header signs nothing.** Whoever reads one request on its way can write others. So the guide prefers a signature wherever the sender offers one.
- **A request of GitHub's that somebody recorded counts again**, as often as they send it under another id: GitHub signs neither its id of a delivery nor a time ([ADR 0228](0228-remember-each-delivery-of-a-webhook.md)). Each time costs one more look at GitHub, until the secret is changed.
- **16 large requests at once take 22 to 27 MiB**, measured on 2027-01-01 with 16 of 1 MiB. Somebody with four addresses can hold all 16 places for as long as a request may take, with no secret, where the sender signs: what it sends cannot be told from a request until all of it is here. Large requests then get a 503 or a 429. Smaller ones, to whichever webhook, go on ([KI-94](../product/known-issues.md)).
- **Once there are tenants, a webhook is the deployment's, and so is its job**, since the sender is nobody's ([ADR 0220](0220-keep-each-tenants-rows-apart.md)). So the deployment's policies alone decide who may send ([ADR 0221](0221-give-each-tenant-policies-of-its-own.md)). Where the text says which tenant the news is about, the function may name it (`NewJob::in_tenant`). Else the job finds out, and queues another for that tenant.
- Another secret takes a restart, until an admin can set one while the server runs (#446).
- Slack checks a new address for its events with a question that wants an answer of its own (`url_verification`), which nothing gives yet. Its other requests are taken.
- A request cut short, by its timeout or by a sender that leaves, is in no count.
- **For a project:** `files_api`'s places are `web::Places` now, for an API of its own that holds much memory for each request.
