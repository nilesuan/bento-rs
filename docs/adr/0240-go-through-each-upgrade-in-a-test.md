# 0240. Go through an upgrade from the last release, and back, in a test

- Status: accepted
- Date: 2027-01-01
- Amends [0045](0045-test-in-tiers.md): a seventh integration, `upgrade`, whose tests start the last release beside this version

## Context

Two releases run at once whenever a deployment takes a new one. The new release migrates while the last one serves, then starts beside it, and the deployment may go back to the last one, on the tables that the new one left ([how to release](../guides/change-the-database-schema.md#releasing)). Meanwhile the two share everything that outlives a request: the tables and the encrypted values in them, the jobs in the queue, the cache server, the files, the tokens that people hold and the cursors of their lists.

What kept that safe was the [rules](../guides/change-the-database-schema.md#the-rules) for migrations. `cargo xtask migrations` reads the statements of a new one, and not what they do: it takes any `-- safe:` reason as written, and cannot tell whether the last release writes rows that a new constraint accepts. Nothing checked the rest of what two releases share, and no test started a program that had been released. Before 0.3.0, 0.4.0 and 0.5.0, the upgrade was tried by hand ([status](../product/status.md#boundary-decision-and-updates)). In between, nobody knew whether it still worked.

The ways to check it:

1. **By hand, before each release**, with scripts, as until now. That finds a fault on the day of the release, in a change that was merged weeks before.
2. **The last release's own tests, on the new tables.** They run its adapters alone. They start no server or worker of either release, and write nothing with the new release that the last one then reads.
3. **Both programs, with requests all the way.**

## Decision

- **`server/tests/upgrade/` takes a deployment from the last release to this version, back, and forward again.** They are the real programs, on one Postgres, one cache server, one folder of files and one mail server, started, asked whether they are ready and stopped as the [deployment procedure](../product/build-and-deployment.md#deployment-procedure) says: `migrate` while the last release serves, then `serve` and `work` of this version, with `DATABASE_RUN_MIGRATIONS=false`.
- **People go on asking at every step.** They sign up, sign in and out, change and reset their passwords, place, cancel and repeat orders, and upload and delete files. Whichever server is ready answers, so one person's requests go to both releases in turn. They keep account of what they were told, and look whether it is still so. An admin has set up before who may do what, a service account and a feature, which every release has to show and to heed.
- **A step ends once each release that is there has done what every kind of request asks for**, and not after some time, so a slow machine tests as much as a quick one. A refusal that the test expects does not count.
- **The test fails if one request does**, if a release shows anything else than what was confirmed before, if an email comes twice or not at all, if what was deleted is still there, if a job dies, or if an error is logged. It says in which step, which release, which request, how often, and what the server logged of the first. Each time the workers change, those that come find jobs that the servers of the other release left: emails, the content of a deleted file, and the data of a deleted user.
- **A second test breaks the tables on purpose**, as a migration might: a column with another name, a new one that has to be filled, a value that the last release does not know, and rows that are gone. The last release has to fail each time, or the first test could pass whatever a migration does.
- **The last release is the newest tag that this version comes after**, or the one that `UPGRADE_FROM` names. The test builds it from the repository, once, into `target/tmp/releases/`. Its image would need no build, but it runs on Linux alone, in Docker, and a project that holds a copy of Bento may publish none. Where nothing has been released yet, there is nothing to test, and the tests say so and pass.
- **What a release asks of a deployment beyond the rollout is in the test too**, in `ASKS` of `releases.rs`: what to set while both releases run, and what to do once the last one is gone for good. 0.5.0 asked for both after 0.4.0, to encrypt what was there ([0180](0180-encrypt-what-must-not-be-readable-with-a-key-for-each-module.md)). So a Required action of the [changelog](../../CHANGELOG.md) is tried before anybody has to take it.
- **A pull request runs these tests when it changes what two releases share**: a migration, an adapter of Postgres, how values are encrypted, or what is in the cache. So they are an integration of their own, `upgrade`, whose files [`integrations.rs`](../../xtask/src/integrations.rs) lists, and which the required job Integration tests runs. Each push to `main` runs them too, and no release is made of a commit that failed there ([0045](0045-test-in-tiers.md)). That run keeps the last release that it built in a cache, for the pull requests.

## Consequences

- A change that only breaks what two releases share in another file, such as what a job carries or a token holds, is found on `main`, after the merge. To ask before, run the tests as [testing](../testing.md#commands) says.
- People in the test ask as a client of the last release does. A change that breaks the API on purpose has to change what they ask too, in the same pull request, and its author then sees what every client has to do during the upgrade.
- Once the last release is built, both tests take about a minute, on a machine with four cores. Where it has to be built first, as in the first run on `main` after each release, they took 4:18 on GitHub's runner, on 2027-01-01.
- What it does not show: how long a migration holds its lock on a large table, since those here have a few hundred rows; modules with databases of their own, and replicas; a deployment without a cache server, where 0.5.0 shares no sign-out yet ([0231](0231-keep-the-list-of-revoked-tokens-in-postgres-without-a-cache-server.md)); S3, SQS and RabbitMQ; people who sign in through an identity provider; GraphQL, which has the same use cases; and an upgrade from an earlier release than the last, unless somebody names it.
- It is in this repository alone. A project that `cargo bento new` made tests its own migrations with the [check](../guides/change-the-database-schema.md#the-check), as before.
