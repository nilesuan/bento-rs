# Measure Bento under load

How many requests a build of Bento answers, where its answers slow down, whether it is slower than another build, and whether it stays right with more than it can take. Why it is measured so: [ADR 0241](../adr/0241-measure-load-beside-the-last-release.md).

## Measure a build

With Docker running:

```sh
docker compose up -d postgres
cargo build --release -p server
DATABASE_URL=postgres://bento:bento@localhost:5432/bento cargo run --release -p load-tests
```

It takes a little over two minutes, and nothing else should run on the machine meanwhile. It starts the program that the second command built, on a database of its own that it drops at the end, and prints a report. `--quick` takes some ten seconds: enough to see that all works, and too little to say how fast it is.

It measures only a server that it has started itself, and takes no address. So it cannot be pointed at a server that people use, which it would flood.

## Read the report

**What it handles.** Each connection sends its next request once the last is answered, so this is the most that the server answers in a second, one kind of request at a time. The CPU is the server's own, for each request: of these numbers, it depends least on what else the machine does. It leaves out the time that Postgres takes. Only Linux tells it of another program, and how much memory one holds: elsewhere the report says "not measured".

**Where it slows down.** Requests come in at a steady rate, whether or not the earlier ones are answered, as those of many people do. Each row has more of them. From where more come in than it answers, the server may refuse some, and the row says how many. While it keeps up, an answer takes a few milliseconds. Once more come in than it answers, they queue, and each waits longer than the last: that is the row where the times jump.

**With more than it can take.** What it does with 512 requests waiting at once, how quick it is afterwards, and how long others wait while many people sign in, which is the dearest thing that a stranger can ask for.

The run fails, whatever the machine, where:

- an answer is wrong, or is about another user;
- the server refuses a request that it has room for, or answers one that it has no room for with anything but 503 or 429, or their codes over GraphQL;
- an order that it confirmed is not in the user's list, or is there twice, or one is there that it neither confirmed nor gave up on half way;
- `/health/live` takes over a second while the server is busy, after which Kubernetes, say, would take it for dead;
- a light load stays slower after the flood than it was before;
- the server logs an error.

The report begins with them, and with the machine. What the build beside yours does wrong is there too, and does not fail the run. A server that stops ends the run without a report: the error says which it was, how it ended, and what it logged last. Compare no number with one from another machine, or from another day: compare two builds in one run.

## Compare two builds

Here with the last release, whose tag is `v0.5.0`:

```sh
git worktree add ../bento-0.5.0 v0.5.0
(cd ../bento-0.5.0 && cargo build --release -p server)
DATABASE_URL=postgres://bento:bento@localhost:5432/bento cargo run --release -p load-tests -- \
  --beside ../bento-0.5.0/target/release/bento
```

It measures them in turns, five rounds of each kind of request, in four to five minutes. The last column says what came of it, and the run fails where your build is worse: at least 10% slower, or 10% more CPU for a request, with each of its five rounds worse than each of the other's. "Alike" means that no difference stands out from the noise.

`--bento` names another program to measure than `target/release/bento`. Name one program twice to see how far the numbers of your machine vary by themselves.

## Try a setting

The server gets the settings that it has by default, but for GraphQL, which is on, and the limits on signing up and in, which are off. To see what another setting brings, such as a larger database pool, measure the same program with it and without:

```sh
DATABASE_URL=postgres://bento:bento@localhost:5432/bento cargo run --release -p load-tests -- \
  --set DATABASE_MAX_CONNECTIONS=20 --beside target/release/bento
```

`--set` may be given more than once, and for any setting but where the server and its databases are, and how it logs. Here a better number is as telling as a worse one, and "alike" says that the setting is not worth having for these requests on this machine.

## In CI

The [Load workflow](../../.github/workflows/load.yml) builds `main` and the last release, and measures one beside the other, each week and from Run workflow. Its summary holds the report. It is no required check, since a shared runner is noisy, and since work that is meant to cost makes it fail too. Run it before a release, and say in the changelog what became slower, and why.

## Change what is sent

[`operations.rs`](../../load-tests/src/operations.rs) holds each kind of request, and what a right answer to it is; [`run.rs`](../../load-tests/src/run.rs) which of them are measured (`LOADS`), and an app's mix (`MIX`). Each user signs up and places their first orders in [`target.rs`](../../load-tests/src/target.rs), which also looks for the orders afterwards. In a project that started as a copy of this repository, these are what changes with its modules.
