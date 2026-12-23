//! What only Postgres can show: its table of changes refuses to have a
//! record edited or removed (ADR 0046), and an install waits for the
//! transaction of another server that creates the same built-in (ADR 0122).
//! Ignored by default, like the contract's Postgres run.

use std::time::Duration;

use access_domain::{
    Policy, PolicyDocument, PolicyName, PolicyRepository, Role, RoleName, RoleRepository,
};
use access_infrastructure::PgAccessStore;
use kernel::{Action, Actor, AppError, Change, Clock, SystemClock};
use serde_json::json;
use sqlx::{PgPool, PgTransaction};
use uuid::Uuid;

// The tests are in a module named after the integration whose service
// they need, which CI selects them by (xtask/src/integrations.rs).
mod postgres {
    use super::*;

    #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn records_of_changes_are_never_edited_or_removed(pool: PgPool) {
        platform::testing::changes_refuse_edits(&pool, "access.changes").await;
    }

    const CREATES_A_ROLE: &str = "INSERT INTO access.roles \
             (id, name, description, built_in, built_in_revision) \
         VALUES ($1, $2, '', true, 1)";
    const CREATES_A_POLICY: &str = "INSERT INTO access.policies \
             (id, name, description, document, built_in, built_in_revision, created_at, updated_at) \
         VALUES ($1, $2, '', '{}', true, 1, now(), now())";

    /// Another server's transaction, which has run `sql` and not ended.
    async fn begun(
        pool: &PgPool,
        sql: &'static str,
        (id, name): (Uuid, &str),
    ) -> PgTransaction<'static> {
        let mut other = pool.begin().await.expect("begin");
        sqlx::query(sql)
            .bind(id)
            .bind(name)
            .execute(&mut *other)
            .await
            .expect(sql);
        other
    }

    /// Ends `other` once a statement waits for it.
    async fn end_once_waited_for(pool: &PgPool, other: PgTransaction<'static>, commits: bool) {
        let mut waiting = 0_i64;
        for _ in 0..500 {
            tokio::time::sleep(Duration::from_millis(10)).await;
            waiting = sqlx::query_scalar(
                "SELECT count(*) FROM pg_stat_activity \
                 WHERE datname = current_database() AND wait_event_type = 'Lock'",
            )
            .fetch_one(pool)
            .await
            .expect("the sessions");
            if waiting > 0 {
                break;
            }
        }
        let ended = if commits {
            other.commit().await
        } else {
            other.rollback().await
        };
        ended.expect("it ends");
        assert_eq!(waiting, 1, "the install waits");
    }

    /// Two servers that start at once create the same built-in. The second
    /// waits for the first one's transaction, and is then refused, where a
    /// duplicate key would stop its start. When that transaction comes to
    /// nothing, as when its server is killed, the second creates it. A row
    /// with the name alone, as an admin's, or the id alone is waited for too.
    #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn an_install_waits_for_another_servers_and_is_refused_only_if_that_is_kept(
        pool: PgPool,
    ) {
        let store = PgAccessStore::new(pool.clone());
        let change = |name: &str| {
            Change::new(
                &Actor::system(),
                Action::new("access:Test"),
                name,
                SystemClock.now(),
            )
        };
        let document = PolicyDocument::from_value(&json!({
            "Statement": { "Effect": "Allow", "Action": "orders:GetOrder", "Resource": "*" }
        }))
        .expect("a document");

        for (name, same_id, same_name, commits) in [
            ("auditor", true, true, true),
            ("clerk", true, true, false),
            ("porter", true, false, true),
            ("warden", false, true, true),
        ] {
            let refusal = commits.then_some("access.changed_concurrently");
            let held = |id: Uuid| {
                (
                    if same_id { id } else { Uuid::from_u128(1) },
                    if same_name { name } else { "other" },
                )
            };

            let role = Role::built_in(RoleName::parse(name).expect("a name"), "", 1);
            let other = begun(&pool, CREATES_A_ROLE, held(role.id().as_uuid())).await;
            let recorded = change(name);
            let (installed, ()) = tokio::join!(
                RoleRepository::install(&store, &role, &[], &recorded),
                end_once_waited_for(&pool, other, commits)
            );
            let refused = installed.as_ref().err().map(AppError::code);
            assert_eq!(refused, refusal, "the role {name}");

            let policy = Policy::built_in(
                PolicyName::parse(name).expect("a name"),
                "",
                document.clone(),
                1,
                SystemClock.now(),
            )
            .expect("a policy");
            let other = begun(&pool, CREATES_A_POLICY, held(policy.id().as_uuid())).await;
            let recorded = change(name);
            let (installed, ()) = tokio::join!(
                PolicyRepository::install(&store, &policy, &[], &recorded),
                end_once_waited_for(&pool, other, commits)
            );
            let refused = installed.as_ref().err().map(AppError::code);
            assert_eq!(refused, refusal, "the policy {name}");
        }
    }
}
