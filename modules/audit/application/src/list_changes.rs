use std::{error::Error, fmt, sync::Arc};

use audit_domain::authorization::{ALL_CHANGES, LIST_CHANGES};
use kernel::{
    Actor, AppError, Authorizer, Change, ChangeFilter, ChangeRecords, ErrorKind, Page, PageRequest,
    TimeAndId,
};

/// The records of every module that records changes, each with its
/// module's name, which errors give.
pub type ChangeSources = Vec<(&'static str, Arc<dyn ChangeRecords>)>;

/// Who changed what, and when, in every module that records changes: one
/// list, the newest first, a page at a time, narrowed by `filter`
/// (ADR 0047). Needs `audit:ListChanges` on `urn:bento::audit:change/*`,
/// which only `AdministratorAccess` allows out of the box.
///
/// It reads the page from each module, with the same filter and cursor,
/// and merges them: every list is in the same order, by time then id, and
/// ids are version 7 UUIDs, so a cursor of the merged list is a cursor of
/// each module's.
#[derive(Clone)]
pub struct ListChanges {
    authorizer: Arc<dyn Authorizer>,
    sources: Arc<ChangeSources>,
}

impl ListChanges {
    pub fn new(authorizer: Arc<dyn Authorizer>, sources: ChangeSources) -> Self {
        Self {
            authorizer,
            sources: Arc::new(sources),
        }
    }

    pub async fn execute(
        &self,
        actor: &Actor,
        filter: &ChangeFilter,
        page: PageRequest,
    ) -> Result<Page<Change>, AppError> {
        self.authorizer
            .authorize(actor, &LIST_CHANGES.on(ALL_CHANGES))
            .await?;
        // A cursor that cannot be read, or that is of another list's order,
        // is refused before any module is read, whichever modules there are.
        // Whether a page gave it is not checked: it is only a position.
        page.position::<TimeAndId>()?;
        let mut pages = Vec::with_capacity(self.sources.len());
        for (module, source) in self.sources.iter() {
            let listed =
                source
                    .list_changes(filter, &page)
                    .await
                    .map_err(|err| match err.kind() {
                        ErrorKind::Internal => AppError::internal(Unlisted {
                            module,
                            source: err,
                        }),
                        _ => err,
                    })?;
            pages.push(listed);
        }
        Ok(page.merge(pages, Change::sort_key))
    }
}

/// A module whose records could not be listed, and why: what the log of
/// the internal error names.
#[derive(Debug)]
struct Unlisted {
    module: &'static str,
    source: AppError,
}

impl fmt::Display for Unlisted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "could not list the {} module's records of changes",
            self.module
        )
    }
}

impl Error for Unlisted {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(&self.source)
    }
}

#[cfg(test)]
mod tests {
    use chrono::{DateTime, TimeDelta, Utc};
    use kernel::{
        Action, Cursor,
        testing::{FakeAuthorizer, FakeChangeRecords},
    };
    use uuid::Uuid;

    use super::*;

    fn at(second: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(1_800_000_000, 0).expect("a time") + TimeDelta::seconds(second)
    }

    /// `actor` did `action` at `second`.
    fn change(actor: &Actor, action: &'static str, second: i64) -> Change {
        Change::new(
            actor,
            Action::new(action),
            "urn:bento::testing:thing/1",
            at(second),
        )
    }

    fn list_changes(authorizer: FakeAuthorizer, sources: ChangeSources) -> ListChanges {
        ListChanges::new(Arc::new(authorizer), sources)
    }

    fn records(changes: impl IntoIterator<Item = Change>) -> Arc<dyn ChangeRecords> {
        Arc::new(FakeChangeRecords::new(changes))
    }

    /// The actions of every change listed, a page of `limit` at a time.
    async fn walk(list: &ListChanges, filter: &ChangeFilter, limit: u32) -> Vec<String> {
        let admin = Actor::user(Uuid::now_v7());
        let mut actions = Vec::new();
        let mut request = PageRequest::first(limit).unwrap();
        loop {
            let page = list.execute(&admin, filter, request).await.unwrap();
            assert!(page.items().len() <= limit as usize);
            actions.extend(page.items().iter().map(|change| change.action.clone()));
            match page.next_cursor() {
                Some(next) => request = PageRequest::after(next.clone(), limit).unwrap(),
                None => return actions,
            }
        }
    }

    #[tokio::test]
    async fn lists_every_modules_changes_newest_first_a_page_at_a_time() {
        let admin = Actor::user(Uuid::now_v7());
        let access = records([
            change(&admin, "access:PutRole", 1),
            change(&admin, "access:AssignRole", 4),
            change(&admin, "access:RevokeRole", 5),
        ]);
        let identity = records([
            change(&admin, "identity:CreateServiceAccount", 2),
            change(&admin, "identity:CreateClientSecret", 3),
            change(&admin, "identity:DeleteServiceAccount", 6),
        ]);
        let list = list_changes(
            FakeAuthorizer::allow_all(),
            vec![("access", access), ("identity", identity)],
        );

        for limit in 1..=7 {
            assert_eq!(
                walk(&list, &ChangeFilter::default(), limit).await,
                [
                    "identity:DeleteServiceAccount",
                    "access:RevokeRole",
                    "access:AssignRole",
                    "identity:CreateClientSecret",
                    "identity:CreateServiceAccount",
                    "access:PutRole",
                ],
                "{limit} a page"
            );
        }
    }

    #[tokio::test]
    async fn narrows_every_modules_changes_by_the_filter() {
        let (ada, grace) = (Actor::user(Uuid::now_v7()), Actor::user(Uuid::now_v7()));
        let list = list_changes(
            FakeAuthorizer::allow_all(),
            vec![
                (
                    "access",
                    records([
                        change(&ada, "access:PutRole", 1),
                        change(&grace, "access:PutGroup", 2),
                    ]),
                ),
                (
                    "identity",
                    records([
                        change(&grace, "identity:CreateServiceAccount", 3),
                        change(&ada, "identity:CreateClientSecret", 4),
                    ]),
                ),
            ],
        );
        let by_ada = ChangeFilter {
            actor: ada.user_id(),
            ..ChangeFilter::default()
        };

        assert_eq!(
            walk(&list, &by_ada, 1).await,
            ["identity:CreateClientSecret", "access:PutRole"]
        );
    }

    #[tokio::test]
    async fn only_whoever_may_list_every_modules_changes_does() {
        let authorizer = Arc::new(FakeAuthorizer::deny_all());
        let list = ListChanges::new(
            authorizer.clone(),
            vec![(
                "access",
                records([change(&Actor::system(), "access:PutRole", 1)]),
            )],
        );

        let err = list
            .execute(
                &Actor::user(Uuid::now_v7()),
                &ChangeFilter::default(),
                PageRequest::default(),
            )
            .await
            .unwrap_err();

        assert_eq!(err.kind(), ErrorKind::Forbidden);
        assert_eq!(authorizer.asked(), [LIST_CHANGES.on(ALL_CHANGES)]);
    }

    #[tokio::test]
    async fn a_module_that_cannot_list_fails_the_list_and_is_named() {
        let list = list_changes(
            FakeAuthorizer::allow_all(),
            vec![
                ("access", records([])),
                ("identity", Arc::new(FakeChangeRecords::down())),
            ],
        );

        let err = list
            .execute(
                &Actor::user(Uuid::now_v7()),
                &ChangeFilter::default(),
                PageRequest::default(),
            )
            .await
            .unwrap_err();

        assert_eq!(err.kind(), ErrorKind::Internal);
        let source = err.source().expect("the internal error's source");
        assert_eq!(
            source.to_string(),
            "could not list the identity module's records of changes"
        );
    }

    #[tokio::test]
    async fn a_cursor_that_no_page_gave_is_refused_even_with_no_module() {
        let list = list_changes(FakeAuthorizer::allow_all(), Vec::new());
        let cursor = Cursor::encode(0xff, b"not a time and an id");

        let err = list
            .execute(
                &Actor::user(Uuid::now_v7()),
                &ChangeFilter::default(),
                PageRequest::after(cursor, 10).unwrap(),
            )
            .await
            .unwrap_err();

        assert_eq!(err.code(), "page.invalid_cursor");
    }
}
