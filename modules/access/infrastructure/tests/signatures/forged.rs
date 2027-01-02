//! Somebody who can change the database, and has nothing else, gets nothing
//! from it, and no honest change signs what they put there.

use std::collections::BTreeMap;

use access_domain::{
    AccessError, DoesNotCount, GroupRepository, PolicyRepository, Role, RoleName, RoleRepository,
    Standing, StoredGrants,
};
use access_infrastructure::SIGNED;
use kernel::{
    Action, Actor, AppError, Change, Clock, PageRequest, SystemClock, testing::TracedErrors,
};
use platform::{
    config::EncryptionMode,
    testing::{every_column_has_its_place, signed_tables_are_there},
};
use sqlx::PgPool;
use uuid::Uuid;

use crate::world::{
    ADA, BOB, CALLERS, HONEST, Honest, MALLORY, World, group, id, policy, role, store,
};

/// One thing that somebody does with SQL.
struct Way {
    sql: &'static str,
    /// The rows that do not count then: the table of each, and what it is
    /// called. An error names one.
    rows: &'static [(&'static str, &'static str)],
    /// Whose requests are refused, until somebody puts it right.
    refused: &'static [Uuid],
}

const EVERYONE: &[Uuid] = &[MALLORY, ADA, BOB];

macro_rules! ways {
    ($($sql:literal => [$($table:literal $name:literal),+], $refused:expr;)*) => {
        &[$(Way {
            sql: $sql,
            rows: &[$((concat!("access.", $table), $name)),+],
            refused: $refused,
        }),*]
    };
}

const WAYS: &[Way] = ways! {
    // They take the role of an admin,
    "INSERT INTO access.role_assignments (principal_id, role_id, assigned_at)
     VALUES ($mallory, $admin, now())"
        => ["principals" "mallory"], &[MALLORY];
    "INSERT INTO access.role_assignments (principal_id, role_id, assigned_at)
     VALUES ($bob, $admin, now())"
        => ["principals" "bob"], &[BOB];
    "UPDATE access.role_assignments SET principal_id = $mallory WHERE principal_id = $ada"
        => ["principals" "mallory", "principals" "ada"], &[MALLORY, ADA];
    // with a row that says that it is signed,
    "INSERT INTO access.principals (id) VALUES ($bob);
     INSERT INTO access.role_assignments (principal_id, role_id, assigned_at)
     VALUES ($bob, $admin, now())"
        => ["principals" "bob"], &[BOB];
    "INSERT INTO access.principals (id, key_version) VALUES ($bob, 0);
     INSERT INTO access.role_assignments (principal_id, role_id, assigned_at)
     VALUES ($bob, $admin, now())"
        => ["principals" "bob"], &[BOB];
    "INSERT INTO access.principals (id, key_version, signature) VALUES ($bob, 7, '\\x00');
     INSERT INTO access.role_assignments (principal_id, role_id, assigned_at)
     VALUES ($bob, $admin, now())"
        => ["principals" "bob"], &[BOB];
    "INSERT INTO access.principals (id, key_version, signature)
     SELECT $bob, key_version, signature FROM access.principals WHERE id = $ada;
     INSERT INTO access.role_assignments (principal_id, role_id, assigned_at)
     VALUES ($bob, $admin, now())"
        => ["principals" "bob"], &[BOB];
    "UPDATE access.principals SET key_version = NULL, signature = NULL WHERE id = $mallory"
        => ["principals" "mallory"], &[MALLORY];
    // join a group, or give theirs the role,
    "INSERT INTO access.group_members (group_id, principal_id, added_at)
     VALUES ($staff, $bob, now())"
        => ["principals" "bob"], &[BOB];
    "INSERT INTO access.group_roles (group_id, role_id, assigned_at)
     VALUES ($staff, $admin, now())"
        => ["groups" "staff"], &[MALLORY];
    // attach a policy to themselves, or to what they have,
    "INSERT INTO access.principal_policies (principal_id, policy_id, attached_at)
     VALUES ($mallory, $Everything, now())"
        => ["principals" "mallory"], &[MALLORY];
    "INSERT INTO access.group_policies (group_id, policy_id, attached_at)
     VALUES ($staff, $Everything, now())"
        => ["groups" "staff"], &[MALLORY];
    "INSERT INTO access.role_policies (role_id, policy_id, attached_at)
     VALUES ($authenticated, $Everything, now())"
        => ["roles" "authenticated"], EVERYONE;
    // or rewrite one that they have.
    r#"UPDATE access.policies
       SET document = '{"Statement":{"Effect":"Allow","Action":"*","Resource":"*"}}'
       WHERE id = $Profile"#
        => ["policies" "Profile"], EVERYONE;
    "UPDATE access.policies AS mine
     SET document = theirs.document, key_version = theirs.key_version,
         signature = theirs.signature
     FROM access.policies AS theirs WHERE mine.id = $Profile AND theirs.id = $Everything"
        => ["policies" "Profile"], EVERYONE;
    "UPDATE access.policies SET name = 'Mine' WHERE id = $Reports"
        => ["policies" "Reports"], &[MALLORY];
    "UPDATE access.policies SET description = 'Mine.' WHERE id = $Reports"
        => ["policies" "Reports"], &[MALLORY];
    "UPDATE access.policies SET built_in = false WHERE id = $Reports"
        => ["policies" "Reports"], &[MALLORY];
    "UPDATE access.policies SET built_in_revision = 9 WHERE id = $Reports"
        => ["policies" "Reports"], &[MALLORY];
    "UPDATE access.policies SET built_in_revision = NULL WHERE id = $Reports"
        => ["policies" "Reports"], &[MALLORY];
    "UPDATE access.policies SET created_at = now() WHERE id = $Reports"
        => ["policies" "Reports"], &[MALLORY];
    // A time that Bento cannot read says nothing of the other rows.
    "UPDATE access.policies SET updated_at = 'infinity' WHERE id = $Reports"
        => ["policies" "Reports"], &[MALLORY];
    // They change what a role or a group is called, so that theirs is the
    // one that a policy or an admin means,
    "UPDATE access.roles SET name = 'was_admin' WHERE id = $admin;
     UPDATE access.roles SET name = 'admin' WHERE id = $support;
     UPDATE access.roles SET name = 'support' WHERE id = $admin"
        => ["roles" "support", "roles" "admin"], &[MALLORY, ADA];
    "UPDATE access.roles SET name = 'was_everyones' WHERE id = $authenticated;
     UPDATE access.roles SET name = 'authenticated' WHERE id = $admin"
        => ["roles" "admin", "roles" "authenticated"], EVERYONE;
    "UPDATE access.roles SET description = 'Mine.' WHERE id = $support"
        => ["roles" "support"], &[MALLORY];
    "UPDATE access.roles SET built_in = true WHERE id = $support"
        => ["roles" "support"], &[MALLORY];
    "UPDATE access.roles SET built_in_revision = 9 WHERE id = $support"
        => ["roles" "support"], &[MALLORY];
    "UPDATE access.groups SET name = 'admins' WHERE id = $staff"
        => ["groups" "staff"], &[MALLORY];
    "UPDATE access.groups SET description = 'Mine.' WHERE id = $staff"
        => ["groups" "staff"], &[MALLORY];
    // or take away what says what they may not do.
    "DELETE FROM access.group_policies WHERE group_id = $staff AND policy_id = $NoUploads"
        => ["groups" "staff"], &[MALLORY];
    "DELETE FROM access.group_roles WHERE group_id = $staff"
        => ["groups" "staff"], &[MALLORY];
    "DELETE FROM access.role_policies WHERE role_id = $support AND policy_id = $Reports"
        => ["roles" "support"], &[MALLORY];
    "DELETE FROM access.group_members WHERE principal_id = $mallory"
        => ["principals" "mallory"], &[MALLORY];
    "DELETE FROM access.role_assignments WHERE principal_id = $mallory"
        => ["principals" "mallory"], &[MALLORY];
    "DELETE FROM access.principal_policies WHERE principal_id = $mallory"
        => ["principals" "mallory"], &[MALLORY];
    "DELETE FROM access.principal_policies WHERE principal_id = $mallory;
     DELETE FROM access.role_assignments WHERE principal_id = $mallory;
     DELETE FROM access.group_members WHERE principal_id = $mallory"
        => ["principals" "mallory"], &[MALLORY];
    "DELETE FROM access.principals WHERE id = $mallory"
        => ["principals" "mallory"], &[MALLORY];
    "DELETE FROM access.groups WHERE id = $staff"
        => ["principals" "mallory"], &[MALLORY];
    "DELETE FROM access.roles WHERE id = $support"
        => ["principals" "mallory", "groups" "staff"], &[MALLORY];
};

/// What a list names is gone, and the list is as it was. Only the owner of
/// the tables can do this: a foreign key takes the links along, or refuses.
const GONE: &[Way] = ways! {
    "DELETE FROM access.policies WHERE id = $NoUploads"
        => ["policies" "NoUploads"], &[MALLORY];
    "DELETE FROM access.policies WHERE id = $Profile"
        => ["policies" "Profile"], EVERYONE;
    "DELETE FROM access.roles WHERE id = $support"
        => ["roles" "support"], &[MALLORY];
    "DELETE FROM access.groups WHERE id = $staff"
        => ["groups" "staff"], &[MALLORY];
};

const NO_FOREIGN_KEYS: &str = "DO $$ DECLARE key record; BEGIN
    FOR key IN SELECT conrelid::regclass AS of, conname FROM pg_constraint
               WHERE contype = 'f' AND connamespace = 'access'::regnamespace LOOP
        EXECUTE format('ALTER TABLE %s DROP CONSTRAINT %I', key.of, key.conname);
    END LOOP; END $$";

impl Way {
    /// Whether `err`, which the log shows, names one of the rows.
    fn is_named_in(&self, err: &AppError) -> bool {
        let log = format!("{err:?}");
        let named = |(table, name): &(&str, &str)| {
            log.contains(table) && log.contains(&id(name).to_string())
        };
        DoesNotCount::caused(err) && self.rows.iter().any(named)
    }
}

impl World {
    /// What each of [`CALLERS`] may do, or that it is refused.
    async fn callers(&self) -> Vec<Result<Vec<String>, AppError>> {
        let mut found = Vec::new();
        for caller in CALLERS {
            found.push(self.policies_for(caller).await);
        }
        found
    }

    /// As [`callers`](Self::callers), where nobody is refused.
    async fn nobody_refused(&self, why: &str) -> Vec<Vec<String>> {
        let callers = self.callers().await.into_iter();
        callers.map(|found| found.expect(why)).collect()
    }

    /// Whether the database says that somebody was given anything.
    async fn holds_anything(&self, somebody: Uuid) -> bool {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT FROM access.role_assignments WHERE principal_id = $1)
                 OR EXISTS (SELECT FROM access.group_members WHERE principal_id = $1)
                 OR EXISTS (SELECT FROM access.principal_policies WHERE principal_id = $1)",
        )
        .bind(somebody)
        .fetch_one(&self.pool)
        .await
        .expect("what they were given")
    }

    /// What each may do once `honest` has been made to a world that nobody
    /// else changed.
    async fn after_each(&self) -> Vec<(Honest, Vec<Vec<String>>)> {
        let mut after = Vec::new();
        for &honest in HONEST {
            self.put_back().await;
            let made = honest.make(&self.store).await;
            assert!(
                made.expect("an honest change"),
                "{honest:?} changes something"
            );
            after.push((honest, self.nobody_refused(&format!("{honest:?}")).await));
        }
        self.put_back().await;
        after
    }
}

/// The tests that need Postgres, by the name that CI selects them by.
mod postgres {
    use super::*;

    #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn the_schema_fits_the_list_of_signed_tables(pool: PgPool) {
        signed_tables_are_there(&pool, "access", SIGNED).await;
        let shown = "it is shown to admins, and says nothing of what anybody may do";
        let owners = "the row whose list it is on says whose it is: hidden from that, the list \
                      no longer fits its signature, and nobody else's row names it";
        let from_the_id = "the id of the row comes from the tenant and from who it is";
        every_column_has_its_place(
            &pool,
            "access",
            SIGNED,
            &[
                ("role_policies.attached_at", shown),
                ("role_assignments.assigned_at", shown),
                ("group_members.added_at", shown),
                ("group_roles.assigned_at", shown),
                ("group_policies.attached_at", shown),
                ("principal_policies.attached_at", shown),
                ("role_policies_taken_off.taken_off_at", shown),
                ("role_policies.tenant_id", owners),
                ("role_policies_taken_off.tenant_id", owners),
                ("role_assignments.tenant_id", owners),
                ("group_members.tenant_id", owners),
                ("group_roles.tenant_id", owners),
                ("group_policies.tenant_id", owners),
                ("principal_policies.tenant_id", owners),
                ("principals.tenant_id", from_the_id),
                ("principals.principal_id", from_the_id),
            ],
        )
        .await;
    }

    /// Each request of somebody that a changed row is about is refused, and
    /// the log names the row. Everybody else's goes on.
    #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn what_somebody_else_changed_does_not_count(pool: PgPool) {
        let world = World::new(pool).await;
        let before = world.nobody_refused("the world as it was made").await;
        for (ways, prepare) in [(WAYS, ""), (GONE, NO_FOREIGN_KEYS)] {
            world.run(prepare).await;
            for way in ways {
                world.put_back().await;
                world.run(way.sql).await;
                for ((caller, found), before) in
                    CALLERS.iter().zip(world.callers().await).zip(&before)
                {
                    let refused = caller.is_some_and(|id| way.refused.contains(&id));
                    match found {
                        Ok(found) => {
                            assert!(!refused, "{caller:?} is refused after {}", way.sql);
                            assert_eq!(&found, before, "{caller:?} after {}", way.sql);
                        }
                        Err(err) => {
                            assert!(refused, "{caller:?} after {}: {err:?}", way.sql);
                            assert!(way.is_named_in(&err), "{}: {err:?}", way.sql);
                        }
                    }
                }
            }
        }
        world.put_back().await;
        assert_eq!(world.nobody_refused("put right").await, before);
    }

    /// Whatever an admin, a start, or the module that deletes a user does
    /// next, it does not sign what somebody else put there: a caller is
    /// refused, or has what the change alone gives.
    async fn no_honest_change_signs(pool: PgPool, ways: &[Way]) {
        let world = World::new(pool).await;
        let before = world.nobody_refused("the world as it was made").await;
        let after = world.after_each().await;
        for way in ways {
            for (honest, after) in &after {
                world.put_back().await;
                world.run(way.sql).await;
                let made = honest.make(&world.store).await;
                if let Err(err) = &made {
                    let of_a_row = way.is_named_in(err) || !DoesNotCount::caused(err);
                    assert!(of_a_row, "{honest:?} after {}: {err:?}", way.sql);
                }
                // Whoever is forgotten has nothing, also where somebody else
                // had taken it away.
                let forgotten = matches!(honest, Honest::Forget(_)) && made.is_ok();
                let expected = if forgotten || made.unwrap_or(false) {
                    after
                } else {
                    &before
                };
                for ((caller, found), expected) in
                    CALLERS.iter().zip(world.callers().await).zip(expected)
                {
                    match found {
                        Ok(found) => assert_eq!(
                            &found, expected,
                            "{caller:?} after {} and {honest:?}",
                            way.sql
                        ),
                        Err(err) => assert!(DoesNotCount::caused(&err), "{err:?}"),
                    }
                }
            }
        }
    }

    // In two halves, which run beside each other.

    #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn no_honest_change_signs_what_somebody_else_changed(pool: PgPool) {
        no_honest_change_signs(pool, &WAYS[..WAYS.len() / 2]).await;
    }

    #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn no_honest_change_signs_what_is_left_after_somebody_else(pool: PgPool) {
        no_honest_change_signs(pool, &WAYS[WAYS.len() / 2..]).await;
    }

    /// Whoever swaps two names just before an admin says one of them, and
    /// swaps them back after, does not get the other.
    #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn an_honest_change_never_means_another_by_its_name(pool: PgPool) {
        let world = World::new(pool).await;
        let before = world.nobody_refused("the world as it was made").await;
        let after = world.after_each().await;
        // A start only retires what is built in.
        let ships = "
            UPDATE access.policies
            SET built_in = NOT built_in,
                built_in_revision = NULLIF(1 - COALESCE(built_in_revision, 0), 0)
            WHERE id IN ($Reports, $NoUploads);";
        for (table, one, other, also) in [
            ("roles", "clerk", "admin", ""),
            ("roles", "support", "admin", ""),
            ("roles", "support", "clerk", ""),
            ("groups", "staff", "night", ""),
            ("policies", "Spare", "Everything", ""),
            ("policies", "Reports", "NoUploads", ships),
        ] {
            let renamed = |one: &str, other: &str| {
                format!(
                    "{also}
                     UPDATE access.{table} SET name = 'aside' WHERE id = ${one};
                     UPDATE access.{table} SET name = '{one}' WHERE id = ${other};
                     UPDATE access.{table} SET name = '{other}' WHERE id = ${one}"
                )
            };
            let swapped = renamed(one, other);
            let back = format!(
                "{also}
                 UPDATE access.{table} SET name = 'aside' WHERE id = ${one};
                 UPDATE access.{table} SET name = '{other}' WHERE id = ${other};
                 UPDATE access.{table} SET name = '{one}' WHERE id = ${one}"
            );
            for (honest, after) in &after {
                world.put_back().await;
                world.run(&swapped).await;
                let made = honest.make(&world.store).await.unwrap_or(false);
                world.run(&back).await;
                let expected = if made { after } else { &before };
                let found = world.callers().await;
                for ((caller, found), expected) in CALLERS.iter().zip(found).zip(expected) {
                    // Who had what was deleted meanwhile may be refused.
                    if let Ok(found) = found {
                        assert_eq!(
                            &found, expected,
                            "{caller:?}, after {honest:?} while {one} was called {other}"
                        );
                    } else {
                        assert!(
                            made,
                            "{caller:?} is refused, and {honest:?} changed nothing"
                        );
                    }
                }
            }
        }
    }

    /// Whoever looks at what is stored reads all of it, and is told of each
    /// row that does not count, and of no other.
    #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn whoever_looks_is_told_which_rows_do_not_count(pool: PgPool) {
        let world = World::new(pool).await;
        let ids = |names: &[&str]| names.iter().map(|name| id(name)).collect::<Vec<_>>();
        let roles = ids(&["authenticated", "admin", "support", "clerk"]);
        let groups = ids(&["staff", "night"]);
        let policies = ids(&["Everything", "NoUploads", "Profile", "Spare", "Reports"]);
        let mut looking = Vec::new();
        for mode in [
            EncryptionMode::On,
            EncryptionMode::Both,
            EncryptionMode::Off,
        ] {
            looking.push((mode, store(&world.pool, mode).await));
        }

        for way in WAYS {
            world.put_back().await;
            world.run(way.sql).await;
            for (mode, store) in &looking {
                let after = format!("with {mode:?} after {}", way.sql);
                let stored = store.all().await.expect(&after);
                let holders = store.holders(&roles, &groups, &policies).await;
                let named = stored.roles.into_iter().chain(stored.groups);
                let holds = named.chain(holders.expect(&after));
                let mut looked: BTreeMap<Uuid, Standing> =
                    holds.map(|holds| (holds.id, holds.standing)).collect();
                let of_policies = stored.policies.into_iter();
                looked.extend(of_policies.map(|policy| (policy.id, policy.standing)));

                for (table, name) in way.rows {
                    let row = format!("the row {} of {table} ", id(name));
                    match (mode, looked.remove(&id(name))) {
                        (EncryptionMode::On, Some(Standing::DoesNotCount(why)))
                        | (EncryptionMode::Both, Some(Standing::NotSigned(why))) => {
                            assert!(why.starts_with(&row), "{after}: {why}");
                        }
                        (EncryptionMode::Off, Some(Standing::Counts)) => {}
                        (_, None) if !world.holds_anything(id(name)).await => {}
                        (_, other) => panic!("{name} {after}: {other:?}"),
                    }
                }
                for (id, standing) in looked {
                    assert_eq!(standing, Standing::Counts, "{id} {after}");
                }
            }
        }
    }

    /// What admins read is checked as well.
    #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn what_admins_read_is_checked(pool: PgPool) {
        let world = World::new(pool).await;
        let store = &world.store;
        let read = async || {
            let page = PageRequest::first(10).expect("a page");
            let lost = |name: &'static str, err: Option<AppError>| err.map(|err| (name, err));
            [
                lost("policies", PolicyRepository::list(store).await.err()),
                lost(
                    "Reports",
                    PolicyRepository::find(store, &policy("Reports"))
                        .await
                        .err(),
                ),
                lost(
                    "Spare",
                    PolicyRepository::find(store, &policy("Spare")).await.err(),
                ),
                lost("roles", RoleRepository::list(store).await.err()),
                lost(
                    "support",
                    RoleRepository::find(store, &role("support")).await.err(),
                ),
                lost(
                    "clerk",
                    RoleRepository::find(store, &role("clerk")).await.err(),
                ),
                lost("groups", GroupRepository::list(store).await.err()),
                lost(
                    "staff",
                    GroupRepository::find(store, &group("staff")).await.err(),
                ),
                lost(
                    "night",
                    GroupRepository::find(store, &group("night")).await.err(),
                ),
                lost("members", store.members(&group("staff"), page).await.err()),
                lost("roles of", store.roles_of(MALLORY).await.err()),
                lost("groups of", store.groups_of(MALLORY).await.err()),
                lost("policies of", store.policies_of(MALLORY).await.err()),
                lost("roles of ada", store.roles_of(ADA).await.err()),
            ]
            .into_iter()
            .flatten()
            .collect::<BTreeMap<_, _>>()
        };
        let none = read().await;
        assert!(none.is_empty(), "{none:?}");

        let of_mallory = ["groups of", "members", "policies of", "roles of"];
        for (sql, table, name, expected) in [
            (
                "UPDATE access.policies SET description = 'Mine.' WHERE id = $Reports",
                "access.policies",
                "Reports",
                &[
                    "Reports",
                    "groups",
                    "groups of",
                    "policies",
                    "policies of",
                    "roles",
                    "roles of",
                    "staff",
                    "support",
                ][..],
            ),
            (
                "UPDATE access.roles SET description = 'Mine.' WHERE id = $support",
                "access.roles",
                "support",
                &[
                    "groups",
                    "groups of",
                    "roles",
                    "roles of",
                    "staff",
                    "support",
                ],
            ),
            (
                "UPDATE access.groups SET description = 'Mine.' WHERE id = $staff",
                "access.groups",
                "staff",
                &["groups", "groups of", "members", "staff"],
            ),
            (
                "INSERT INTO access.role_assignments (principal_id, role_id, assigned_at)
                 VALUES ($mallory, $admin, now())",
                "access.principals",
                "mallory",
                &of_mallory,
            ),
            (
                "INSERT INTO access.group_members (group_id, principal_id, added_at)
                 VALUES ($staff, $bob, now())",
                "access.principals",
                "bob",
                &["members"],
            ),
            (
                "DELETE FROM access.policies WHERE id = $Reports",
                "access.policies",
                "Reports",
                &[
                    "groups",
                    "groups of",
                    "policies of",
                    "roles",
                    "roles of",
                    "staff",
                    "support",
                ],
            ),
            (
                "DELETE FROM access.roles WHERE id = $support",
                "access.roles",
                "support",
                &["groups", "groups of", "roles of", "staff"],
            ),
            (
                "DELETE FROM access.groups WHERE id = $staff",
                "access.groups",
                "staff",
                &["groups of"],
            ),
        ] {
            world.put_back().await;
            if sql.starts_with("DELETE") {
                world.run(NO_FOREIGN_KEYS).await;
            }
            world.run(sql).await;
            let refused = read().await;
            let names: Vec<&str> = refused.keys().copied().collect();
            assert_eq!(names, expected, "after {sql}");
            for err in refused.values() {
                let log = format!("{err:?}");
                assert!(DoesNotCount::caused(err), "{log}");
                assert!(log.contains(table), "{log}");
                assert!(log.contains(&id(name).to_string()), "{log}");
            }
        }
    }

    /// A start reads what counts, and the log names the rest.
    #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_start_reads_what_counts(pool: PgPool) {
        let world = World::new(pool).await;
        world
            .run(
                "UPDATE access.policies SET updated_at = 'infinity' WHERE id = $Reports;
                 UPDATE access.roles SET description = 'Mine.' WHERE id = $clerk",
            )
            .await;
        let traced = TracedErrors::start();
        let policies = PolicyRepository::list_what_counts(&world.store).await;
        let policies = policies.expect("the policies that count");
        let roles = RoleRepository::list_what_counts(&world.store).await;
        let roles = roles.expect("the roles that count");

        let names: Vec<&str> = policies
            .iter()
            .map(|policy| policy.name().as_str())
            .collect();
        assert_eq!(
            names,
            ["Everything", "NoUploads", "Profile", "Spare", "Unused"]
        );
        let names: Vec<(&str, Vec<&str>)> = roles
            .iter()
            .map(|role| {
                let policies = role.policies().iter();
                (
                    role.name().as_str(),
                    policies.map(|policy| policy.as_str()).collect(),
                )
            })
            .collect();
        assert_eq!(
            names,
            [
                ("admin", vec!["Everything"]),
                ("authenticated", vec!["Profile"]),
                ("support", vec!["Profile"]),
            ]
        );
        let logged: Vec<String> = traced
            .events()
            .iter()
            .map(|event| event.fields["row"].clone())
            .collect();
        let (reports, clerk) = (id("Reports").to_string(), id("clerk").to_string());
        assert_eq!(logged, [reports.clone(), reports, clerk]);
    }

    /// A start that creates a built-in finds that it is there. If another
    /// server has just created it, the start reads it again. It would do so
    /// for ever if it took one that does not count for that.
    #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_built_in_that_does_not_count_is_not_another_servers(pool: PgPool) {
        let world = World::new(pool).await;
        let built_ins = [
            Honest::InstallRole("authenticated", &[]),
            Honest::InstallPolicy("Reports", &[]),
        ];
        for built_in in built_ins {
            let refused = built_in.make(&world.store).await;
            let refused = refused.expect_err("it is there");
            assert_eq!(refused.code(), "access.changed_concurrently");
        }
        world
            .run(
                "UPDATE access.roles SET description = 'Mine.' WHERE id = $authenticated;
                 UPDATE access.policies SET description = 'Mine.' WHERE id = $Reports",
            )
            .await;
        for built_in in built_ins {
            let refused = built_in.make(&world.store).await;
            let refused = refused.expect_err("it does not count");
            assert!(DoesNotCount::caused(&refused), "{refused:?}");
        }
    }

    /// The code knows all that a built-in policy says, so a start writes it
    /// anew, whatever somebody else made of it. But not where they gave its
    /// name to another row: both count once each has its own again.
    #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_start_writes_a_built_in_policy_anew(pool: PgPool) {
        let world = World::new(pool).await;
        let before = world.nobody_refused("the world as it was made").await;
        let start = Honest::Sync("Reports");
        assert!(start.make(&world.store).await.expect("in step"));
        let after = world.nobody_refused("in step").await;
        let ways = WAYS
            .iter()
            .filter(|way| way.rows == [("access.policies", "Reports")]);
        for way in ways {
            world.put_back().await;
            world.run(way.sql).await;
            let written = start.make(&world.store).await;
            assert!(written.unwrap_or_else(|err| panic!("{}: {err:?}", way.sql)));
            assert_eq!(world.nobody_refused(way.sql).await, after);
        }
        world.put_back().await;
        world
            .run(
                "UPDATE access.policies SET name = 'aside' WHERE id = $Reports;
                 UPDATE access.policies SET name = 'Reports' WHERE id = $Spare;
                 UPDATE access.policies SET name = 'Spare' WHERE id = $Reports",
            )
            .await;
        let swapped = world.stored().await;
        let refused = start.make(&world.store).await;
        let refused = refused.expect_err("another row has its name");
        assert!(AccessError::name_is_taken(&refused), "{refused:?}");
        assert_eq!(world.stored().await, swapped);
        world
            .run(
                "UPDATE access.policies SET name = 'aside' WHERE id = $Spare;
                 UPDATE access.policies SET name = 'Reports' WHERE id = $Reports;
                 UPDATE access.policies SET name = 'Spare' WHERE id = $Spare",
            )
            .await;
        let own = "each has its own name again";
        assert_eq!(world.nobody_refused(own).await, before);
    }

    /// While every row counts, a start signs the built-in policy that it
    /// writes, whoever changed it before: it writes all that the row says.
    #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_start_signs_the_built_in_policy_that_it_writes_while_every_row_counts(pool: PgPool) {
        let world = World::new(pool).await;
        let start = Honest::Sync("Reports");
        assert!(start.make(&world.store).await.expect("in step"));
        let after = world.nobody_refused("in step").await;
        let both = store(&world.pool, EncryptionMode::Both).await;
        for sql in [
            "UPDATE access.policies SET key_version = NULL, signature = NULL WHERE id = $Reports",
            "UPDATE access.policies SET signature = '\\x00' WHERE id = $Reports",
            r#"UPDATE access.policies
               SET document = '{"Statement":{"Effect":"Allow","Action":"*","Resource":"*"}}'
               WHERE id = $Reports"#,
            "UPDATE access.policies SET created_at = now() WHERE id = $Reports",
        ] {
            world.put_back().await;
            world.run(sql).await;
            let refused = world.policies_for(Some(MALLORY)).await;
            let refused = refused.expect_err("nobody signed that");
            assert!(DoesNotCount::caused(&refused), "{sql}: {refused:?}");
            assert!(start.make(&both).await.expect("in step"), "{sql}");
            assert_eq!(world.nobody_refused(sql).await, after, "{sql}");
        }
    }

    /// What is deleted goes, whoever has it. A holder that did not count
    /// goes on not counting, and the log names it.
    #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_holder_that_does_not_count_keeps_nothing_from_being_deleted(pool: PgPool) {
        let world = World::new(pool).await;
        for honest in [
            Honest::DeleteRole("support"),
            Honest::DeleteGroup("staff"),
            Honest::Retire("Reports"),
        ] {
            world.put_back().await;
            world
                .run(
                    "INSERT INTO access.role_assignments (principal_id, role_id, assigned_at)
                     VALUES ($mallory, $admin, now())",
                )
                .await;
            let traced = TracedErrors::start();
            assert!(honest.make(&world.store).await.expect("it goes"));
            let events = traced.events();
            assert_eq!(events.len(), 1, "{events:?}");
            let row = id("mallory").to_string();
            assert!(
                events[0].errors["error"]
                    .iter()
                    .any(|why| why.contains(&row))
            );
            let refused = world.policies_for(Some(MALLORY)).await;
            let refused = refused.expect_err("nobody signed what mallory holds");
            assert!(DoesNotCount::caused(&refused), "{refused:?}");
        }
    }

    /// Somebody's row stays when their last link goes: were it gone, a link
    /// from before could be put back.
    #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn whoever_has_nothing_left_keeps_a_row(pool: PgPool) {
        let world = World::new(pool).await;
        let nothing = world.policies_for(Some(BOB)).await.expect("nothing");
        for honest in [Honest::Assign(BOB, "admin"), Honest::Revoke(BOB, "admin")] {
            assert!(honest.make(&world.store).await.expect("a change"));
        }
        let left = world.policies_for(Some(BOB)).await;
        assert_eq!(left.expect("a row with no links"), nothing);
        // Taking away what is not there makes no row.
        world.put_back().await;
        let made = Honest::Revoke(BOB, "admin").make(&world.store).await;
        assert!(!made.expect("nothing to do"));
        world
            .run("DO $$ BEGIN ASSERT NOT EXISTS (SELECT 1 FROM access.principals WHERE id = $bob); END $$")
            .await;
    }

    /// What is still open (KI-72): somebody who has nothing left, and no row,
    /// looks like anybody who was never given anything. What denied them
    /// something is gone, and so is all that they were allowed.
    #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn deleting_all_that_somebody_holds_goes_unnoticed(pool: PgPool) {
        let world = World::new(pool).await;
        let nothing = world.policies_for(Some(BOB)).await.expect("nothing");
        let held = world.policies_for(Some(MALLORY)).await;
        assert_ne!(held.expect("what mallory holds"), nothing);
        world
            .run(
                "DELETE FROM access.role_assignments WHERE principal_id = $mallory;
                 DELETE FROM access.group_members WHERE principal_id = $mallory;
                 DELETE FROM access.principal_policies WHERE principal_id = $mallory;
                 DELETE FROM access.principals WHERE id = $mallory",
            )
            .await;
        let left = world.policies_for(Some(MALLORY)).await;
        assert_eq!(left.expect("no row, and nothing that needs one"), nothing);
    }

    /// The role that everybody has without being given it is on nobody's list,
    /// so no signature says that it is missed. The records do, once one says
    /// that Bento made it, whatever others say of it since.
    #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn the_role_that_everybody_has_is_missed(pool: PgPool) {
        let world = World::new(pool).await;
        let urn = "urn:bento::access:role/authenticated";
        let on_record = |action: &'static str| {
            Change::new(
                &Actor::system(),
                Action::new(action),
                urn,
                SystemClock.now(),
            )
        };
        let delete = "DELETE FROM access.roles WHERE id = $authenticated";
        // As before the first start: there is none, and it applies by its name.
        world.run(delete).await;
        let nothing = world.policies_for(Some(BOB)).await.expect("not made yet");
        assert_eq!(nothing, [""; 0]);

        world.put_back().await;
        let before = world.nobody_refused("the world as it was made").await;
        let everyone = Role::built_in(RoleName::authenticated(), "Everyone.", 1);
        let change = on_record("access:PutRole");
        let made = RoleRepository::sync(&world.store, &everyone, &change).await;
        made.expect("in step");
        assert_eq!(world.nobody_refused("in step").await, before);
        world.run(delete).await;
        for caller in EVERYONE {
            let refused = world.policies_for(Some(*caller)).await;
            let refused = refused.expect_err("the role is gone");
            assert!(DoesNotCount::caused(&refused), "{refused:?}");
            assert!(format!("{refused:?}").contains("the role authenticated"));
        }
        // Nobody who has not signed in has it.
        assert_eq!(world.policies_for(None).await.expect("another"), before[3]);
        // While every row counts, nothing is missed.
        for mode in [EncryptionMode::Both, EncryptionMode::Off] {
            let lenient = World {
                pool: world.pool.clone(),
                store: store(&world.pool, mode).await,
                names: world.names.clone(),
            };
            let found = lenient.policies_for(Some(BOB)).await;
            assert_eq!(found.expect("every row counts"), nothing);
        }

        // A record that says Bento deleted it is one that anybody can add who
        // can delete it.
        world.put_back().await;
        let name = RoleName::authenticated();
        let change = on_record("access:DeleteRole");
        let deleted = RoleRepository::delete(&world.store, &name, &change).await;
        assert!(deleted.expect("deleted on record"));
        let refused = world.policies_for(Some(BOB)).await;
        let refused = refused.expect_err("the role is gone");
        assert!(DoesNotCount::caused(&refused), "{refused:?}");
    }

    /// Of `both` and `off`: what the release before wrote counts, links that
    /// nobody has a row for as well.
    #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn rows_from_before_count_while_both_do(pool: PgPool) {
        let world = World::new(pool.clone()).await;
        let after = world.after_each().await;
        let from_before = "
            UPDATE access.policies SET key_version = NULL, signature = NULL;
            UPDATE access.roles SET key_version = NULL, signature = NULL;
            UPDATE access.groups SET key_version = NULL, signature = NULL;
            UPDATE access.principals SET key_version = NULL, signature = NULL;
            DELETE FROM access.principals WHERE id = $ada";
        let signed = "SELECT id FROM (
                SELECT id, key_version, signature FROM access.policies
                UNION ALL SELECT id, key_version, signature FROM access.roles
                UNION ALL SELECT id, key_version, signature FROM access.groups
                UNION ALL SELECT id, key_version, signature FROM access.principals
            ) AS row
            WHERE (key_version, signature) IS DISTINCT FROM (NULL, NULL)
              AND (id IN (SELECT id FROM world.policies UNION SELECT id FROM world.roles
                          UNION SELECT id FROM world.groups UNION SELECT id FROM world.principals)
                   OR key_version <> $1 OR (signature IS NULL) <> ($1 = 0))";
        for (mode, version) in [(EncryptionMode::Both, 1), (EncryptionMode::Off, 0)] {
            let lenient = World {
                pool: pool.clone(),
                store: store(&pool, mode).await,
                names: world.names.clone(),
            };
            for (honest, after) in &after {
                lenient.put_back().await;
                lenient.run(from_before).await;
                let made = honest.make(&lenient.store).await;
                assert!(made.expect("a change"), "{mode:?}: {honest:?}");
                let found = lenient
                    .nobody_refused(&format!("{mode:?}: {honest:?}"))
                    .await;
                assert_eq!(&found, after, "{mode:?}: {honest:?}");
                // What was not signed is not signed by a change, for nobody
                // knows who wrote it. What the change made is, unless it put
                // on a list what was not. So is a built-in policy, of which a
                // start writes all that it says.
                if mode == EncryptionMode::Both {
                    let wrong: Vec<Uuid> = sqlx::query_scalar(signed)
                        .bind(version)
                        .fetch_all(&pool)
                        .await
                        .expect("the rows");
                    let whole = match honest {
                        Honest::Sync(name) => vec![id(name)],
                        _ => Vec::new(),
                    };
                    assert_eq!(wrong, whole, "{mode:?}: {honest:?}");
                }
            }
        }
        let refused = world.policies_for(Some(ADA)).await;
        let refused = refused.expect_err("while it is on, a row that is not signed");
        assert!(DoesNotCount::caused(&refused), "{refused:?}");
    }
}
