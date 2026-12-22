use std::sync::Arc;

use async_trait::async_trait;
use kernel::{AppError, Change, ChangeFilter, ChangeRecords, Page, PageRequest};
use orders_domain::ChangeLog;

/// The records of the orders that someone other than their customer
/// cancelled, as the audit module reads them for its one list (ADR 0047).
/// It asks the authorizer nothing: the audit module authorized its caller.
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
        Actor, Author,
        testing::{FakeAuthorizer, FakeFeatures},
    };
    use orders_infrastructure::InMemoryOrderRepository;
    use uuid::Uuid;

    use super::*;
    use crate::{
        OrdersUseCases,
        testing::{KnownCustomers, clock, stored_order},
    };

    #[tokio::test]
    async fn the_audit_module_reads_the_cancels_of_other_users_orders() {
        let orders = Arc::new(InMemoryOrderRepository::default());
        let ada = Uuid::now_v7();
        let use_cases = OrdersUseCases::new(
            Arc::new(FakeAuthorizer::allow_all()),
            Arc::new(FakeFeatures::off()),
            orders.clone(),
            orders.clone(),
            Arc::new(KnownCustomers(vec![ada])),
            Arc::new(clock()),
        );
        let theirs = stored_order(&orders, ada).await;
        let own = stored_order(&orders, ada).await;
        let admin = Uuid::now_v7();
        use_cases
            .cancel_order
            .execute(&Actor::user(admin), theirs.id().as_uuid())
            .await
            .unwrap();
        use_cases
            .cancel_order
            .execute(&Actor::user(ada), own.id().as_uuid())
            .await
            .unwrap();

        let records = use_cases.change_records();
        let listed = records
            .list_changes(&ChangeFilter::default(), &PageRequest::first(10).unwrap())
            .await
            .unwrap();

        let [record] = listed.into_items().try_into().expect("one record");
        assert_eq!(record.by, Author::User(admin));
        assert_eq!(record.action, "orders:CancelOrder");
        assert_eq!(record.principal, Some(ada));
        assert!(
            records.own_list().is_none(),
            "the module has no list of its own"
        );
    }
}
