# 0241. Measure load beside the last release, with a program of our own

- Status: accepted
- Date: 2027-01-01

## Context

Nobody knew how many requests Bento answers, nor what it does with more: the [test report](../product/test-report.md) said NOT RUN (GAP-05), and the [nonfunctional requirements](../product/nonfunctional-requirements.md) Not measured (NFR-13). A change could halve the speed of every list, and each check would pass. A server that loses an order, or answers with somebody else's, only while a hundred requests run at once would pass too: the tests send one request after another.

A number by itself says little. The same program, on the same code, answers twice as much on one machine as on another, and a shared runner changes from one minute to the next. So a limit in a check, such as "3,000 a second", would fail for the machine and pass for the code.

What could send the load:

- **k6, oha, wrk, Vegeta or Gatling.** Each sends requests well, and is one more thing to install and to keep up to date. None starts two builds, each on a database of its own, measures them in turns and compares them, nor looks for each confirmed order afterwards: that would be a script around the tool, in another language, that no check here reads. k6 also runs JavaScript for each request, on the machine that it shares with the server.
- **Criterion, or `cargo bench`.** They time a function, not a server with a database. And `cargo bench -p server` builds the `bento` that it runs with the features that the tests ask of the crates, such as tokio's clock that a test can stop: it would measure a program that nobody ships.
- **A program of our own**, in Rust, on hyper's client, which is in the workspace already.

## Decision

- **`load-tests/` holds the load tests**, a package of the workspace with one command, `cargo run --release -p load-tests`. It measures the `bento` that `cargo build --release -p server` made, as the image's is made, which it runs as it finds it. It depends on no other crate of the workspace, and none on it, which `cargo xtask architecture` holds, so that nothing it is built with changes what it measures.
- **It starts the server itself**, on a new database next to `DATABASE_URL`'s, with the program's own settings but for GraphQL, which is on, and the limits on signing up and in, which are off. It takes no address, so nobody points it at a server that people use.
- **It compares two builds on one machine, in turns**, never a number with one that was written down. The baseline of a release is the release itself, built again with the same Rust. Each of five rounds sends each kind of request to both, and the one that goes first changes. A build counts as slower when it is at least 10% slower at a kind of request, at the middle of its rounds, and each of its rounds was slower than each of the other's: in requests answered in a second, or in the CPU time that the server took for each, which a busy neighbour changes less.
- **An answer's time counts from when its request came in**, where requests come at a steady rate, whether or not one could be sent at once. Counted from when it was sent, as many tools do, the wait would show nowhere, just when a server is behind.
- **It reads each answer, and looks for what must hold at any speed**, which fails the run on any machine:
  - each answer is right, and about the user who asked;
  - with no more than it can take, the server refuses nothing. With more, it may answer 503 or 429, or their codes over GraphQL, and no other error;
  - each order that it confirmed is in its user's list once, and no other order is, unless the server gave up on it half way;
  - while 512 requests wait, `/health/live` answers within a second, which is what Kubernetes gives a probe by default;
  - after that, a light load is answered as quickly as before;
  - the server logs no error.
- **[`load.yml`](../../.github/workflows/load.yml) measures `main` beside the last release each week**, from Run workflow, and on a pull request that changes the load tests. It reports and never gates, as `mutants.yml` does ([ADR 0069](0069-report-the-mutants-no-test-catches.md)): it is no required check, `ci.yml` does not call it, and no release waits for it. It fails on what the load tests fail on, and GitHub then tells the maintainer.

## Consequences

- **A change that makes Bento slower shows within a week**, and before a release whoever prepares it runs the workflow. Work that is meant to cost, such as a check that was missing, fails it too, until the next release is the one that it is measured beside: the changelog then says what it costs.
- **A target for how fast Bento is stays each project's** (NFR-13). The load tests say how fast it was, where, and what changed.
- **Its numbers hold for the machine that it names**, which the server, Postgres and the load share. Real ones have a network between them, and a database with more in it.
- **It knows the API by three things**: the requests in `operations.rs`, the sign-up and the list of orders in `target.rs`, and the settings in `server.rs`. A release whose API or settings differ there cannot be measured beside this one until they are told apart. A project that starts as a copy of this repository changes them with its modules; one that `cargo bento new` makes has no load tests yet.
- **What it does not do:** run for hours, take Postgres or Redis away, or send uploads, webhooks or jobs.
- On 2026-12-31, on a container with four cores of an Intel Xeon at 2.1 GHz, `7cc6503`, whose code is 0.5.0's, was measured beside itself: no kind of request differed by more than 5%, in requests a second or in CPU time.
