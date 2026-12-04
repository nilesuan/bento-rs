//! `PgRoleRepository` against a real database. Ignored by default; see
//! `modules/users/infrastructure/tests/postgres.rs` for how to run them.

use access_domain::{RoleName, RoleRepository};
use access_infrastructure::{InMemoryRoleRepository, PgRoleRepository};
use kernel::{Clock, SystemClock};
use sqlx::PgPool;
use uuid::Uuid;

#[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn the_migrations_define_the_same_roles_as_the_in_memory_store(pool: PgPool) {
    let postgres = PgRoleRepository::new(pool).list().await.expect("list");
    let memory = InMemoryRoleRepository::default()
        .list()
        .await
        .expect("list");

    assert_eq!(postgres, memory);
}

#[sqlx::test(migrator = "access_infrastructure::MIGRATOR")]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn assigns_and_revokes_roles_idempotently(pool: PgPool) {
    let roles = PgRoleRepository::new(pool);
    let ada = Uuid::now_v7();
    let support = RoleName::parse("support").expect("valid name");
    let admin = RoleName::parse("admin").expect("valid name");

    roles
        .assign(ada, &support, SystemClock.now())
        .await
        .expect("assign");
    roles
        .assign(ada, &support, SystemClock.now())
        .await
        .expect("assign again");
    roles
        .assign(ada, &admin, SystemClock.now())
        .await
        .expect("assign admin");

    let held = roles.roles_of(ada).await.expect("roles of");
    let names: Vec<&str> = held.iter().map(|role| role.name().as_str()).collect();
    assert_eq!(names, ["admin", "support"]);

    roles.revoke(ada, &admin).await.expect("revoke");
    roles.revoke(ada, &admin).await.expect("revoke again");
    assert_eq!(roles.roles_of(ada).await.expect("roles of").len(), 1);
    assert!(
        roles
            .find(&RoleName::parse("wizard").expect("valid name"))
            .await
            .expect("find")
            .is_none()
    );
}
