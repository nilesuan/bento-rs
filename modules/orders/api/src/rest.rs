use axum::{
    Router,
    extract::State,
    http::StatusCode,
    routing::{get, post},
};
use kernel::PageRequest;
use orders_application::OrdersUseCases;
use serde::Deserialize;
use uuid::Uuid;
use web::{ApiResult, CurrentActor, Json, PageDto, Path, Query};

use crate::dto::{OrderDto, PlaceOrderRequest};

/// The orders REST routes, mounted by `server`. Each needs the action in
/// brackets; customers get them for their own orders from the built-in
/// `OrdersSelfService` policy, and support staff read any order through
/// `OrdersReadOnlyAccess`.
///
/// - `POST /api/v1/orders` places an order for the signed-in user (`orders:PlaceOrder`, 201)
/// - `GET  /api/v1/orders?customerId&limit&after&before` a page of a customer's orders, yours by default (`orders:ListOrders`, then `orders:ListOrders` and `orders:GetOrder` for each order on the page: one refused refuses the page)
/// - `GET  /api/v1/orders/{id}` fetches one order (`orders:GetOrder`)
/// - `POST /api/v1/orders/{id}/cancel` cancels an order (`orders:CancelOrder`)
/// - `POST /api/v1/orders/{id}/reorder` places the same order again for you
///   (`orders:GetOrder`, then `orders:PlaceOrder`; 201), once the
///   `orders:Reorder` feature is on for you
pub fn router(use_cases: OrdersUseCases) -> Router {
    Router::new()
        .route("/api/v1/orders", get(list_orders).post(place_order))
        .route("/api/v1/orders/{id}", get(get_order))
        .route("/api/v1/orders/{id}/cancel", post(cancel_order))
        .route("/api/v1/orders/{id}/reorder", post(reorder))
        .with_state(use_cases)
}

async fn place_order(
    State(use_cases): State<OrdersUseCases>,
    CurrentActor(actor): CurrentActor,
    Json(request): Json<PlaceOrderRequest>,
) -> ApiResult<(StatusCode, Json<OrderDto>)> {
    let order = use_cases
        .place_order
        .execute(&actor, request.into())
        .await?;
    Ok((StatusCode::CREATED, Json(order.into())))
}

async fn get_order(
    State(use_cases): State<OrdersUseCases>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<OrderDto>> {
    let order = use_cases.get_order.execute(&actor, id).await?;
    Ok(Json(order.into()))
}

/// Unknown parameters are refused, so that a misspelt filter such as
/// `customer_id` fails instead of listing the caller's own orders.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ListOrdersParams {
    customer_id: Option<Uuid>,
    /// As sent, so that any value out of range is `page.invalid_limit`.
    limit: Option<String>,
    after: Option<String>,
    before: Option<String>,
}

async fn list_orders(
    State(use_cases): State<OrdersUseCases>,
    CurrentActor(actor): CurrentActor,
    Query(params): Query<ListOrdersParams>,
) -> ApiResult<Json<PageDto<OrderDto>>> {
    let page = PageRequest::new(
        params.limit.as_deref(),
        params.after.as_deref(),
        params.before.as_deref(),
    )?;
    let orders = use_cases
        .list_customer_orders
        .execute(&actor, params.customer_id, page)
        .await?;
    Ok(Json(PageDto::new(orders)))
}

async fn cancel_order(
    State(use_cases): State<OrdersUseCases>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<OrderDto>> {
    let order = use_cases.cancel_order.execute(&actor, id).await?;
    Ok(Json(order.into()))
}

async fn reorder(
    State(use_cases): State<OrdersUseCases>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<Uuid>,
) -> ApiResult<(StatusCode, Json<OrderDto>)> {
    let order = use_cases.reorder.execute(&actor, id).await?;
    Ok((StatusCode::CREATED, Json(order.into())))
}
