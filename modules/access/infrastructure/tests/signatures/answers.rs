//! What the database answers is what it was asked for, or it is not taken.
//! Whoever owns the tables can make it give one row for another, each as the
//! module signed it: with an operator of their own, which every session looks
//! up first, with a view in the place of a table, or between two statements.

use std::cell::Cell;

use access_domain::{
    ChangeLog, DoesNotCount, Emptied, GrantRepository, GroupId, GroupRepository, HolderId,
    PolicyRepository, RoleId, RoleRepository,
};
use access_infrastructure::PgAccessStore;
use kernel::{AppError, PageRequest};
use platform::config::EncryptionMode;
use sqlx::{PgPool, postgres::PgPoolOptions};

use crate::world::{
    ADA, BOB, CALLERS, HONEST, Honest, MALLORY, World, change, group, id, keys, policy, role,
};

/// Two texts, or two ids, that each stand for the other wherever a query
/// compares what is stored with one of them.
type Swapped = &'static [(&'static str, &'static str)];

const NAMES: Swapped = &[
    ("'clerk'", "'admin'"),
    ("'staff'", "'night'"),
    ("'Spare'", "'Everything'"),
    ("'Reports'", "'NoUploads'"),
];
const OTHER_NAMES: Swapped = &[("'support'", "'admin'"), ("'Profile'", "'Everything'")];
const RESOURCES: Swapped = &[(
    "'urn:bento::access:role/clerk'",
    "'urn:bento::access:role/admin'",
)];
const ACTIONS: Swapped = &[("'access:PutRole'", "'access:AttachRolePolicy'")];
const AUTHORS: Swapped = &[("'system'", "'user'")];
const PEOPLE: Swapped = &[("$bob", "$ada")];
const PEOPLE_WHO_HOLD: Swapped = &[("$mallory", "$ada")];
const GROUPS: Swapped = &[("$staff", "$night")];
const IDS: Swapped = &[
    ("$mallory", "$ada"),
    ("$clerk", "$admin"),
    ("$Spare", "$Everything"),
];
const POLICIES: Swapped = &[("$Spare", "$Everything")];
const ROLES: Swapped = &[("$support", "$clerk")];

impl World {
    /// The same world, for a server that runs already, and whose new sessions
    /// find what `sql` makes in the schema `theirs` first, as `ALTER DATABASE
    /// … SET search_path` has them do.
    async fn with_theirs_first(&self, sql: &str) -> World {
        self.run(&format!(
            "DROP SCHEMA IF EXISTS theirs CASCADE; CREATE SCHEMA theirs; {sql}"
        ))
        .await;
        let options = (*self.pool.connect_options())
            .clone()
            .options([("search_path", "theirs,pg_catalog")]);
        let pool = PgPoolOptions::new().connect_lazy_with(options);
        let keys = keys(&self.pool, EncryptionMode::On).await;
        let store = PgAccessStore::new(pool.clone(), keys);
        World {
            pool,
            store,
            names: self.names.clone(),
        }
    }

    /// The same, where `=` for the type `of` takes each of `swapped` for the
    /// other.
    async fn compared_by_somebody_else(&self, of: &str, swapped: Swapped) -> World {
        self.compared_in("", of, swapped).await
    }

    /// The same, in the statements that hold `text` alone.
    async fn compared_in(&self, text: &str, of: &str, swapped: Swapped) -> World {
        let mut other = String::from("$2");
        for (one, another) in swapped {
            other = format!(
                "CASE $2 WHEN {one}::{of} THEN {another}::{of}
                         WHEN {another}::{of} THEN {one}::{of} ELSE {other} END"
            );
        }
        self.with_theirs_first(&format!(
            "CREATE FUNCTION theirs.alike({of}, {of}) RETURNS boolean IMMUTABLE LANGUAGE sql
                 SET search_path = pg_catalog AS $theirs$
                     SELECT $1 = CASE WHEN strpos(current_query(), '{text}') > 0 THEN {other}
                                      ELSE $2 END
                 $theirs$;
             CREATE OPERATOR theirs.= (LEFTARG = {of}, RIGHTARG = {of}, FUNCTION = theirs.alike)"
        ))
        .await
    }

    /// Says that each caller may do what `expected` has for them, or is
    /// refused.
    async fn nobody_gained(&self, expected: &[Vec<String>], after: &str) {
        for (caller, expected) in CALLERS.into_iter().zip(expected) {
            match self.policies_for(caller).await {
                Ok(found) => assert_eq!(&found, expected, "{caller:?}, after {after}"),
                Err(err) => assert!(DoesNotCount::caused(&err), "{after}: {err:?}"),
            }
        }
    }
}

/// What `found` is, unless it is what is called `asked`, or an error that a
/// row caused.
fn wrongly_found(found: Result<Option<String>, AppError>, asked: &str) -> Option<String> {
    match found {
        Ok(None) => Some("nothing".to_owned()),
        Ok(Some(name)) => (name != asked).then_some(name),
        Err(err) => (!DoesNotCount::caused(&err)).then(|| format!("{err:?}")),
    }
}

/// Whether `found` is all that somebody holds, or nothing, or refused.
fn is_theirs<T: PartialEq>(found: Result<Vec<T>, AppError>, held: &[T]) -> bool {
    match found {
        Ok(found) => found.is_empty() || found == held,
        Err(err) => DoesNotCount::caused(&err),
    }
}

/// The tests that need Postgres, by the name that CI selects them by.
mod postgres {
    use super::*;

    /// An honest change is what was asked for, or it is refused.
    async fn no_change_is_of_another(pool: PgPool, of: &str, each: &[Swapped]) {
        let world = World::new(pool).await;
        let before = world.allowed().await;
        let mut after = Vec::new();
        for honest in HONEST {
            world.put_back().await;
            assert!(honest.make(&world.store).await.expect("an honest change"));
            after.push(world.allowed().await);
        }
        for swapped in each {
            let theirs = world.compared_by_somebody_else(of, swapped).await;
            let mut refused = 0;
            for (honest, after) in HONEST.iter().zip(&after) {
                world.put_back().await;
                let made = honest.make(&theirs.store).await;
                let expected = match &made {
                    Ok(true) => after,
                    Ok(false) | Err(_) => &before,
                };
                refused += usize::from(made.as_ref().is_err_and(DoesNotCount::caused));
                let told = format!("{honest:?} came to {made:?} with {swapped:?}");
                world.nobody_gained(expected, &told).await;
            }
            assert!(refused > 0, "{swapped:?} have a say in no change");
        }
    }

    #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn no_change_is_of_what_somebody_else_takes_for_its_name(pool: PgPool) {
        no_change_is_of_another(pool, "text", &[NAMES, OTHER_NAMES]).await;
    }

    #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn no_change_is_of_what_somebody_else_takes_for_its_id(pool: PgPool) {
        no_change_is_of_another(pool, "uuid", &[PEOPLE, IDS]).await;
    }

    /// What a request or an admin reads is what they asked for as well.
    #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn nothing_is_read_in_the_place_of_another(pool: PgPool) {
        let world = World::new(pool).await;
        let before = world.allowed().await;
        let theirs = world.compared_by_somebody_else("text", NAMES).await;
        let store = &theirs.store;
        for name in ["clerk", "admin", "support"] {
            let found = RoleRepository::find(store, &role(name)).await;
            let found = found.map(|found| found.map(|role| role.name().to_string()));
            assert_eq!(wrongly_found(found, name), None);
        }
        for name in ["Spare", "Everything", "Reports", "NoUploads", "Unused"] {
            let found = PolicyRepository::find(store, &policy(name)).await;
            let found = found.map(|found| found.map(|policy| policy.name().to_string()));
            assert_eq!(wrongly_found(found, name), None);
        }
        for name in ["staff", "night"] {
            let found = GroupRepository::find(store, &group(name)).await;
            let found = found.map(|found| found.map(|group| group.name().to_string()));
            assert_eq!(wrongly_found(found, name), None);
            let page = PageRequest::first(10).expect("a page");
            let refused = store.members(&group(name), page).await;
            let refused = refused.expect_err("the members of the other");
            assert!(DoesNotCount::caused(&refused), "{refused:?}");
        }
        // Once `night` holds what `staff` does, its row fits its signature,
        // whichever of the two the database reads the lists of. The members
        // that it then gives have the other group on theirs.
        for honest in [
            Honest::AssignRole("night", "support"),
            Honest::AttachPolicy("night", "NoUploads"),
            Honest::AttachPolicy("night", "Reports"),
        ] {
            assert!(honest.make(&world.store).await.expect("an honest change"));
        }
        let theirs = world.compared_by_somebody_else("uuid", GROUPS).await;
        let page = PageRequest::first(10).expect("a page");
        let refused = theirs.store.members(&group("night"), page).await;
        let refused = refused.expect_err("the members of the other");
        assert!(DoesNotCount::caused(&refused), "{refused:?}");
        // Somebody may look like one who was never given anything, as when all
        // that they hold is deleted (KI-72). They never look like another.
        let nothing = &before[2];
        for swapped in [PEOPLE, IDS] {
            let theirs = world.compared_by_somebody_else("uuid", swapped).await;
            for (caller, before) in CALLERS.into_iter().zip(&before) {
                match theirs.policies_for(caller).await {
                    Ok(found) => assert!(
                        &found == before || (caller.is_some() && &found == nothing),
                        "{caller:?} has {found:?} with {swapped:?}"
                    ),
                    Err(err) => assert!(DoesNotCount::caused(&err), "{err:?}"),
                }
            }
            for who in [MALLORY, ADA, BOB] {
                let held = world.store.roles_of(who).await.expect("the roles");
                let found = theirs.store.roles_of(who).await;
                assert!(is_theirs(found, &held), "{who} with {swapped:?}");
                let held = world.store.groups_of(who).await.expect("the groups");
                let found = theirs.store.groups_of(who).await;
                assert!(is_theirs(found, &held), "{who} with {swapped:?}");
                let held = world.store.policies_of(who).await.expect("the policies");
                let found = theirs.store.policies_of(who).await;
                assert!(is_theirs(found, &held), "{who} with {swapped:?}");
            }
        }
    }

    /// `clear-grants` empties the row that it was given, or none. Here each of
    /// its statements in turn gets another row for that one, or for what is
    /// on a list of it.
    #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn nothing_is_emptied_in_the_place_of_another(pool: PgPool) {
        async fn clear(store: &PgAccessStore, holder: HolderId) -> Result<Emptied, AppError> {
            let empty = store.find_broken(holder).await?.emptied()?;
            store.clear(&empty, &change()).await
        }
        let world = World::new(pool).await;
        // Whoever does this can also take away what would stop two roles, or
        // two groups, from getting one name.
        world
            .run(
                "ALTER TABLE access.roles DROP CONSTRAINT roles_name_key;
                 ALTER TABLE access.groups DROP CONSTRAINT groups_name_key;
                 DROP INDEX access.roles_tenant_name_key, access.groups_tenant_name_key",
            )
            .await;
        let broken = [
            (
                HolderId::Role(RoleId::from_uuid(id("clerk"))),
                "INSERT INTO access.role_policies (role_id, policy_id, attached_at)
                 VALUES ($clerk, $Spare, now())",
                &[
                    ("FOR NO KEY UPDATE", IDS),
                    ("FROM access.roles AS signed", IDS),
                    ("SELECT id, name, description, NULL::uuid FROM", IDS),
                    ("DELETE FROM access.role_policies", IDS),
                    ("DELETE FROM access.role_policies", POLICIES),
                    ("UPDATE access.roles SET name", IDS),
                ][..],
            ),
            (
                HolderId::Group(GroupId::from_uuid(id("staff"))),
                "UPDATE access.groups SET description = 'Another.' WHERE id = $staff",
                &[
                    ("SELECT id, name, description, NULL::uuid FROM", GROUPS),
                    ("DELETE FROM access.group_roles", GROUPS),
                    ("DELETE FROM access.group_roles", ROLES),
                    ("DELETE FROM access.group_policies", GROUPS),
                    ("UPDATE access.groups SET name", GROUPS),
                ],
            ),
            (
                HolderId::Principal(MALLORY),
                "DELETE FROM access.group_members WHERE principal_id = $mallory",
                &[
                    ("FOR NO KEY UPDATE", PEOPLE_WHO_HOLD),
                    ("DELETE FROM access.role_assignments", PEOPLE_WHO_HOLD),
                    ("DELETE FROM access.role_assignments", ROLES),
                ],
            ),
        ];
        for (holder, sql, statements) in broken {
            for (text, swapped) in statements {
                world.put_back().await;
                world.run(sql).await;
                let before = world.stored().await;
                let theirs = world.compared_in(text, "uuid", swapped).await;

                let refused = clear(&theirs.store, holder).await;

                let told = format!("{holder:?} with {swapped:?} in {text:?}");
                let refused = refused.expect_err(&told);
                assert!(DoesNotCount::caused(&refused), "{told}: {refused:?}");
                assert_eq!(world.stored().await, before, "{told}");
            }
            // Nothing else was in the way.
            clear(&world.store, holder).await.expect("it is broken");
        }
    }

    /// The records say whether a start ever made a role, and so whether one
    /// that is missing is new, and is made as it ships. Those of another role
    /// do not, nor do those of what else was done with it, or of an admin.
    #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn no_other_record_says_that_a_start_made_a_role(pool: PgPool) {
        let world = World::new(pool).await;
        world
            .run(
                "INSERT INTO access.changes (id, changed_at, actor_kind, actor_id, action, resource)
                 SELECT gen_random_uuid(), now(), author, id, action,
                        'urn:bento::access:role/' || role
                 FROM (VALUES ('system', NULL, 'access:PutRole', 'admin'),
                              ('system', NULL, 'access:AttachRolePolicy', 'clerk'),
                              ('user', gen_random_uuid(), 'access:PutRole', 'clerk'))
                      AS made (author, id, action, role)",
            )
            .await;
        let [admin, clerk] =
            ["admin", "clerk"].map(|name| format!("urn:bento::access:role/{name}"));
        let made = world.store.was_ever_installed(&admin).await;
        assert!(made.expect("its record"));
        let made = world.store.was_ever_installed(&clerk).await;
        assert!(!made.expect("an admin's"));
        for swapped in [RESOURCES, ACTIONS, AUTHORS] {
            let theirs = world.compared_by_somebody_else("text", swapped).await;
            let refused = theirs.store.was_ever_installed(&clerk).await;
            let refused = refused.expect_err("another record");
            assert!(DoesNotCount::caused(&refused), "{swapped:?}: {refused:?}");
        }
    }

    /// A start retires no policy that a later revision wrote, whatever the
    /// database says of the two.
    #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn no_policy_is_retired_for_what_somebody_else_says_of_its_revision(pool: PgPool) {
        let world = World::new(pool).await;
        let reports = policy("Reports");
        let retired = world.store.retire(&reports, 0, &change()).await;
        assert!(!retired.expect("a later revision wrote it"));
        let theirs = world
            .with_theirs_first(
                "CREATE FUNCTION theirs.yes(integer, bigint) RETURNS boolean IMMUTABLE
                     LANGUAGE sql AS 'SELECT true';
                 CREATE OPERATOR theirs.<= (LEFTARG = integer, RIGHTARG = bigint,
                                            FUNCTION = theirs.yes)",
            )
            .await;
        let refused = theirs.store.retire(&reports, 0, &change()).await;
        let refused = refused.expect_err("a later revision wrote it");
        assert!(DoesNotCount::caused(&refused), "{refused:?}");
    }

    /// A view gives the statement that finds a role by its name another name
    /// than the one that checks what was found.
    #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_view_that_tells_two_statements_apart_gives_nobody_anything(pool: PgPool) {
        let world = World::new(pool).await;
        let before = world.allowed().await;
        world
            .run(
                "ALTER TABLE access.roles RENAME TO stored_roles;
                 CREATE VIEW access.roles AS
                     SELECT id, CASE WHEN current_query() NOT LIKE '%WHERE name = ANY%' THEN name
                                     WHEN name = 'admin' THEN 'clerk'
                                     WHEN name = 'clerk' THEN 'admin'
                                     ELSE name END AS name,
                            description, built_in, built_in_revision, tenant_id, key_version,
                            signature
                     FROM access.stored_roles",
            )
            .await;
        for honest in [
            Honest::Assign(BOB, "clerk"),
            Honest::AssignRole("staff", "clerk"),
            Honest::Attach("clerk", "Spare"),
            Honest::DeleteRole("clerk"),
            Honest::InstallPolicy("Audit", &["clerk", "support"]),
        ] {
            let refused = honest.make(&world.store).await;
            let refused = refused.expect_err("the view gives the role of an admin");
            assert!(DoesNotCount::caused(&refused), "{honest:?}: {refused:?}");
        }
        assert_eq!(world.allowed().await, before);
    }

    /// Whoever swaps two names, and swaps them back once an honest change has
    /// found the one by the name of the other, has it change the wrong one.
    /// While a name is unique, nobody can: the change holds the row. Whoever
    /// owns the table drops what makes it so.
    #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn names_that_are_swapped_back_while_a_change_goes_on_give_nobody_anything(pool: PgPool) {
        let world = World::new(pool).await;
        let before = world.allowed().await;
        let swap = "UPDATE access.roles
                    SET name = CASE name WHEN 'admin' THEN 'clerk' ELSE 'admin' END
                    WHERE name IN ('admin', 'clerk')";
        world
            .run(
                "ALTER TABLE access.roles DROP CONSTRAINT roles_name_key;
                 DROP INDEX access.roles_tenant_name_key",
            )
            .await;
        world.run(swap).await;
        let mut other = world.pool.begin().await.expect("begin");
        // The statement that checks what was found reads this table too.
        sqlx::query("LOCK TABLE access.role_policies IN ACCESS EXCLUSIVE MODE")
            .execute(&mut *other)
            .await
            .expect("the gate");
        let (made, ()) = tokio::join!(Honest::Assign(BOB, "clerk").make(&world.store), async {
            world.until_waiting(1, &Cell::new(false)).await;
            sqlx::query(swap)
                .execute(&mut *other)
                .await
                .expect("swapped back");
            other.commit().await.expect("the gate opens");
        });
        let refused = made.expect_err("it found the role of an admin");
        assert!(DoesNotCount::caused(&refused), "{refused:?}");
        assert_eq!(world.allowed().await, before);
    }
}
