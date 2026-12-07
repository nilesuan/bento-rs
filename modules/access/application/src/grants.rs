use std::sync::Arc;

use access_contracts::AccessGrants;
use access_domain::{GrantRepository, authorization};
use async_trait::async_trait;
use kernel::{Action, Actor, AppError, Change, Clock, ErasedUser, UserEraser};
use uuid::Uuid;

/// The access module's [`AccessGrants`] contract, over its store. The
/// calling module authorized the change and makes its record; this saves
/// it with what it takes away, and logs it once it is saved (ADR 0041).
///
/// It is also access's [`UserEraser`]: a deleted user loses the roles,
/// group memberships and policies they were given, as a deleted service
/// account does. Roles, groups and policies themselves stay, for the
/// others who hold them.
pub struct AccessGrantsService {
    grants: Arc<dyn GrantRepository>,
    clock: Arc<dyn Clock>,
}

impl AccessGrantsService {
    /// `clock` dates the record of what an erasure takes away.
    pub fn new(grants: Arc<dyn GrantRepository>, clock: Arc<dyn Clock>) -> Self {
        Self { grants, clock }
    }
}

/// The users module's action that deleted the user, as it names it.
const DELETE_USER: Action = Action::new("users:DeleteUser");

#[async_trait]
impl AccessGrants for AccessGrantsService {
    async fn forget_principal(&self, id: Uuid, change: &Change) -> Result<(), AppError> {
        if self.grants.forget(id, change).await? {
            change.trace();
        }
        Ok(())
    }
}

#[async_trait]
impl UserEraser for AccessGrantsService {
    async fn erase_user(&self, user: &ErasedUser) -> Result<(), AppError> {
        // A job, which acts for no request: the system, for the action that
        // deleted the user, on the user as the users module names them (ADR
        // 0041). A pass that finds nothing left to take records nothing.
        let change = Change::new(
            &Actor::system(),
            DELETE_USER,
            authorization::user(user.id),
            self.clock.now(),
        )
        .principal(user.id);
        self.forget_principal(user.id, &change).await
    }
}

#[cfg(test)]
mod tests {
    use access_contracts::AccessGrants;
    use access_domain::{ChangeLog, Principal, authorization};
    use kernel::{Action, Actor, Author, ChangeFilter, PageRequest, testing::TracedChanges};

    use super::*;
    use crate::testing::Harness;

    /// The records of the changes given to or taken from `id`, the newest
    /// first.
    async fn changes_of(harness: &Harness, id: Uuid) -> Vec<Change> {
        let filter = ChangeFilter {
            principal: Some(id),
            ..ChangeFilter::default()
        };
        ChangeLog::list(&harness.store, &filter, PageRequest::default())
            .await
            .unwrap()
            .into_items()
    }

    #[tokio::test]
    async fn a_forgotten_principal_holds_only_its_implicit_role_and_it_is_recorded_once() {
        let harness = Harness::new().await;
        harness.group("robots", &["support"], &[]).await;
        let robot = harness.service_account_with(&["admin"]).await;
        let id = robot.service_account_id().unwrap();
        harness
            .use_cases
            .add_group_member
            .execute(&Actor::system(), "robots", id)
            .await
            .unwrap();
        harness.attach_to_user(&robot, "AccessReadOnlyAccess").await;
        let grants = AccessGrantsService::new(
            Arc::new(harness.store.clone()),
            Arc::new(kernel::FixedClock(harness.now())),
        );
        let admin = Actor::user(Uuid::now_v7());
        let deleted = Change::new(
            &admin,
            Action::new("identity:DeleteServiceAccount"),
            authorization::service_account(id),
            harness.now(),
        )
        .principal(id);
        let given = changes_of(&harness, id).await.len();
        let traced = TracedChanges::start();

        grants.forget_principal(id, &deleted).await.unwrap();
        let again = Change::new(
            &admin,
            Action::new("identity:DeleteServiceAccount"),
            authorization::service_account(id),
            harness.now(),
        )
        .principal(id);
        grants.forget_principal(id, &again).await.unwrap();

        assert_eq!(harness.roles_of(&robot).await, ["service"]);
        let own = harness
            .use_cases
            .list_user_policies
            .execute(&Actor::system(), Principal::ServiceAccount(id))
            .await
            .unwrap();
        assert!(own.is_empty());
        let changes = changes_of(&harness, id).await;
        assert_eq!(
            changes.len(),
            given + 1,
            "one record for its role, its group and its policy; none for nothing"
        );
        assert_eq!(changes[0], deleted);
        assert_eq!(
            traced.actions(),
            ["identity:DeleteServiceAccount"],
            "logged once it was saved"
        );
    }

    /// What a background job that erases a deleted user does: it acts as
    /// the system, for the action that deleted the user.
    #[tokio::test]
    async fn the_system_forgets_a_deleted_user_and_it_is_recorded() {
        let harness = Harness::new().await;
        let ada = harness.user_with(&["support"]).await;
        let id = ada.user_id().unwrap();
        let grants = AccessGrantsService::new(
            Arc::new(harness.store.clone()),
            Arc::new(kernel::FixedClock(harness.now())),
        );
        let erased = Change::new(
            &Actor::system(),
            Action::new("users:DeleteUser"),
            authorization::user(id),
            harness.now(),
        )
        .principal(id);

        grants.forget_principal(id, &erased).await.unwrap();

        assert_eq!(harness.roles_of(&ada).await, ["authenticated"]);
        let latest = &changes_of(&harness, id).await[0];
        assert_eq!(latest.by, Author::System);
        assert_eq!(latest.action, "users:DeleteUser");
        assert_eq!(latest.resource, format!("urn:bento::users:user/{id}"));
        assert_eq!(latest.principal, Some(id));
    }

    #[tokio::test]
    async fn an_erased_user_loses_their_roles_groups_and_policies() {
        let harness = Harness::new().await;
        harness.group("ops", &["support"], &[]).await;
        let ada = harness.user_with(&["admin"]).await;
        let bob = harness.user_with(&["admin"]).await;
        let id = ada.user_id().unwrap();
        harness
            .use_cases
            .add_group_member
            .execute(&Actor::system(), "ops", id)
            .await
            .unwrap();
        harness.attach_to_user(&ada, "AccessReadOnlyAccess").await;
        let eraser = AccessGrantsService::new(
            Arc::new(harness.store.clone()),
            Arc::new(kernel::FixedClock(harness.now())),
        );
        let user = ErasedUser {
            id,
            email: "ada@example.com".to_owned(),
            until: harness.now(),
            deleted_by: kernel::Author::System,
        };
        let given = changes_of(&harness, id).await.len();
        let traced = TracedChanges::start();

        eraser.erase_user(&user).await.unwrap();
        eraser.erase_user(&user).await.unwrap();

        assert_eq!(
            harness.roles_of(&ada).await,
            ["authenticated"],
            "neither the role she was given nor her group's"
        );
        assert_eq!(harness.roles_of(&bob).await.len(), 2, "others keep theirs");
        let own = harness
            .use_cases
            .list_user_policies
            .execute(&Actor::system(), Principal::User(id))
            .await
            .unwrap();
        assert!(own.is_empty());
        let changes = changes_of(&harness, id).await;
        assert_eq!(
            changes.len(),
            given + 1,
            "one record for all she held; none for the second pass, which took nothing"
        );
        let erased = &changes[0];
        assert_eq!(
            (erased.by, erased.action.as_str(), erased.principal),
            (Author::System, "users:DeleteUser", Some(id))
        );
        assert_eq!(erased.resource, format!("urn:bento::users:user/{id}"));
        assert_eq!(erased.at, harness.now(), "dated by the clock");
        assert_eq!(
            traced.actions(),
            ["users:DeleteUser"],
            "logged once it was saved"
        );
    }
}
