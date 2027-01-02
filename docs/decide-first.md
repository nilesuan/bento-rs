# Decide before you build

Answer these questions before you write a module or a feature, in its issue. The [task form](../.github/ISSUE_TEMPLATE/task.yml) asks for the release on its own, and has a **Decisions** field for the rest. A flag, a record or an eraser that is added once the code is written costs a second round of review, and some choices are hard to take back once they have shipped: an error code, a migration, an operation that clients call.

- **This page adds no rule.** Each question links what settles it, and where the two differ, the linked page is right.
- **"None" is an answer**, and worth a line where a reader would wonder. Leave out what plainly does not apply: a small fix needs none of this.
- **What the linked pages cannot answer is a question for whoever asked for the work**, before the code is written rather than in its review.

## What users get

| Decide | Ask | What settles it |
| --- | --- | --- |
| Release | Does it ship behind a feature, off until an admin turns it on, or for everyone once it is deployed? Behind a feature: what stays as it was while it is off, and what will show that the feature and its checks can go? Or does its flag stay, since not every project wants it? Can some users have it, or only everyone, since the server does the work by itself? | [Rule 15](../AGENTS.md#rules); [put a feature behind a flag](../modules/AGENTS.md#put-a-feature-behind-a-flag); its [rollout](architecture.md#rollouts), which says whether it is on for everyone; the count of [its checks](guides/observability.md#what-is-recorded), which says how often it is asked for, and on |
| Operations | Which REST route and which GraphQL field call it, and what are they named? If it gets only one, why? Does it hash or check a password, or send an email? Then its GraphQL field is guarded by `Costly` | [Rule 9](../AGENTS.md#rules); [naming](conventions.md#naming); [the routes there are](architecture.md#http-surface), and [the fields](../server/schema.graphql) |
| Clients | Can a client that works today fail after it? Then the old shape is deprecated first, and removed in a later release | [What the API promises its clients](adr/0037-what-the-api-promises-its-clients.md); [how CI checks a REST change](adr/0090-fail-a-change-that-breaks-a-rest-client-unless-it-says-so.md) |
| Errors | In which new ways can it fail, and with which code each? What happens when two callers do it at once, or one does it twice? A code that has shipped never changes | [Rule 6](../AGENTS.md#rules); [errors](conventions.md#errors); [changes that race](conventions.md#domain-modelling) |
| Lists | Does it return a list that grows with use? Then it comes a page at a time: in which order, and filtered by what? | [Page a list](../modules/AGENTS.md#page-a-list); [lists](conventions.md#lists) |

## Who may use it, and how much

| Decide | Ask | What settles it |
| --- | --- | --- |
| Who may | Which action does it ask for, on which resource? Who may take it before an admin changes any policy: callers without a token; every signed-in user, on what is theirs; a role, such as `support`; service accounts; or only admins? Is anyone else told that they may not (403), or that it does not exist (404)? | [Rule 13](../AGENTS.md#rules); [add an action or a policy](../modules/AGENTS.md#add-an-action-or-a-policy); [authorization](conventions.md#authorization) |
| Records | Does it change who may do what, or something else that only admins may change until a policy says otherwise? Then each change leaves a record of who made it and when, kept for good. Can someone change another user's data with it? Then that leaves one too; users who change their own leave none | [Who may do what](adr/0041-record-changes-to-who-may-do-what.md); [what admins do](adr/0049-record-every-admin-action.md); [what someone does to another user's data](adr/0054-record-what-someone-does-to-another-users-data.md); [how to record it](guides/add-a-module.md#7-record-who-changes-what) |
| Limits | What is the longest text, the largest file or the longest list that it takes? How often may one caller do it, above all where it checks a secret, sends an email or costs much work, and what stops them there? | [Domain modelling](conventions.md#domain-modelling); [the limits on a request](architecture.md#http-surface); [the limits on attempts](adr/0038-limit-attempts.md), which a new flow that checks a password or a client secret, or sends an email, gets too; [what has no limit yet](architecture.md#not-included-yet) |

## What it keeps

| Decide | Ask | What settles it |
| --- | --- | --- |
| Module | Does it fit a module there is, or is it a capability with data of its own, and so a new one? What is a new one called? Its schema, its resources, its actions and its error codes all carry the name, and codes that have shipped never change. What does it need from other modules? It asks for that through a port of its own, which `server` bridges | [Modules](architecture.md#modules); [naming](conventions.md#naming); [rules 3 and 4](../AGENTS.md#rules); [add a module](guides/add-a-module.md) |
| Data | Which tables and columns does it add, in its module's own schema, with keys made of UUIDs? Does the previous release keep working while the migration runs, and after a rollback? Which reads must be current, and which may lag a moment, or come from a cache? | [Rules 4, 10 and 16](../AGENTS.md#rules); [change the database schema](guides/change-the-database-schema.md); [cache what a module reads](guides/cache-what-a-module-reads.md) |
| Users' data | What does it keep about a person, an id included? What is it for, who can read it, and who else is it sent to? What erases it when the user is deleted? | [Erase a deleted user's data](guides/add-a-module.md#6-erase-a-deleted-users-data); [the data inventory](product/privacy.md#data-inventory), which says so for each kind of data |
| Retention | Which rows pile up with use, and stop being needed? How long after that are they deleted? | [Retention](conventions.md#retention) |
| Secrets | Does it take, make or keep a password, a token or a client secret? Then only a hash of it is stored, so that nothing can show it again. Does it keep what has to be read back, but by nobody who gets hold of the database, such as another service's token, someone's tax number, or another thing about a person? Then that is encrypted, and is found by its whole value alone. Neither is ever logged | [Rule 14](../AGENTS.md#rules); [encrypt sensitive data](guides/encrypt-sensitive-data.md) |

## How it runs, and how you will know

| Decide | Ask | What settles it |
| --- | --- | --- |
| Background work | What can wait, or must happen even if what it calls is down? That is a job: is it safe to run twice, which failures may pass and which never will, and what does an admin do with one that died? Does it begin at set times, and not with a request? Then what does one run do for the times that were missed? | [Jobs](conventions.md#jobs); [run work in the background](guides/run-work-in-the-background.md), and [on a schedule](guides/run-work-in-the-background.md#run-a-job-on-a-schedule) |
| What it needs | Does it take a new setting, crate or outside service? What is the setting's default, which layer uses the crate, and what happens while the service is down? | [Configuration](architecture.md#configuration); [add a dependency](../AGENTS.md#add-a-dependency); [add or swap an adapter](../modules/AGENTS.md#add-or-swap-an-adapter); [what each command needs as it starts](../server/AGENTS.md#rules) |
| Telemetry | What will show that it works, and that it is used, over REST and over GraphQL? Which event, span or metric does that take, beside what is recorded already? None may hold a secret or personal data | [What is recorded](guides/observability.md#what-is-recorded), and [what is not measured](product/observability-plan.md#what-is-not-measured); [record your own](guides/observability.md#record-your-own) |
| Proof | Does pure code of its own decide who may do what, match or read what a caller sent, or compute a limit? Then what does that code promise for every input, in a contract that Verus proves where it can? | [Rule 17](../AGENTS.md#rules); [prove a function](guides/prove-a-function.md) |
| Documents | Does it change the architecture, a rule or the stack, or choose between real alternatives that someone will question later? Then it needs a decision record. Which docs change with it, the product's included, and what does the changelog tell a project to port? | [Definition of done](../AGENTS.md#definition-of-done); [decision records](adr/README.md) |

What a business wants to learn from its users is a project's own question. Bento has [no product analytics](product/register.md#applicability-and-combinations): a project counts what it needs, such as orders by channel, as [record your own](guides/observability.md#record-your-own) shows, and never by user.

## An example

The guide to [adding a use case](guides/add-a-use-case.md) lets users and admins rename a user. These answers, in its issue, would settle it before the code:

- **Release:** for everyone, as soon as it is deployed.
- **Operations:** `PATCH /api/v1/users/{id}` and the `renameUser` mutation. Neither is costly.
- **Errors:** none new. A bad name is `users.invalid_name`, and a user who is not there `users.not_found`, as before.
- **Who may:** a new action, `users:UpdateUser`, on the user. Every signed-in user may rename themselves, through `UsersSelfService`, and admins anyone. Someone who may only read the user gets a 403. Anyone else who is signed in gets the 404, and a caller without a token a 401.
- **Records:** a rename of someone else, in `users.changes`. A user's rename of themselves leaves none.
- **Users' data:** the name is kept already, and goes with the user. The record of a rename by someone else keeps both people's ids for good, so the change adds it to the records in the [data inventory](product/privacy.md#data-inventory).
- **Telemetry:** nothing new. The REST route's requests are measured already, by method, route and status, and GraphQL's mutations together, by the code of the error they end with. No metric tells this mutation from the others, which will do here.
