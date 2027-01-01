# Documentation

| Document | Read it to |
| --- | --- |
| [../AGENTS.md](../AGENTS.md) | work in the repository: commands, rules, definition of done, and the folders that have instructions of their own |
| [AGENTS.md](AGENTS.md) | change these docs: decision records, guides, the product's documents |
| [whats-included.md](whats-included.md) | see everything that a project starts with, and what each part does |
| [glossary.md](glossary.md) | look up what a word means here, such as system admin, rollout or root key, and which words are only planned |
| [architecture.md](architecture.md) | understand the design: modules, layers, the dependency rule, security, feature flags, notifications, background jobs, data, errors, HTTP surface, configuration |
| [conventions.md](conventions.md) | write code that fits: naming, modelling, authorization, feature flags, errors, lists, jobs, logging, dependencies, git |
| [commands.md](commands.md) | find the command for it: run, operate, test, check, and write code |
| [testing.md](testing.md) | decide what to test where, and run it |
| [decide-first.md](decide-first.md) | settle what a new module or feature needs before you build it: its release, who may use it, what it keeps, and how you will know that it is used |
| [guides/try-the-api.md](guides/try-the-api.md) | try the API, one request after another: an account, an order, a file, a policy, a feature |
| [guides/add-a-use-case.md](guides/add-a-use-case.md) | add a feature end to end: the command that writes a use case, and one written by hand (worked example) |
| [guides/add-a-module.md](guides/add-a-module.md) | add a business capability with its own data, from the command that writes it |
| [guides/prove-a-function.md](guides/prove-a-function.md) | prove that a function does what it promises, for every input (worked example) |
| [guides/run-work-in-the-background.md](guides/run-work-in-the-background.md) | queue work as a job: retries, dead jobs, the worker |
| [guides/take-webhooks-from-other-systems.md](guides/take-webhooks-from-other-systems.md) | let another system, such as GitLab, GitHub or Stripe, tell yours that something happened |
| [guides/cache-what-a-module-reads.md](guides/cache-what-a-module-reads.md) | cache what a module reads: which caching strategies fit, what never goes in a cache, for how long |
| [guides/change-the-database-schema.md](guides/change-the-database-schema.md) | change tables without breaking or blocking the running release, and release the change |
| [guides/new-project.md](guides/new-project.md) | start a new project on Bento with `cargo bento new`, settle what it needs first, and take the example out; or copy this whole repository |
| [../framework/UPGRADE.md](../framework/UPGRADE.md) | take a newer release of Bento into a project that has it as packages: what each release asks for |
| [guides/change-the-default-policies.md](guides/change-the-default-policies.md) | see what users may do by default, and change it, for everyone, for a group or for one user |
| [guides/use-an-identity-provider.md](guides/use-an-identity-provider.md) | let Firebase, Auth0, Cognito, Entra ID, Okta or Keycloak keep the accounts, and get single sign-on (SSO) with it |
| [guides/call-the-api-from-another-service.md](guides/call-the-api-from-another-service.md) | let a program call the API as a service account, and rotate its secrets |
| [guides/let-people-connect-apps.md](guides/let-people-connect-apps.md) | let people connect an app that acts for them, such as an AI assistant, and see what they connected, and end it |
| [guides/send-email.md](guides/send-email.md) | send email over SMTP or through a provider's API |
| [guides/encrypt-sensitive-data.md](guides/encrypt-sensitive-data.md) | keep the root key that opens what the database holds encrypted, bring an older database to encryption, encrypt a column of your own module, and change the keys while the server runs |
| [guides/decide-who-is-an-admin.md](guides/decide-who-is-an-admin.md) | decide who may write to the database, see who is an admin, and list in the settings who may be one |
| [guides/run-the-image.md](guides/run-the-image.md) | check a release's image and run it with as few rights as it needs, in Docker or in Kubernetes; count its database connections, put a pooler in front of Postgres, or build the image yourself |
| [guides/measure-load.md](guides/measure-load.md) | see how many requests a build handles and where it slows down, compare it with the last release, or try a setting such as a larger database pool |
| [guides/observability.md](guides/observability.md) | send traces, metrics, logs and errors to a backend |
| [adr/](adr/) | learn why things are the way they are, and record new decisions |
| [product/status.md](product/status.md) | see where the release stands, what blocks it and what comes next |
| [product/register.md](product/register.md) | find every product document: requirements, plans, risks, designs, the test report, operations |
| [product/assurance-case.md](product/assurance-case.md) | see what bento-rs promises about security, and why each promise should hold |
| [../SECURITY.md](../SECURITY.md) | report a vulnerability |
| [../CONTRIBUTING.md](../CONTRIBUTING.md) | take a change from the idea to the merge |
| [../GOVERNANCE.md](../GOVERNANCE.md) | learn who decides what, and what happens when people disagree |
| [../CODE_OF_CONDUCT.md](../CODE_OF_CONDUCT.md) | know how people treat each other here, and how to report it when someone does not |
| [../CHANGELOG.md](../CHANGELOG.md) | see what changed in each release, and what a project must port |
