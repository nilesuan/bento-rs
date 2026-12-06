use std::{
    borrow::Cow,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
};

use async_graphql::{
    ContainerType, Context, ContextSelectionSet, Data, OutputType, PathSegment, Positioned,
    Response, ServerResult, Value,
    extensions::{Extension, ExtensionContext, ExtensionFactory, NextExecute},
    parser::types::Field,
    registry::Registry,
    resolver_utils::resolve_container,
};

type FailedIntPaths = Arc<Mutex<Vec<Vec<PathSegment>>>>;

/// Nulls a [`NullableIntObject`] whose field failed in every selection of its
/// response key, not only in the one that asked for the field.
///
/// async-graphql resolves each selection of a response key on its own, and
/// merges them by keeping the value it merged first: the object from a
/// selection without the field outlasts the null of one with it. This
/// extension records the path of each object whose field failed, and sets it
/// to null once the response is built. Register it on every schema that
/// returns a [`NullableIntObject`].
pub struct NullableIntPropagation;

impl ExtensionFactory for NullableIntPropagation {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(Self)
    }
}

#[async_graphql::async_trait::async_trait]
impl Extension for NullableIntPropagation {
    async fn execute(
        &self,
        ctx: &ExtensionContext<'_>,
        operation_name: Option<&str>,
        next: NextExecute<'_>,
    ) -> Response {
        let paths = FailedIntPaths::default();
        let mut data = Data::default();
        data.insert(paths.clone());

        let mut response = next.run_with_data(ctx, operation_name, data).await;
        // async-graphql can retain data from another occurrence of the same
        // response key when one occurrence (or list element) resolves to null.
        for path in paths.lock().unwrap_or_else(PoisonError::into_inner).iter() {
            null_at(&mut response.data, path);
        }
        response
    }
}

fn null_at(value: &mut Value, path: &[PathSegment]) {
    let Some((segment, rest)) = path.split_first() else {
        *value = Value::Null;
        return;
    };
    let child = match (value, segment) {
        (Value::Object(fields), PathSegment::Field(key)) => fields.get_mut(key.as_str()),
        (Value::List(items), PathSegment::Index(index)) => items.get_mut(*index),
        _ => None,
    };
    if let Some(child) = child {
        null_at(child, rest);
    }
}

/// A GraphQL object that becomes null if its named, non-null Int field fails.
///
/// The executor records field errors but otherwise keeps successfully resolved
/// siblings. Observe the actual field execution so aliases, fragments and
/// directives keep their usual behavior and the executor retains the error path.
/// Wherever it is returned, the schema declares the object nullable. Register
/// [`NullableIntPropagation`] on the schema too, so that the null holds in
/// every selection of the object's response key.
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
        if let Err(error) = &value
            && ctx.field().name() == self.name
        {
            self.failed.store(true, Ordering::Relaxed);
            if let Some(paths) = ctx.data_opt::<FailedIntPaths>()
                && let Some((_, parent)) = error.path.split_last()
            {
                paths
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(parent.to_vec());
            }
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

#[cfg(test)]
mod tests {
    use async_graphql::{
        ComplexObject, EmptyMutation, EmptySubscription, Object, PathSegment, Schema, SimpleObject,
        value,
    };

    use super::NullableIntObject;

    /// An object with a size that GraphQL's `Int` may not hold.
    #[derive(SimpleObject)]
    #[graphql(complex)]
    struct Thing {
        id: i32,
        #[graphql(skip)]
        size: u64,
    }

    #[ComplexObject]
    impl Thing {
        async fn size(&self) -> async_graphql::Result<i32> {
            crate::graphql_int(self.size, || "the size of the thing".to_owned())
        }
    }

    struct Query(u64);

    #[Object]
    impl Query {
        async fn thing(&self) -> NullableIntObject<Thing> {
            NullableIntObject(
                Thing {
                    id: 1,
                    size: self.0,
                },
                "size",
            )
        }
    }

    async fn run(size: u64, query: &str) -> async_graphql::Response {
        Schema::new(Query(size), EmptyMutation, EmptySubscription)
            .execute(query)
            .await
    }

    #[tokio::test]
    async fn the_object_is_null_however_its_failed_int_is_asked_for() {
        for (query, key) in [
            ("{ thing { id size } }", "size"),
            ("{ thing { id bytes: size } }", "bytes"),
            (
                "{ thing { id ...Size } } fragment Size on Thing { size }",
                "size",
            ),
            ("{ thing { id ... on Thing { size } } }", "size"),
        ] {
            let response = run(2_147_483_648, query).await;

            assert_eq!(response.data, value!({ "thing": null }), "{query}");
            let [error] = response.errors.as_slice() else {
                panic!("one error for {query}: {:?}", response.errors);
            };
            assert_eq!(
                error.path,
                [
                    PathSegment::Field("thing".to_owned()),
                    PathSegment::Field(key.to_owned())
                ],
                "{query}"
            );
        }
    }

    #[tokio::test]
    async fn the_object_stands_when_its_int_fits_or_is_not_asked_for() {
        for (size, query, expected) in [
            (
                1,
                "{ thing { id size } }",
                value!({ "thing": { "id": 1, "size": 1 } }),
            ),
            (
                2_147_483_648,
                "{ thing { id } }",
                value!({ "thing": { "id": 1 } }),
            ),
            (
                2_147_483_648,
                "{ thing { id size @include(if: false) } }",
                value!({ "thing": { "id": 1 } }),
            ),
            (
                2_147_483_648,
                "{ thing { __typename } }",
                value!({ "thing": { "__typename": "Thing" } }),
            ),
        ] {
            let response = run(size, query).await;

            assert!(response.errors.is_empty(), "{query}: {:?}", response.errors);
            assert_eq!(response.data, expected, "{query}");
        }
    }
}
