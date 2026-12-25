use std::sync::Arc;

use access_domain::{
    ChangeLog,
    authorization::{ALL_CHANGES, LIST_CHANGES},
};
use async_trait::async_trait;
use kernel::{
    AccessRequest, Actor, AppError, Authorizer, Change, ChangeFilter, ChangeRecords, Page,
    PageRequest,
};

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

    /// The module's records, for the admins' one list of every module's
    /// (ADR 0047): `framework` gives them to the audit module, which asks the
    /// authorizer itself.
    pub fn records(&self) -> Arc<dyn ChangeRecords> {
        Arc::new(Records(self.changes.clone()))
    }
}

/// The module's records, as the audit module reads them. They ask no one:
/// a call between modules carries no actor. They name what this list asks,
/// which the audit module asks too, so that a caller denied this list is
/// refused the one list (ADR 0047).
struct Records(Arc<dyn ChangeLog>);

#[async_trait]
impl ChangeRecords for Records {
    async fn list_changes(
        &self,
        filter: &ChangeFilter,
        page: &PageRequest,
    ) -> Result<Page<Change>, AppError> {
        self.0.list(filter, page.clone()).await
    }

    fn own_list(&self) -> Option<AccessRequest> {
        Some(LIST_CHANGES.on(ALL_CHANGES))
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

    /// What a service account inherits, found by following the URNs that
    /// the records name, as the guide to calling the API from another
    /// service says: from its own records to its groups, their roles, the
    /// roles' policies, and each edit of those policies. A group's records
    /// show none of the last two.
    #[tokio::test]
    async fn a_principals_records_lead_to_all_it_inherits() {
        let harness = Harness::new().await;
        let admin = harness.user_with(&["admin"]).await;
        let robot = harness
            .service_account_with(&[])
            .await
            .service_account_id()
            .unwrap();
        let use_cases = &harness.use_cases;
        let allow = |action: &str| json!({ "Statement": { "Effect": "Allow", "Action": action, "Resource": "*" } });
        harness
            .put_policy_as(&admin, "Billing", allow("orders:GetOrder"))
            .await;
        use_cases
            .put_role
            .execute(&admin, "billing", "")
            .await
            .unwrap();
        use_cases
            .attach_role_policy
            .execute(&admin, "billing", "Billing")
            .await
            .unwrap();
        use_cases
            .put_group
            .execute(&admin, "ops", "")
            .await
            .unwrap();
        use_cases
            .assign_group_role
            .execute(&admin, "ops", "billing")
            .await
            .unwrap();
        use_cases
            .add_group_member
            .execute(&admin, "ops", robot)
            .await
            .unwrap();
        harness
            .put_policy_as(&admin, "Billing", allow("orders:CancelOrder"))
            .await;
        use_cases
            .attach_role_policy
            .execute(&admin, "service", "Billing")
            .await
            .unwrap();
        let on = |urn: &str| ChangeFilter {
            resource: Some(urn.to_owned()),
            ..ChangeFilter::default()
        };
        let actions = |listed: &[(String, String, Option<String>)]| {
            listed
                .iter()
                .map(|(action, ..)| action.clone())
                .collect::<Vec<_>>()
        };

        let own = ChangeFilter {
            principal: Some(robot),
            ..ChangeFilter::default()
        };
        let own = listed(&harness, &admin, own).await;
        assert_eq!(actions(&own), ["access:AddGroupMember"]);
        assert_eq!(own[0].1, "urn:bento::access:group/ops", "names its group");

        let group = listed(&harness, &admin, on(own[0].1.as_str())).await;
        assert_eq!(
            actions(&group),
            [
                "access:AddGroupMember",
                "access:AssignGroupRole",
                "access:PutGroup"
            ],
            "neither the role's policies nor the policy's edits"
        );
        assert_eq!(
            group[1].1, "urn:bento::access:role/billing",
            "names the group's role"
        );

        let role = listed(&harness, &admin, on(group[1].1.as_str())).await;
        assert_eq!(
            actions(&role),
            [
                "access:AssignGroupRole",
                "access:AttachRolePolicy",
                "access:PutRole"
            ]
        );
        let policy = role[1].2.clone().expect("names the role's policy");
        assert_eq!(policy, "urn:bento::access:policy/Billing");

        let service = listed(&harness, &admin, on("urn:bento::access:role/service")).await;
        assert_eq!(
            service[0].2.as_deref(),
            Some(policy.as_str()),
            "every service account holds `service` without a record of its own"
        );

        assert_eq!(
            actions(&listed(&harness, &admin, on(policy.as_str())).await),
            [
                "access:AttachRolePolicy",
                "access:PutPolicy",
                "access:AttachRolePolicy",
                "access:PutPolicy"
            ],
            "each edit of the policy, and each role it was attached to"
        );
    }

    /// Deleting a group or a role takes it from everyone who held it, in one
    /// record that names only the group or the role: the members' own
    /// records do not show what they lost, and the group's or role's do.
    #[tokio::test]
    async fn deleting_a_group_or_a_role_is_one_record_that_names_no_principal() {
        let harness = Harness::new().await;
        let admin = harness.user_with(&["admin"]).await;
        let robot_actor = harness.service_account_with(&[]).await;
        let robot = robot_actor.service_account_id().unwrap();
        let ada = harness.user_with(&[]).await.user_id().unwrap();
        let use_cases = &harness.use_cases;
        use_cases
            .put_group
            .execute(&admin, "ops", "")
            .await
            .unwrap();
        for member in [robot, ada] {
            use_cases
                .add_group_member
                .execute(&admin, "ops", member)
                .await
                .unwrap();
        }
        use_cases
            .put_role
            .execute(&admin, "billing", "")
            .await
            .unwrap();
        use_cases
            .assign_role
            .execute(&admin, Principal::ServiceAccount(robot), "billing")
            .await
            .unwrap();

        use_cases.delete_group.execute(&admin, "ops").await.unwrap();
        use_cases
            .delete_role
            .execute(&admin, "billing")
            .await
            .unwrap();

        let groups = use_cases
            .list_user_groups
            .execute(&admin, Principal::ServiceAccount(robot))
            .await
            .unwrap();
        assert!(groups.is_empty(), "it lost the group");
        assert_eq!(harness.roles_of(&robot_actor).await, ["service"]);
        let deletions: Vec<_> = use_cases
            .list_changes
            .execute(
                &admin,
                &ChangeFilter::default(),
                PageRequest::first(100).unwrap(),
            )
            .await
            .unwrap()
            .into_items()
            .into_iter()
            .filter(|change| change.action.starts_with("access:Delete"))
            .map(|change| (change.action, change.resource, change.principal))
            .collect();
        assert_eq!(
            deletions,
            [
                (
                    "access:DeleteRole".to_owned(),
                    "urn:bento::access:role/billing".to_owned(),
                    None
                ),
                (
                    "access:DeleteGroup".to_owned(),
                    "urn:bento::access:group/ops".to_owned(),
                    None
                ),
            ],
            "one record each, though two members lost the group"
        );
        let own = ChangeFilter {
            principal: Some(robot),
            ..ChangeFilter::default()
        };
        let own: Vec<_> = listed(&harness, &admin, own)
            .await
            .into_iter()
            .map(|(action, ..)| action)
            .collect();
        assert_eq!(own, ["access:AssignRole", "access:AddGroupMember"]);
    }

    #[tokio::test]
    async fn the_audit_module_reads_the_records_that_admins_list() {
        let harness = Harness::new().await;
        let admin = harness.user_with(&["admin"]).await;
        harness
            .use_cases
            .put_role
            .execute(&admin, "billing", "")
            .await
            .unwrap();
        let page = PageRequest::first(100).unwrap();
        let listed = harness
            .use_cases
            .list_changes
            .execute(&admin, &ChangeFilter::default(), page.clone())
            .await
            .unwrap();

        let read = harness
            .use_cases
            .change_records()
            .list_changes(&ChangeFilter::default(), &page)
            .await
            .unwrap();

        assert!(!listed.items().is_empty());
        assert_eq!(read, listed);
    }

    #[tokio::test]
    async fn the_audit_module_asks_what_this_list_asks() {
        let harness = Harness::new().await;

        assert_eq!(
            harness.use_cases.change_records().own_list(),
            Some(super::LIST_CHANGES.on(super::ALL_CHANGES)),
            "so that a caller denied this list is refused the one list"
        );
    }
}
