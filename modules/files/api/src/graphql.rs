use async_graphql::{Context, Object, Result};
use files_application::FilesUseCases;
use kernel::ErrorKind;
use uuid::Uuid;
use web::{
    NullableIntConnection, NullableIntObject, connection, graphql_actor, graphql_error,
    graphql_page,
};

use crate::dto::FileDto;

/// The files fields of the GraphQL `Query` root. Contents are downloaded
/// over REST: `GET /api/v1/files/{id}/content`.
pub struct FilesQuery {
    use_cases: FilesUseCases,
}

impl FilesQuery {
    pub fn new(use_cases: FilesUseCases) -> Self {
        Self { use_cases }
    }
}

#[Object]
impl FilesQuery {
    /// One file's record: one of yours, or any that a policy lets you read
    /// (`files:GetFile`). Null if there is no such file you may read. Its
    /// content is at `GET /api/v1/files/{id}/content`.
    async fn file(
        &self,
        ctx: &Context<'_>,
        id: Uuid,
    ) -> Result<Option<NullableIntObject<FileDto>>> {
        match self
            .use_cases
            .get_file
            .execute(graphql_actor(ctx), id)
            .await
        {
            Ok(file) => Ok(Some(NullableIntObject(file.into(), "sizeBytes"))),
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
            Err(err) => Err(graphql_error(err)),
        }
    }

    /// An owner's files, newest first, a page at a time: yours when
    /// `ownerId` is left out. Someone else's files need a policy that
    /// allows `files:ListFiles` for them. A page also needs
    /// `files:ListFiles` and `files:GetFile` for each file on it, with the
    /// file's facts: a page that holds a file the caller may not read is
    /// refused whole, with `FORBIDDEN`. Pages hold the `first` files (20,
    /// at most 100), older than the file `after` names, or the `last` ones,
    /// newer than the file `before` names.
    async fn files(
        &self,
        ctx: &Context<'_>,
        owner_id: Option<Uuid>,
        first: Option<i32>,
        after: Option<String>,
        last: Option<i32>,
        before: Option<String>,
    ) -> Result<NullableIntConnection<FileDto>> {
        let page = graphql_page(first, after, last, before)?;
        let files = self
            .use_cases
            .list_files
            .execute(graphql_actor(ctx), owner_id, page)
            .await
            .map_err(graphql_error)?;
        Ok(NullableIntConnection(connection(
            files.map(|file| NullableIntObject(file.into(), "sizeBytes")),
        )))
    }
}

/// The files fields of the GraphQL `Mutation` root. Uploads are REST only:
/// `POST /api/v1/files`.
pub struct FilesMutation {
    use_cases: FilesUseCases,
}

impl FilesMutation {
    pub fn new(use_cases: FilesUseCases) -> Self {
        Self { use_cases }
    }
}

#[Object]
impl FilesMutation {
    /// Deletes one of your files, or any that a policy lets you delete
    /// (`files:DeleteFile`): its record and its content. Returns true.
    async fn delete_file(&self, ctx: &Context<'_>, id: Uuid) -> Result<bool> {
        self.use_cases
            .delete_file
            .execute(graphql_actor(ctx), id)
            .await
            .map_err(graphql_error)?;
        Ok(true)
    }
}
