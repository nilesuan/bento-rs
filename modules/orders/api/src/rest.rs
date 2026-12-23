use axum::{extract::State, http::StatusCode};
use kernel::PageRequest;
use orders_application::OrdersUseCases;
use serde::Deserialize;
use utoipa::IntoParams;
use utoipa_axum::{router::OpenApiRouter, routes};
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
///
/// Each route is registered with its entry in the OpenAPI document
/// (`routes!`), from its `#[utoipa::path]` (ADR 0078).
pub fn router(use_cases: OrdersUseCases) -> OpenApiRouter {
    OpenApiRouter::default()
        .routes(routes!(list_orders, place_order))
        .routes(routes!(get_order))
        .routes(routes!(cancel_order))
        .routes(routes!(reorder))
        .with_state(use_cases)
}

/// Places an order.
///
/// For the signed-in user (`orders:PlaceOrder`).
#[utoipa::path(
    post,
    path = "/api/v1/orders",
    tag = "orders",
    responses((status = CREATED, description = "The order placed.", body = OrderDto))
)]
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

/// One order.
///
/// `orders:GetOrder`.
#[utoipa::path(
    get,
    path = "/api/v1/orders/{id}",
    tag = "orders",
    params(("id" = Uuid, Path, description = "The order's id.")),
    responses((status = OK, description = "The order.", body = OrderDto))
)]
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
#[derive(Debug, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ListOrdersParams {
    /// The customer whose orders to list: the caller by default.
    customer_id: Option<Uuid>,
    /// How many orders a page holds.
    // As sent, so that any value out of range is `page.invalid_limit`.
    #[param(value_type = u32, required = false, minimum = 1, maximum = 100, default = 20)]
    limit: Option<String>,
    /// The `nextCursor` of the page before the one wanted.
    after: Option<String>,
    /// The `previousCursor` of the page after the one wanted.
    before: Option<String>,
}

/// A page of a customer's orders.
///
/// Yours by default, the newest first (`orders:ListOrders`, then
/// `orders:ListOrders` and `orders:GetOrder` for each order on the page:
/// one refused refuses the page).
#[utoipa::path(
    get,
    path = "/api/v1/orders",
    tag = "orders",
    params(ListOrdersParams),
    responses((status = OK, description = "A page of orders.", body = PageDto<OrderDto>))
)]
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

/// Cancels an order.
///
/// `orders:CancelOrder`.
#[utoipa::path(
    post,
    path = "/api/v1/orders/{id}/cancel",
    tag = "orders",
    params(("id" = Uuid, Path, description = "The order's id.")),
    responses((status = OK, description = "The order, cancelled.", body = OrderDto))
)]
async fn cancel_order(
    State(use_cases): State<OrdersUseCases>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<OrderDto>> {
    let order = use_cases.cancel_order.execute(&actor, id).await?;
    Ok(Json(order.into()))
}

/// Places the same order again.
///
/// For you (`orders:GetOrder`, then `orders:PlaceOrder`), once the
/// `orders:Reorder` feature is on for you: until then, 404
/// `feature.unavailable`.
#[utoipa::path(
    post,
    path = "/api/v1/orders/{id}/reorder",
    tag = "orders",
    params(("id" = Uuid, Path, description = "The id of the order to place again.")),
    responses((status = CREATED, description = "The new order.", body = OrderDto))
)]
async fn reorder(
    State(use_cases): State<OrdersUseCases>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<Uuid>,
) -> ApiResult<(StatusCode, Json<OrderDto>)> {
    let order = use_cases.reorder.execute(&actor, id).await?;
    Ok((StatusCode::CREATED, Json(order.into())))
}
