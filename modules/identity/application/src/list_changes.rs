use std::sync::Arc;

use async_trait::async_trait;
use identity_domain::{
    ChangeLog,
    authorization::{ALL_CHANGES, LIST_CHANGES},
};
use kernel::{
    AccessRequest, Actor, AppError, Authorizer, Change, ChangeFilter, ChangeRecords, Page,
    PageRequest,
};

use crate::IdentityPorts;

/// Who created and deleted service accounts, and created and revoked their
/// client secrets, and when: the records of the module's changes, the
/// newest first, a page at a time, narrowed by `filter` (ADR 0041). Needs
/// `identity:ListChanges` on `urn:bento::identity:change/*`, which only
/// `AdministratorAccess` allows out of the box.
#[derive(Clone)]
pub struct ListChanges {
    authorizer: Arc<dyn Authorizer>,
    changes: Arc<dyn ChangeLog>,
}

impl ListChanges {
    pub fn new(ports: &IdentityPorts) -> Self {
        Self {
            authorizer: ports.authorizer.clone(),
            changes: ports.changes.clone(),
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
    use kernel::{Actor, Author, ChangeFilter, PageRequest};
    use uuid::Uuid;

    use crate::testing::Harness;

    /// What `filter` lists, as `(author, action, resource, related)`, the
    /// newest first.
    async fn listed(
        harness: &Harness,
        filter: ChangeFilter,
    ) -> Vec<(Author, String, String, Option<String>)> {
        harness
            .service_accounts
            .list_changes
            .execute(&harness.admin(), &filter, PageRequest::first(100).unwrap())
            .await
            .unwrap()
            .into_items()
            .into_iter()
            .map(|change| (change.by, change.action, change.resource, change.related))
            .collect()
    }

    #[tokio::test]
    async fn records_who_managed_a_service_account_and_its_secrets() {
        let harness = Harness::new();
        let admin = harness.admin();
        let admin_id = admin.user_id().unwrap();
        let use_cases = &harness.service_accounts;
        let id = use_cases
            .create_service_account
            .execute(&admin, "etl", "")
            .await
            .unwrap()
            .id;
        let robot = Actor::service_account(id);
        let secret = use_cases
            .create_client_secret
            .execute(&robot, id, None)
            .await
            .unwrap()
            .secret
            .id;
        let refused = harness
            .denying()
            .revoke_client_secret
            .execute(&admin, id, secret)
            .await;
        let unknown = use_cases
            .revoke_client_secret
            .execute(&admin, id, Uuid::now_v7())
            .await;
        for _ in 0..2 {
            use_cases
                .revoke_client_secret
                .execute(&admin, id, secret)
                .await
                .unwrap();
        }
        use_cases
            .delete_service_account
            .execute(&admin, id)
            .await
            .unwrap();

        assert_eq!(refused.unwrap_err().code(), "authorization.denied");
        assert_eq!(
            unknown.unwrap_err().code(),
            "identity.unknown_client_secret"
        );
        let account = format!("urn:bento::identity:service-account/{id}");
        let client_secret = format!("urn:bento::identity:client-secret/{secret}");
        let expected = [
            (
                Author::User(admin_id),
                "identity:DeleteServiceAccount",
                None,
            ),
            (
                Author::User(admin_id),
                "identity:RevokeClientSecret",
                Some(&client_secret),
            ),
            (
                Author::ServiceAccount(id),
                "identity:CreateClientSecret",
                Some(&client_secret),
            ),
            (
                Author::User(admin_id),
                "identity:CreateServiceAccount",
                None,
            ),
        ]
        .map(|(by, action, related)| {
            (
                by,
                action.to_owned(),
                account.clone(),
                related.map(ToOwned::to_owned),
            )
        });
        assert_eq!(
            listed(&harness, ChangeFilter::default()).await,
            expected,
            "one record of each change, none of what was refused or changed nothing"
        );
        let about_the_secret = ChangeFilter {
            resource: Some(client_secret),
            ..ChangeFilter::default()
        };
        assert_eq!(listed(&harness, about_the_secret).await.len(), 2);
        let concerning = ChangeFilter {
            principal: Some(id),
            ..ChangeFilter::default()
        };
        assert_eq!(listed(&harness, concerning).await.len(), 4);
        let by_robot = ChangeFilter {
            actor: Some(id),
            ..ChangeFilter::default()
        };
        assert_eq!(listed(&harness, by_robot).await.len(), 1);
    }

    #[tokio::test]
    async fn only_who_may_list_changes_sees_them() {
        let harness = Harness::new();
        harness.service_account("etl").await;

        let refused = harness
            .denying()
            .list_changes
            .execute(
                &harness.admin(),
                &ChangeFilter::default(),
                PageRequest::default(),
            )
            .await;

        assert_eq!(refused.unwrap_err().code(), "authorization.denied");
        assert_eq!(listed(&harness, ChangeFilter::default()).await.len(), 1);
        let request = harness.authorizer.asked().pop().unwrap();
        assert_eq!(request.action().name(), "identity:ListChanges");
        assert_eq!(request.resource(), "urn:bento::identity:change/*");
    }

    #[tokio::test]
    async fn the_audit_module_reads_the_records_that_admins_list() {
        let harness = Harness::new();
        let admin = harness.admin();
        harness
            .service_accounts
            .create_service_account
            .execute(&admin, "etl", "")
            .await
            .unwrap();
        let page = PageRequest::first(100).unwrap();
        let listed = harness
            .service_accounts
            .list_changes
            .execute(&admin, &ChangeFilter::default(), page.clone())
            .await
            .unwrap();

        let read = harness
            .use_cases
            .change_records()
            .expect("this server keeps the accounts")
            .list_changes(&ChangeFilter::default(), &page)
            .await
            .unwrap();

        assert_eq!(listed.items().len(), 1);
        assert_eq!(read, listed);
    }

    #[test]
    fn the_audit_module_asks_what_this_list_asks() {
        let harness = Harness::new();
        let records = harness
            .use_cases
            .change_records()
            .expect("this server keeps the accounts");

        assert_eq!(
            records.own_list(),
            Some(super::LIST_CHANGES.on(super::ALL_CHANGES)),
            "so that a caller denied this list is refused the one list"
        );
    }

    #[test]
    fn behind_a_provider_the_audit_module_reads_no_records() {
        let harness = crate::testing::ProviderHarness::new();

        assert!(harness.use_cases.change_records().is_none());
    }
}
