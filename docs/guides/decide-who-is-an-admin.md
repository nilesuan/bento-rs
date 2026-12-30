# Decide who is an admin

An admin may do everything: read what belongs to anybody, and make somebody else an admin too. The same goes for whoever may write policies, give roles, or make client secrets for a service account that is one. This guide keeps that to the people whom you chose: few get to write to the database, you look at who has that power now, and, where you want it strict, your settings list who may have it.

[The first admin](../product/runbook.md#rb-02-give-the-first-admin-a-role) is made with `bento grant-role`. In development, use `cargo run -p server -- <command>` in place of `bento <command>`.

## 1. Let few write to the database

Bento signs who may do what, so nobody makes themselves an admin with a statement of SQL ([ADR 0182](../adr/0182-count-only-the-rows-that-bento-signed-where-they-give-access.md)). But whoever can write there can still delete, put back a row that was right once, or change what no signature covers, such as what an order costs. So give each login what it needs, and no more:

| Who connects | What the login may do |
| --- | --- |
| The instances, and the commands that you run once, such as `bento grant-role` | Read, add, change and delete rows. It owns no table, so it cannot change one |
| `bento migrate` | Own the modules' schemas. Nothing and nobody else gets this login |
| Reports, dashboards, and people who look something up | Read, and only what they need |
| Backups | Read everything |

The SQL for the first two is in [two database roles](../product/build-and-deployment.md#two-database-roles). A login for reports about orders takes this in each database that it reads, run by the login that `migrate` uses, once an administrator has made the role with `CREATE ROLE app_reports LOGIN;` and `\password app_reports`:

```sql
GRANT USAGE ON SCHEMA orders TO app_reports;
GRANT SELECT ON ALL TABLES IN SCHEMA orders TO app_reports;
-- And on the tables that later releases add:
ALTER DEFAULT PRIVILEGES IN SCHEMA orders GRANT SELECT ON TABLES TO app_reports;
```

For backups, an administrator runs `GRANT pg_read_all_data TO app_backup;`. Whoever has that login reads people's names and addresses, so treat it, and the backups, as you treat the server's own.

Nobody opens `psql` with the server's login, or the one for `migrate`, to look something up. When somebody who had one of them leaves, [change its password](../product/runbook.md#rb-08-rotate-a-secret), and where they may have used it, [change the keys](encrypt-sensitive-data.md#4-change-the-keys) too.

## 2. See who is an admin

`bento admins`, with the settings of the instances, prints a line for everyone who may do everything, or change who may do what:

```text
user 019b6a52-…	-	every action by the policy AdministratorAccess of the role admin
user 019b6a77-…	-	access:AssignRole, access:RevokeRole by the policy HelpDesk of the group support
service account 019b6b03-…	-	every action by the policy AdministratorAccess
```

- **Who.** `GET /api/v1/users/<id>`, or `/api/v1/service-accounts/<id>`, says whose id it is. A line that begins with `every user`, `every service account` or `everybody without a token` stands for all of them, since they have a role that nobody gives them, and such a policy is on it. Take that policy off at once, unless you meant it.
- **Whether [the list in your settings](#3-list-the-admins-in-your-settings) has them**: `on the list`, or `not on the list`. Without a list, that is a `-`.
- **What they may do, and by which policy, role and group.** Each way is there, with a `;` between them, so you see all that has to go when they are to be an admin no more. It says too much rather than too little: what a `Deny` forbids them, or a condition leaves out, is not taken off.

**What is not signed is marked.** With `APP_ENCRYPTION=both`, a way ends in `(counts without a signature: …)` where something other than this release gave that power. That is so for everything that a release before 0.5.0 wrote, so look at each line, and take away what should not be there, before `bento keys rotate --all` [signs it all](encrypt-sensitive-data.md#2-bring-a-database-that-was-used-without-encryption). With `on`, it ends in `(does not count: …)`: somebody changed the database, and it gives them nothing. [Put it right](../product/runbook.md#cybersecurity-procedure-selection).

Where a row has no signature at all, no command starts with `on`, this one neither, and the error names the table. The [runbook](../product/runbook.md#cybersecurity-procedure-selection) has the SQL after which each starts again, and none of these rows counts. Do not run the command with `both` instead: [on a database that has had `on`](encrypt-sensitive-data.md#1-set-the-root-key), that is for a change of the setting alone.

**It ends with an error where the list may leave something open**, below all that it found. `cannot be read <id>` is somebody of whom it could not read whether they are a user, a service account or nobody: the log says why. `these are not all` means that it ran out of time, `APP_REQUEST_TIMEOUT_SECS`, as when somebody has added very many rows: give it more for this once. `user and service account <id>` is an id that a user has, and that a service account has or had once. No two get the same one from Bento, so somebody added one of them to the database, most often the user, to do what the other may. The [runbook](../product/runbook.md#cybersecurity-procedure-selection) says how to be rid of them.

## 3. List the admins in your settings

Without this, an admin makes another one with one request, which suits most projects. Set the list where nobody should become an admin unless somebody changes the deployment: where many can write to the database, where former admins may have kept a copy of it, or where a second person reviews each change of the settings.

`ACCESS_ADMINS=<id>,<id>` holds the ids of the users, and of the service accounts, that may be admins. Every process gets the same ([ADR 0183](../adr/0183-list-who-may-be-an-admin-in-the-settings.md)). For everybody who is not on it:

- a policy statement that allows every action does not count;
- nothing lets them change policies, roles, groups, who holds them, service accounts or their secrets. A service account still [rotates its own secrets](call-the-api-from-another-service.md#6-rotate-its-secrets).

Everything else works as before. The list alone gives nothing: an admin needs the role as well.

**To begin**, run `bento admins`, and put the ids of those who should stay on the list. Whoever gives roles, looks after groups or makes service accounts belongs on it too, even if a policy lets them do no more than that. Restart every instance with it, and run `bento admins` again, with the same settings. Take the role away from each that is `not on the list`.

**To add an admin:**

1. The person reads their id with their own token, and gives it to you as [RB-02](../product/runbook.md#rb-02-give-the-first-admin-a-role) says. The first admin does so too, since they can sign up before the list has them.
2. Add the id to `ACCESS_ADMINS`, and restart every instance.
3. `bento grant-role <id> admin`, or another admin gives the role over the API.

In the other order, the command refuses, names the setting and changes nothing. The API gives the role, which then lets them do nothing of an admin's until the id is on the list.

**To take one away:**

1. Take away what makes them an admin, such as with `DELETE /api/v1/users/<id>/roles/admin`. That holds from their next request, without a restart. `bento admins` then says that they hold `nothing that gives an admin's power`, or by which way they still do.
2. Take the id off the list with the next deployment, and do not wait long. While it is there, the list does not stop them from putting back their rows from before.

**When an admin gets a 403** with `authorization.denied`, the answer does not say why. Compare their id with `bento admins`, and see that the instance has started again since the list changed: as it starts, it logs how many ids the list has. An empty variable counts as none set: then there is no list, and no such line.

**It does not stop:**

- somebody who signs in as a person on the list, with their session, their password or a link that was sent to them. Keep [`APP_ENCRYPTION`](encrypt-sensitive-data.md) on, which keeps whoever can write to the database from making one of those. One way is left where this server keeps the passwords, until addresses are encrypted too ([#461](https://github.com/nilesuan/bento-rs/issues/461)): they change an admin's address to their own, or add a user with an address of their own and the id of a service account that is an admin, and ask for a new password;
- whoever can change the settings, or run a command with them;
- a policy that allows much, and leaves out one action. It is a policy like any other, and shows whoever has it all that it allows. But it does not let them change who may do what.

**In a module of your own**, mark each action with which somebody could give themselves, or another, more than they have, such as one that lends an account to somebody:

```rust
pub const LEND_ACCOUNT: Action = Action::new("billing:LendAccount").decides_access();
```

Whoever is not on the list is then refused that too, and `bento admins` names who may do it.
