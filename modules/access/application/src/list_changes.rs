use std::sync::Arc;

use access_domain::{
    ChangeLog,
    authorization::{ALL_CHANGES, LIST_CHANGES},
};
use kernel::{Actor, AppError, Authorizer, Change, ChangeFilter, Page, PageRequest};

/// Who changed policies, roles and groups, and what principals hold, and
/// when: the records of the module's changes, the newest first, a page at a
/// time, narrowed by `filter` (ADR 0041). Needs `access:ListChanges` on
/// `urn:bento::access:change/*`, which only `AdministratorAccess` allows out
/// of the box.
#[derive(Clone)]
pub struct ListChanges {
    authorizer: Arc<dyn Authorizer>,
    changes: Arc<dyn ChangeLog>,
}

impl ListChanges {
    pub fn new(authorizer: Arc<dyn Authorizer>, changes: Arc<dyn ChangeLog>) -> Self {
        Self {
            authorizer,
            changes,
        }
    }

    pub async fn execute(
        &self,
        actor: &Actor,
        filter: &ChangeFilter,
        page: PageRequest,
    ) -> Result<Page<Change>, AppError> {
        self.authorizer
            .authorize(actor, &LIST_CHANGES.on(ALL_CHANGES))
            .await?;
        self.changes.list(filter, page).await
    }
}

#[cfg(test)]
mod tests {
    use access_domain::Principal;
    use kernel::{Actor, Author, ChangeFilter, PageRequest};
    use serde_json::json;

    use crate::testing::Harness;

    /// What `filter` lists, as `(action, resource, related)`, the newest
    /// first.
    async fn listed(
        harness: &Harness,
        actor: &Actor,
        filter: ChangeFilter,
    ) -> Vec<(String, String, Option<String>)> {
        harness
            .use_cases
            .list_changes
            .execute(actor, &filter, PageRequest::first(100).unwrap())
            .await
            .unwrap()
            .into_items()
            .into_iter()
            .map(|change| (change.action, change.resource, change.related))
            .collect()
    }

    #[tokio::test]
    async fn records_who_changed_what_newest_first_and_only_real_changes() {
        let harness = Harness::new().await;
        let admin = harness.user_with(&["admin"]).await;
        let admin_id = admin.user_id().unwrap();
        let ada = harness.user_with(&[]).await.user_id().unwrap();
        let use_cases = &harness.use_cases;

        harness
            .put_policy_as(
                &admin,
                "Billing",
                json!({ "Statement": { "Effect": "Allow", "Action": "orders:GetOrder", "Resource": "*" } }),
            )
            .await;
        use_cases
            .put_role
            .execute(&admin, "billing", "")
            .await
            .unwrap();
        for _ in 0..2 {
            use_cases
                .attach_role_policy
                .execute(&admin, "billing", "Billing")
                .await
                .unwrap();
            use_cases
                .assign_role
                .execute(&admin, Principal::User(ada), "billing")
                .await
                .unwrap();
        }
        use_cases
            .revoke_role
            .execute(&admin, Principal::User(ada), "support")
            .await
            .unwrap();

        let mine = ChangeFilter {
            actor: Some(admin_id),
            ..ChangeFilter::default()
        };
        assert_eq!(
            listed(&harness, &admin, mine).await,
            [
                ("access:AssignRole", "urn:bento::access:role/billing", None),
                (
                    "access:AttachRolePolicy",
                    "urn:bento::access:role/billing",
                    Some("urn:bento::access:policy/Billing")
                ),
                ("access:PutRole", "urn:bento::access:role/billing", None),
                ("access:PutPolicy", "urn:bento::access:policy/Billing", None),
            ]
            .map(|(action, resource, related)| (
                action.to_owned(),
                resource.to_owned(),
                related.map(ToOwned::to_owned)
            )),
            "attaching and assigning twice, and revoking what was not held, add nothing"
        );
        let given = harness
            .use_cases
            .list_changes
            .execute(
                &admin,
                &ChangeFilter {
                    principal: Some(ada),
                    ..ChangeFilter::default()
                },
                PageRequest::default(),
            )
            .await
            .unwrap();
        let [assigned] = given.items() else {
            panic!("one change for Ada: {:?}", given.items());
        };
        assert_eq!(assigned.by, Author::User(admin_id));
        assert_eq!(assigned.principal, Some(ada));
        assert_eq!(assigned.at, harness.now());
        let policy = ChangeFilter {
            resource: Some("urn:bento::access:policy/Billing".to_owned()),
            ..ChangeFilter::default()
        };
        assert_eq!(
            listed(&harness, &admin, policy).await.len(),
            2,
            "a policy's changes, and where it was attached"
        );
    }

    #[tokio::test]
    async fn records_groups_and_a_principals_own_policies_and_nothing_refused() {
        let harness = Harness::new().await;
        let admin = harness.user_with(&["admin"]).await;
        let ada = harness.user_with(&[]).await;
        let ada_id = ada.user_id().unwrap();
        let robot = harness
            .service_account_with(&[])
            .await
            .service_account_id()
            .unwrap();
        let use_cases = &harness.use_cases;

        use_cases
            .put_group
            .execute(&admin, "ops", "")
            .await
            .unwrap();
        use_cases
            .add_group_member
            .execute(&admin, "ops", robot)
            .await
            .unwrap();
        use_cases
            .assign_group_role
            .execute(&admin, "ops", "support")
            .await
            .unwrap();
        use_cases
            .attach_user_policy
            .execute(&admin, Principal::User(ada_id), "AccessReadOnlyAccess")
            .await
            .unwrap();
        use_cases
            .remove_group_member
            .execute(&admin, "ops", robot)
            .await
            .unwrap();
        use_cases.delete_group.execute(&admin, "ops").await.unwrap();
        let refused = use_cases
            .assign_role
            .execute(&ada, Principal::User(ada_id), "admin")
            .await;

        assert_eq!(refused.unwrap_err().code(), "authorization.denied");
        let by = |actor| ChangeFilter {
            actor: Some(actor),
            ..ChangeFilter::default()
        };
        let ada_urn = format!("urn:bento::users:user/{ada_id}");
        let expected = [
            ("access:DeleteGroup", "urn:bento::access:group/ops", None),
            (
                "access:RemoveGroupMember",
                "urn:bento::access:group/ops",
                None,
            ),
            (
                "access:AttachUserPolicy",
                ada_urn.as_str(),
                Some("urn:bento::access:policy/AccessReadOnlyAccess"),
            ),
            (
                "access:AssignGroupRole",
                "urn:bento::access:role/support",
                Some("urn:bento::access:group/ops"),
            ),
            ("access:AddGroupMember", "urn:bento::access:group/ops", None),
            ("access:PutGroup", "urn:bento::access:group/ops", None),
        ]
        .map(|(action, resource, related)| {
            (
                action.to_owned(),
                resource.to_owned(),
                related.map(ToOwned::to_owned),
            )
        });
        assert_eq!(
            listed(&harness, &admin, by(admin.user_id().unwrap())).await,
            expected
        );
        assert!(listed(&harness, &admin, by(ada_id)).await.is_empty());
        let robot_changes = ChangeFilter {
            principal: Some(robot),
            ..ChangeFilter::default()
        };
        assert_eq!(
            listed(&harness, &admin, robot_changes).await.len(),
            2,
            "added to the group, and removed"
        );
    }

    #[tokio::test]
    async fn the_system_installs_the_built_ins_and_records_it() {
        let harness = Harness::new().await;
        let admin = harness.user_with(&["admin"]).await;

        let changes = harness
            .use_cases
            .list_changes
            .execute(
                &admin,
                &ChangeFilter {
                    resource: Some("urn:bento::access:policy/AdministratorAccess".to_owned()),
                    ..ChangeFilter::default()
                },
                PageRequest::default(),
            )
            .await
            .unwrap();

        let [installed] = changes.items() else {
            panic!("one change: {:?}", changes.items());
        };
        assert_eq!(installed.by, Author::System);
        assert_eq!(installed.action, "access:PutPolicy");
        let everything = || async {
            harness
                .use_cases
                .list_changes
                .execute(
                    &admin,
                    &ChangeFilter::default(),
                    PageRequest::first(100).unwrap(),
                )
                .await
                .unwrap()
                .into_items()
        };
        let before = everything().await;
        harness.use_cases.install_built_ins.execute().await.unwrap();
        assert_eq!(
            everything().await,
            before,
            "a start that changes nothing records nothing"
        );
    }

    #[tokio::test]
    async fn only_who_may_list_changes_sees_them() {
        let harness = Harness::new().await;
        let reader = harness.user_with(&[]).await;
        harness
            .attach_to_user(&reader, "AccessReadOnlyAccess")
            .await;
        let robot = harness.service_account_with(&[]).await;

        for (actor, code) in [
            (&reader, "authorization.denied"),
            (&robot, "authorization.denied"),
            (&Actor::anonymous(), "authentication.required"),
        ] {
            let refused = harness
                .use_cases
                .list_changes
                .execute(actor, &ChangeFilter::default(), PageRequest::default())
                .await;
            assert_eq!(refused.unwrap_err().code(), code);
        }
    }
}
