//! Jobs transport adapters: REST routes ([`router`]) and the jobs part of
//! the GraphQL schema ([`JobsQuery`], [`JobsMutation`]). Of the queue, only
//! dead jobs are exposed: the rest is the worker's business. And other
//! systems send to the webhooks that the modules declare, over REST only: no
//! sender speaks GraphQL.

mod dto;
mod graphql;
mod rest;
mod webhooks;

pub use dto::{DeadJobDto, ReceivedDto, WebhookAnswerDto};
pub use graphql::{JobsMutation, JobsQuery};
pub use rest::router;
