//! Changes that are made at the same moment: each counts, and none keeps
//! another from being made.

use std::{
    cell::Cell,
    time::{Duration, Instant},
};

use access_domain::{AccessError, DoesNotCount, GroupRepository};
use kernel::{AppError, PageRequest};
use sqlx::{AssertSqlSafe, PgPool};

use crate::world::{BOB, Honest, MALLORY, World, group};

/// Changes that lock the same rows, each in a way of its own.
const CHANGES: &[Honest] = &[
    Honest::Assign(MALLORY, "clerk"),
    Honest::Assign(BOB, "support"),
    Honest::Revoke(MALLORY, "support"),
    Honest::AttachTo(MALLORY, "Spare"),
    Honest::AddMember("staff", BOB),
    Honest::RemoveMember("staff", MALLORY),
    Honest::Forget(MALLORY),
    Honest::Attach("support", "Spare"),
    Honest::Detach("support", "Reports"),
    Honest::AssignRole("staff", "clerk"),
    Honest::DetachPolicy("staff", "Reports"),
    Honest::DeleteRole("support"),
    Honest::DeleteGroup("staff"),
    Honest::DeletePolicy("Spare"),
    Honest::Retire("Reports"),
    Honest::DescribeRole("support"),
    Honest::DescribeGroup("staff"),
    Honest::Sync("Reports"),
    Honest::InstallPolicy("Audit", &["clerk", "support"]),
    Honest::InstallRole("auditor", &["Reports", "Spare"]),
];

/// Keeps a change that is about to end, and holds all that it locks: each
/// records itself last.
const AT_THE_END: &str = "LOCK TABLE access.changes IN SHARE MODE";

/// A change that locks rows of two tables, the second of them, and another
/// change that locks the same rows. The first is kept waiting at that table
/// when the other begins. Had it gone there before it locked the row of the
/// other table, each would have what the other waits for.
const MEETING: &[(Honest, &str, Honest)] = &[
    (
        Honest::Assign(MALLORY, "support"),
        "principals",
        Honest::DeleteRole("support"),
    ),
    (
        Honest::Revoke(MALLORY, "support"),
        "principals",
        Honest::DeleteRole("support"),
    ),
    (
        Honest::AddMember("staff", MALLORY),
        "principals",
        Honest::DeleteGroup("staff"),
    ),
    (
        Honest::RemoveMember("staff", MALLORY),
        "principals",
        Honest::DeleteGroup("staff"),
    ),
    (
        Honest::AttachTo(MALLORY, "Reports"),
        "principals",
        Honest::Retire("Reports"),
    ),
    (
        Honest::DetachFrom(MALLORY, "Reports"),
        "principals",
        Honest::Retire("Reports"),
    ),
    (
        Honest::AssignRole("staff", "support"),
        "groups",
        Honest::DeleteRole("support"),
    ),
    (
        Honest::RevokeRole("staff", "support"),
        "groups",
        Honest::DeleteRole("support"),
    ),
    (
        Honest::AttachPolicy("staff", "Reports"),
        "groups",
        Honest::Retire("Reports"),
    ),
    (
        Honest::DetachPolicy("staff", "Reports"),
        "groups",
        Honest::Retire("Reports"),
    ),
    (
        Honest::Attach("support", "Reports"),
        "roles",
        Honest::Retire("Reports"),
    ),
    (
        Honest::Detach("support", "Reports"),
        "roles",
        Honest::Retire("Reports"),
    ),
    (
        Honest::DeleteRole("support"),
        "principals",
        Honest::DeleteGroup("staff"),
    ),
    (
        Honest::Retire("Reports"),
        "groups",
        Honest::DeleteRole("support"),
    ),
    (
        Honest::Retire("Reports"),
        "principals",
        Honest::DeleteGroup("staff"),
    ),
];

/// What two changes came to, and all that is stored after them.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Outcome {
    first: String,
    second: String,
    all: String,
}

/// Whether a change changed something, or how it was refused.
fn told(made: Result<bool, AppError>, which: Honest) -> String {
    match made {
        Ok(changed) => changed.to_string(),
        Err(err) => {
            assert_ne!(
                err.code(),
                AppError::internal("").code(),
                "{which:?}: {err:?}"
            );
            err.code().to_owned()
        }
    }
}

impl World {
    async fn outcome(
        &self,
        (first, made): (Honest, Result<bool, AppError>),
        (second, also_made): (Honest, Result<bool, AppError>),
    ) -> Outcome {
        let all = self.all().await;
        Outcome {
            first: told(made, first),
            second: told(also_made, second),
            all: all.unwrap_or_else(|err| panic!("after {first:?} and {second:?}: {err:?}")),
        }
    }

    /// What comes of `first` and then `second`, and of the two in the other
    /// order.
    async fn one_by_one(&self, first: Honest, second: Honest) -> Vec<Outcome> {
        self.put_back().await;
        let made = first.make(&self.store).await;
        let also_made = second.make(&self.store).await;
        let in_order = self.outcome((first, made), (second, also_made)).await;
        self.put_back().await;
        let also_made = second.make(&self.store).await;
        let made = first.make(&self.store).await;
        let turned = self.outcome((first, made), (second, also_made)).await;
        let mut outcomes = vec![in_order, turned];
        // What is saved just as it is deleted may be refused, and stays
        // deleted.
        if let (Honest::DeleteRole(deleted), Honest::DescribeRole(saved))
        | (Honest::DeleteGroup(deleted), Honest::DescribeGroup(saved)) = (first, second)
            && deleted == saved
        {
            self.put_back().await;
            let made = first.make(&self.store).await;
            let refused = Err(AccessError::ChangedConcurrently.into());
            outcomes.push(self.outcome((first, made), (second, refused)).await);
        }
        outcomes
    }

    /// How many sessions wait for a lock.
    async fn waiting(&self) -> i64 {
        sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity \
             WHERE datname = current_database() AND wait_event_type = 'Lock'",
        )
        .fetch_one(&self.pool)
        .await
        .expect("the sessions")
    }

    /// Waits until `count` sessions wait for a lock, or until it is `done`.
    pub async fn until_waiting(&self, count: i64, done: &Cell<bool>) {
        let started = Instant::now();
        while !done.get() && self.waiting().await < count {
            assert!(started.elapsed() < Duration::from_secs(10), "nothing waits");
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }

    /// `first` waits for what the statement `gate` locks when `second` begins.
    async fn one_during_the_other(&self, gate: &str, first: Honest, second: Honest) -> Outcome {
        self.put_back().await;
        let locked = AssertSqlSafe(gate.to_owned());
        let mut gate = self.pool.begin().await.expect("begin");
        sqlx::query(locked)
            .execute(&mut *gate)
            .await
            .expect("the gate");
        let done = Cell::new(false);
        let (made, also_made, ()) = tokio::join!(
            first.make(&self.store),
            async {
                self.until_waiting(1, &Cell::new(false)).await;
                let made = second.make(&self.store).await;
                done.set(true);
                made
            },
            async {
                self.until_waiting(2, &done).await;
                gate.commit().await.expect("the gate opens");
            }
        );
        self.outcome((first, made), (second, also_made)).await
    }
}

/// The tests that need Postgres, by the name that CI selects them by.
mod postgres {
    use super::*;

    /// Makes two changes at once, for each pair of them, and says that what
    /// comes of it is what comes of one after the other: nothing is lost,
    /// neither waits for the other in vain, and all that is stored counts.
    /// Beside those that meet as planned, each pair is started together
    /// `times` times.
    async fn each_pair(pool: PgPool, half: usize, times: usize) {
        let world = World::new(pool).await;
        for (index, &first) in CHANGES.iter().enumerate().skip(half).step_by(2) {
            for &second in &CHANGES[index..] {
                let expected = world.one_by_one(first, second).await;
                let in_order = world.one_during_the_other(AT_THE_END, first, second);
                let mut outcomes = vec![in_order.await];
                let turned = world.one_during_the_other(AT_THE_END, second, first).await;
                outcomes.push(Outcome {
                    first: turned.second,
                    second: turned.first,
                    all: turned.all,
                });
                for _ in 0..times {
                    world.put_back().await;
                    let (made, also_made) =
                        tokio::join!(first.make(&world.store), second.make(&world.store));
                    let outcome = world.outcome((first, made), (second, also_made));
                    outcomes.push(outcome.await);
                }
                for outcome in outcomes {
                    assert!(
                        expected.contains(&outcome),
                        "{first:?} and {second:?} came to {outcome:#?}, and one after the \
                         other to {expected:#?}"
                    );
                }
            }
        }
    }

    #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn no_two_changes_wait_for_each_other(pool: PgPool) {
        let world = World::new(pool).await;
        for &(first, table, second) in MEETING {
            let expected = world.one_by_one(first, second).await;
            let gate = format!("SELECT id FROM access.{table} FOR UPDATE");
            let outcome = world.one_during_the_other(&gate, first, second).await;
            assert_eq!(outcome, expected[0], "{first:?} and then {second:?}");
        }
    }

    /// Whoever deletes a user takes away what the user was given a moment
    /// before too, though that is not saved yet. What they are given after
    /// waits, and then has a row: nothing is left that nobody signed.
    #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn nothing_is_left_of_whoever_is_forgotten_as_they_are_given_something(pool: PgPool) {
        let world = World::new(pool).await;
        let (forget, given) = (Honest::Forget(BOB), Honest::AddMember("staff", BOB));
        // Where the first waits at its end, and where it waits before it takes
        // the links away.
        let links = "LOCK TABLE access.role_assignments IN SHARE MODE";
        for (first, second, gate) in [(given, forget, AT_THE_END), (forget, given, links)] {
            let expected = world.one_by_one(first, second).await;
            let outcome = world.one_during_the_other(gate, first, second).await;
            assert_eq!(outcome, expected[0], "{first:?} and then {second:?}");
        }
    }

    /// Who is in a group, and what was signed of each, are two queries of one
    /// snapshot: a link that somebody else puts there, and takes away before
    /// the second, shows.
    #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn who_is_in_a_group_is_read_as_it_was_at_one_moment(pool: PgPool) {
        let world = World::new(pool).await;
        world
            .run(
                "INSERT INTO access.group_members (group_id, principal_id, added_at)
                 VALUES ($staff, $bob, now())",
            )
            .await;
        let mut other = world.pool.begin().await.expect("begin");
        // Only the second query reads this table.
        sqlx::query("LOCK TABLE access.principals IN ACCESS EXCLUSIVE MODE")
            .execute(&mut *other)
            .await
            .expect("the gate");
        sqlx::query("DELETE FROM access.group_members WHERE principal_id = $1")
            .bind(BOB)
            .execute(&mut *other)
            .await
            .expect("taken away");
        let (staff, page) = (group("staff"), PageRequest::first(10).expect("a page"));
        let (members, ()) = tokio::join!(world.store.members(&staff, page), async {
            world.until_waiting(1, &Cell::new(false)).await;
            other.commit().await.expect("the gate opens");
        });
        let refused = members.expect_err("nobody signed that bob is in it");
        assert!(DoesNotCount::caused(&refused), "{refused:?}");
    }

    // In two halves, which run beside each other.

    #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn two_changes_at_once_end_as_one_after_the_other(pool: PgPool) {
        each_pair(pool, 0, 1).await;
    }

    #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn two_other_changes_at_once_end_as_one_after_the_other(pool: PgPool) {
        each_pair(pool, 1, 1).await;
    }
}
