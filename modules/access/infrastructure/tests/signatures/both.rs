//! While `APP_ENCRYPTION` is `both`, every row counts, and a name leads to
//! whichever row has it. A change signs nothing by that which it could not
//! have signed with `on`: else whoever gives one row the name of another, for
//! as long as the change takes, would have won for good.

use access_domain::{DoesNotCount, PolicyRepository};
use platform::config::EncryptionMode;
use sqlx::PgPool;

use crate::world::{BOB, CALLERS, HONEST, Honest, World, change, shipped, store};

/// Two rows of a table, each of which somebody gives the name of the other.
const SWAPPED: [(&str, &str, &str); 5] = [
    ("policies", "Spare", "Everything"),
    ("policies", "Reports", "NoUploads"),
    ("roles", "clerk", "admin"),
    ("roles", "support", "admin"),
    ("groups", "staff", "night"),
];

/// What gives the row `one` of `table` the name of `other`, and the other way
/// round.
fn swap(table: &str, one: &str, other: &str) -> String {
    named(table, [(one, other), (other, one)])
}

/// What gives each row its own name again.
fn swap_back(table: &str, one: &str, other: &str) -> String {
    named(table, [(one, one), (other, other)])
}

/// What gives each of two rows of `table` a name: first a third one to the
/// first, since no two have the same.
fn named(table: &str, rows: [(&str, &str); 2]) -> String {
    let [(first, name_of_first), (second, name_of_second)] = rows;
    format!(
        "UPDATE access.{table} SET name = 'aside' WHERE id = ${first};
         UPDATE access.{table} SET name = '{name_of_second}' WHERE id = ${second};
         UPDATE access.{table} SET name = '{name_of_first}' WHERE id = ${first}"
    )
}

/// The tests that need Postgres, by the name that CI selects them by.
mod postgres {
    use super::*;

    /// Somebody swaps two names, an admin or a start makes a change while
    /// every row counts, and the names are swapped back: whoever wrote them
    /// does that, or an operator who repairs it. With `on` everybody then has
    /// what they had, or what the honest change gives them, or is refused.
    #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn no_change_signs_what_it_found_by_a_name_that_somebody_gave(pool: PgPool) {
        let world = World::new(pool).await;
        let both = store(&world.pool, EncryptionMode::Both).await;
        let before = world.allowed().await;
        let mut after = Vec::new();
        for honest in HONEST {
            world.put_back().await;
            assert!(honest.make(&both).await.expect("an honest change"));
            // Signed as with `on`, since all that it went by checks out.
            after.push(world.allowed().await);
        }
        for (table, one, other) in SWAPPED {
            let mut refused = 0;
            for (honest, after) in HONEST.iter().zip(&after) {
                world.put_back().await;
                world.run(&swap(table, one, other)).await;
                let made = honest.make(&both).await;
                world.run(&swap_back(table, one, other)).await;
                for ((caller, before), after) in CALLERS.iter().zip(&before).zip(after) {
                    match world.policies_for(*caller).await {
                        Ok(found) => assert!(
                            &found == before || &found == after,
                            "{honest:?} came to {made:?} with {one} and {other} swapped, and \
                             gives {caller:?} {found:?}"
                        ),
                        Err(err) => {
                            assert!(DoesNotCount::caused(&err), "{err:?}");
                            refused += 1;
                        }
                    }
                }
            }
            assert!(refused > 0, "{one} and {other} have a say in no change");
        }
    }

    /// While every row counts, a start finds a built-in policy by its name.
    /// Where somebody gave that name to another row, whoever has that one gets
    /// nothing by it, now or once only signed rows count again.
    #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_start_signs_no_other_row_that_has_a_built_ins_name(pool: PgPool) {
        let world = World::new(pool).await;
        world
            .run(
                "UPDATE access.policies SET name = 'aside' WHERE id = $Reports;
                 UPDATE access.policies SET name = 'Reports', built_in = true WHERE id = $Profile;
                 UPDATE access.policies SET name = 'Profile' WHERE id = $Reports",
            )
            .await;
        let refused = world.policies_for(Some(BOB)).await;
        assert!(DoesNotCount::caused(
            &refused.expect_err("nobody signed that")
        ));
        let both = store(&world.pool, EncryptionMode::Both).await;
        // As `InstallBuiltIns::install_policy` did.
        let ships = shipped("Reports", 2);
        let found = PolicyRepository::find(&both, ships.name()).await;
        let mut found = found.expect("every row counts").expect("by its name");
        found.sync_built_in(
            ships.description(),
            ships.document().clone(),
            2,
            ships.updated_at(),
        );
        let written = PolicyRepository::sync(&both, &found, &change()).await;
        let bob = world.policies_for(Some(BOB)).await;
        assert!(
            bob.is_err(),
            "wrote {written:?}, and with `on` bob has {bob:?}"
        );
    }

    /// The same for a policy that a release retires: whoever has the one that
    /// got its name keeps it, here one that denies them something.
    #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_start_retires_no_other_row_that_has_a_built_ins_name(pool: PgPool) {
        let world = World::new(pool).await;
        let before = world.allowed().await;
        world.run(&swap("policies", "Reports", "NoUploads")).await;
        world
            .run("UPDATE access.policies SET built_in = true WHERE id = $NoUploads")
            .await;
        let stored = world.stored().await;
        let both = store(&world.pool, EncryptionMode::Both).await;
        let retired = Honest::Retire("Reports").make(&both).await;
        assert!(!retired.expect("nothing to retire"));
        assert_eq!(world.stored().await, stored);
        world
            .run("UPDATE access.policies SET built_in = false WHERE id = $NoUploads")
            .await;
        world
            .run(&swap_back("policies", "Reports", "NoUploads"))
            .await;
        assert_eq!(world.allowed().await, before);
    }
}
