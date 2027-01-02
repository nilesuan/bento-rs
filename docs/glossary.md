# Glossary

The words that have a meaning of their own in Bento: in its docs, its code and its API. It is for whoever builds on Bento, or runs what somebody built on it. A word that means the same here as everywhere, such as cache or JWT, is left out.

**Planned** marks what does not exist yet: it has no date, and may still change ([roadmap](product/roadmap.md)). Some words [mean more than one thing](#words-with-more-than-one-meaning), and [the codes in the docs](#codes-in-the-docs), such as KI-12, have a table of their own.

## People and programs

| Word | What it means |
| --- | --- |
| **System admin** | An admin of a whole [deployment](#projects-and-releases): turns features on, decides who may do what, and may read and change what belongs to anybody. As a rule, that is whoever has the role `admin` ([who else](guides/decide-who-is-an-admin.md)). The other docs, the code and the API just say **admin**, since there is no other kind yet. |
| **Tenant admin** | **Planned**, with tenants. An admin of one tenant alone: decides who belongs to it and what they may do there, and sees nothing of any other tenant. System admins will create the tenants, and still decide which features are on, but see no tenant's data unless a policy lets them. |
| **Tenant** | **Planned** ([#88](https://github.com/nilesuan/bento-rs/issues/88)). One of several organizations that a deployment serves, such as each company that is your customer, with people, roles and data of its own. Today a deployment has one set of them all. [A group for each customer](guides/change-the-default-policies.md#let-a-customer-decide-for-their-own-people) gives its people policies of their own, but only a deployment for each keeps their data apart. |
| **Operator** | Whoever deploys the server and keeps it running. They hold its settings, and run [the program's commands](#projects-and-releases), which no policy holds back. It is not a role in Bento: the same person is often a system admin too. |
| **The system** | Bento itself, where nobody who signed in is acting: as the server starts, in background jobs, and in the commands that an operator runs. It may do everything, and no request can pass for it. A system admin is not the system: they sign in, and policies say what they may do. |
| **User** | A person who has an account, with an email address and a name. Modules refer to a user by an id. |
| **Service account** | An account for a program, such as another service of yours. It [signs in](guides/call-the-api-from-another-service.md) with a client secret instead of a password. |
| **Connected app** | An app that a user let into their account, such as an AI assistant. It acts as that user, who can disconnect it at any time. It is off until [a setting and a system admin turn it on](guides/let-people-connect-apps.md), and no part of the API takes its token yet, so for now every app is refused ([#422](https://github.com/nilesuan/bento-rs/issues/422)). |
| **Caller** | Whoever sent a request: a user, a service account or, without a valid access token, somebody **anonymous**. In the code it is an `Actor`, which can also be the system. |
| **Principal** | A user or a service account, as the one that roles, groups and policies are given to. |
| **Owner** | The user that something belongs to, such as whoever uploaded a file. In the example module `orders`, that is the **customer** who placed the order. |
| **Identity provider** | A service that keeps the accounts in place of Bento, such as Auth0, Entra ID or Keycloak. People sign in there, and Bento [checks the token](guides/use-an-identity-provider.md) that they come back with. There are no service accounts and no connected apps then. |
| **Maintainer** | Whoever decides about Bento itself, and releases it ([who decides what](../GOVERNANCE.md)). They have no part in what others build on it. |
| **Agent** | A coding agent, such as Claude Code, which works on the code by the rules in [AGENTS.md](../AGENTS.md). An AI assistant that uses the API for somebody is a connected app. |

## Signing in

[Who is calling](architecture.md#who-is-calling) has the details. The last four of these words are as described where Bento keeps the accounts. Where an identity provider does, sessions and tokens are the provider's, and there are no client secrets.

| Word | What it means |
| --- | --- |
| **Authentication** | Finding out who is calling. The module `identity` does it. |
| **Authorization** | Deciding what the caller may do. The module `access` does it, whenever a use case asks. |
| **Session** | One sign-in of a user, with every token that came of it. It ends when they sign out, or change or reset their password, or an operator corrects their address, or after 30 days without use, by default. A connected app has a session of its own. |
| **Access token** | What a client sends with each request to show who is calling. It works for 15 minutes, by default. |
| **Refresh token** | What a client trades for a new access token and a new refresh token, so that nobody has to enter a password again. It works once. If it comes a second time, somebody may have copied it, so the session ends. |
| **Client secret** | The password of a service account. Bento makes it, shows it once, and lets it expire, after 90 days by default. Two can work at once, so that a program can replace its own. |

## Who may do what

[What they may do](architecture.md#what-they-may-do) has the details.

| Word | What it means |
| --- | --- |
| **Policy** | A JSON document, in the grammar of AWS IAM, that says what may be done, and what may not. It applies to whoever it is attached to. What no policy allows is refused, and one that denies something wins over any that allows it. |
| **Statement** | One part of a policy: it allows or denies some actions on some resources, under conditions if it has any. |
| **Action** | One thing that somebody may be allowed to do, such as `orders:CancelOrder`. |
| **Resource** | What an action is done to, such as one order. Policies call it by its **URN**, such as `urn:bento::orders:order/<id>`. The place after `urn:bento:` is for the id of the tenant whose the resource is, and empty for what belongs to none. |
| **Condition** | What else must be true for a statement to apply, such as that the order is the caller's own. It tests a **condition key**, such as `orders:CustomerId`. |
| **Role** | A name, such as `support`, for what some people may do. You attach policies to it, and give it to users, service accounts and groups. |
| **Group** | Users and service accounts that get the same roles and policies. A group holds no other group. |
| **Attach**, **detach** | To put a policy on a role, a group, a user or a service account, or to take it off again. It applies from their next request. |
| **Grant** | Something that somebody was given: a role, a policy, or a place in a group. |
| **Built-in** | A role or a policy that comes with the code, such as `admin` or `AdministratorAccess`. Over the API, nobody can edit or delete one, but a system admin can attach policies to a built-in role, and detach them. A newer release brings each up to date as it starts. |
| **`authenticated`**, **`service`**, **`anonymous`** | Three built-in roles that nobody has to be given, also called **implicit**. Every signed-in user has the first, every service account the second, and every caller without a token the third. |
| **Default policy** | A built-in policy that comes attached to one of those three, such as the one that lets people change their own password. A system admin can [change what applies](guides/change-the-default-policies.md), for everybody or for some. |
| **Record of a change** | Who did what to which resource, and when. The modules that come with Bento leave one for each change of who may do what, for the other things that only admins do, and for each time that somebody cancels or deletes what is another user's. In a module of yours, [that is yours to write](guides/add-a-module.md#7-record-who-changes-what). Reading leaves none. Nothing in Bento changes or deletes a record. System admins read them all in one **list of changes**, the **audit log**, which leaves out what `identity` recorded of accounts and secrets before an identity provider kept the accounts. |

## What is on, and for whom

[Switches](architecture.md#switches) and [feature flags](architecture.md#feature-flags) have the details.

| Word | What it means |
| --- | --- |
| **Switch** | Turns an API, such as GraphQL, or a whole module, such as `files`, on or off. The operator sets it, in `app.toml` or in a variable, and the server reads it as it starts. |
| **Feature**, or **feature flag** | A new or an optional part of a module, such as `orders:Reorder`, that a system admin or an operator turns on and off while the server runs. It is off until then, and does not exist for a caller it is off for. It says what is released. Who may use it is for policies to say. |
| **Rollout** | Who a feature is on for: everyone, a share of the users, or the users that it names. |
| **Lasting** | A lasting feature keeps its flag for good, because some projects never want it, or because a system admin must be able to stop it at once. The flag of any other is deleted from the code once the feature is on for everyone and has proved itself, and the feature stays on. |
| **All or nothing** | Such a feature is on for everyone or for nobody, because the server itself does the work. |
| **Setting** | A variable that the server reads as it starts, such as `DATABASE_URL` ([all of them](architecture.md#configuration)). No setting turns a feature on. |

## Work in the background

[Run work in the background](guides/run-work-in-the-background.md) has the details.

| Word | What it means |
| --- | --- |
| **Job** | Work that is done apart from the request that asked for it, such as sending an email. It is tried again if it fails. Now and then one runs twice though it did not fail, so a second run must do no harm. |
| **Kind** | What sort of work a job is, such as `notifications:SendEmail`. The module that declares a kind has its **handler**, the code that does the work. |
| **Queue** | Where jobs wait: in Postgres, SQS or RabbitMQ. |
| **Worker** | What takes jobs from the queue and runs them. It runs beside the API in each server, or alone, as `bento work`. |
| **Schedule** | The times at which a kind of job runs by itself, such as each day at 06:30 UTC. A module declares it in its code. It is off until a system admin or an operator turns on the feature that it is behind, unless the module says that it always runs. |
| **Try** | One run of a job. After each that fails, the wait for the next is longer. By default, a job has 10 tries. |
| **Lease** | How long a job belongs to the worker that took it. If that worker stops, the job is due again once the lease is over, or sooner. |
| **Put off**, **passed over** | The job goes back to wait, and loses no try. It is put off when what it needs asks it to wait, and passed over by a worker that does not know its kind, such as one that only a newer release has. |
| **Dead job** | A job that was given up on: after its last try, after an error that no other try would change, or after a day of being passed over. It is kept for a system admin or an operator to retry or delete, for 90 days by default. One that erases a user is kept until they do. |
| **Webhook** | An address at which another system, such as GitHub or Stripe, tells this one that something happened. A module declares it. It takes nothing until an admin turns its feature on and it has a secret. [Take webhooks from other systems](guides/take-webhooks-from-other-systems.md) has the details. |
| **Delivery** | One message that came to a webhook. Who sent it is checked first. The same delivery counts once, however often its sender tries again, and what is left of it is a job that holds ids alone. |
| **Outbox** | The table where each email waits until it is sent or given up on. An email is tried 8 times, over 16 to 32 minutes, so a short outage of the mail server loses none, and a longer one may. |
| **Sweeper** | What deletes, every hour, the rows that were kept long enough. How long that is, is their **retention period**: 30 days for a sent email, by default. |
| **Erasing a user** | Deleting an account, and with it, in a job, what every module holds about the user. A module that keeps such data, yours too, needs an **eraser** for it, since nothing else erases it. [Some things stay](architecture.md#erasing-a-user), such as the records of changes. |

## Data, files and keys

[Data](architecture.md#data) and [encrypt sensitive data](guides/encrypt-sensitive-data.md) have the details. The last four of these words are as described while `APP_ENCRYPTION` is `on`, as by default. With `off`, everything is stored readable, and nothing is signed. `both` is for the time of a change between the two, and keeps most of it readable too. With either, every row counts, whoever wrote it.

| Word | What it means |
| --- | --- |
| **Central database** | The Postgres database that every module uses, unless a setting gives it one of its own. |
| **Schema** | A module's own part of a database, which holds its tables. No other module reads or writes there. |
| **Migration** | A file of SQL that changes a module's tables, and runs once in each deployment. The release that is still running has to go on working while it does. Once merged, a migration is never edited. |
| **Writer**, **reader** | The writer is the database that takes every change. The reader answers what may be a moment old, such as lists: it is a **replica**, a copy that follows the writer, or the writer itself where there is none. |
| **File** | What a user uploaded: a **record** in the database, with its name and its owner, and its **content**. |
| **Blob store** | Where the contents of files are: a directory, or S3. |
| **Root key** | The secret that opens the keys of all modules. It is a setting, `APP_ENCRYPTION_KEY`, and never in the database. Without it, what is encrypted is lost, everyone's password, address and name too, and what is signed counts for nothing. So keep a copy, apart from the backups of the database. |
| **Module's key** | What a module encrypts and signs its rows with. The module makes it, and keeps it in the database, locked with the root key. |
| **Rotate**, **relock** | To rotate a module's key is to make a new version of it, and to write the module's rows anew with that. To relock the keys is to lock them with a new root key. |
| **Key exchange** | How both ends of an encrypted connection agree on a key as it begins, without telling it to whoever listens. That key is for this connection alone, and has nothing to do with the root key. A large quantum computer could undo the older ways, and so read a connection that somebody recorded years before. |
| **Post-quantum** | Of a key exchange: no quantum computer is known to undo it. Bento asks first for such a one on every encrypted connection that it opens, and gets it where the other end has one too. Postgres does once [it is set up for it](guides/run-the-image.md#2-run-it-with-docker). |
| **Encrypted** | Nobody can read it who has only the database, or a backup of it. Everyone's address and name are encrypted, and so are the hashes of passwords, the names of files, what background jobs carry, and each email. |
| **Fingerprint** | What a row is found by where its value is encrypted, such as a person by their address: a code that only the module's key can make of that value. |
| **Signed** | Anybody with the database can read it, but what they change or make up there does not count. Policies are signed, and so are roles, and who holds them. |
| **Counts** | Of what is encrypted or signed, only what Bento itself wrote counts. A row of it that somebody made up or changed gives nobody anything, and the log names it. Whoever can write to the database can still [do harm](guides/decide-who-is-an-admin.md#1-let-few-write-to-the-database), such as by putting back a row that was right once, or by changing what is neither encrypted nor signed, such as what an order costs. |

## How the code is put together

[Architecture](architecture.md) has the details, and [conventions](conventions.md#naming) says how each thing is named.

| Word | What it means |
| --- | --- |
| **Modular monolith** | One program, made of modules that are kept as separate as services would be. |
| **Module** | A part of the program with one job, such as `users` or `orders`. It has its own code and, where it needs them, its own tables and its own part of the API. It depends on no other module. |
| **Layer** | A part of a module, in a crate of its own. `domain` holds the rules of the business, `application` the use cases, `infrastructure` what talks to databases and other services, and `api` the REST routes and GraphQL fields. A module that offers something to others has `contracts` too. |
| **Inner layer** | `domain`, `application` and `contracts`, and the crate `shared/kernel`. None of them reaches a database, a network or a file itself. By the **dependency rule**, outer layers depend on inner ones, never the other way round. |
| **Use case** | One thing that a caller can do, such as `PlaceOrder`. REST and GraphQL run the same one, and it asks whether the caller may. |
| **Port** | What a module needs from outside, written as a Rust trait, such as somewhere to keep orders. |
| **Adapter** | Code that fulfils a port, such as with Postgres or, in tests, in memory. |
| **Contract** | What a module offers to other modules, as traits and plain data, such as `UserDirectory` of `users`. |
| **Bridge** | Code that answers one module's port with another module's contract, so that neither has to know the other. |
| **Program** | The binary that you build and deploy: your modules, plugged into the framework. Its code is in `server/`. |
| **Framework** | Bento itself, as what modules plug into. It is also the name of one crate, which puts Bento's own modules together and runs the program. |
| **Kernel** | The crate `shared/kernel`: what every module needs, such as the type that says who is calling. It does no I/O. Beside it, `shared/platform` has what talks to databases and caches, and `shared/web` what every API shares. |
| **Composition root** | The one place that chooses an adapter for each port: `server` for your modules, `framework` for Bento's own. |
| **Manifest**, **host**, **parts** | How a module plugs in. Its manifest says what it is, such as its name and its features. The host is what the framework hands it, such as its database. Its parts are what it gives back, such as its routes. |
| **Wire type** | The shape in which the API takes or gives something, such as `OrderDto`. REST and GraphQL share it. |
| **Error code** | A fixed name for something that went wrong, such as `users.email_taken`, for clients to go by. Once released, it never changes. |
| **Page**, **cursor** | A list that can grow long comes in pages. A cursor is the mark that leads to the next one, or to the one before. |
| **Snapshot** | A file that holds what the program is now: its API, in `server/schema.graphql` and `server/openapi.json`, its built-in roles and policies, in `server/built-ins.json`, or how many queries each list makes of the database, in `server/queries.txt`. A test fails while the code differs from it, so each change shows in the pull request. |
| **Journey** | What somebody does with the API from start to end, such as signing up, as the requests that their client sends. Each is a file that [runs on the real program](testing.md#journeys). |

## Projects and releases

| Word | What it means |
| --- | --- |
| **Project** | What somebody builds on Bento, in a repository of their own. |
| **Package** | One of the crates that Bento is released as, such as `bento-kernel`. `cargo bento new` makes [a project that takes them](guides/new-project.md), and `cargo bento update` brings it to a newer release. 0.5.0 is the first release that a project can take this way: until it is out, a project takes a commit. Cargo gets either from Bento's repository, since the packages are not on crates.io yet. |
| **`bento`**, **`cargo bento`**, **`cargo xtask`** | The commands. `bento` is the program itself, which an operator runs, such as `bento migrate`. In a project, it has the project's name. `cargo bento` makes a project, and takes it to a newer release. `cargo xtask` checks the code, and writes new modules, use cases and migrations. |
| **Copy** | A project that began as [a copy of Bento's whole repository](guides/new-project.md#or-copy-the-whole-repository), and takes no packages. Somebody carries each release's changes over by hand. |
| **Deployment** | One installation of a program, with its settings, its databases and its users. Production is one, and a test environment is another. |
| **Instance** | One running process of a deployment. Several can serve side by side. |
| **Probe** | An address that says how an instance is, for the machine that runs it: `/health/live` whether it is alive, and `/health/ready` whether to send it requests. |
| **Expand, then contract** | How [the database changes](guides/change-the-database-schema.md) while the server runs. One release only adds to it, so that the release before goes on working. A later one takes away what nothing uses any more. |

## Words with more than one meaning

Where a sentence could be read both ways, say which one you mean.

| Word | Mostly | But also |
| --- | --- | --- |
| Admin | A system admin | Once there are tenants, a tenant admin. On GitHub, whoever manages a repository. An **administrator** mostly runs a Postgres server, or a company's identity provider, but the role `admin` and its policy, `AdministratorAccess`, use that word for a system admin |
| Claim | What a token says about whoever it was made for | To claim a job or an email is to take it, so that no other worker does |
| Client | Whatever calls the API, such as a web page | In "client secret", a service account |
| Contract | What a module offers to other modules | What all adapters of a port are tested for; what a function is [proved to do](guides/prove-a-function.md); and what the API promises its clients |
| Customer | In `orders`, the user who placed an order | In some guides, a company that uses what you built: a tenant, once there are any |
| Deployment | One installation of a program | The act of putting a release into one |
| Environment | A deployment and what it is for, such as production | The variables that a program starts with |
| Grant | Something that somebody was given | In OAuth, a way to get a token. In Postgres, what a login may do |
| Handler | What does the work of a job | What answers a REST route |
| Host | In code, what the framework hands to a module | The name of a machine, such as `api.example.com` |
| Key | The root key, or a module's | A condition key; the name of something in a cache or in the blob store; and what keeps a job from being queued twice |
| Limit | How often somebody may try to sign in, which is on by default | How many requests a caller may make, which is off until you set it; and how long a page is |
| Policy | What allows or denies actions | A Content Security Policy, which tells a browser what a page may load |
| Port | What a module needs, as a trait | The number that a server listens on. To port a change is to carry it over to a copy by hand |
| Program | What you build and deploy | Any other software that calls the API |
| Provider | An identity provider | An email provider |
| Record | A record of a change | What the database holds of a file. A **decision record**, or ADR, says why Bento is the way it is |
| Release | A version of Bento, or of your project | To release a feature is to turn it on for people |
| Retired | A built-in policy that a newer release takes away | An old version of a module's key, with which nothing counts any more |
| Role | What Bento gives to users | A login of Postgres |
| Rotate | To make a new version of a module's key | To put a new secret in the place of any other, such as a client secret |
| Rollout | Who a feature is on for | The time in which a new release replaces the old one, and both run |
| Schema | A module's part of a database | All that the GraphQL API can be asked |
| Session | A sign-in of a user | A connection to Postgres |
| Sweep | What the sweeper does each hour | `files:SweepUnusedContent`, a feature that removes each day the contents that no file has any more |
| Template | What `cargo bento new` and `cargo xtask` write files from | In older decision records, Bento itself, which began as one |
| Tenant | One of a deployment's organizations, which is planned | In Entra ID, a company's directory |

## Codes in the docs

The documents number what they hold, so that others can point to it.

| Code | What it is | Where it is explained |
| --- | --- | --- |
| FR-01 | Something that Bento must do (functional requirement) | [Requirements](product/prd.md#prioritized-requirements) |
| NFR-01 | How well it must do it, such as how fast or how safely (nonfunctional requirement) | [Nonfunctional requirements](product/nonfunctional-requirements.md#quality-requirements) |
| ASM-01 | An assumption | [Assumptions](product/assumptions.md#assumptions) |
| RISK-01, DEP-01 | A risk, and something that Bento depends on | [Risks](product/risks.md#risks) and [dependencies](product/risks.md#dependencies) |
| KI-01 | A known issue: a weakness or a limit of a release | [Known issues](product/known-issues.md#known-issues) |
| DEBT-01 | A technical debt: something to do better later | [Technical debt](product/tech-debt.md#register) |
| DOC-01 | A document of the project | [The register](product/register.md#register) |
| THR-01, TB-01, F-01 | A threat; a trust boundary, where data comes from somebody less trusted; and a flow of data | [Threat model](product/threat-model.md) |
| RB-01 | What to do when something needs an operator | [Runbook](product/runbook.md) |
| T-01, DEF-01, GAP-01 | A test and its result, a defect that was found, and what was not tested | [Test report](product/test-report.md) |
| E-1, S-1, T-1 | What one review found: a letter, and a number without a zero. Another review may use the same ones | Where the review is, such as the [threat model](product/threat-model.md#verification-and-security-review) |
| SLI-01 | Something to measure how well the service does (service level indicator) | [Observability plan](product/observability-plan.md#candidate-service-level-indicators) |
| C-WORK, M-ORDERS, S-PG, REL-01 | In the architecture's drawings, a part of Bento, a system beside it such as Postgres, and a connection between two | [Architecture views](product/c4.md#element-and-relationship-catalogue) |
| ADR 0001 | A decision, and why it was made (architecture decision record) | [Decision records](adr/README.md) |
| Rule 1 | A rule that all code follows | [AGENTS.md](../AGENTS.md#rules) |
| #88 | An issue or a pull request on GitHub | [Issues](https://github.com/nilesuan/bento-rs/issues) |
