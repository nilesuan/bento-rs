use std::sync::Arc;

use files_domain::{
    FileRepository, OwnerId,
    authorization::{ALL_FILES, GET_FILE, LIST_FILES, OWNER_ID, on_listed_file},
};
use kernel::{AccessRequest, Actor, AppError, Authorizer, Page, PageRequest};
use uuid::Uuid;

use crate::FileView;

/// Lists an owner's files, a page at a time, newest first: the signed-in
/// user's own when no owner is given. Needs `files:ListFiles` on
/// `urn:bento::files:file/*`, with the owner as `files:OwnerId`. Then,
/// since the page shows each file's record, as reading it does, it asks
/// `files:ListFiles` and `files:GetFile` on the same for each file on the
/// page, with the file's facts, and refuses the whole page if one is
/// refused: a policy that hides a file from a read hides it here too
/// (ADR 0071).
#[derive(Clone)]
pub struct ListFiles {
    authorizer: Arc<dyn Authorizer>,
    files: Arc<dyn FileRepository>,
}

impl ListFiles {
    pub fn new(authorizer: Arc<dyn Authorizer>, files: Arc<dyn FileRepository>) -> Self {
        Self { authorizer, files }
    }

    pub async fn execute(
        &self,
        actor: &Actor,
        owner_id: Option<Uuid>,
        page: PageRequest,
    ) -> Result<Page<FileView>, AppError> {
        let owner_id = owner_id.or(actor.user_id());
        let mut request = LIST_FILES.on(ALL_FILES);
        if let Some(id) = owner_id {
            request = request.with(OWNER_ID, id);
        }
        let permissions = self.authorizer.authorize_first(actor, &request).await?;
        let owner_id = match owner_id {
            Some(id) => id,
            None => actor.require_user()?,
        };
        let files = self
            .files
            .list_by_owner(OwnerId::from_uuid(owner_id), page)
            .await?;
        let each: Vec<AccessRequest> = files
            .items()
            .iter()
            .flat_map(|file| [LIST_FILES, GET_FILE].map(|action| on_listed_file(action, file)))
            .collect();
        permissions.authorize_each(&each).await?;
        Ok(files.map(|file| FileView::from(&file)))
    }
}

#[cfg(test)]
mod tests {
    use files_domain::{ContentType, File, FileName, authorization::CONTENT_TYPE};
    use files_infrastructure::{InMemoryBlobStore, InMemoryFileRepository};
    use kernel::{
        TimeDelta,
        testing::{FakeAuthorizer, unreadable_page},
    };

    use super::*;
    use crate::testing::{clock, stored_file, user};

    #[tokio::test]
    async fn lists_the_callers_own_files_by_default() {
        let files = Arc::new(InMemoryFileRepository::default());
        let blobs = InMemoryBlobStore::default();
        let ada = Uuid::now_v7();
        let hers = stored_file(&files, &blobs, ada).await;
        stored_file(&files, &blobs, Uuid::now_v7()).await;
        let authorizer = Arc::new(FakeAuthorizer::allow_all());

        let listed = ListFiles::new(authorizer.clone(), files)
            .execute(&user(ada), None, PageRequest::default())
            .await
            .unwrap();

        assert_eq!(listed.items().len(), 1);
        assert_eq!(listed.items()[0].owner_id, ada);
        assert_eq!(
            authorizer.asked(),
            [
                LIST_FILES.on(ALL_FILES).with(OWNER_ID, ada),
                on_listed_file(LIST_FILES, &hers),
                on_listed_file(GET_FILE, &hers),
            ],
            "the list, then each file on the page with its facts"
        );
        assert_eq!(authorizer.reads(), 1, "of the caller's policies");
    }

    #[tokio::test]
    async fn a_file_the_caller_may_not_read_refuses_every_page_that_holds_it() {
        let files = Arc::new(InMemoryFileRepository::default());
        let ada = Uuid::now_v7();
        stored_file(&files, &InMemoryBlobStore::default(), ada).await;
        let page = File::upload(
            OwnerId::from_uuid(ada),
            FileName::parse("page.html").unwrap(),
            ContentType::parse("text/html").unwrap(),
            9,
            clock().0 - TimeDelta::minutes(1),
        );
        files.insert(&page).await.unwrap();
        let list = ListFiles::new(
            Arc::new(FakeAuthorizer::allowing(|_, request| {
                request.action() != GET_FILE
                    || request.values(CONTENT_TYPE) != Some(&["text/html".to_owned()][..])
            })),
            files,
        );
        let support = user(Uuid::now_v7());

        let newest = list
            .execute(
                &support,
                Some(ada),
                PageRequest::new(Some("1"), None, None).unwrap(),
            )
            .await
            .unwrap();
        let err = list
            .execute(&support, Some(ada), PageRequest::default())
            .await
            .unwrap_err();

        assert_eq!(newest.items().len(), 1, "a page without it is listed");
        assert_eq!(err.code(), "authorization.denied");
        assert!(
            !err.message().contains(&page.id().to_string()),
            "it names no file: {}",
            err.message()
        );
    }

    #[tokio::test]
    async fn another_owners_files_need_a_policy_before_a_page_is_read() {
        let files = Arc::new(InMemoryFileRepository::default());
        let bob = Uuid::now_v7();
        stored_file(&files, &InMemoryBlobStore::default(), bob).await;
        let list = ListFiles::new(
            Arc::new(FakeAuthorizer::allowing(move |actor, _| {
                actor.user_id() == Some(bob)
            })),
            files,
        );

        let err = list
            .execute(&user(Uuid::now_v7()), Some(bob), unreadable_page())
            .await
            .unwrap_err();
        let anonymous = list
            .execute(&Actor::anonymous(), None, unreadable_page())
            .await
            .unwrap_err();

        assert_eq!(err.code(), "authorization.denied");
        assert_eq!(anonymous.code(), "authentication.required");
    }
}
