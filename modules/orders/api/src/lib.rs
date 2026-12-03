//! Orders transport adapters: REST routes ([`router`]) and the orders part of
//! the GraphQL schema ([`OrdersQuery`], [`OrdersMutation`]).

mod dto;
mod graphql;
mod rest;

pub use dto::{OrderDto, OrderStatusDto, PlaceOrderRequest};
pub use graphql::{OrdersMutation, OrdersQuery};
pub use rest::router;
