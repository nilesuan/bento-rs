//! What only Postgres can show: its table of changes refuses to have a
//! record edited or removed (ADR 0046), and what a start writes waits for
//! the transactions of others that write the same built-in (ADR 0122).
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
        assert_eq!(waiting, 1, "the store's statement waits");
    }

    fn change(name: &str) -> Change {
        Change::new(
            &Actor::system(),
            Action::new("access:Test"),
            name,
            SystemClock.now(),
        )
    }

    fn built_in_policy(name: &str) -> Policy {
        let document = PolicyDocument::from_value(&json!({
            "Statement": { "Effect": "Allow", "Action": "orders:GetOrder", "Resource": "*" }
        }))
        .expect("a document");
        let name = PolicyName::parse(name).expect("a name");
        Policy::built_in(name, "", document, 1, SystemClock.now()).expect("a policy")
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

            let policy = built_in_policy(name);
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

    /// An older release's server brings a policy in step just as a later
    /// one's retires it. It waits for that transaction, and creates nothing
    /// once the policy is gone: it would come back without its attachments.
    #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_sync_waits_for_another_servers_retirement_and_brings_nothing_back(pool: PgPool) {
        let store = PgAccessStore::new(pool.clone());
        for commits in [false, true] {
            let policy = built_in_policy("Reports");
            if !commits {
                PolicyRepository::install(&store, &policy, &[], &change("Reports"))
                    .await
                    .expect("install");
            }
            let other = begun(
                &pool,
                "DELETE FROM access.policies WHERE id = $1 AND name = $2",
                (policy.id().as_uuid(), "Reports"),
            )
            .await;
            let recorded = change("Reports");
            let (synced, ()) = tokio::join!(
                PolicyRepository::sync(&store, &policy, &recorded),
                end_once_waited_for(&pool, other, commits)
            );
            let refused = synced.as_ref().err().map(AppError::code);
            assert_eq!(refused, commits.then_some("access.changed_concurrently"));
            let left = PolicyRepository::find(&store, policy.name()).await;
            assert_eq!(left.expect("find").is_some(), !commits);
        }
    }

    /// An admin attaches a policy just as a start retires it. The start waits
    /// for that, and takes the new attachment away with the others, where it
    /// would stop its start.
    #[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_retirement_takes_an_attachment_that_is_being_made_along(pool: PgPool) {
        let store = PgAccessStore::new(pool.clone());
        let policy = built_in_policy("Reports");
        PolicyRepository::install(&store, &policy, &[], &change("Reports"))
            .await
            .expect("install");
        let auditor = Role::built_in(RoleName::parse("auditor").expect("a name"), "", 1);
        RoleRepository::install(&store, &auditor, &[], &change("auditor"))
            .await
            .expect("install");
        let other = begun(
            &pool,
            "INSERT INTO access.role_policies (role_id, policy_id, attached_at) \
             SELECT $1, id, now() FROM access.policies WHERE name = $2",
            (auditor.id().as_uuid(), "Reports"),
        )
        .await;

        let recorded = change("Reports");
        let (retired, ()) = tokio::join!(
            store.retire(policy.name(), 1, &recorded),
            end_once_waited_for(&pool, other, true)
        );

        assert!(retired.expect("it retires"), "it was there");
        let left = RoleRepository::find(&store, auditor.name()).await;
        assert_eq!(left.expect("find"), Some(auditor), "with no policy");
    }
}
