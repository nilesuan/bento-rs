use std::{
    borrow::Cow,
    sync::atomic::{AtomicBool, Ordering},
};

use async_graphql::{
    ContainerType, Context, ContextSelectionSet, OutputType, Positioned, ServerResult, Value,
    parser::types::Field, registry::Registry, resolver_utils::resolve_container,
};

/// A GraphQL object that becomes null if its named, non-null Int field fails.
///
/// The executor records field errors but otherwise keeps successfully resolved
/// siblings. Observe the actual field execution so aliases, fragments and
/// directives keep their usual behavior and the executor retains the error path.
pub struct NullableIntObject<T>(pub T, pub &'static str);

impl<T: ContainerType> OutputType for NullableIntObject<T> {
    fn type_name() -> Cow<'static, str> {
        T::type_name()
    }

    fn qualified_type_name() -> String {
        T::type_name().into_owned()
    }

    fn create_type_info(registry: &mut Registry) -> String {
        T::create_type_info(registry);
        Self::qualified_type_name()
    }

    async fn resolve(
        &self,
        ctx: &ContextSelectionSet<'_>,
        field: &Positioned<Field>,
    ) -> ServerResult<Value> {
        let fields = IntFields {
            object: &self.0,
            name: self.1,
            failed: AtomicBool::new(false),
        };
        let value = fields.resolve(ctx, field).await?;
        Ok(if fields.failed.load(Ordering::Relaxed) {
            Value::Null
        } else {
            value
        })
    }
}

struct IntFields<'a, T> {
    object: &'a T,
    name: &'static str,
    failed: AtomicBool,
}

impl<T: ContainerType> OutputType for IntFields<'_, T> {
    fn type_name() -> Cow<'static, str> {
        T::type_name()
    }

    fn create_type_info(registry: &mut Registry) -> String {
        T::create_type_info(registry)
    }

    async fn resolve(
        &self,
        ctx: &ContextSelectionSet<'_>,
        _: &Positioned<Field>,
    ) -> ServerResult<Value> {
        resolve_container(ctx, self).await
    }
}

impl<T: ContainerType> ContainerType for IntFields<'_, T> {
    async fn resolve_field(&self, ctx: &Context<'_>) -> ServerResult<Option<Value>> {
        let value = self.object.resolve_field(ctx).await;
        if value.is_err() && ctx.field().name() == self.name {
            self.failed.store(true, Ordering::Relaxed);
        }
        value
    }
}

/// A Relay page that keeps nullable nodes in both the edge and node views.
pub struct NullableIntConnection<T: ContainerType>(
    pub async_graphql::connection::Connection<String, NullableIntObject<T>>,
);

impl<T: ContainerType> async_graphql::TypeName for NullableIntConnection<T> {
    fn type_name() -> Cow<'static, str> {
        Cow::Owned(format!("{}Connection", T::type_name()))
    }
}

#[async_graphql::Object(name_type)]
impl<T: ContainerType> NullableIntConnection<T> {
    /// Information to aid in pagination.
    async fn page_info(&self) -> async_graphql::connection::PageInfo {
        let page = &self.0;
        async_graphql::connection::PageInfo {
            has_previous_page: page.has_previous_page,
            has_next_page: page.has_next_page,
            start_cursor: page.edges.first().map(|edge| edge.cursor.clone()),
            end_cursor: page.edges.last().map(|edge| edge.cursor.clone()),
        }
    }

    /// A list of edges.
    async fn edges(
        &self,
    ) -> &[async_graphql::connection::Edge<
        String,
        NullableIntObject<T>,
        async_graphql::connection::EmptyFields,
    >] {
        &self.0.edges
    }

    /// A list of nodes.
    async fn nodes(&self) -> Vec<Option<&NullableIntObject<T>>> {
        // The upstream connection uses Vec<&Node>, whose element type is
        // advertised as non-null even when Node itself is nullable.
        self.0.edges.iter().map(|edge| Some(&edge.node)).collect()
    }
}
