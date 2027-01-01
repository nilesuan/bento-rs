//! Who may be an admin, where the settings list them (`ACCESS_ADMINS`, ADR
//! 0183), on the real program and a database of the tests' own. A former admin
//! whose rows, signed once, somebody puts back is an admin again without the
//! list, and with it is none. `admins` prints everyone who has an admin's
//! power, by which policy, role and group, whether the list has them, what of
//! it is not signed or does not count, and which id both a user and a service
//! account have, and makes nobody an admin, whatever it is run with;
//! `grant-role` refuses anybody else a role with that power. A value that is
//! no list of ids stops every command that reads it, and a start says how many
//! ids it has, once.

// These are tests: a panic in one, or in a helper of one, fails that
// test, as it should (ADR 0063).
#![allow(clippy::indexing_slicing, clippy::panic)]
#![cfg(unix)]

#[path = "support/database.rs"]
mod database;

use std::{
    num::NonZeroUsize,
    path::Path,
    process::{Command, Output},
    sync::Arc,
    time::Duration,
};

use access_application::Principal;
use axum::{
    Router,
    body::Body,
    http::{Method, Request, StatusCode, header},
};
use database::Database;
use files_infrastructure::InMemoryBlobStore;
use framework::{App, ClientIp, Health, Modules, RequestLimits, Settings, files::FileLimits};
use http_body_util::BodyExt as _;
use jobs_infrastructure::InMemoryJobQueue;
use kernel::{Actor, Clock as _, SystemClock};
use notifications_infrastructure::InMemoryMailbox;
use platform::{
    config::Config,
    database::migrate,
    resources::{Opening, Resources},
};
use serde_json::{Value, json};
use sqlx::{AssertSqlSafe, Connection as _, PgConnection};
use tower::ServiceExt as _;
use uuid::Uuid;

const PASSWORD: &str = "correct horse battery staple";

/// What both a server within a test and the binary are told.
const SETTINGS: [(&str, &str); 2] = [
    ("AUTH_JWT_SECRET", "admins-test-only-0123456789abcdef"),
    ("APP_ENCRYPTION_KEY", "admins-root-key-0123456789abcdef"),
];

fn new_database(test: &str) -> Database {
    let admin = std::env::var("DATABASE_URL").expect("DATABASE_URL is set");
    Database::create(test, &admin)
}

/// The runtime is the test's own, since a [`Database`] is made and dropped
/// with another.
fn block_on<T>(work: impl Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime")
        .block_on(work)
}

/// Runs `statements`, as somebody would who has a login to the database.
async fn change(database: &Database, statements: &str) {
    let mut connection = PgConnection::connect(&database.url)
        .await
        .expect("the database");
    let statements = sqlx::raw_sql(AssertSqlSafe(statements));
    let changed = statements.execute(&mut connection).await;
    changed.expect("the statements run");
    connection.close().await.expect("the connection closes");
}

/// A server on a database, within the test.
struct Server {
    router: Router,
    modules: Modules,
}

struct Caller {
    id: Uuid,
    token: String,
}

impl Server {
    /// Migrates the database, and starts, told `env` too.
    async fn start(database: &Database, env: &[(&str, &str)]) -> Self {
        let mut variables = SETTINGS.to_vec();
        variables.extend([
            ("DATABASE_URL", database.url.as_str()),
            ("DATABASE_MAX_CONNECTIONS", "4"),
        ]);
        variables.extend(env);
        let program = server::program();
        let config = Config::from_lookup("tests", &program.module_names(), |name| {
            let found = variables
                .iter()
                .rev()
                .find(|(variable, _)| *variable == name);
            found.map(|(_, value)| (*value).to_owned())
        })
        .expect("a valid configuration");
        let resources = Resources::connect(&config, true, Opening::OnFirstUse)
            .await
            .expect("the database");
        for (module, migrator) in program.migrations() {
            let module = resources.module(module).expect("a module");
            migrate(module.database.writer(), &[migrator])
                .await
                .expect("the schema");
        }
        let modules = program
            .postgres(
                &resources,
                Arc::new(InMemoryMailbox::default()),
                Some(Arc::new(InMemoryBlobStore::default())),
                Arc::new(InMemoryJobQueue::default()),
                &Settings::from_config(&config).expect("valid settings"),
                Arc::new(SystemClock),
            )
            .await
            .expect("the modules start");
        // The list of revoked tokens, kept in this process, refuses every
        // token issued in the second it began, or before.
        let started = SystemClock.now().timestamp();
        while SystemClock.now().timestamp() <= started {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let router = App {
            modules: modules.clone(),
            health: Health::default(),
            request_timeout: Duration::from_secs(30),
            client_ip: ClientIp::Peer,
            files: Some(FileLimits {
                max_bytes: 1024,
                max_uploads: NonZeroUsize::MIN,
                max_downloads: NonZeroUsize::MIN,
            }),
            cors_allowed_origins: Vec::new(),
            allowed_hosts: Vec::new(),
            graphql: true,
            graphiql: false,
            introspection: false,
            openapi: false,
            request_limits: RequestLimits::off(),
            read_your_writes: resources.read_your_writes(),
        }
        .router();
        Self { router, modules }
    }

    /// Gives `caller` the role `admin`, as `bento grant-role` does.
    async fn make_admin(&self, caller: &Caller) {
        let assign = &self.modules.access.assign_role;
        assign
            .execute(&Actor::system(), Principal::User(caller.id), "admin")
            .await
            .expect("the role");
    }

    async fn send(
        &self,
        method: Method,
        uri: &str,
        caller: Option<&Caller>,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut request = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::CONTENT_TYPE, "application/json");
        if let Some(caller) = caller {
            request = request.header(header::AUTHORIZATION, format!("Bearer {}", caller.token));
        }
        let body = body.map_or_else(Body::empty, |body| Body::from(body.to_string()));
        let request = request.body(body).expect("a request");
        let answered = self.router.clone().oneshot(request).await;
        let response = answered.expect("a response");
        let status = response.status();
        let body = response.into_body().collect().await.expect("a body");
        let body = body.to_bytes();
        (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
    }

    async fn session(&self, uri: &str, body: Value) -> Caller {
        let (status, session) = self.send(Method::POST, uri, None, Some(body)).await;
        assert!(status.is_success(), "{status}: {session}");
        let text = |field: &str| session[field].as_str().expect(field);
        Caller {
            id: text("userId").parse().expect("an id"),
            token: text("accessToken").to_owned(),
        }
    }

    async fn sign_up(&self, email: &str) -> Caller {
        let body = json!({ "email": email, "name": "Somebody", "password": PASSWORD });
        self.session("/api/v1/auth/sign-up", body).await
    }

    async fn sign_in(&self, email: &str) -> Caller {
        let body = json!({ "email": email, "password": PASSWORD });
        self.session("/api/v1/auth/sign-in", body).await
    }

    /// Whether `caller` may read everybody's data, and change who may do
    /// what: 200 or 403 for each.
    async fn is_admin(&self, caller: &Caller) -> [StatusCode; 2] {
        let everybody = self.send(Method::GET, "/api/v1/users", Some(caller), None);
        let (reads, _) = everybody.await;
        let (writes, _) = self
            .send(
                Method::PUT,
                "/api/v1/roles/of_the_test",
                Some(caller),
                Some(json!({ "description": "" })),
            )
            .await;
        [reads, writes]
    }

    /// The id of a new service account.
    async fn service_account(&self, admin: &Caller, name: &str) -> Uuid {
        let body = Some(json!({ "name": name }));
        let made = self.send(Method::POST, "/api/v1/service-accounts", Some(admin), body);
        let (status, made) = made.await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let id = made["id"].as_str().expect("an id");
        id.parse().expect("an id")
    }

    async fn role(&self, method: Method, admin: &Caller, of: &Caller, role: &str) {
        let uri = format!("/api/v1/users/{}/roles/{role}", of.id);
        let (status, said) = self.send(method, &uri, Some(admin), None).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{said}");
    }
}

const YES: [StatusCode; 2] = [StatusCode::OK; 2];
const NO: [StatusCode; 2] = [StatusCode::FORBIDDEN; 2];

// The tests that start the binary are in a module named after the integration
// whose service they need, which CI selects them by
// (xtask/src/integrations.rs), and so is each other.
mod binary {
    use super::*;

    /// The binary, run in `dir` with only these variables and `env`, so that
    /// a `.env` above `dir` changes nothing.
    fn run(args: &[&str], database: &str, dir: &Path, env: &[(&str, &str)]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_bento"))
            .env_clear()
            .current_dir(dir)
            .envs(SETTINGS)
            .envs([
                ("DATABASE_URL", database),
                ("MAIL_TRANSPORT", "log"),
                ("LOG_FORMAT", "json"),
            ])
            .envs(env.iter().copied())
            .args(args)
            .output()
            .expect("the binary runs")
    }

    fn stderr(output: &Output) -> String {
        String::from_utf8_lossy(&output.stderr).into_owned()
    }

    fn runbook() -> String {
        std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../docs/product/runbook.md"
        ))
        .expect("the runbook can be read")
    }

    /// The lines that it printed, once it did what it was told.
    fn printed(output: &Output) -> Vec<String> {
        assert!(output.status.success(), "{}", stderr(output));
        let said = String::from_utf8(output.stdout.clone()).expect("text");
        said.lines().map(str::to_owned).collect()
    }

    #[test]
    fn what_is_no_list_of_ids_stops_every_command_and_is_not_repeated() {
        let dir = tempfile::tempdir().expect("a directory");
        // Nothing answers there: the settings are read before.
        let nowhere = "postgres://nobody@127.0.0.1:1/none";
        for args in [&["serve"][..], &["admins"], &["migrate"]] {
            let env = [("ACCESS_ADMINS", "ada@example.com")];
            let refused = run(args, nowhere, dir.path(), &env);

            let said = stderr(&refused);
            assert_eq!(refused.status.code(), Some(1), "{args:?}: {said}");
            assert!(said.contains("ACCESS_ADMINS"), "{args:?}: {said}");
            assert!(!said.contains("ada@example.com"), "{args:?}: {said}");
        }
        let usage = run(&["admins", "all"], nowhere, dir.path(), &[]);
        assert!(stderr(&usage).contains("usage: "), "{}", stderr(&usage));
    }

    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn grant_role_makes_nobody_an_admin_whom_the_settings_do_not_list() {
        let database = new_database("admins_grant");
        let dir = tempfile::tempdir().expect("a directory");
        let (ada, bob) = block_on(async {
            let server = Server::start(&database, &[]).await;
            let ada = server.sign_up("ada@example.com").await;
            (ada, server.sign_up("bob@example.com").await)
        });
        let (ada, bob) = (ada.id.to_string(), bob.id.to_string());
        let list = [("ACCESS_ADMINS", ada.as_str())];
        let grant = |id: &str, role: &str, env: &[(&str, &str)]| {
            run(&["grant-role", id, role], &database.url, dir.path(), env)
        };
        let admins =
            |env: &[(&str, &str)]| printed(&run(&["admins"], &database.url, dir.path(), env));

        assert_eq!(admins(&[]), ["nobody has an admin's power"]);
        let refused = grant(&bob, "admin", &list);
        let said = stderr(&refused);
        assert_eq!(refused.status.code(), Some(1), "{said}");
        let lists = said
            .matches("ACCESS_ADMINS lists who may be an admin")
            .count();
        assert_eq!(lists, 2, "the start's line, and the refusal: {said}");
        assert!(said.contains(&format!("and not {bob}")), "{said}");
        assert!(said.contains("AdministratorAccess"), "{said}");
        assert!(said.contains("Nothing was changed"), "{said}");
        assert_eq!(admins(&[]), ["nobody has an admin's power"]);

        // One without that power, to anybody, and any to who is on it.
        assert_eq!(printed(&grant(&bob, "support", &list)).len(), 1);
        assert_eq!(printed(&grant(&ada, "admin", &list)).len(), 1);
        let way = "every action by the policy AdministratorAccess of the role admin";
        assert_eq!(admins(&[]), [format!("user {ada}\t-\t{way}")]);
        assert_eq!(admins(&list), [format!("user {ada}\ton the list\t{way}")]);
        let another = [("ACCESS_ADMINS", bob.as_str())];
        assert_eq!(
            admins(&another),
            [
                format!("user {ada}\tnot on the list\t{way}"),
                format!("user {bob}\ton the list\tnothing that gives an admin's power"),
            ]
        );
        // Without a list, as ever.
        assert_eq!(printed(&grant(&bob, "admin", &[])).len(), 1);
    }

    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn admins_says_what_is_not_signed_yet_and_what_does_not_count() {
        let database = new_database("admins_flaws");
        let dir = tempfile::tempdir().expect("a directory");
        let [ada, eve, mallory] = block_on(async {
            let server = Server::start(&database, &[]).await;
            [
                server.sign_up("ada@example.com").await.id,
                server.sign_up("eve@example.com").await.id,
                server.sign_up("mallory@example.com").await.id,
            ]
        });
        for (id, role) in [(ada, "admin"), (eve, "support")] {
            let given = ["grant-role", &id.to_string(), role];
            printed(&run(&given, &database.url, dir.path(), &[]));
        }
        // As whoever can change the database would do it.
        let make_admin = |id: Uuid| {
            block_on(change(
                &database,
                &format!(
                    "INSERT INTO access.role_assignments (principal_id, role_id, assigned_at) \
                     SELECT '{id}', id, now() FROM access.roles WHERE name = 'admin'"
                ),
            ));
        };
        let admins = |mode: &str| {
            let env = [("APP_ENCRYPTION", mode)];
            let done = run(&["admins"], &database.url, dir.path(), &env);
            let warned = stderr(&done);
            let warned = warned.lines().filter(|line| {
                line.contains("can make themselves an admin")
                    && line.contains(kernel::document!("docs/guides/encrypt-sensitive-data.md"))
            });
            assert_eq!(warned.count(), usize::from(mode == "off"), "{mode}");
            printed(&done)
        };
        let way = "every action by the policy AdministratorAccess of the role admin";
        let line = |id: Uuid, flaw: &str| format!("user {id}\t-\t{way}{flaw}");

        make_admin(eve);
        let forged = format!(
            " (does not count: the row {eve} of access.principals is not what was signed with \
             version 1 of the module's key: it was changed, or is from another row, or something \
             was put on one of its lists or taken off)"
        );
        let unsigned = " (counts without a signature: what they were given)";
        for (mode, flaw) in [("on", forged.as_str()), ("both", unsigned), ("off", "")] {
            assert_eq!(admins(mode), [line(ada, ""), line(eve, flaw)], "{mode}");
        }

        // For somebody whose list has no signature at all, no command starts,
        // and it is `both` that shows whose it is. It signs nothing of it.
        make_admin(mallory);
        for why in [
            "access.role_assignments has something for who has no row in access.principals",
            "access.principals has rows that are not signed",
        ] {
            let stopped = run(&["admins"], &database.url, dir.path(), &[]);
            let said = stderr(&stopped);
            assert_eq!(stopped.status.code(), Some(1), "{said}");
            assert!(said.contains(why), "{said}");
            // Nothing starts now, so this is all that an operator can go by.
            let sql =
                kernel::document!("docs/product/runbook.md#cybersecurity-procedure-selection");
            assert!(said.contains(sql), "{said}");
            let shown = [line(ada, ""), line(eve, unsigned), line(mallory, unsigned)];
            for _ in 0..2 {
                assert_eq!(admins("both"), shown);
            }
            let row = format!(
                "INSERT INTO access.principals (id) VALUES ('{mallory}') ON CONFLICT DO NOTHING"
            );
            block_on(change(&database, &row));
        }
    }

    /// Nothing signs the users' accounts yet (#461): whoever can change the
    /// database adds one with the id of a service account and an address of
    /// their own, asks for a new password, and may do as that user what the
    /// service account may.
    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn admins_says_which_id_both_a_user_and_a_service_account_have() {
        let database = new_database("admins_both");
        let dir = tempfile::tempdir().expect("a directory");
        let (ada, robot) = block_on(async {
            let server = Server::start(&database, &[]).await;
            let ada = server.sign_up("ada@example.com").await;
            server.make_admin(&ada).await;
            let robot = server.service_account(&ada, "nightly").await;
            let admin = format!("/api/v1/service-accounts/{robot}/roles/admin");
            let given = server.send(Method::PUT, &admin, Some(&ada), None).await;
            assert_eq!(given.0, StatusCode::NO_CONTENT, "{}", given.1);
            (ada.id, robot)
        });
        let way = "every action by the policy AdministratorAccess of the role admin";
        let ada = format!("user {ada}\t-\t{way}");
        let admins = || run(&["admins"], &database.url, dir.path(), &[]);
        let alone = [ada.clone(), format!("service account {robot}\t-\t{way}")];
        assert_eq!(printed(&admins()), alone);

        // A readable address would keep every command from starting (ADR 0184).
        let added = format!(
            "INSERT INTO users.users (id, encrypted_email, encrypted_name, email_fingerprint, \
                 key_version, created_at) \
             VALUES ('{robot}', '\\x01', '\\x01', '\\x01', 1, now())"
        );
        block_on(change(&database, &added));
        let marked = admins();
        let said = stderr(&marked);
        assert_eq!(marked.status.code(), Some(1), "{said}");
        assert_eq!(
            String::from_utf8_lossy(&marked.stdout),
            format!("{ada}\nuser and service account {robot}\t-\t{way}\n"),
            "{said}"
        );
        for part in ["a service account has or had: 1", "runbook.md"] {
            assert!(said.contains(part), "{said}");
        }

        // It is the program's account that counts, so the runbook has the
        // user taken out.
        let runbook = runbook();
        let mut code = runbook.split('`');
        let removed = code.find(|code| code.starts_with("DELETE FROM users.users WHERE id = "));
        let removed = removed
            .expect("the statement")
            .replace("<id>", &robot.to_string());
        block_on(change(&database, &removed));
        assert_eq!(printed(&admins()), alone);

        // They hide it no better by one statement more, which leaves the
        // service account no row that counts, or none.
        for hidden in [
            "UPDATE identity.service_accounts SET description = 'Mine.'",
            "DELETE FROM identity.service_accounts",
        ] {
            block_on(change(&database, &removed));
            block_on(change(&database, &format!("{added}; {hidden}")));
            let marked = admins();
            assert_eq!(marked.status.code(), Some(1), "{hidden}");
            assert_eq!(
                String::from_utf8_lossy(&marked.stdout),
                format!("{ada}\nuser and service account {robot}\t-\t{way}\n"),
                "{hidden}"
            );
        }
    }

    /// Somebody adds a service account with the id of a person, and no
    /// signature, which stops every command but the check. So the runbook has
    /// an operator go by that one, and take out what it names.
    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn the_check_names_what_somebody_added_while_every_other_command_stops() {
        let database = new_database("admins_added");
        let dir = tempfile::tempdir().expect("a directory");
        let ada = block_on(async {
            let server = Server::start(&database, &[]).await;
            server.sign_up("ada@example.com").await.id.to_string()
        });
        let added = format!(
            "INSERT INTO identity.service_accounts (id, name, description, created_at) \
             VALUES ('{ada}', 'mine', '', now())"
        );
        block_on(change(&database, &added));
        let find = || run(&["users", "find", &ada], &database.url, dir.path(), &[]);
        let stopped = find();
        assert_eq!(stopped.status.code(), Some(1), "{}", stderr(&stopped));

        let check = run(&["keys", "check"], &database.url, dir.path(), &[]);
        let said = String::from_utf8_lossy(&check.stdout);
        let row = format!("does not count: the row {ada} of identity.service_accounts ");
        assert!(said.contains(&row), "the check says which");
        assert_eq!(said.matches("does not count: ").count(), 1, "and no other");

        let runbook = runbook();
        let begins = "DELETE FROM identity.service_accounts WHERE id = ";
        let removed = runbook.split('`').find(|code| code.starts_with(begins));
        let removed = removed.expect("the statement").replace("<id>", &ada);
        block_on(change(&database, &removed));
        let shown = printed(&find());
        assert!(shown.contains(&"email\tada@example.com".to_owned()));
    }

    /// Somebody gives the policy that everybody has the name of the one that
    /// admins have, and takes a signature away, so that no command starts. An
    /// operator then runs one with `both`, with which every row counts, while
    /// the servers go on with `on`. That start signs neither row as the
    /// built-in whose name it has, so it makes nobody an admin.
    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn a_command_with_both_makes_nobody_an_admin_by_a_name_that_somebody_gave() {
        let database = new_database("admins_swapped");
        let dir = tempfile::tempdir().expect("a directory");
        let swap = "
            UPDATE access.policies SET name = 'aside' WHERE name = 'AdministratorAccess';
            UPDATE access.policies SET name = 'AdministratorAccess'
                WHERE name = 'AccessSelfService';
            UPDATE access.policies SET name = 'AccessSelfService' WHERE name = 'aside';";
        block_on(async {
            let server = Server::start(&database, &[]).await;
            let ada = server.sign_up("ada@example.com").await;
            server.make_admin(&ada).await;
            let mallory = server.sign_up("mallory@example.com").await;
            let who = || async { [server.is_admin(&ada).await, server.is_admin(&mallory).await] };
            assert_eq!(who().await, [YES, NO]);
            let hide = "UPDATE access.roles SET signature = NULL, key_version = NULL WHERE name = 'support'";
            change(&database, &format!("{swap}{hide}")).await;
            let nobody = [[StatusCode::INTERNAL_SERVER_ERROR; 2]; 2];
            assert_eq!(who().await, nobody, "what both have does not count");
            let stopped = run(&["admins"], &database.url, dir.path(), &[]);
            assert_eq!(stopped.status.code(), Some(1), "{}", stderr(&stopped));

            let both = [("APP_ENCRYPTION", "both")];
            let shown = run(&["admins"], &database.url, dir.path(), &both);
            assert_eq!(printed(&shown).len(), 1, "ada alone");
            assert_eq!(who().await, nobody, "and nothing was signed");
            let said = stderr(&shown);
            for name in ["AdministratorAccess", "AccessSelfService"] {
                let another = said.lines().any(|line| {
                    line.contains("another row has the name of a built-in")
                        && line.contains(&format!("policy/{name}"))
                });
                assert!(another, "{name}: {said}");
            }

            // As the runbook has it.
            change(&database, swap).await;
            assert_eq!(who().await, [YES, NO]);
        });
    }

    /// Whoever can change the database could hide the admins that they make
    /// behind a row that cannot be read, or behind very many others.
    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn admins_says_whom_it_found_though_a_row_cannot_be_read_or_its_time_runs_out() {
        const LAST: &str = "ffffffff-ffff-7fff-bfff-ffffffffffff";
        let database = new_database("admins_unread");
        let dir = tempfile::tempdir().expect("a directory");
        let both = ("APP_ENCRYPTION", "both");
        let ada = block_on(async {
            let server = Server::start(&database, &[both]).await;
            server.sign_up("ada@example.com").await.id
        });
        let grant = ["grant-role", &ada.to_string(), "admin"];
        printed(&run(&grant, &database.url, dir.path(), &[both]));
        let make_admin = |ids: &str| {
            let given = format!(
                "INSERT INTO access.role_assignments (principal_id, role_id, assigned_at) \
                 SELECT given.id, role.id, now() FROM ({ids}) AS given, access.roles AS role \
                 WHERE role.name = 'admin'"
            );
            block_on(change(&database, &given));
        };
        let found = |output: &Output| {
            let said = String::from_utf8(output.stdout.clone()).expect("text");
            let who = said
                .lines()
                .map(|line| line.split_once('\t').expect(line).0);
            who.map(str::to_owned).collect::<Vec<_>>()
        };

        block_on(change(
            &database,
            &format!(
                "UPDATE users.users SET created_at = 'infinity';
                 INSERT INTO identity.service_accounts (id, name, description, created_at)
                 VALUES ('{LAST}', 'robot', '', 'infinity')"
            ),
        ));
        make_admin(&format!("SELECT '{LAST}'::uuid AS id"));
        let unread = run(&["admins"], &database.url, dir.path(), &[both]);
        let said = stderr(&unread);
        assert_eq!(unread.status.code(), Some(1), "{said}");
        assert_eq!(
            found(&unread),
            [format!("user {ada}"), format!("cannot be read {LAST}")],
            "{said}"
        );
        assert!(said.contains(r#""level":"ERROR""#), "{said}");
        assert!(said.contains("The log says why"), "{said}");

        // Of so many, some are in a later batch, for which the answer is late.
        block_on(change(
            &database,
            "INSERT INTO users.users (id, email, name, created_at)
             SELECT gen_random_uuid(), n || '@example.com', 'Many', now()
             FROM generate_series(1, 600) AS n",
        ));
        make_admin("SELECT id FROM users.users WHERE name = 'Many'");
        block_on(change(
            &database,
            "CREATE FUNCTION public.slowly(name TEXT) RETURNS TEXT LANGUAGE plpgsql STABLE AS
                 'BEGIN PERFORM pg_sleep(30); RETURN name; END';
             ALTER TABLE identity.service_accounts RENAME TO slow_accounts;
             CREATE VIEW identity.service_accounts AS
                 SELECT id, public.slowly(name) AS name, description, created_at, key_version,
                     signature
                 FROM identity.slow_accounts",
        ));
        let limited = [both, ("APP_REQUEST_TIMEOUT_SECS", "2")];
        let stopped = run(&["admins"], &database.url, dir.path(), &limited);
        let said = stderr(&stopped);
        assert_eq!(stopped.status.code(), Some(1), "{said}");
        assert_eq!(found(&stopped).len(), 500, "{said}");
        assert!(said.contains("these are not all"), "{said}");
        assert!(said.contains("request.timeout"), "{said}");
    }
}

mod postgres {
    use super::*;

    /// A signature shows that Bento wrote a row, and not that it still means
    /// it: the rows of somebody who was an admin once count again when they
    /// are put back.
    #[test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    fn a_former_admin_whose_old_rows_come_back_is_none_where_the_settings_list_the_admins() {
        let database = new_database("admins_replay");
        block_on(replayed(&database));
    }

    async fn replayed(database: &Database) {
        let server = Server::start(database, &[]).await;
        let ada = server.sign_up("ada@example.com").await;
        let grace = server.sign_up("grace@example.com").await;
        let mallory = server.sign_up("mallory@example.com").await;
        server.make_admin(&ada).await;
        for another in [&grace, &mallory] {
            server.role(Method::PUT, &ada, another, "admin").await;
        }
        assert_eq!(server.is_admin(&mallory).await, YES);
        let of_mallory = format!("WHERE id = '{}'", mallory.id);
        let given_to_mallory = format!("WHERE principal_id = '{}'", mallory.id);
        let save = format!(
            "CREATE SCHEMA saved; \
             CREATE TABLE saved.principals AS SELECT * FROM access.principals {of_mallory}; \
             CREATE TABLE saved.role_assignments AS \
                 SELECT * FROM access.role_assignments {given_to_mallory}"
        );
        change(database, &save).await;

        server.role(Method::DELETE, &ada, &mallory, "admin").await;
        assert_eq!(server.is_admin(&mallory).await, NO);
        let put_back = format!(
            "DELETE FROM access.role_assignments {given_to_mallory}; \
             DELETE FROM access.principals {of_mallory}; \
             INSERT INTO access.principals SELECT * FROM saved.principals; \
             INSERT INTO access.role_assignments SELECT * FROM saved.role_assignments"
        );
        change(database, &put_back).await;
        assert_eq!(
            server.is_admin(&mallory).await,
            YES,
            "a signature alone does not stop it"
        );

        let admins = format!("{},{}", ada.id, grace.id);
        let listing = Server::start(database, &[("ACCESS_ADMINS", &admins)]).await;
        let [ada, grace, mallory] = [
            listing.sign_in("ada@example.com").await,
            listing.sign_in("grace@example.com").await,
            listing.sign_in("mallory@example.com").await,
        ];
        assert_eq!(listing.is_admin(&mallory).await, NO);
        for listed in [&ada, &grace] {
            assert_eq!(listing.is_admin(listed).await, YES);
        }

        // Nobody waits for a restart to take the role away.
        listing.role(Method::DELETE, &ada, &grace, "admin").await;
        assert_eq!(listing.is_admin(&grace).await, NO);
    }
}
