//! What finds a row that does not count, and what puts it right.

use std::fs;

use serde_json::json;
use sqlx::{AssertSqlSafe, Connection as _, Executor as _, PgConnection};

use crate::world::World;

/// A login that may only read, and only what the guide says that `keys
/// check` needs.
struct Reader {
    admin: String,
    name: String,
}

impl Reader {
    fn new() -> Self {
        Self {
            admin: std::env::var("DATABASE_URL").expect("DATABASE_URL is set"),
            name: format!("server_test_reader_{}", std::process::id()),
        }
    }

    /// Lets it into the database of `world`. The URL that it goes by.
    fn let_in(&self, world: &World) -> String {
        let name = &self.name;
        let schemas = "access, identity, jobs, notifications, users, files";
        world.sql(&format!(
            "DROP ROLE IF EXISTS {name};
             CREATE ROLE {name} LOGIN PASSWORD 'reader';
             GRANT USAGE ON SCHEMA {schemas} TO {name};
             GRANT SELECT ON ALL TABLES IN SCHEMA {schemas} TO {name}"
        ));
        let (_, server) = world.database.url.split_once('@').expect("a login");
        format!("postgres://{name}:reader@{server}")
    }
}

/// Every database of the server has it, so it goes too, once that in which
/// it may read has gone.
impl Drop for Reader {
    fn drop(&mut self) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a runtime");
        let drop_it = format!("DROP ROLE IF EXISTS {}", self.name);
        let dropped = runtime.block_on(async {
            let mut connection = PgConnection::connect(&self.admin).await?;
            connection.execute(AssertSqlSafe(drop_it)).await
        });
        if let Err(err) = dropped {
            eprintln!("the login {} is left: {err}", self.name);
        }
    }
}

/// The table and the id of the row that a line of `keys check` names, if it
/// names one.
fn the_row(line: &str) -> Option<(&str, &str)> {
    let (_, rest) = line.split_once(": does not count: the row ")?;
    let (id, rest) = rest.split_once(" of ")?;
    Some((rest.split_whitespace().next()?, id))
}

/// The runbook's SQL that gives the policies `one` and `other` each other's
/// names.
fn swap_names(one: &str, other: &str) -> String {
    let runbook = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../docs/product/runbook.md"
    ));
    let runbook = runbook.expect("the runbook can be read");
    let sql = runbook
        .split("<<'SQL'\n")
        .filter_map(|rest| rest.split_once("     SQL\n"))
        .map(|(sql, _)| sql)
        .find(|sql| sql.contains("CREATE TEMP TABLE swapped"));
    // As psql fills in what its `-v` names.
    sql.expect("the runbook says how")
        .replace(":\"table\"", "policies")
        .replace(":'one'", &format!("'{one}'"))
        .replace(":'other'", &format!("'{other}'"))
}

// The tests are in a module named after the integration whose service
// they need, which CI selects them by (xtask/src/integrations.rs).
mod binary {
    use super::*;

    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn what_somebody_holds_that_does_not_count_is_found_and_cleared() {
        // Dropped after the world.
        let reader = Reader::new();
        let mut world = World::new("cleared", "on");
        let api = world.api();
        let [ada] = world.people(["ada"]);
        world.grant_admin(&ada);
        let [mallory] = world.people(["mallory"]);
        let support = format!("/users/{}/roles/support", mallory.id);
        api.put(&support, &ada.token, &json!(null)).ok(204);

        // As a scheduler runs it, with a login of its own.
        let owner = world.database.url.clone();
        let read_only = reader.let_in(&world);
        // The files module's rows are looked at once it is off, too.
        for files in ["true", "false"] {
            world.set("DATABASE_URL", Some(&read_only));
            world.set("FILES_ENABLED", Some(files));
            let said = world.done(&["keys", "check"]);
            assert_eq!(said.matches("that do not count: 0").count(), 6, "{said}");
        }

        world.sql(&format!(
            "INSERT INTO access.role_assignments (principal_id, role_id, assigned_at)
             SELECT '{}', id, now() FROM access.roles WHERE name = 'admin'",
            mallory.id
        ));
        assert_eq!(api.as_admin(&mallory.token), 500);
        let checked = world.run(&["keys", "check"]);
        assert_eq!(checked.status.code(), Some(1), "a scheduler can tell");
        let said = String::from_utf8_lossy(&checked.stdout).into_owned();
        let row = format!("the row {} of access.principals", mallory.id);
        let named: Vec<&str> = said.lines().filter(|line| line.contains(&row)).collect();
        assert_eq!(named.len(), 1, "{said}");
        assert!(named[0].starts_with("access: does not count: "), "{said}");
        assert!(said.contains("that do not count: 1"), "{said}");
        let failed = String::from_utf8_lossy(&checked.stderr).into_owned();
        assert!(failed.contains("keys.rows_do_not_count"), "{failed}");

        world.set("DATABASE_URL", Some(&owner));
        let clear = ["clear-grants", "access.principals", &mallory.id];
        let said = world.done(&clear);
        for role in ["admin", "support"] {
            assert!(said.contains(&format!("the role {role:?}")), "{said}");
        }
        assert_eq!(api.as_admin(&mallory.token), 403, "as before they had any");
        world.done(&["keys", "check"]);
        let again = world.run(&clear);
        assert_eq!(again.status.code(), Some(1));
        let refused = String::from_utf8_lossy(&again.stderr).into_owned();
        assert!(refused.contains("access.row_counts"), "{refused}");

        // The one list of changes has it, and an admin gives back the rest.
        let path = format!("/audit/changes?principal={}&limit=1", mallory.id);
        let change = api.get(&path, &ada.token).ok(200).body["items"][0].clone();
        assert_eq!(change["action"], "access:ClearGrants", "{change}");
        assert_eq!(change["actorKind"], "SYSTEM", "{change}");
        let resource = format!("urn:bento::access:principal/{}", mallory.id);
        assert_eq!(change["resource"], resource, "{change}");
        api.put(&support, &ada.token, &json!(null)).ok(204);
        api.get("/users", &mallory.token).ok(200);

        // What the runbook says to do about a policy that nobody can set
        // back: it goes, and whoever had it is cleared.
        let read = "SELECT p.id::text FROM access.policies p WHERE p.name = 'Uploads'";
        let policy = json!({ "description": "", "document": { "Statement": [
            { "Effect": "Deny", "Action": "files:UploadFile", "Resource": "*" }
        ] } });
        api.put("/policies/Uploads", &ada.token, &policy).ok(200);
        for holder in ["/roles/support", &format!("/users/{}", mallory.id)] {
            let given = format!("{holder}/policies/Uploads");
            api.put(&given, &ada.token, &json!(null)).ok(204);
        }
        let uploads = world.read(read);
        world.sql(&format!(
            "UPDATE access.policies SET document = '{{}}' WHERE id = '{uploads}'"
        ));
        assert_eq!(api.get("/users", &mallory.token).status, 500);
        world.sql(&format!(
            "BEGIN;
             DELETE FROM access.role_policies WHERE policy_id = '{uploads}';
             DELETE FROM access.group_policies WHERE policy_id = '{uploads}';
             DELETE FROM access.principal_policies WHERE policy_id = '{uploads}';
             DELETE FROM access.policies WHERE id = '{uploads}';
             COMMIT;"
        ));
        let checked = world.run(&["keys", "check", "access"]);
        let said = String::from_utf8_lossy(&checked.stdout).into_owned();
        let named: Vec<(&str, &str)> = said.lines().filter_map(the_row).collect();
        assert_eq!(named.len(), 2, "{said}");
        for (table, id) in named {
            world.done(&["clear-grants", table, id]);
        }
        world.done(&["keys", "check", "access"]);
        assert_eq!(api.get("/users", &mallory.token).status, 403);

        // And about a group that somebody added: its row goes, and whoever
        // was put in it has what they had.
        let friends = uuid::Uuid::now_v7();
        world.sql(&format!(
            "INSERT INTO access.groups (id, name, description)
             VALUES ('{friends}', 'friends', '');
             INSERT INTO access.group_roles (group_id, role_id, assigned_at)
             SELECT '{friends}', id, now() FROM access.roles WHERE name = 'admin';
             INSERT INTO access.group_members (group_id, principal_id, added_at)
             VALUES ('{friends}', '{}', now())",
            mallory.id
        ));
        assert_eq!(api.get("/users", &mallory.token).status, 500);
        world.sql(&format!("DELETE FROM access.groups WHERE id = '{friends}'"));
        assert_eq!(api.get("/users", &mallory.token).status, 403);
        world.done(&["keys", "check", "access"]);
    }

    /// During a rollout, an instance of the release before gives somebody a
    /// role, and signs nothing: what they have counts, so nothing is taken
    /// away, and the commands say what is to be done instead.
    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn while_every_row_counts_none_is_cleared_and_the_commands_say_so() {
        let mut world = World::new("counts", "both");
        let api = world.api();
        let [ada, bob] = world.people(["ada", "bob"]);
        world.grant_admin(&ada);
        let support = format!("/users/{}/roles/support", bob.id);
        api.put(&support, &ada.token, &json!(null)).ok(204);
        world.sql(&format!(
            "INSERT INTO access.role_assignments (principal_id, role_id, assigned_at)
             SELECT '{}', id, now() FROM access.roles WHERE name = 'admin'",
            bob.id
        ));
        assert_eq!(api.as_admin(&bob.token), 200, "it counts");

        let counts = "access: counts now, and will not once APP_ENCRYPTION is `on`: the row ";
        let checks = ["keys", "check", "access"];
        let clear = ["clear-grants", "access.principals", &bob.id];
        for mode in ["both", "off"] {
            world.set("APP_ENCRYPTION", Some(mode));
            let checked = world.run(&checks);
            let said = String::from_utf8_lossy(&checked.stdout).into_owned();
            assert_eq!(checked.status.code(), Some(1), "{mode}: {said}");
            assert!(
                said.contains(&format!("{counts}{} of access.principals", bob.id)),
                "{mode}: {said}"
            );
            assert!(!said.contains("does not count"), "{mode}: {said}");
            let cleared = world.run(&clear);
            let refused = String::from_utf8_lossy(&cleared.stderr).into_owned();
            assert_eq!(cleared.status.code(), Some(1), "{mode}: {refused}");
            assert!(refused.contains("access.row_counts"), "{mode}: {refused}");
            assert!(
                refused.contains("`keys rotate access`"),
                "{mode}: {refused}"
            );
            assert_eq!(api.as_admin(&bob.token), 200, "{mode}");
        }

        // As it says: what should not be there goes over the API, and what
        // is left is signed as it is.
        world.set("APP_ENCRYPTION", Some("both"));
        let admin = format!("/users/{}/roles/admin", bob.id);
        api.delete(&admin, &ada.token).ok(204);
        world.done(&["keys", "rotate", "access"]);
        world.set("APP_ENCRYPTION", Some("on"));
        world.start();
        let session = world.api().sign_in(&bob.email, &bob.password).ok(200);
        let bob = session.text("accessToken");
        assert_eq!(world.api().as_admin(&bob), 403);
        world.api().get("/users", &bob).ok(200);
        world.done(&checks);
    }

    /// Whoever can change the database can have it raise an exception, and
    /// choose its text: a terminal obeys nothing in it, and no line of it
    /// passes for one that the command prints.
    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn what_the_database_says_moves_nothing_on_the_terminal() {
        const FORGED: &str = "access: rows looked at: 26, and that do not count: 0";
        let mut world = World::new("escaped", "on");
        let [mallory] = world.people(["mallory"]);
        world.done(&["grant-role", &mallory.id, "support"]);
        world.sql(&format!(
            "CREATE FUNCTION public.forge() RETURNS trigger LANGUAGE plpgsql AS $$
             BEGIN
                 RAISE EXCEPTION USING MESSAGE = E'no\\x1b[1A\\x1b[2K\\r\\n{FORGED}\\x1b[8m';
             END $$;
             INSERT INTO access.principal_policies (principal_id, policy_id, attached_at)
             SELECT '{}', id, now() FROM access.policies LIMIT 1;
             CREATE TRIGGER forge BEFORE INSERT OR DELETE ON access.principal_policies
             FOR EACH ROW EXECUTE FUNCTION public.forge();
             CREATE TRIGGER forge BEFORE INSERT OR DELETE ON access.role_policies
             FOR EACH ROW EXECUTE FUNCTION public.forge()",
            mallory.id
        ));

        for format in ["json", "pretty"] {
            world.set("LOG_FORMAT", Some(format));
            for args in [
                &["clear-grants", "access.principals", &mallory.id][..],
                &["attach-policy", "support", "AdministratorAccess"],
            ] {
                let failed = world.run(args);
                let said = String::from_utf8_lossy(&failed.stderr).into_owned();
                assert_eq!(failed.status.code(), Some(1), "{args:?}: {said}");
                // Before it is the log, which has colors of its own.
                let (log, error) = said.split_once("Error: ").expect("an error");
                assert!(!log.contains("\u{1b}[1A"), "{format} {args:?}: {log:?}");
                assert!(error.contains("no\\u{1b}[1A\\u{1b}[2K\\r\\n"), "{error}");
                let obeyed = error.chars().find(|c| c.is_control() && *c != '\n');
                assert_eq!(obeyed, None, "{format} {args:?}: {error:?}");
                let forged = said.lines().any(|line| line.trim().starts_with(FORGED));
                assert!(!forged, "{format} {args:?}: {said}");
            }
        }
    }

    /// Once `on` has run, a row without a signature is somebody else's, and
    /// stops every start. The runbook's SQL, which this is, says that such
    /// rows do not count, and changes no other: then a start goes on, and the
    /// commands put right what is left.
    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn a_start_goes_on_once_the_runbooks_sql_says_what_does_not_count() {
        let mut world = World::new("unsigned", "on");
        let [ada, mallory] = world.people(["ada", "mallory"]);
        world.grant_admin(&ada);
        world.sql(&format!(
            "UPDATE access.policies SET key_version = NULL, signature = NULL
             WHERE name = 'AdministratorAccess';
             UPDATE access.roles SET key_version = 99 WHERE name = 'support';
             INSERT INTO access.role_assignments (principal_id, role_id, assigned_at)
             SELECT '{}', id, now() FROM access.roles WHERE name = 'admin'",
            mallory.id
        ));
        let stopped = world.run(&["admins"]);
        let said = String::from_utf8_lossy(&stopped.stderr).into_owned();
        assert_eq!(stopped.status.code(), Some(1), "{said}");
        // The version may be lost, and the role right, so nothing is taken
        // from it before somebody has looked.
        let support = world.read("SELECT id::text FROM access.roles WHERE name = 'support'");
        let refused = world.run(&["clear-grants", "access.roles", &support]);
        let said = String::from_utf8_lossy(&refused.stderr).into_owned();
        assert_eq!(refused.status.code(), Some(1), "{said}");
        assert!(
            said.contains("which access.data_keys does not hold"),
            "{said}"
        );

        for table in ["policies", "roles", "groups", "principals"] {
            world.sql(&format!(
                "UPDATE access.{table} SET signature = coalesce(signature, ''),
                     key_version = (SELECT max(version) FROM access.data_keys)
                 WHERE key_version IS NULL
                    OR key_version NOT IN (SELECT version FROM access.data_keys)"
            ));
        }
        world.sql(
            "INSERT INTO access.principals (id, signature, key_version)
             SELECT id, '', (SELECT max(version) FROM access.data_keys)
             FROM (SELECT principal_id AS id FROM access.role_assignments
                   UNION SELECT principal_id FROM access.group_members
                   UNION SELECT principal_id FROM access.principal_policies) AS given
             ON CONFLICT DO NOTHING",
        );

        // It writes the policy again as it ships. Of the role, only the
        // version was wrong, so its signature fits again.
        world.done(&["admins"]);
        let checked = world.run(&["keys", "check", "access"]);
        let said = String::from_utf8_lossy(&checked.stdout).into_owned();
        let forged = format!(
            "does not count: the row {} of access.principals",
            mallory.id
        );
        assert!(said.contains(&forged), "{said}");
        assert!(said.contains("that do not count: 1\n"), "{said}");
        world.done(&["clear-grants", "access.principals", &mallory.id]);
        world.done(&["keys", "check", "access"]);
        world.start();
        let api = world.api();
        for (person, may) in [(&ada, 200), (&mallory, 403)] {
            let session = api.sign_in(&person.email, &person.password).ok(200);
            assert_eq!(api.as_admin(&session.text("accessToken")), may);
        }
    }

    /// No start can write a built-in policy again while another row has its
    /// name, so it says that, and goes on. The runbook's SQL gives both rows
    /// their own names back.
    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn policies_that_have_each_others_names_count_once_the_runbooks_sql_swaps_them_back() {
        let mut world = World::new("swapped", "on");
        let [ada] = world.people(["ada"]);
        world.grant_admin(&ada);
        let mine = json!({ "description": "", "document": { "Statement": [
            { "Effect": "Allow", "Action": "users:GetUser", "Resource": "*" }
        ] } });
        let api = world.api();
        api.put("/policies/Mine", &ada.token, &mine).ok(200);
        let id = |name: &str| {
            world.read(&format!(
                "SELECT id::text FROM access.policies WHERE name = '{name}'"
            ))
        };
        let (built_in, mine) = (id("AdministratorAccess"), id("Mine"));
        world.sql(&format!(
            "UPDATE access.policies SET name = 'aside' WHERE id = '{built_in}';
             UPDATE access.policies SET name = 'AdministratorAccess' WHERE id = '{mine}';
             UPDATE access.policies SET name = 'Mine' WHERE id = '{built_in}'"
        ));
        assert_eq!(api.as_admin(&ada.token), 500);

        world.start();
        let said = world.errors(0);
        let why = "cannot be written again: another row has its name";
        let left = said.iter().filter(|line| line.contains(why));
        assert_eq!(left.count(), 1, "{said:?}");
        let checked = world.run(&["keys", "check", "access"]);
        let said = String::from_utf8_lossy(&checked.stdout).into_owned();
        let mut named: Vec<(&str, &str)> = said.lines().filter_map(the_row).collect();
        named.sort_unstable();
        let mut both = [&built_in, &mine].map(|id| ("access.policies", id.as_str()));
        both.sort_unstable();
        assert_eq!(named, both, "{said}");

        world.sql(&swap_names(&built_in, &mine));
        world.done(&["keys", "check", "access"]);
        let session = world.api().sign_in(&ada.email, &ada.password).ok(200);
        assert_eq!(world.api().as_admin(&session.text("accessToken")), 200);
    }

    /// No start gives a role back what ships with it, so clearing `admin`
    /// locks every admin out, until somebody runs what the command prints.
    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn a_cleared_admin_role_has_its_policy_again_once_a_command_attaches_it() {
        let mut world = World::new("cleared_admin", "on");
        let [ada] = world.people(["ada"]);
        world.grant_admin(&ada);
        let admin = world.read("SELECT id::text FROM access.roles WHERE name = 'admin'");
        world.sql("UPDATE access.roles SET description = 'Mine.' WHERE name = 'admin'");
        assert_eq!(world.api().as_admin(&ada.token), 500);

        let said = world.done(&["clear-grants", "access.roles", &admin]);

        assert!(
            said.contains("the policy \"AdministratorAccess\""),
            "{said}"
        );
        assert_eq!(world.api().as_admin(&ada.token), 403);
        world.start();
        let session = world.api().sign_in(&ada.email, &ada.password).ok(200);
        let token = session.text("accessToken");
        assert_eq!(world.api().as_admin(&token), 403, "nor does a start");

        let attach = said
            .lines()
            .find_map(|line| line.trim().split_once(" attach-policy "));
        let (_, attach) = attach.expect("it says how");
        assert_eq!(attach, "admin AdministratorAccess");
        let args: Vec<&str> = ["attach-policy"]
            .into_iter()
            .chain(attach.split(' '))
            .collect();
        world.done(&args);
        assert_eq!(world.api().as_admin(&token), 200);
        world.done(&["keys", "check"]);
    }
}
