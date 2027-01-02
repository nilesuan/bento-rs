//! What the orders module asks the authorizer (`kernel::Authorizer`), and
//! the policies it ships, in `policies/`.
//!
//! Customers work with their own orders through `OrdersSelfService`, which
//! is attached to every signed-in user (`authenticated`); support staff
//! read any order through `OrdersReadOnlyAccess`. The access module checks
//! every policy against [`MODULE_ACCESS`].

use kernel::{AccessRequest, Action, BuiltInPolicy, ConditionKey, ModuleAccess, ResourceType};

use crate::{Order, OrderId, OrderStatus};

pub const PLACE_ORDER: Action = Action::new("orders:PlaceOrder");
pub const GET_ORDER: Action = Action::new("orders:GetOrder");
pub const LIST_ORDERS: Action = Action::new("orders:ListOrders");
pub const CANCEL_ORDER: Action = Action::new("orders:CancelOrder");

/// The customer whose order it is, whose orders are listed, or who places
/// one. `"${principal:Id}"` in a condition means the caller.
pub const CUSTOMER_ID: ConditionKey = ConditionKey::new("orders:CustomerId");
/// The order's status, as the API spells it: `PLACED` or `CANCELLED`.
pub const STATUS: ConditionKey = ConditionKey::new("orders:Status");
/// The order's total, in cents, for the `Numeric…` operators.
pub const TOTAL_CENTS: ConditionKey = ConditionKey::new("orders:TotalCents");

/// Every order: what placing and listing orders act on.
pub const ALL_ORDERS: &str = kernel::urn!("orders", "order", "*");

/// `urn:bento::orders:order/<id>`.
pub fn order(id: OrderId) -> String {
    kernel::urn("orders", "order", id)
}

/// A request to perform `action` on `order`, with its facts: customer,
/// status and total.
pub fn on_order(action: Action, order: &Order) -> AccessRequest {
    with_facts(action.on(self::order(order.id())), order)
}

/// A request to perform `action` on every order, [`ALL_ORDERS`], with the
/// facts of `order`: what a list asks about each order on its page
/// (ADR 0071). It names no order, so that a refusal names none either.
pub fn on_listed_order(action: Action, order: &Order) -> AccessRequest {
    with_facts(action.on(ALL_ORDERS), order)
}

fn with_facts(request: AccessRequest, order: &Order) -> AccessRequest {
    request
        .with(CUSTOMER_ID, order.customer_id().as_uuid())
        .with(STATUS, status(order.status()))
        .with(TOTAL_CENTS, order.total_cents())
}

fn status(status: OrderStatus) -> &'static str {
    match status {
        OrderStatus::Placed => "PLACED",
        OrderStatus::Cancelled => "CANCELLED",
    }
}

pub const MODULE_ACCESS: ModuleAccess = ModuleAccess {
    module: "orders",
    actions: &[PLACE_ORDER, GET_ORDER, LIST_ORDERS, CANCEL_ORDER],
    resource_types: &[ResourceType::new("order")],
    condition_keys: &[CUSTOMER_ID, STATUS, TOTAL_CENTS],
    policies: &[
        BuiltInPolicy {
            name: "OrdersSelfService",
            description: "Place, read, list and cancel your own orders.",
            document: include_str!("../policies/OrdersSelfService.json"),
            attach_to: &["authenticated"],
        },
        BuiltInPolicy {
            name: "OrdersReadOnlyAccess",
            description: "Read and list any customer's orders.",
            document: include_str!("../policies/OrdersReadOnlyAccess.json"),
            attach_to: &["support"],
        },
        BuiltInPolicy {
            name: "OrdersFullAccess",
            description: "Everything with any order. Not attached to any role by default.",
            document: include_str!("../policies/OrdersFullAccess.json"),
            attach_to: &[],
        },
    ],
    revision: 1,
    retired_policies: &[],
};

#[cfg(test)]
mod tests {
    use kernel::Timestamp;
    use uuid::Uuid;

    use super::*;
    use crate::CustomerId;

    #[test]
    fn requests_about_an_order_carry_its_facts() {
        let customer = Uuid::now_v7();
        let order = Order::place(
            CustomerId::from_uuid(customer),
            4_200,
            Timestamp::from_timestamp(0, 0).unwrap(),
        )
        .unwrap();

        let request = on_order(CANCEL_ORDER, &order);

        assert_eq!(
            request.resource(),
            format!("urn:bento::orders:order/{}", order.id())
        );
        assert_eq!(
            request.values(CUSTOMER_ID),
            Some(&[customer.to_string()][..])
        );
        assert_eq!(request.values(STATUS), Some(&["PLACED".to_owned()][..]));
        assert_eq!(request.values(TOTAL_CENTS), Some(&["4200".to_owned()][..]));

        let listed = on_listed_order(CANCEL_ORDER, &order);
        assert_eq!(listed.resource(), ALL_ORDERS, "it names no order");
        assert_eq!(listed.context(), request.context(), "the same facts");
    }
}
