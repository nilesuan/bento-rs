use std::sync::Arc;

use kernel::{Actor, AppError, Authorizer, Change, Clock};
use orders_domain::{
    OrderError, OrderId, OrderRepository,
    authorization::{self, CANCEL_ORDER, GET_ORDER, on_order},
};
use uuid::Uuid;

use crate::OrderView;

/// Cancels an order. Needs `orders:CancelOrder` on `urn:bento::orders:order/<id>`,
/// with the order's facts: customers cancel their own through
/// `OrdersSelfService`. A second cancel fails with `orders.already_cancelled`
/// if the caller can still cancel the order. When two cancels come at once,
/// the order is saved only if it still has the status that was read. The
/// cancel that loses reads the order and checks authorization again. It
/// fails with `orders.changed_concurrently` only if it loses again.
///
/// Someone who may read the order but not cancel it (support staff, with
/// `OrdersReadOnlyAccess`) is told so (403); to anyone else the order does
/// not exist (404).
///
/// The cancel of someone else's order, by anyone a policy lets cancel it,
/// such as an admin or a service account, is recorded with it, in one
/// transaction: who cancelled it, when, and whose it was (ADR 0054). A
/// customer's cancel of their own order is not, nor one that fails, such as
/// of an order already cancelled.
#[derive(Clone)]
pub struct CancelOrder {
    authorizer: Arc<dyn Authorizer>,
    orders: Arc<dyn OrderRepository>,
    clock: Arc<dyn Clock>,
}

impl CancelOrder {
    pub fn new(
        authorizer: Arc<dyn Authorizer>,
        orders: Arc<dyn OrderRepository>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            authorizer,
            orders,
            clock,
        }
    }

    pub async fn execute(&self, actor: &Actor, id: Uuid) -> Result<OrderView, AppError> {
        let id = OrderId::from_uuid(id);
        match self.try_cancel(actor, id).await {
            // Another request changed the order between this one's read and
            // its write. Decide again on what is stored now, authorization
            // included, since policies test the order's status: the answer
            // is then a later request's, such as `orders.already_cancelled`.
            Err(err) if OrderError::is_changed_concurrently(&err) => {
                self.try_cancel(actor, id).await
            }
            cancelled => cancelled,
        }
    }

    /// Reads the order, decides, and saves the order cancelled, with the
    /// record of the cancel when it is someone else's, if no other request
    /// changed it since the read.
    async fn try_cancel(&self, actor: &Actor, id: OrderId) -> Result<OrderView, AppError> {
        let order = self.orders.find_by_id(id).await?;
        let request = match &order {
            Some(order) => on_order(CANCEL_ORDER, order),
            None => CANCEL_ORDER.on(authorization::order(id)),
        };
        let read = order.as_ref().map(|order| on_order(GET_ORDER, order));
        self.authorizer
            .authorize_or_hide_unless_readable(
                actor,
                &request,
                read.as_ref(),
                OrderError::NotFound.into(),
            )
            .await?;
        let mut order = order.ok_or(OrderError::NotFound)?;
        let read = order.status();
        // Read once: the order is cancelled, and the cancel recorded, at
        // the same time.
        let now = self.clock.now();
        order.cancel(now)?;
        // Whose order it is, not who may cancel it: the policies decided
        // that.
        let customer = order.customer_id().as_uuid();
        let change = (!actor.is(customer)).then(|| {
            Change::new(actor, CANCEL_ORDER, authorization::order(id), now).principal(customer)
        });
        self.orders.update(&order, read, change.as_ref()).await?;
        if let Some(change) = change {
            change.trace();
        }
        Ok(OrderView::from(&order))
    }
}

#[cfg(test)]
mod tests {
    use std::{
        sync::{
            Mutex, PoisonError,
            atomic::{AtomicBool, AtomicUsize, Ordering},
        },
        time::Duration,
    };

    use async_trait::async_trait;
    use kernel::{
        Author, ChangeFilter, FixedClock, Page, PageRequest, TimeDelta, Timestamp,
        testing::{FakeAuthorizer, TracedChanges},
    };
    use orders_domain::{ChangeLog, CustomerId, Order, OrderStatus};
    use orders_infrastructure::InMemoryOrderRepository;
    use tokio::{sync::Barrier, task::JoinSet, time::timeout};

    use super::*;
    use crate::testing::{clock, customer, stored_order};

    fn cancel(authorizer: FakeAuthorizer, orders: Arc<dyn OrderRepository>) -> CancelOrder {
        CancelOrder::new(Arc::new(authorizer), orders, Arc::new(clock()))
    }

    /// Every record of a cancel that `orders` saved, the newest first.
    async fn records(orders: &InMemoryOrderRepository) -> Vec<Change> {
        ChangeLog::list(
            orders,
            &ChangeFilter::default(),
            PageRequest::first(100).unwrap(),
        )
        .await
        .unwrap()
        .into_items()
    }

    #[tokio::test]
    async fn cancels_an_order_once_asking_with_its_facts() {
        let orders = Arc::new(InMemoryOrderRepository::default());
        let ada = Uuid::now_v7();
        let order = stored_order(&orders, ada).await;
        let authorizer = Arc::new(FakeAuthorizer::allow_all());
        let cancel = CancelOrder::new(authorizer.clone(), orders, Arc::new(clock()));
        let id = order.id().as_uuid();

        let cancelled = cancel.execute(&customer(ada), id).await.unwrap();
        let again = cancel.execute(&customer(ada), id).await.unwrap_err();

        assert_eq!(cancelled.status, OrderStatus::Cancelled);
        assert_eq!(again.code(), "orders.already_cancelled");
        assert_eq!(authorizer.asked()[0], on_order(CANCEL_ORDER, &order));
    }

    #[tokio::test]
    async fn the_cancel_of_someone_elses_order_is_recorded_with_it() {
        let orders = Arc::new(InMemoryOrderRepository::default());
        let (ada, admin) = (Uuid::now_v7(), Uuid::now_v7());
        let order = stored_order(&orders, ada).await;
        let traced = TracedChanges::start();

        let cancelled = cancel(FakeAuthorizer::allow_all(), orders.clone())
            .execute(&Actor::user(admin), order.id().as_uuid())
            .await
            .unwrap();

        let stored = orders.find_by_id(order.id()).await.unwrap().unwrap();
        assert_eq!(stored.status(), OrderStatus::Cancelled);
        assert_eq!(stored.cancelled_at(), Some(clock().0));
        assert_eq!(cancelled.cancelled_at, Some(clock().0));
        let [record] = records(&orders).await.try_into().expect("one record");
        assert_eq!(
            (
                record.by,
                record.action.as_str(),
                record.resource,
                record.at,
                record.related,
                record.principal,
            ),
            (
                Author::User(admin),
                "orders:CancelOrder",
                format!("urn:bento::orders:order/{}", order.id()),
                clock().0,
                None,
                Some(ada),
            ),
            "who cancelled whose order, and when: as the order says it was cancelled"
        );
        assert_eq!(traced.actions(), ["orders:CancelOrder"], "and logged");
    }

    #[tokio::test]
    async fn a_service_account_that_a_policy_allows_is_recorded_as_one() {
        let orders = Arc::new(InMemoryOrderRepository::default());
        let (ada, robot) = (Uuid::now_v7(), Uuid::now_v7());
        let order = stored_order(&orders, ada).await;
        let traced = TracedChanges::start();

        cancel(
            FakeAuthorizer::allowing(|actor, request| {
                actor.service_account_id().is_some() && request.action() == CANCEL_ORDER
            }),
            orders.clone(),
        )
        .execute(&Actor::service_account(robot), order.id().as_uuid())
        .await
        .unwrap();

        let stored = orders.find_by_id(order.id()).await.unwrap().unwrap();
        assert_eq!(stored.status(), OrderStatus::Cancelled);
        let [record] = records(&orders).await.try_into().expect("one record");
        assert_eq!(
            (record.by, record.action.as_str(), record.principal),
            (
                Author::ServiceAccount(robot),
                "orders:CancelOrder",
                Some(ada)
            )
        );
        assert_eq!(traced.actions(), ["orders:CancelOrder"]);
    }

    #[tokio::test]
    async fn a_customers_cancel_of_their_own_order_is_not_recorded() {
        let orders = Arc::new(InMemoryOrderRepository::default());
        let ada = Uuid::now_v7();
        let order = stored_order(&orders, ada).await;
        let traced = TracedChanges::start();

        cancel(FakeAuthorizer::allow_all(), orders.clone())
            .execute(&customer(ada), order.id().as_uuid())
            .await
            .unwrap();

        let stored = orders.find_by_id(order.id()).await.unwrap().unwrap();
        assert_eq!(stored.status(), OrderStatus::Cancelled);
        assert!(records(&orders).await.is_empty());
        assert!(traced.actions().is_empty());
    }

    #[tokio::test]
    async fn an_order_already_cancelled_is_not_recorded_again() {
        let orders = Arc::new(InMemoryOrderRepository::default());
        let ada = Uuid::now_v7();
        let order = stored_order(&orders, ada).await;
        let cancel = cancel(FakeAuthorizer::allow_all(), orders.clone());
        let id = order.id().as_uuid();
        cancel.execute(&customer(ada), id).await.unwrap();
        let traced = TracedChanges::start();

        let err = cancel
            .execute(&Actor::user(Uuid::now_v7()), id)
            .await
            .unwrap_err();

        assert_eq!(err.code(), "orders.already_cancelled");
        assert!(
            records(&orders).await.is_empty(),
            "a cancel that fails records nothing"
        );
        assert!(traced.actions().is_empty());
    }

    #[tokio::test]
    async fn callers_who_may_read_the_order_are_told_they_may_not_cancel_it() {
        let orders = Arc::new(InMemoryOrderRepository::default());
        let order = stored_order(&orders, Uuid::now_v7()).await;
        let support = cancel(
            FakeAuthorizer::allowing(|_, request| request.action() == GET_ORDER),
            orders.clone(),
        );
        let traced = TracedChanges::start();

        let err = support
            .execute(&customer(Uuid::now_v7()), order.id().as_uuid())
            .await
            .unwrap_err();

        assert_eq!(err.code(), "authorization.denied");
        let stored = orders.find_by_id(order.id()).await.unwrap().unwrap();
        assert_eq!(stored.status(), OrderStatus::Placed);
        assert!(
            records(&orders).await.is_empty(),
            "a refusal records nothing"
        );
        assert!(traced.actions().is_empty());
    }

    #[tokio::test]
    async fn to_everyone_else_the_order_does_not_exist() {
        let orders = Arc::new(InMemoryOrderRepository::default());
        let id = stored_order(&orders, Uuid::now_v7()).await.id().as_uuid();
        let denied = cancel(FakeAuthorizer::deny_all(), orders.clone());
        let allowed = cancel(FakeAuthorizer::allow_all(), orders.clone());
        let traced = TracedChanges::start();

        let stranger = denied
            .execute(&customer(Uuid::now_v7()), id)
            .await
            .unwrap_err();
        let anonymous = denied.execute(&Actor::anonymous(), id).await.unwrap_err();
        let missing = allowed
            .execute(&customer(Uuid::now_v7()), Uuid::now_v7())
            .await
            .unwrap_err();

        assert_eq!(stranger.code(), "orders.not_found");
        assert_eq!(anonymous.code(), "authentication.required");
        assert_eq!(missing.code(), "orders.not_found");
        assert!(
            records(&orders).await.is_empty(),
            "neither a refusal nor an order not found records anything"
        );
        assert!(traced.actions().is_empty());
    }

    /// When another request cancelled the order, a minute before the clock.
    fn others_time() -> Timestamp {
        clock().0 - TimeDelta::minutes(1)
    }

    /// The orders in memory, where another request, its customer's own,
    /// cancels the order, at [`others_time`], just before this one's first
    /// write.
    #[derive(Default)]
    struct CancelledMeanwhile {
        orders: InMemoryOrderRepository,
        reads: AtomicUsize,
        raced: AtomicBool,
    }

    #[async_trait]
    impl OrderRepository for CancelledMeanwhile {
        async fn insert(&self, order: &Order) -> Result<(), AppError> {
            self.orders.insert(order).await
        }

        async fn update(
            &self,
            order: &Order,
            read: OrderStatus,
            change: Option<&Change>,
        ) -> Result<(), AppError> {
            if !self.raced.swap(true, Ordering::SeqCst) {
                let mut other = self.orders.find_by_id(order.id()).await?.unwrap();
                let others_read = other.status();
                other.cancel(others_time())?;
                self.orders.update(&other, others_read, None).await?;
            }
            self.orders.update(order, read, change).await
        }

        async fn find_by_id(&self, id: OrderId) -> Result<Option<Order>, AppError> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            self.orders.find_by_id(id).await
        }

        async fn list_by_customer(
            &self,
            customer_id: CustomerId,
            page: PageRequest,
        ) -> Result<Page<Order>, AppError> {
            self.orders.list_by_customer(customer_id, page).await
        }

        async fn delete_by_customer(&self, customer_id: CustomerId) -> Result<u64, AppError> {
            self.orders.delete_by_customer(customer_id).await
        }
    }

    #[tokio::test]
    async fn a_cancel_that_loses_a_race_answers_as_one_that_came_after() {
        let orders = Arc::new(CancelledMeanwhile::default());
        let ada = Uuid::now_v7();
        let order = stored_order(&orders.orders, ada).await;
        let authorizer = Arc::new(FakeAuthorizer::allow_all());
        let cancel = CancelOrder::new(authorizer.clone(), orders.clone(), Arc::new(clock()));

        let err = cancel
            .execute(&customer(ada), order.id().as_uuid())
            .await
            .unwrap_err();

        assert_eq!(err.code(), "orders.already_cancelled");
        assert_eq!(orders.reads.load(Ordering::SeqCst), 2, "read again");
        let stored = orders.orders.find_by_id(order.id()).await.unwrap();
        let mut theirs = order.clone();
        theirs.cancel(others_time()).unwrap();
        assert_eq!(stored, Some(theirs.clone()), "the other cancel stays");
        assert_eq!(
            authorizer.asked(),
            [
                on_order(CANCEL_ORDER, &order),
                on_order(CANCEL_ORDER, &theirs)
            ],
            "asked again, with the order's facts as they are now"
        );
    }

    #[tokio::test]
    async fn a_cancel_of_someone_elses_order_that_loses_a_race_records_nothing() {
        let orders = Arc::new(CancelledMeanwhile::default());
        let order = stored_order(&orders.orders, Uuid::now_v7()).await;
        let traced = TracedChanges::start();

        let err = cancel(FakeAuthorizer::allow_all(), orders.clone())
            .execute(&Actor::user(Uuid::now_v7()), order.id().as_uuid())
            .await
            .unwrap_err();

        assert_eq!(err.code(), "orders.already_cancelled");
        assert_eq!(orders.reads.load(Ordering::SeqCst), 2, "read again");
        let stored = orders.orders.find_by_id(order.id()).await.unwrap().unwrap();
        assert_eq!(stored.cancelled_at(), Some(others_time()), "theirs stays");
        assert!(
            records(&orders.orders).await.is_empty(),
            "the write that lost saved neither the cancel nor its record"
        );
        assert!(traced.actions().is_empty());
    }

    #[tokio::test]
    async fn a_cancel_that_loses_a_race_can_be_denied_on_retry() {
        let orders = Arc::new(CancelledMeanwhile::default());
        let ada = Uuid::now_v7();
        let order = stored_order(&orders.orders, ada).await;
        let authorizer = FakeAuthorizer::allowing(|_, request| {
            request.action() == GET_ORDER
                || (request.action() == CANCEL_ORDER
                    && request
                        .values(authorization::STATUS)
                        .is_some_and(|status| status == ["PLACED"]))
        });
        let cancel = cancel(authorizer, orders.clone());

        let err = cancel
            .execute(&customer(ada), order.id().as_uuid())
            .await
            .unwrap_err();

        assert_eq!(err.code(), "authorization.denied");
        assert_eq!(err.kind(), kernel::ErrorKind::Forbidden);
        assert_eq!(orders.reads.load(Ordering::SeqCst), 2, "read again");
        let stored = orders.orders.find_by_id(order.id()).await.unwrap().unwrap();
        assert_eq!(stored.status(), OrderStatus::Cancelled);
        assert_eq!(stored.cancelled_at(), Some(others_time()));
    }

    /// Orders that always hold the order placed, and refuse every write with
    /// the error that `refusal` makes, such as a race lost every time. They
    /// keep the record that each write was given.
    struct AlwaysRefused {
        order: Order,
        refusal: fn() -> AppError,
        reads: AtomicUsize,
        offered: Mutex<Vec<Option<Change>>>,
    }

    impl AlwaysRefused {
        fn new(order: Order, refusal: fn() -> AppError) -> Self {
            Self {
                order,
                refusal,
                reads: AtomicUsize::new(0),
                offered: Mutex::default(),
            }
        }

        /// The record that each write was given, in order.
        fn offered(&self) -> Vec<Option<Change>> {
            self.offered
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
        }
    }

    #[async_trait]
    impl OrderRepository for AlwaysRefused {
        async fn insert(&self, _: &Order) -> Result<(), AppError> {
            unreachable!("nothing is placed")
        }

        async fn update(
            &self,
            _: &Order,
            _: OrderStatus,
            change: Option<&Change>,
        ) -> Result<(), AppError> {
            self.offered
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(change.cloned());
            Err((self.refusal)())
        }

        async fn find_by_id(&self, _: OrderId) -> Result<Option<Order>, AppError> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            Ok(Some(self.order.clone()))
        }

        async fn list_by_customer(
            &self,
            _: CustomerId,
            _: PageRequest,
        ) -> Result<Page<Order>, AppError> {
            unreachable!("nothing is listed")
        }

        async fn delete_by_customer(&self, _: CustomerId) -> Result<u64, AppError> {
            unreachable!("nothing is deleted")
        }
    }

    #[tokio::test]
    async fn a_cancel_that_loses_twice_gives_up() {
        let ada = Uuid::now_v7();
        let order = Order::place(CustomerId::from_uuid(ada), 4_200, clock().0).unwrap();
        let orders = Arc::new(AlwaysRefused::new(order.clone(), || {
            OrderError::ChangedConcurrently.into()
        }));
        let cancel = cancel(FakeAuthorizer::allow_all(), orders.clone());

        let err = cancel
            .execute(&customer(ada), order.id().as_uuid())
            .await
            .unwrap_err();

        assert_eq!(err.code(), "orders.changed_concurrently");
        assert_eq!(err.kind(), kernel::ErrorKind::Conflict);
        assert_eq!(
            (orders.reads.load(Ordering::SeqCst), orders.offered().len()),
            (2, 2),
            "tried twice, and no more"
        );
    }

    #[tokio::test]
    async fn each_try_makes_its_own_record_and_logs_it_only_once_saved() {
        let (ada, admin) = (Uuid::now_v7(), Uuid::now_v7());
        let order = Order::place(CustomerId::from_uuid(ada), 4_200, clock().0).unwrap();
        let orders = Arc::new(AlwaysRefused::new(order.clone(), || {
            OrderError::ChangedConcurrently.into()
        }));
        let traced = TracedChanges::start();

        let err = cancel(FakeAuthorizer::allow_all(), orders.clone())
            .execute(&Actor::user(admin), order.id().as_uuid())
            .await
            .unwrap_err();

        assert_eq!(err.code(), "orders.changed_concurrently");
        let offered: [Option<Change>; 2] = orders.offered().try_into().expect("two writes");
        let [Some(first), Some(second)] = offered else {
            panic!("each write is given a record: {offered:?}");
        };
        assert_ne!(first.id, second.id, "each try makes a record of its own");
        for record in [first, second] {
            assert_eq!(
                (
                    record.by,
                    record.action.as_str(),
                    record.resource,
                    record.principal
                ),
                (
                    Author::User(admin),
                    "orders:CancelOrder",
                    format!("urn:bento::orders:order/{}", order.id()),
                    Some(ada)
                )
            );
        }
        assert!(
            traced.actions().is_empty(),
            "a record is logged only once saved"
        );
    }

    #[tokio::test]
    async fn a_cancel_that_fails_for_another_reason_is_not_tried_again() {
        let ada = Uuid::now_v7();
        let order = Order::place(CustomerId::from_uuid(ada), 4_200, clock().0).unwrap();
        let orders = Arc::new(AlwaysRefused::new(order.clone(), || {
            AppError::internal("the database went away")
        }));
        let cancel = cancel(FakeAuthorizer::allow_all(), orders.clone());

        let err = cancel
            .execute(&customer(ada), order.id().as_uuid())
            .await
            .unwrap_err();

        assert_eq!(err.kind(), kernel::ErrorKind::Internal);
        assert_eq!(
            (orders.reads.load(Ordering::SeqCst), orders.offered().len()),
            (1, 1),
            "only a lost race is tried again"
        );
    }

    /// How many cancels [`one_of_many_cancels_at_once_wins`] runs at once.
    const CANCELS: usize = 20;

    /// The orders in memory, whose first [`CANCELS`] reads wait for one
    /// another: every cancel reads the order placed before any of them
    /// writes, so all but one lose the race. Later reads, a loser's second,
    /// go straight through.
    struct ReadTogether {
        orders: InMemoryOrderRepository,
        reads: AtomicUsize,
        together: Barrier,
    }

    #[async_trait]
    impl OrderRepository for ReadTogether {
        async fn insert(&self, order: &Order) -> Result<(), AppError> {
            self.orders.insert(order).await
        }

        async fn update(
            &self,
            order: &Order,
            read: OrderStatus,
            change: Option<&Change>,
        ) -> Result<(), AppError> {
            self.orders.update(order, read, change).await
        }

        async fn find_by_id(&self, id: OrderId) -> Result<Option<Order>, AppError> {
            let order = self.orders.find_by_id(id).await;
            if self.reads.fetch_add(1, Ordering::SeqCst) < CANCELS {
                self.together.wait().await;
            }
            order
        }

        async fn list_by_customer(
            &self,
            customer_id: CustomerId,
            page: PageRequest,
        ) -> Result<Page<Order>, AppError> {
            self.orders.list_by_customer(customer_id, page).await
        }

        async fn delete_by_customer(&self, customer_id: CustomerId) -> Result<u64, AppError> {
            self.orders.delete_by_customer(customer_id).await
        }
    }

    /// Many cancels of one order at once, by someone other than its
    /// customer, each with a clock of its own, so that the stored time
    /// tells which one won. Memory stands for Postgres here: the port's
    /// contract shows that both save only one of many writes made at once
    /// on one read, and its record with it.
    #[tokio::test]
    async fn one_of_many_cancels_at_once_wins() {
        let orders = Arc::new(ReadTogether {
            orders: InMemoryOrderRepository::default(),
            reads: AtomicUsize::new(0),
            together: Barrier::new(CANCELS),
        });
        let (ada, admin) = (Uuid::now_v7(), Uuid::now_v7());
        let order = stored_order(&orders.orders, ada).await;

        let mut cancels = JoinSet::new();
        for second in (1..).take(CANCELS) {
            let cancel = CancelOrder::new(
                Arc::new(FakeAuthorizer::allow_all()),
                orders.clone(),
                Arc::new(FixedClock(clock().0 + TimeDelta::seconds(second))),
            );
            let id = order.id().as_uuid();
            cancels.spawn(async move { cancel.execute(&Actor::user(admin), id).await });
        }
        // A hang, should the reads never all arrive, fails instead.
        let answers = timeout(Duration::from_secs(30), cancels.join_all())
            .await
            .expect("every cancel answers");

        let (won, lost): (Vec<_>, Vec<_>) = answers.into_iter().partition(Result::is_ok);
        assert_eq!(won.len(), 1, "one cancel wins: {lost:?}");
        for answer in &lost {
            let err = answer.as_ref().unwrap_err();
            assert_eq!(err.code(), "orders.already_cancelled", "{err:?}");
        }
        let stored = orders.orders.find_by_id(order.id()).await.unwrap().unwrap();
        assert_eq!(stored.status(), OrderStatus::Cancelled);
        assert_eq!(
            stored.cancelled_at(),
            won[0].as_ref().unwrap().cancelled_at,
            "the winner's time is stored"
        );
        let [record] = records(&orders.orders)
            .await
            .try_into()
            .expect("one record");
        assert_eq!(
            Some(record.at),
            stored.cancelled_at(),
            "the winner's record, and only it, is saved"
        );
    }
}
