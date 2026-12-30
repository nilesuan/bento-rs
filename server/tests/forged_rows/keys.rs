//! While the keys change, and after: the rest of the ways, which put back
//! what was right once.

use std::{
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::Duration,
};

use platform::{
    config::{EncryptionConfig, EncryptionMode},
    crypto::{Encryption, ModuleKeys, Protected},
};
use serde_json::json;
use sqlx::PgPool;

use crate::world::{Api, Person, ROOT_KEY, World, printed};

const ANOTHER_ROOT_KEY: &str = "forged-rows-another-key-0123456789abcdef";

/// The rows that say who is an admin, how they sign in, and what locks them.
const KEPT: [&str; 5] = [
    "access.role_assignments",
    "access.principals",
    "identity.credentials",
    "access.data_keys",
    "identity.data_keys",
];

/// Keeps a copy of the rows, called `when`.
fn keep(world: &World, when: &str) {
    let mut sql = format!("CREATE SCHEMA {when};");
    for table in KEPT {
        let copy = copy_of(when, table);
        sql += &format!("CREATE TABLE {copy} AS TABLE {table};");
    }
    world.sql(&sql);
}

fn copy_of(when: &str, table: &str) -> String {
    format!("{when}.{}", table.replace('.', "_"))
}

/// Carol was an admin, and Dave is one, who has changed his password since:
/// whoever kept the rows of that time, and knows the old password, puts them
/// back. Copies are `before` and `now`.
struct Former {
    ada: Person,
    carol: Person,
    dave: Person,
}

/// The password that `person` changed theirs to.
fn new_password(person: &Person) -> String {
    format!("the password of {} now", person.email)
}

/// What whoever signs in gets of what only an admin may read: 200, or what
/// refuses them.
fn as_admin(api: Api, email: &str, password: &str) -> u16 {
    let session = api.sign_in(email, password);
    match session.status {
        200 => api.as_admin(&session.text("accessToken")),
        refused => refused,
    }
}

impl Former {
    fn new(world: &World) -> Self {
        let api = world.api();
        let [ada] = world.people(["ada"]);
        world.grant_admin(&ada);
        let [carol, dave] = world.people(["carol", "dave"]);
        let admin = |person: &Person| format!("/users/{}/roles/admin", person.id);
        for person in [&carol, &dave] {
            let given = api.put(&admin(person), &ada.token, &json!(null));
            given.ok(204);
        }
        keep(world, "before");
        api.delete(&admin(&carol), &ada.token).ok(204);
        let change =
            json!({ "currentPassword": dave.password, "newPassword": new_password(&dave) });
        let changed = api.post("/auth/change-password", Some(&dave.token), &change);
        changed.ok(200);
        keep(world, "now");
        let former = Self { ada, carol, dave };
        assert_eq!(former.gets_in(api), (403, 401), "neither gets in");
        former
    }

    /// What Carol is answered, and whoever knows Dave's old password: 200
    /// for an admin.
    fn gets_in(&self, api: Api) -> (u16, u16) {
        (
            as_admin(api, &self.carol.email, &self.carol.password),
            as_admin(api, &self.dave.email, &self.dave.password),
        )
    }

    /// Puts back their rows as they were `when`.
    fn put_back(&self, world: &World, when: &str) {
        let mut sql = String::new();
        for (table, of, person) in [
            ("access.role_assignments", "principal_id", &self.carol),
            ("access.principals", "id", &self.carol),
            ("identity.credentials", "user_id", &self.dave),
        ] {
            let theirs = format!("WHERE {of} = '{}'", person.id);
            let copy = copy_of(when, table);
            sql += &format!(
                "DELETE FROM {table} {theirs};
                 INSERT INTO {table} SELECT * FROM {copy} {theirs};"
            );
        }
        world.sql(&sql);
    }
}

/// Lets an hour pass for the workers of `access` and `identity`, by their
/// clock and the database's, so that they retire the first version of each
/// module's key.
fn retire_the_first_versions(world: &World) {
    let root_key = EncryptionConfig {
        mode: EncryptionMode::On,
        key: Some(ROOT_KEY.to_owned()),
        previous_keys: Vec::new(),
    };
    let encryption = Encryption::new(&root_key).expect("a root key");
    let modules = [
        ("access", Protected::from(access_infrastructure::SIGNED)),
        (
            "identity",
            Protected {
                encrypted: identity_infrastructure::ENCRYPTED,
                signed: identity_infrastructure::SIGNED,
            },
        ),
    ];
    world.block_on(async {
        let pool = PgPool::connect(&world.database.url).await;
        let pool = pool.expect("the database");
        for (module, protected) in modules {
            let keys = ModuleKeys::unread(module, pool.clone().into(), protected, &encryption);
            keys.tend(&|| false).await.expect("no row needs it");
            let an_hour_ago = format!(
                "UPDATE {module}.data_keys SET unused_since = unused_since - INTERVAL '1 hour'"
            );
            let done = sqlx::raw_sql(sqlx::AssertSqlSafe(an_hour_ago));
            done.execute(&pool).await.expect("an hour ago");
            tokio::time::pause();
            tokio::time::advance(Duration::from_secs(60 * 60)).await;
            tokio::time::resume();
            keys.tend(&|| false).await.expect("it is retired");
        }
        pool.close().await;
    });
    for (module, _) in modules {
        let retired = "SELECT retired_at IS NOT NULL FROM";
        world.wait_until(&format!("{retired} {module}.data_keys WHERE version = 1"));
    }
}

/// Uses the API as people do, and fails if anybody is refused, until `stop`.
/// How often.
fn go_on(api: Api, mut person: Person, stop: &AtomicBool) -> u32 {
    let first = person.token.clone();
    let mut rounds = 0;
    while !stop.load(Ordering::Relaxed) {
        let me = format!("/users/{}", person.id);
        for token in [&first, &person.token] {
            api.get(&me, token).ok(200);
        }
        let refreshed = api.refresh(&person.refresh_token).ok(200);
        person.token = refreshed.text("accessToken");
        person.refresh_token = refreshed.text("refreshToken");
        rounds += 1;
    }
    rounds
}

// The tests are in a module named after the integration whose service
// they need, which CI selects them by (xtask/src/integrations.rs).
mod binary {
    use super::*;

    /// The ways 14 and 15 of the issue. A signature says who wrote a row,
    /// and not when, so it takes new keys: of the module, and then a new root
    /// key, for whoever kept the module's old one as well.
    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn what_was_right_once_counts_until_the_keys_have_changed() {
        let mut world = World::new("former", "on");
        let former = Former::new(&world);
        former.put_back(&world, "before");
        assert_eq!(former.gets_in(world.api()), (200, 200), "as in the issue");
        former.put_back(&world, "now");
        assert_eq!(former.gets_in(world.api()), (403, 401));

        world.done(&["keys", "rotate", "--all"]);
        retire_the_first_versions(&world);
        world.set("APP_ENCRYPTION_KEY", Some(ANOTHER_ROOT_KEY));
        world.set("APP_ENCRYPTION_PREVIOUS_KEYS", Some(ROOT_KEY));
        world.done(&["keys", "relock"]);
        world.set("APP_ENCRYPTION_PREVIOUS_KEYS", None);
        world.start();
        let api = world.api();
        let Former { ada, dave, .. } = &former;
        assert_eq!(as_admin(api, &ada.email, &ada.password), 200);
        assert_eq!(as_admin(api, &dave.email, &new_password(dave)), 200);

        former.put_back(&world, "before");
        assert_eq!(former.gets_in(api), (500, 401));
        let errors = world.errors(0);
        for (table, person) in [
            ("access.principals", &former.carol),
            ("identity.credentials", &former.dave),
        ] {
            let named = |error: &&String| error.contains(table) && error.contains(&person.id);
            assert!(errors.iter().any(|error| named(&error)), "{errors:?}");
        }
        let others = as_admin(api, &ada.email, &ada.password);
        assert_eq!(others, 200, "nobody else is refused");

        // With the old keys as well, as they were locked then. Nothing opens
        // them, so nobody gets in, though a server does not start either.
        for module in ["access", "identity"] {
            let keys = format!("{module}.data_keys");
            let copy = copy_of("before", &keys);
            world.sql(&format!(
                "DELETE FROM {keys} WHERE version = 1; INSERT INTO {keys} SELECT * FROM {copy}"
            ));
        }
        assert_eq!(former.gets_in(api), (500, 401));
        for args in [
            &["keys", "check"][..],
            &["grant-role", &former.carol.id, "admin"],
        ] {
            let refused = world.run(args);
            assert_eq!(refused.status.code(), Some(1), "{args:?}");
            let said = String::from_utf8_lossy(&refused.stderr);
            let why = "APP_ENCRYPTION_KEY is not the key that locked version 1 of the access";
            assert!(said.contains(why), "{args:?}: {said}");
        }

        // What the runbook says to do then. Nothing on them counts, so the
        // rows that were put back are named, and cleared, like any other.
        for module in ["access", "identity"] {
            let retire = "SET retired_at = now() WHERE version = 1 AND retired_at IS NULL";
            world.sql(&format!("UPDATE {module}.data_keys {retire}"));
        }
        let checked = world.run(&["keys", "check"]);
        let said = String::from_utf8_lossy(&checked.stdout).into_owned();
        assert_eq!(said.matches("does not count: ").count(), 2, "{said}");
        for person in [&former.carol, &former.dave] {
            assert!(said.contains(&person.id), "{said}");
        }
        world.done(&["clear-grants", "access.principals", &former.carol.id]);
        world.sql(&format!(
            "DELETE FROM identity.credentials WHERE user_id = '{}'",
            former.dave.id
        ));
        world.done(&["keys", "check"]);
        world.start();
        assert_eq!(former.gets_in(world.api()), (403, 401));
    }

    /// The same without signatures: nothing ends what was right once.
    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn without_signatures_what_was_right_once_goes_on_counting() {
        let world = World::new("former_off", "off");
        let former = Former::new(&world);
        world.done(&["keys", "rotate", "--all"]);
        former.put_back(&world, "before");
        assert_eq!(former.gets_in(world.api()), (200, 200));
    }

    /// Whoever is signed in stays so, whoever signs in gets in, and whatever
    /// anybody writes counts: while the command goes over the rows, once it
    /// has written all but one of them anew, and once it is done.
    #[test]
    #[ignore = "starts the binary, which needs DATABASE_URL; run with --include-ignored"]
    fn nobody_is_refused_while_the_keys_change() {
        let world = World::new("changing", "on");
        let api = world.api();
        let [ada] = world.people(["ada"]);
        world.grant_admin(&ada);
        let [bob, carol, dave] = world.people(["bob", "carol", "dave"]);
        let stop = AtomicBool::new(false);
        let everyone = |new: &str| {
            let given = format!("/users/{}/roles/support", bob.id);
            api.put(&given, &ada.token, &json!(null)).ok(204);
            api.get("/users", &bob.token).ok(200);
            api.delete(&given, &ada.token).ok(204);
            assert_eq!(api.get("/users", &bob.token).status, 403);
            for person in [&ada, &bob, &carol] {
                let session = api.sign_in(&person.email, &person.password).ok(200);
                api.refresh(&session.text("refreshToken")).ok(200);
            }
            let reset = json!({ "email": carol.email });
            api.post("/auth/request-password-reset", None, &reset)
                .ok(202);
            api.sign_up(new);
            assert_eq!(api.as_admin(&ada.token), 200);
        };
        // The command waits for a row that somebody else holds.
        let held = format!(
            "SELECT FROM identity.refresh_tokens WHERE user_id = '{}' FOR UPDATE",
            carol.id
        );

        thread::scope(|scope| {
            let goes_on = scope.spawn(|| go_on(api, dave, &stop));
            world.sql(&format!("BEGIN; {held}"));
            let args = ["keys", "rotate", "--all"];
            let command = world.spawn(&args);
            world.wait_until("SELECT count(*) = 2 FROM identity.data_keys");
            for table in [
                "access.roles",
                "access.principals",
                "notifications.notifications",
            ] {
                let done = format!("SELECT bool_and(key_version = 2) FROM {table}");
                world.wait_until(&done);
            }
            everyone("erin");
            world.sql("COMMIT");
            let done = command.wait_with_output().expect("it ends");
            let said = printed(&args, &done);
            assert!(said.contains("identity: version 2 of its key"), "{said}");
            everyone("frank");
            stop.store(true, Ordering::Relaxed);
            let rounds = goes_on.join().expect("nobody was refused");
            assert!(rounds > 1, "they went on meanwhile");
        });

        // Whichever version the server wrote with meanwhile, it all counts.
        let said = world.done(&["keys", "check"]);
        for module in [
            "users",
            "files",
            "notifications",
            "access",
            "identity",
            "jobs",
        ] {
            assert!(
                said.contains(&format!("{module}: rows looked at: ")),
                "{said}"
            );
        }
        assert_eq!(said.matches("that do not count: 0").count(), 6, "{said}");
        assert!(world.errors(0).is_empty(), "{:?}", world.errors(0));
    }
}
