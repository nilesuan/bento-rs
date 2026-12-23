//! The wire types, shared by REST and GraphQL so the two APIs stay identical.

use async_graphql::{ComplexObject, SimpleObject};
use files_application::FileView;
use serde::Serialize;
use utoipa::ToSchema;
use uuid::Uuid;
use web::DateTime;

/// A file's record. Its content is at `GET /api/v1/files/{id}/content`.
#[derive(Debug, Clone, Serialize, SimpleObject, ToSchema)]
#[serde(rename_all = "camelCase")]
#[graphql(name = "File", complex)]
pub struct FileDto {
    pub id: Uuid,
    pub owner_id: Uuid,
    /// What a download is saved as.
    pub name: String,
    /// The media type, with any parameters: `text/plain; charset=utf-8`.
    pub content_type: String,
    /// The size of the content, in bytes. GraphQL reads it through the
    /// resolver below.
    #[graphql(skip)]
    pub size_bytes: u64,
    pub created_at: DateTime,
}

#[ComplexObject]
impl FileDto {
    /// The size of the content, in bytes.
    async fn size_bytes(&self) -> async_graphql::Result<i32> {
        // `FILES_MAX_BYTES` is at most the largest `Int`. A file stored under
        // a larger setting, before that limit, may hold more: a field error
        // here, as the GraphQL specification says, while REST sends it whole.
        web::graphql_int(self.size_bytes, || format!("the size of file {}", self.id))
    }
}

impl From<FileView> for FileDto {
    fn from(file: FileView) -> Self {
        Self {
            id: file.id,
            owner_id: file.owner_id,
            name: file.name,
            content_type: file.content_type,
            size_bytes: file.size_bytes,
            created_at: file.created_at.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use async_graphql::{
        EmptyMutation, EmptySubscription, Object, PathSegment, Schema, Value,
        connection::{Connection, Edge},
        value,
    };
    use kernel::Timestamp;
    use uuid::Uuid;

    use super::FileDto;

    fn file(size_bytes: u64) -> FileDto {
        FileDto {
            id: Uuid::nil(),
            owner_id: Uuid::nil(),
            name: "a.txt".to_owned(),
            content_type: "text/plain".to_owned(),
            size_bytes,
            created_at: Timestamp::now().into(),
        }
    }

    struct Query(u64);

    #[Object]
    impl Query {
        async fn file(&self) -> web::NullableIntObject<FileDto> {
            web::NullableIntObject(file(self.0), "sizeBytes")
        }

        async fn files(&self) -> web::NullableIntConnection<FileDto> {
            let mut page = Connection::new(false, false);
            page.edges.push(Edge::new(
                "1".to_owned(),
                web::NullableIntObject(file(self.0), "sizeBytes"),
            ));
            web::NullableIntConnection(page)
        }
    }

    async fn size_bytes(size_bytes: u64, query: &str) -> async_graphql::Response {
        Schema::new(Query(size_bytes), EmptyMutation, EmptySubscription)
            .execute(query)
            .await
    }

    #[tokio::test]
    async fn graphql_sends_a_size_its_int_holds() {
        let response = size_bytes(2_147_483_647, "{ file { sizeBytes } }").await;

        assert!(response.errors.is_empty(), "{:?}", response.errors);
        assert_eq!(
            response.data,
            value!({ "file": { "sizeBytes": 2_147_483_647 } })
        );
    }

    #[tokio::test]
    async fn a_stored_size_graphqls_int_cannot_hold_is_a_field_error() {
        let response = size_bytes(2_147_483_648, "{ file { id sizeBytes } }").await;

        assert_eq!(
            response.data,
            value!({ "file": null }),
            "never a number the Int cannot hold"
        );
        let [error] = response.errors.as_slice() else {
            panic!("one error: {:?}", response.errors);
        };
        assert_eq!(
            error.path,
            [
                PathSegment::Field("file".to_owned()),
                PathSegment::Field("sizeBytes".to_owned())
            ]
        );
        let extensions = error.extensions.as_ref().expect("extensions");
        assert_eq!(
            extensions.get("code"),
            Some(&value!("INTERNAL_SERVER_ERROR"))
        );
        let page = size_bytes(
            2_147_483_648,
            "{ files { edges { node { id sizeBytes } } } }",
        )
        .await;
        assert_eq!(
            page.data,
            value!({ "files": { "edges": [{ "node": null }] } })
        );
        let [error] = page.errors.as_slice() else {
            panic!("one page error: {:?}", page.errors);
        };
        assert_eq!(
            error.path,
            [
                PathSegment::Field("files".to_owned()),
                PathSegment::Field("edges".to_owned()),
                PathSegment::Index(0),
                PathSegment::Field("node".to_owned()),
                PathSegment::Field("sizeBytes".to_owned()),
            ]
        );
        let Value::Object(rest) =
            async_graphql::to_value(file(2_147_483_648)).expect("serializable")
        else {
            panic!("an object");
        };
        assert_eq!(rest.get("sizeBytes"), Some(&value!(2_147_483_648_u64)));
    }
}
