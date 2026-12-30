use std::sync::Arc;

use async_trait::async_trait;
use kernel::{AppError, Change, ChangeFilter, ChangeRecords, Page, PageRequest};
use users_domain::ChangeLog;

/// The records of the users that were deleted or corrected, as the audit
/// module reads them for its one list (ADR 0047). It asks the authorizer
/// nothing: the audit module authorized its caller.
pub(crate) struct Records(pub(crate) Arc<dyn ChangeLog>);

#[async_trait]
impl ChangeRecords for Records {
    async fn list_changes(
        &self,
        filter: &ChangeFilter,
        page: &PageRequest,
    ) -> Result<Page<Change>, AppError> {
        self.0.list(filter, page.clone()).await
    }
}

#[cfg(test)]
mod tests {
    use kernel::{
        Actor, Author, SystemClock,
        testing::{FakeAuthorizer, FakeJobs},
    };
    use users_infrastructure::InMemoryUserRepository;
    use uuid::Uuid;

    use super::*;
    use crate::{
        RegisterUserInput, UsersUseCases,
        testing::{Programs, Sessions},
    };

    #[tokio::test]
    async fn the_audit_module_reads_the_users_that_were_deleted() {
        let users = Arc::new(InMemoryUserRepository::default());
        let use_cases = UsersUseCases::new(
            Arc::new(FakeAuthorizer::allow_all()),
            users.clone(),
            users.clone(),
            users,
            Arc::new(Programs::default()),
            Arc::new(Sessions::default()),
            Arc::new(FakeJobs::new()),
            Arc::new(SystemClock),
            std::time::Duration::from_secs(60),
        );
        let ada = use_cases
            .register_user
            .execute(RegisterUserInput {
                id: None,
                email: "ada@example.com".to_owned(),
                name: "Ada".to_owned(),
            })
            .await
            .unwrap()
            .id;
        let admin = Uuid::now_v7();
        use_cases
            .delete_user
            .execute(&Actor::user(admin), ada)
            .await
            .unwrap();

        let listed = use_cases
            .change_records()
            .list_changes(&ChangeFilter::default(), &PageRequest::first(10).unwrap())
            .await
            .unwrap();

        let [record] = listed.into_items().try_into().expect("one record");
        assert_eq!(record.by, Author::User(admin));
        assert_eq!(record.action, "users:DeleteUser");
        assert_eq!(record.principal, Some(ada));
    }
}
