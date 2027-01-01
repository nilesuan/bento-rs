# 0237. Walk through the whole API with Hurl

- Status: accepted
- Date: 2027-01-01
- Amends [0045](0045-test-in-tiers.md): a pull request that can change the server, and each push to `main`, also walk through the API of the real program, with every service behind it

## Context

No test used the server as its clients do:

- The end-to-end tests in `server/tests/api/` send requests to the whole application, but in memory, with no database, queue, cache or email server.
- The tests of the adapters use each of those services, one at a time, without the application.
- The tests that run the program itself start it with Postgres, and look at how it starts, stops, and keeps what it stores. The job New project starts that of a project with Postgres too, and asks it four things.
- [DAST](0065-test-the-running-server-from-outside.md) sends the running server what a stranger would, and asks only that no answer is a server error.

So nothing tried what lies between these parts: the link in an email that went through the queue and over SMTP, an access token that the cache server says is revoked, or a file that comes back from S3 as it was sent.

On 2026-12-31, the maintainer asked for a test of the full API, as one does with Postman, but in a script, and agreed to some ten main journeys, run on each pull request that can change the server and on each push to `main`. The ways to write them:

- **In Rust**, beside the tests that run the program. It needs no new tool. But each request is then a call to helpers of our own: whoever writes a client in another language cannot read a journey as the requests that it is, and trying a deployed server takes a checkout that compiles.
- **Collections for [Postman](https://github.com/postmanlabs/newman) or [Bruno](https://github.com/usebruno/bruno).** What runs them in a script needs Node.js, which nothing that builds or tests Bento does. A collection of Postman's is one JSON file that its app writes, which is hard to review.
- **Shell scripts with curl and jq.** They would do by hand what the tool is for: keep a value for the next request, wait for an email, compare an answer, and say what was wrong with it.
- **[Hurl](https://hurl.dev)**: one program, under the Apache 2.0 licence, that sends the requests in a plain text file in order, and checks each answer. It reads JSON, keeps values, tries a request again until its answer is right, sends GraphQL and files, and keeps the values that it is told are secret out of what it prints.

## Decision

- **A journey is a file of Hurl in [`server/tests/journeys/`](../../server/tests/journeys/)**: what one or two people do from start to end, as the requests that a client sends, each with what it must answer. There are eleven. Edge cases stay in the tests that run without services, at the lowest level that can show them ([testing](../testing.md#levels)).
- **Each journey makes its own people**, with addresses that no other run has, and takes away the policies, groups and accounts for programs that it makes. So they run all at once, more than once on one database, and against any server that is there to be tested, with Hurl alone.
- **`cargo xtask journeys` runs them, on a laptop as in CI** ([journeys.rs](../../xtask/src/journeys.rs)), and has all that it needs to itself:
  - It starts Postgres, Valkey, RabbitMQ, S3Mock and Mailpit from `docker-compose.yml`, as a Compose project of the run's own, on ports that Docker picks.
  - It builds the program, seeds its database, and starts it on a free port, with secrets made for the run. The program reads neither the caller's environment nor their `.env`.
  - When a journey fails, it prints the request, the answer, what was expected, and the warnings and errors that the program logged. The whole log stays in `target/journeys/`.
  - It takes everything away at the end, also after Ctrl-C, or when it is killed.

  So a run finds nothing that an earlier one left, leaves the developer's own database, queue and inbox alone, and goes on beside another.
- **The program runs with what a deployment of several instances has**: jobs in RabbitMQ, files in S3, and revoked tokens and the counts of attempts in Valkey. It sends emails over SMTP, and has GraphQL and uploads on. Its other settings keep their defaults, but for the limits that count attempts by address, which are off: the journeys all come from one address. `settings.env`, beside the journeys, is what turns on GraphQL and uploads, and where a project says what its own modules cannot do without. A project that took a service out of `docker-compose.yml`, any but Postgres, runs them without it.
- **Hurl comes as its image, pinned by digest**, or is the one on the caller's `PATH`, if that is as new. The archives of its releases hold a program that needs `libxml2.so.2`, which newer Linux systems, GitHub's machines among them, no longer have.
- **CI runs them in a job of its own, API journeys**, in [`pull-request.yml`](../../.github/workflows/pull-request.yml), beside the others: on each push to `main`, and on a pull request that changes code that the server is built from, a journey, `app.toml`, `docker-compose.yml` or the command itself. `cargo xtask affected --github` says so, as `journeys=true`. A change to the docs runs none. The job becomes a required check once it has passed on `main`, as New project did, and a release then needs it.

## Consequences

- **A pull request that can change the server has one more job.** [Its first run](https://github.com/nilesuan/bento-rs/actions/runs/53059869314/job/164303526357), on 2027-01-01 and with nothing in its cache, took 3 minutes 12 seconds: 2 minutes 20 seconds to compile the program, and under 3 seconds to run the journeys. It runs beside the Fuzzing job, which takes longer and which each change to the server's code has, so nobody waits longer for it.
- **The journeys say that the parts work together, not that each is right.** They are few, and each tries one way through. On 2027-01-01, three mistakes were made in the code on purpose, and each failed the journeys that it concerns, and no other: a policy that let everyone read every order failed `place-orders` and `grant-access`, an eraser that kept a deleted user's orders failed `delete-a-user`, and a sign-out over GraphQL that ended nothing failed `use-graphql`.
- **They do not cover** jobs in SQS or Postgres, emails through a provider's API, files in a directory, an identity provider, a read replica, a connection pooler, or more than one instance, which the other tests try in part. S3Mock, Valkey and Mailpit stand in for what a deployment uses.
- **They are examples too**: a client's author can read what to send, in which order, and what comes back.
- **The command needs Docker, with Compose 2.24.4 or later**, whose files can replace a list of another file's (`!override`). On a Mac, where Docker runs containers in a virtual machine, the image reaches the program by the name that Docker has for the Mac, `host.docker.internal`. That was NOT RUN. An installed Hurl needs no such name.
- **Hurl's image is moved by hand**, since Dependabot does not read it: [how](../testing.md#journeys).
- **A project that holds a copy of this repository** has the journeys, and rewrites those that place orders when it takes the example out ([guide](../guides/new-project.md#3-keep-or-drop-the-example-modules)). One that `cargo bento new` made has the command, and no journeys: the command says how to write one.
