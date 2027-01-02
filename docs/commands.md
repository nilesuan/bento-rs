# Commands

What you can run from the root of the repository. The server's commands read their settings from environment variables, and in development from `.env` ([configuration](architecture.md#configuration)). Where the server is deployed, the program is `bento`: `bento migrate` does there what `cargo run -p server -- migrate` does here.

## Start a project, and keep it up to date

| Command | What it does |
| --- | --- |
| `cargo bento new <name>` | Make a project that takes Bento as a dependency, in a new folder of that name, once [the command is installed](guides/new-project.md#make-the-project). `cargo bento --help` lists its options |
| `cargo bento update` | Take the project that you are in to the newest release of Bento that one deploy can safely reach: its packages, and what changed in the files that it started with, merged into yours. It prints what each release on the way asks of you ([guide](guides/new-project.md#take-a-newer-release)). It commits nothing, and exits 1 while something is left, such as a conflict |
| `cargo bento take <package>` | Copy a package of Bento's, such as `bento-notifications-domain`, into the project, to change it there ([guide](guides/new-project.md#change-what-the-framework-does)) |

The commands below are there in such a project too, for its own code.

## Run it

| Command | What it does |
| --- | --- |
| `docker compose up -d` | Start Postgres, Mailpit (sent email at <http://localhost:8025>), S3Mock (an S3 API on localhost:9090), ElasticMQ (an SQS API on localhost:9324), RabbitMQ (on localhost:5672, with its UI at <http://localhost:15672>) and Valkey (a Redis-compatible cache on localhost:6379) |
| `docker compose --profile observability up -d` | Also start Grafana, with OTLP on localhost:4318 and its UI at <http://localhost:3001> ([guide](guides/observability.md)) |
| `cargo run -p server` | Run the API and the background workers: jobs and email |
| `cargo run -p server -- work` | Run only the background workers, to scale them apart from the API (`APP_RUN_WORKERS=false` there) |
| `SEED_PASSWORD='<password>' cargo run -p server -- seed` | Fill an empty development database with an admin, five customers and their orders. Each signs in with that password |
| `docker build -t bento .` | Build the production image |

## Operate it

| Command | What it does |
| --- | --- |
| `cargo run -p server -- --help` | List the server's commands. After one, as in `grant-role --help`, say how to use it, and start nothing. `--version` shows the version, and the commit that the program was built from |
| `cargo run -p server -- migrate` | Apply migrations and exit |
| `cargo run -p server -- migrations` | List each module's migrations, and which have run. It runs none, and exits 1 where `migrate` would refuse what it finds |
| `cargo run -p server -- routes` | List the REST routes, and the GraphQL fields, of what is [turned on](architecture.md#switches). It needs no database and no `.env` |
| `cargo run -p server -- grant-role <user-id> <role>` | Give a user a role, such as the first `admin`, by the id they read with their own token at `GET /api/v1/users/me` |
| `cargo run -p server -- attach-policy <role> <policy>` | Attach a policy to a role; `detach-policy` takes it off. The way back after a lockout. `--` goes before a policy that is called `--help` or `-h`, as in `detach-policy admin -- --help`. In one [tenant](architecture.md#tenants), `--tenant <id>` goes first |
| `cargo run -p server -- dead-jobs list` | List the background jobs that died. `dead-jobs show`, `retry` or `delete <id>` handles one |
| `cargo run -p server -- set-rollout <feature> '{"percent": 10}'` | Set who a feature is on for, such as `orders:Reorder`; `'{}'` turns it off |
| `cargo run -p server -- keys list` | Show each version of the modules' keys, which encrypt and sign, and how many rows are on it. `keys rotate <module>`, or `--all`, makes a new version and writes the rows anew with it, and `keys relock` locks all versions with a new root key ([guide](guides/encrypt-sensitive-data.md#4-change-the-keys)) |
| `cargo run -p server -- users find` | Print the id of the account that has the address you type. `users find <id>` shows an account's address and name, and `users correct <id> --email`, or `--name`, changes one of them to what you type. Another address ends the account's sessions, and the links in the emails that it got. `--is-a-person` goes after that where the database says that the id is a service account's, once the runbook's steps for that are done ([RB-12](product/runbook.md#rb-12-find-someone-or-correct-their-address-or-name)) |
| `cargo run -p server -- emails list` | Show what became of the latest emails to the address you type. `emails list <id>` shows one email, and `emails list --failing` the latest whose last try failed ([send email](guides/send-email.md#when-sending-fails)) |
| `cargo run -p server -- keys check` | Name each row that does not count, or will not once `APP_ENCRYPTION` is `on`, since nothing shows that the server wrote it, and exit 1 if there is one. `keys check <module>` looks at one module. It only reads ([guide](guides/encrypt-sensitive-data.md#5-find-what-does-not-count)) |
| `cargo run -p server -- clear-grants <table> <id>` | Take away what a user, a role or a group holds whose row does not count, so that it counts again, such as `clear-grants access.principals <id>`, as `keys check` names it. What belongs there is given back over the API ([runbook](product/runbook.md#cybersecurity-procedure-selection)) |
| `cargo run -p server -- admins` | List who may do everything, or change who may do what, and by which policy, role and group ([guide](guides/decide-who-is-an-admin.md#2-see-who-is-an-admin)). `admins --tenant <id>` lists those of one [tenant](architecture.md#tenants) |

## Test and check it

| Command | What it does |
| --- | --- |
| `cargo xtask check` | Make the checks that CI would make of your change, committed or not, and say how each went, how long it took and what it could not run here ([testing](testing.md#check-a-change)). `--fix` first formats the code and writes the API's snapshots, `--list` runs nothing, `--all` checks everything, and `--base <branch>` names the branch that releases are built from, if that is not `main` |
| `cargo test --workspace` | Every test that needs no service, as CI runs them on each push |
| `cargo test -p 'orders-*'` | One module's tests: every package whose name starts with `orders-`. The packages of Bento's own modules start with `bento-`, such as `'bento-users-*'` |
| `cargo xtask affected` | The packages your change can affect, which CI checks on each push, unless you change what xtask is built from, for which it checks everything ([ADR 0141](adr/0141-let-no-pull-request-choose-its-checks-or-get-a-token.md)): `if packages=$(cargo xtask affected); then [ -z "$packages" ] \|\| cargo test $packages; fi`, which tests nothing when nothing is affected. On stderr, the integration tests a pull request runs for it, and the commands that run them |
| `cargo test --workspace -- --include-ignored` | Every test, as CI runs them on `main`, with `DATABASE_URL` set to a running Postgres, and S3Mock, ElasticMQ, RabbitMQ and Valkey running |
| `cargo xtask journeys` | Walk through the whole API as its clients do, on a server that the command starts with every service behind it, in Docker, and takes away again. A name, such as `sign-up`, runs one journey ([guide](testing.md#journeys)) |
| `cargo fmt --all` | Format the code, as CI checks |
| `cargo clippy --workspace --all-targets -- -D warnings` | Lint, as CI does |
| `cargo xtask architecture` | Check the dependency rule, the migration layout, the AGENTS.md files, that the Markdown files' relative links resolve, anchors included ([ADR 0089](adr/0089-check-that-markdown-links-resolve.md)), and that each job's and step's `uses:` names its action, reusable workflow or `docker://` image by commit or digest, or a path in the repository. The images that `container:`, `services:` or a script start, and what a step's local action runs, are left to review ([ADR 0075](adr/0075-check-that-workflows-pin-what-they-run.md), [ADR 0081](adr/0081-pass-a-local-step-action-until-the-repository-has-one.md)). Also that each step that runs ClusterFuzzLite's images gets no token where it may fuzz a pull request's code ([ADR 0141](adr/0141-let-no-pull-request-choose-its-checks-or-get-a-token.md)), and ends its listing of the repository's artifacts at the last page ([ADR 0095](adr/0095-end-clusterfuzzlites-listing-of-artifacts-at-the-last-page.md)); and that each step that runs `taiki-e/install-action` sets `fallback: none`, so that it installs only a release whose hash the action's manifest holds ([ADR 0156](adr/0156-let-install-action-fall-back-to-nothing.md)). In a project that takes Bento as packages, also that it was shown what the release in use asks of it, and that the packages it took over have what that one has ([ADR 0203](adr/0203-show-a-project-what-an-upgrade-asks.md)) |
| `cargo xtask migrations` | Check that your new migrations keep the running release working, and that merged ones are unchanged. In a project that takes Bento as packages, also that one deploy can take it to the release that it moves to ([ADR 0203](adr/0203-show-a-project-what-an-upgrade-asks.md)) |
| `cargo xtask graphql-compatibility` | Check that your change to `server/schema.graphql` breaks no client that worked before, but for what it declares in `server/graphql-breaking.md` ([ADR 0238](adr/0238-fail-a-change-that-breaks-a-graphql-client-unless-it-says-so.md)). In a project that `cargo bento new` made, add it to `ci.yml` once a client relies on GraphQL: after each `cargo xtask migrations --base <ref>` there, with the same `--base` |
| `cargo run --release -p load-tests` | Measure what `cargo build --release -p server` made under load: how many requests it handles, where it slows down, and whether it stays right with more than it can take. `--beside <program>` compares it with another build ([guide](guides/measure-load.md)) |
| `cargo xtask prove` | Prove, with Verus, the contracts that some functions state, such as the matcher of policies' wildcards ([guide](guides/prove-a-function.md)) |

[Testing](testing.md) says what to test where, and what CI runs.

## Write code

| Command | What it does |
| --- | --- |
| `cargo xtask new-module <module>` | Write a new module that keeps one kind of thing, such as invoices, plugged into the server and tested, for you to make yours ([guide](guides/add-a-module.md)) |
| `cargo xtask new-use-case <module> <UseCase>` | Write a use case, such as `GetInvoice`, with its REST route, its GraphQL field and its tests ([guide](guides/add-a-use-case.md)) |
| `cargo xtask new-migration <module> <description>` | Start a new migration of a module, named by the current time in UTC, for you to fill in ([guide](guides/change-the-database-schema.md)) |
| `UPDATE_SNAPSHOTS=1 cargo test -p server --test api -- schema openapi` | Update `server/schema.graphql` and `server/openapi.json`, once a route, a field or a wire type changed |
| `UPDATE_SNAPSHOTS=1 cargo test -p server --test api -- --ignored queries` | Update `server/queries.txt`, which says how many queries each list makes, once a list is new or makes more or fewer. It needs Postgres, in `DATABASE_URL` ([testing](testing.md#writing-tests)) |
| `cargo xtask copy-dependencies <checkout>` | Copy the compiled dependencies to another checkout, such as a new git worktree, which then compiles only its own crates ([contributing](../CONTRIBUTING.md#work-in-more-than-one-checkout)) |
| `cargo xtask rename <name>` | Give a project another name, or a copy of this repository its first, in place of `bento`: the binary, the database, the docs and the links ([guide](guides/new-project.md#2-rename)) |
