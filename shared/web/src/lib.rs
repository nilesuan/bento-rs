//! Transport helpers shared by every module's `api` crate.
//!
//! - [`ApiError`] turns a [`kernel::AppError`] into an RFC 9457 problem
//!   details response; [`graphql_error`] turns it into a GraphQL error.
//!   Both log an internal error with its cause, as [`log_if_internal`]
//!   does for a route that answers in a form of its own.
//!   [`graphql_int`] sends a wider number as GraphQL's 32-bit `Int`, or a
//!   field error when it does not fit; [`NullableIntObject`] and
//!   [`NullableIntConnection`] then make the object that holds it `null`,
//!   alone or in a page, as the specification has a non-null field's
//!   error do, and [`NullableIntPropagation`], on the schema, in every
//!   selection of its response key.
//!   [`problem`] answers in the same format what HTTP itself refuses, such
//!   as a method that a route does not take, and [`Unlogged`] keeps out of
//!   the log what callers can make fail again and again.
//! - [`telling_busy`] has the internal errors of a request sorted: those of
//!   a server that [is busy](is_busy) get a 503 and [`SERVER_BUSY`], and not
//!   what a broken one's get.
//! - [`Json`], [`Path`], [`Query`] and [`Bytes`] replace axum's extractors
//!   so that bad input is rejected in that same format. Always use these.
//!   [`Blocks`] reads a large body a block at a time, for a route that passes
//!   it on. [`from_json`] reads from a text what [`Json`] reads from a body.
//! - [`CurrentActor`] and [`graphql_actor`] give handlers and resolvers the
//!   caller, to pass to use cases. [`CurrentUser`] is the same but rejects a
//!   caller who is not a user before the handler runs, so a handler that
//!   reads a large body can refuse an unauthenticated one before reading it.
//! - [`Who`] says whose requests count together, where one caller may only
//!   have so much at once. [`Places`] limits how many requests of a kind that
//!   takes much memory the process carries at once, and one caller of those.
//! - [`Costly`] guards the GraphQL fields that cost the most, such as those
//!   that check a password or send an email, so that one HTTP request runs
//!   one of them.
//! - [`PageDto`], [`graphql_page`] and [`connection`] read and return the
//!   pages of a list: a body with the items and their cursors over REST, a
//!   Relay connection over GraphQL.
//! - [`ChangeDto`] and [`ChangeQuery`] return and read the records of
//!   changes to who may do what, which each module that keeps them lists.
//! - [`ApiConventions`] adds to the REST API's OpenAPI document what every
//!   route shares: the optional bearer scheme, and the [`Problem`] that
//!   each answers an error with.

mod actor;
mod blocks;
mod busy;
mod change;
mod costly;
mod date_time;
mod error;
mod extract;
mod nullable_int_object;
mod objects;
mod openapi;
mod page;
mod places;
mod who;

pub use actor::{CurrentActor, CurrentUser, graphql_actor};
pub use blocks::Blocks;
pub use busy::{SERVER_BUSY, TellsBusy, is_busy, telling_busy};
pub use change::{ActorKindDto, ChangeDto, ChangeQuery};
pub use costly::{Costly, CostlyCalls};
pub use date_time::DateTime;
pub use error::{
    ApiError, ApiResult, Problem, Unlogged, graphql_error, graphql_int, log_if_internal, problem,
    retry_after_secs,
};
pub use extract::{Bytes, Json, Path, Query};
pub use nullable_int_object::{NullableIntConnection, NullableIntObject, NullableIntPropagation};
pub use objects::from_json;
pub use openapi::{ApiConventions, BEARER};
pub use page::{PageDto, connection, graphql_page};
pub use places::{NoPlace, Place, Places, PlacesFor};
pub use who::Who;
