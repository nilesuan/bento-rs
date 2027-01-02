//! What puts right a row that does not count: `clear-grants` empties its
//! lists and signs it, and touches no other.

use std::error::Error as _;

use access_domain::{
    Emptied, EmptyHolder, GrantKind, GrantRepository, GroupId, HolderId, RoleId, RoleRepository,
};
use access_infrastructure::{PgAccessStore, SIGNED};
use kernel::AppError;
use platform::{
    config::{EncryptionConfig, EncryptionMode},
    crypto::{Encryption, KeysError, ModuleKeys},
    testing::unread_module_keys,
};
use sqlx::PgPool;
use uuid::Uuid;

use crate::world::{ADA, BOB, CALLERS, Honest, MALLORY, World, change, id, keys, role, store};

fn a_role(name: &str) -> HolderId {
    HolderId::Role(RoleId::from_uuid(id(name)))
}

fn a_group(name: &str) -> HolderId {
    HolderId::Group(GroupId::from_uuid(id(name)))
}

fn of_a_principal(id: Uuid) -> EmptyHolder {
    EmptyHolder::Principal {
        row: id,
        who: Some(id),
    }
}

/// Does to `holder` what the command does.
async fn clear(
    store: &PgAccessStore,
    holder: HolderId,
) -> Result<(EmptyHolder, Emptied), AppError> {
    let empty = store.find_broken(holder).await?.emptied()?;
    let emptied = store.clear(&empty, &change()).await?;
    Ok((empty, emptied))
}

impl World {
    /// Whatever there is, and what each caller may do. Fails if anything of
    /// it does not count.
    async fn everything(&self) -> String {
        let mut all = self.all().await.expect("every row counts");
        for caller in CALLERS {
            let policies = self.policies_for(caller).await;
            all += &format!("{caller:?}: {:?}\n", policies.expect("each row counts"));
        }
        all
    }

    /// How many changes are recorded.
    async fn records(&self) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM access.changes")
            .fetch_one(&self.pool)
            .await
            .expect("the records")
    }
}

/// What somebody did with SQL, and what clearing it takes away.
struct Broken {
    sql: &'static str,
    holder: HolderId,
    taken_away: &'static [(GrantKind, &'static str)],
    held_by: u64,
    /// The changes of an admin that come to the same.
    as_if: &'static [Honest],
}

const ALL_OF_MALLORYS: &[Honest] = &[
    Honest::Revoke(MALLORY, "support"),
    Honest::RemoveMember("staff", MALLORY),
    Honest::DetachFrom(MALLORY, "Reports"),
];

fn broken() -> Vec<Broken> {
    use GrantKind::{Group, Policy, Role};
    let mallory = HolderId::Principal(MALLORY);
    vec![
        Broken {
            sql: "INSERT INTO access.role_assignments (principal_id, role_id, assigned_at)
                  VALUES ($mallory, $admin, now())",
            holder: mallory,
            taken_away: &[
                (Role, "admin"),
                (Role, "support"),
                (Group, "staff"),
                (Policy, "Reports"),
            ],
            held_by: 0,
            as_if: ALL_OF_MALLORYS,
        },
        // Something was taken off a list,
        Broken {
            sql: "DELETE FROM access.group_members WHERE principal_id = $mallory",
            holder: mallory,
            taken_away: &[(Role, "support"), (Policy, "Reports")],
            held_by: 0,
            as_if: ALL_OF_MALLORYS,
        },
        // or everything, or the row,
        Broken {
            sql: "DELETE FROM access.role_assignments WHERE principal_id = $mallory;
                  DELETE FROM access.group_members WHERE principal_id = $mallory;
                  DELETE FROM access.principal_policies WHERE principal_id = $mallory",
            holder: mallory,
            taken_away: &[],
            held_by: 0,
            as_if: ALL_OF_MALLORYS,
        },
        Broken {
            sql: "DELETE FROM access.principals WHERE id = $mallory",
            holder: mallory,
            taken_away: &[(Role, "support"), (Group, "staff"), (Policy, "Reports")],
            held_by: 0,
            as_if: ALL_OF_MALLORYS,
        },
        // or somebody who never had a row got something.
        Broken {
            sql: "INSERT INTO access.principal_policies (principal_id, policy_id, attached_at)
                  VALUES ($bob, $Everything, now())",
            holder: HolderId::Principal(BOB),
            taken_away: &[(Policy, "Everything")],
            held_by: 0,
            as_if: &[],
        },
        // A role or a group keeps its name and its description, whatever the
        // database says that they are, and those who have it keep it.
        Broken {
            sql: "INSERT INTO access.role_policies (role_id, policy_id, attached_at)
                  VALUES ($clerk, $Everything, now());
                  UPDATE access.roles SET description = 'Another.' WHERE id = $clerk",
            holder: a_role("clerk"),
            taken_away: &[(Policy, "Everything")],
            held_by: 0,
            as_if: &[Honest::DescribeRole("clerk")],
        },
        Broken {
            sql: "INSERT INTO access.group_roles (group_id, role_id, assigned_at)
                  VALUES ($staff, $admin, now());
                  UPDATE access.groups SET description = 'Another.' WHERE id = $staff",
            holder: a_group("staff"),
            taken_away: &[
                (Role, "admin"),
                (Role, "support"),
                (Policy, "NoUploads"),
                (Policy, "Reports"),
            ],
            held_by: 1,
            as_if: &[
                Honest::RevokeRole("staff", "support"),
                Honest::DetachPolicy("staff", "NoUploads"),
                Honest::DetachPolicy("staff", "Reports"),
                Honest::DescribeGroup("staff"),
            ],
        },
    ]
}

/// The tests that need Postgres, by the name that CI selects them by.
mod postgres {
    use super::*;

    /// As if an admin had taken all of it away: nobody is refused, and
    /// nothing else has changed.
    #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn what_does_not_count_is_emptied_and_counts(pool: PgPool) {
        let world = World::new(pool).await;
        for case in broken() {
            world.put_back().await;
            for honest in case.as_if {
                assert!(honest.make(&world.store).await.expect("a change"));
            }
            let expected = world.everything().await;
            world.put_back().await;
            world.run(case.sql).await;
            let records = world.records().await;

            let (empty, emptied) = clear(&world.store, case.holder).await.expect(case.sql);

            assert_eq!(empty.id(), case.holder);
            let taken: Vec<(GrantKind, &str)> = emptied
                .taken_away
                .iter()
                .inspect(|taken| assert_eq!(taken.id, id(&taken.name)))
                .map(|taken| (taken.kind, taken.name.as_str()))
                .collect();
            assert_eq!(taken, case.taken_away, "{}", case.sql);
            assert_eq!(emptied.held_by, case.held_by, "{}", case.sql);
            assert_eq!(world.everything().await, expected, "{}", case.sql);
            assert_eq!(world.records().await, records + 1, "{}", case.sql);
            // Once is enough.
            let again = clear(&world.store, case.holder).await;
            assert_eq!(again.expect_err("it counts").code(), "access.row_counts");
        }
    }

    /// The code knows what a built-in role is called and what it says of it,
    /// whatever somebody made of its row.
    #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_built_in_role_is_one_again(pool: PgPool) {
        let world = World::new(pool).await;
        world
            .run(
                "INSERT INTO access.role_policies (role_id, policy_id, attached_at)
                 VALUES ($authenticated, $Everything, now());
                 UPDATE access.roles SET name = 'mine', description = 'Mine.', built_in = false,
                     built_in_revision = 999 WHERE id = $authenticated",
            )
            .await;

        let (_, emptied) = clear(&world.store, a_role("authenticated"))
            .await
            .expect("it is a role that ships");

        let taken = emptied.taken_away.iter().map(|taken| taken.name.as_str());
        assert_eq!(taken.collect::<Vec<_>>(), ["Everything", "Profile"]);
        let found = RoleRepository::find(&world.store, &role("authenticated")).await;
        let found = found.expect("it counts").expect("it has its name again");
        assert!(found.is_built_in() && found.policies().is_empty());
        assert!(found.description().starts_with("Every signed-in user"));
        assert_ne!(found.built_in_revision(), Some(999));
        let attached = Honest::Attach("authenticated", "Profile");
        assert!(attached.make(&world.store).await.expect("an admin goes on"));
        assert_eq!(
            world.policies_for(Some(BOB)).await.expect("bob").len(),
            1,
            "what everyone has is what was attached since"
        );
    }

    /// Of those who have a role, whoever they are, the command says how many.
    #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn those_who_have_a_role_keep_it(pool: PgPool) {
        let world = World::new(pool).await;
        world
            .run(
                "INSERT INTO access.role_assignments (principal_id, role_id, assigned_at)
                 VALUES ($bob, $clerk, now());
                 INSERT INTO access.group_roles (group_id, role_id, assigned_at)
                 VALUES ($night, $clerk, now());
                 UPDATE access.roles SET description = 'Mine.' WHERE id = $clerk",
            )
            .await;
        let (_, emptied) = clear(&world.store, a_role("clerk")).await.expect("cleared");
        assert_eq!((emptied.taken_away.len(), emptied.held_by), (0, 2));
        for holder in [HolderId::Principal(BOB), a_group("night")] {
            clear(&world.store, holder)
                .await
                .expect("each of them does not count either, and is cleared too");
        }
        world.everything().await;
    }

    /// Nothing changes, and nothing is recorded, where a row counts, where
    /// there is none, and where a name is another's.
    #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn anything_else_is_refused_and_left_as_it_is(pool: PgPool) {
        let world = World::new(pool).await;
        let before = (world.everything().await, world.records().await);
        let nobody = Uuid::from_u128(99);
        for (holder, code) in [
            (HolderId::Principal(MALLORY), "access.row_counts"),
            (a_role("authenticated"), "access.row_counts"),
            (a_role("clerk"), "access.row_counts"),
            (a_group("night"), "access.row_counts"),
            (HolderId::Principal(BOB), "access.no_such_row"),
            (
                HolderId::Role(RoleId::from_uuid(nobody)),
                "access.no_such_row",
            ),
            (
                HolderId::Group(GroupId::from_uuid(nobody)),
                "access.no_such_row",
            ),
        ] {
            let refused = clear(&world.store, holder).await;
            let refused = refused.expect_err("there is nothing to put right");
            assert_eq!(refused.code(), code, "{holder:?}");
        }
        assert_eq!((world.everything().await, world.records().await), before);
        world
            .run("DO $$ BEGIN ASSERT NOT EXISTS (SELECT 1 FROM access.principals WHERE id = $bob); END $$")
            .await;

        world
            .run(
                "UPDATE access.roles SET name = 'aside' WHERE id = $authenticated;
                 UPDATE access.roles SET name = 'authenticated' WHERE id = $clerk",
            )
            .await;
        for holder in [a_role("authenticated"), a_role("clerk")] {
            let refused = clear(&world.store, holder).await;
            let refused = refused.expect_err("each has the name of the other");
            assert_eq!(refused.code(), "access.name_taken", "{holder:?}");
        }
        world
            .run(
                "UPDATE access.roles SET name = 'clerk' WHERE id = $clerk;
                 UPDATE access.roles SET name = 'authenticated' WHERE id = $authenticated",
            )
            .await;
        assert_eq!((world.everything().await, world.records().await), before);
    }

    /// With another root key, or none, every row looks broken.
    #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn nothing_is_emptied_without_the_right_root_key(pool: PgPool) {
        let world = World::new(pool.clone()).await;
        let before = (world.everything().await, world.records().await);
        for mode in [
            EncryptionMode::On,
            EncryptionMode::Both,
            EncryptionMode::Off,
        ] {
            let another = Uuid::new_v4().to_string().repeat(2);
            let encryption = Encryption::new(&EncryptionConfig {
                mode,
                key: Some(another),
                previous_keys: Vec::new(),
            })
            .expect("a root key");
            let keys = ModuleKeys::unread("access", pool.clone().into(), SIGNED, &encryption);
            let store = PgAccessStore::new(pool.clone(), keys);
            let holder = HolderId::Principal(ADA);
            let refused = store.find_broken(holder).await;
            let refused = refused.expect_err("nobody can tell whether it counts");
            assert_eq!(refused.code(), "internal", "{mode:?}");
            let empty = of_a_principal(ADA);
            let refused = store.clear(&empty, &change()).await;
            let refused = refused.expect_err("nobody can tell whether it counts");
            assert_eq!(refused.code(), "internal", "{mode:?}");
        }
        assert_eq!((world.everything().await, world.records().await), before);
    }

    /// A version of the key is lost, as where its table came from an older
    /// backup than the rest. What it signed is right, and counts once it is
    /// back: emptying it meanwhile would take that away for good.
    #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn nothing_is_emptied_while_the_version_that_signed_it_is_lost(pool: PgPool) {
        let world = World::new(pool.clone()).await;
        let newer = keys(&pool, EncryptionMode::On).await.new_version().await;
        assert_eq!(newer.expect("one to sign with"), Some(2));
        world
            .run(
                "CREATE TABLE world.lost AS SELECT * FROM access.data_keys WHERE version = 1;
                 DELETE FROM access.data_keys WHERE version = 1",
            )
            .await;
        let before = (world.stored().await, world.records().await);
        // Each as a command, which knows of no version from before.
        let command =
            || PgAccessStore::new(pool.clone(), unread_module_keys(&pool, "access", SIGNED));
        let is_lost = |refused: AppError, table: &str| {
            let cause = refused.source().and_then(|cause| cause.downcast_ref());
            assert!(
                matches!(cause, Some(KeysError::LostKey { table: of, .. }) if *of == table),
                "{refused:?}"
            );
        };
        for (holder, table) in [
            (HolderId::Principal(ADA), "access.principals"),
            (a_role("admin"), "access.roles"),
            (a_group("staff"), "access.groups"),
        ] {
            let refused = command().find_broken(holder).await;
            is_lost(refused.expect_err("nobody can tell"), table);
        }
        let ada = of_a_principal(ADA);
        let refused = command().clear(&ada, &change()).await;
        is_lost(refused.expect_err("nobody can tell"), "access.principals");
        assert_eq!((world.stored().await, world.records().await), before);

        world
            .run("INSERT INTO access.data_keys SELECT * FROM world.lost")
            .await;
        let refused = clear(&command(), HolderId::Principal(ADA)).await;
        assert_eq!(
            refused.expect_err("it is right").code(),
            "access.row_counts"
        );
    }

    /// While `APP_ENCRYPTION` is `both` or `off`, every row counts: also one
    /// that was signed, and that an instance of an earlier release changed
    /// since. So nothing is taken away from anybody, and the error says what
    /// to do instead. Once it is `on`, neither counts.
    #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn until_it_is_on_every_row_counts_and_none_is_cleared(pool: PgPool) {
        let world = World::new(pool.clone()).await;
        let changed = "INSERT INTO access.role_assignments (principal_id, role_id, assigned_at)
                       VALUES ($mallory, $admin, now())";
        let never_signed = "UPDATE access.principals SET key_version = NULL, signature = NULL
                            WHERE id = $mallory";
        let without_a_row = "DELETE FROM access.principals WHERE id = $mallory";
        let role_changed = "UPDATE access.roles SET description = 'Mine.' WHERE id = $clerk";
        for mode in [EncryptionMode::Both, EncryptionMode::Off] {
            let lenient = store(&pool, mode).await;
            let mallory = HolderId::Principal(MALLORY);
            for (sql, holder, taken_away) in [
                (&[changed][..], mallory, 4),
                (&[changed, never_signed], mallory, 4),
                (&[changed, without_a_row], mallory, 4),
                (&[role_changed], a_role("clerk"), 0),
            ] {
                world.put_back().await;
                for sql in sql {
                    world.run(sql).await;
                }
                let before = (world.stored().await, world.records().await);

                let refused = clear(&lenient, holder).await;

                let refused = refused.expect_err("it counts");
                assert_eq!(refused.code(), "access.row_counts", "{mode:?} {sql:?}");
                assert!(refused.message().contains("`keys rotate access`"));
                let after = (world.stored().await, world.records().await);
                assert_eq!(after, before, "{mode:?} {sql:?}");
                let cleared = clear(&world.store, holder).await;
                let (_, emptied) = cleared.expect("with `on`, it does not");
                assert_eq!(emptied.taken_away.len(), taken_away, "{sql:?}");
            }
        }
    }

    /// Two operators at once: the second finds that the row counts.
    #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn of_two_at_once_one_clears_it(pool: PgPool) {
        let world = World::new(pool).await;
        for sql in [
            "DELETE FROM access.group_members WHERE principal_id = $mallory",
            "DELETE FROM access.principals WHERE id = $mallory",
        ] {
            world.put_back().await;
            world.run(sql).await;
            let records = world.records().await;
            let mallory = of_a_principal(MALLORY);
            let (one, two) = (change(), change());
            let (one, two) = tokio::join!(
                world.store.clear(&mallory, &one),
                world.store.clear(&mallory, &two)
            );
            let mut said: Vec<String> = [one, two]
                .map(|answer| match answer {
                    Ok(_) => "cleared".to_owned(),
                    Err(err) => err.code().to_string(),
                })
                .into();
            said.sort();
            assert_eq!(said, ["access.row_counts", "cleared"], "{sql}");
            assert_eq!(world.records().await, records + 1, "{sql}");
        }
    }
}
