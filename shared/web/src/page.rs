//! Pages of a list, as REST and GraphQL return them.

use async_graphql::{
    OutputType,
    connection::{Connection, Edge},
};
use kernel::{Page, PageRequest};
use serde::Serialize;
use utoipa::ToSchema;

use crate::graphql_error;

/// A page of a list, as the body of a REST response: the items, and the
/// cursors that read the pages on either side of it.
///
/// ```json
/// { "items": [{ "id": "…" }], "nextCursor": "AQEAAAAAa…", "previousCursor": null }
/// ```
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PageDto<T> {
    pub items: Vec<T>,
    /// Send it as `after` for the next page: `null` on the last one.
    pub next_cursor: Option<String>,
    /// Send it as `before` for the previous page: `null` on the first one.
    pub previous_cursor: Option<String>,
}

impl<T> PageDto<T> {
    /// The page, with its items as wire types.
    pub fn new<U>(page: Page<U>) -> Self
    where
        T: From<U>,
    {
        Self {
            next_cursor: page.next_cursor().map(ToString::to_string),
            previous_cursor: page.previous_cursor().map(ToString::to_string),
            items: page.into_items().into_iter().map(T::from).collect(),
        }
    }
}

/// The page that a GraphQL connection's arguments ask for: `first` and
/// `after` page forward, `last` and `before` back.
pub fn graphql_page(
    first: Option<i32>,
    after: Option<String>,
    last: Option<i32>,
    before: Option<String>,
) -> async_graphql::Result<PageRequest> {
    PageRequest::connection(first, after.as_deref(), last, before.as_deref()).map_err(graphql_error)
}

/// A page as a GraphQL connection, as Relay's cursor connections specify
/// it: `edges`, each with its `cursor` and its `node`, the `nodes`, and
/// `pageInfo`.
pub fn connection<T, U>(page: Page<U>) -> Connection<String, T>
where
    T: OutputType + From<U>,
{
    let mut connection = Connection::new(page.has_previous(), page.has_next());
    connection.edges.extend(
        page.into_edges()
            .map(|(cursor, item)| Edge::new(cursor.to_string(), T::from(item))),
    );
    connection
}
