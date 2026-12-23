use std::{
    collections::HashMap,
    sync::{Arc, PoisonError, RwLock},
};

use async_trait::async_trait;
use kernel::{AppError, Change, ChangeFilter, Page, PageRequest};
use users_domain::{ChangeLog, Email, Erasure, Erasures, User, UserError, UserId, UserRepository};
use uuid::Uuid;

/// [`UserRepository`], [`ChangeLog`] and [`Erasures`] kept in memory, for
/// tests and for running the server without a database. Behaves like
/// [`PgUserRepository`](crate::PgUserRepository).
#[derive(Debug, Clone, Default)]
pub struct InMemoryUserRepository {
    /// The users, and the records of those deleted, in one lock, so that a
    /// deletion and its record are saved together.
    state: Arc<RwLock<State>>,
}

#[derive(Debug, Default)]
struct State {
    users: Vec<User>,
    changes: Vec<Change>,
    /// The erasures that have not finished, by the user's id.
    erasures: HashMap<UserId, Erasure>,
}

#[async_trait]
impl UserRepository for InMemoryUserRepository {
    async fn insert(&self, user: &User) -> Result<(), AppError> {
        let mut state = self.state.write().unwrap_or_else(PoisonError::into_inner);
        let users = &mut state.users;
        if users.iter().any(|existing| existing.id() == user.id()) {
            return Err(AppError::internal(format!(
                "a user with id {} exists",
                user.id()
            )));
        }
        if users
            .iter()
            .any(|existing| existing.email() == user.email())
        {
            return Err(UserError::EmailTaken.into());
        }
        users.push(user.clone());
        Ok(())
    }

    async fn find_by_id(&self, id: UserId) -> Result<Option<User>, AppError> {
        let state = self.state.read().unwrap_or_else(PoisonError::into_inner);
        let users = &state.users;
        Ok(users.iter().find(|user| user.id() == id).cloned())
    }

    async fn find_by_email(&self, email: &Email) -> Result<Option<User>, AppError> {
        let state = self.state.read().unwrap_or_else(PoisonError::into_inner);
        let users = &state.users;
        Ok(users.iter().find(|user| user.email() == email).cloned())
    }

    async fn list(&self, page: PageRequest) -> Result<Page<User>, AppError> {
        let state = self.state.read().unwrap_or_else(PoisonError::into_inner);
        let users = &state.users;
        // Newest first, in Postgres's order. Only the page's users are
        // copied.
        Ok(page
            .read(users.iter(), |user| crate::postgres::sort_key(user))?
            .map(User::clone))
    }

    async fn delete(&self, id: UserId, change: &Change) -> Result<bool, AppError> {
        let mut state = self.state.write().unwrap_or_else(PoisonError::into_inner);
        let Some(index) = state.users.iter().position(|user| user.id() == id) else {
            return Ok(false);
        };
        if state
            .changes
            .iter()
            .any(|existing| existing.id == change.id)
        {
            return Err(AppError::internal(format!(
                "a change with id {} exists",
                change.id
            )));
        }
        state.users.remove(index);
        state.changes.push(change.clone());
        Ok(true)
    }
}

#[async_trait]
impl ChangeLog for InMemoryUserRepository {
    async fn list(
        &self,
        filter: &ChangeFilter,
        page: PageRequest,
    ) -> Result<Page<Change>, AppError> {
        let state = self.state.read().unwrap_or_else(PoisonError::into_inner);
        let changes = state
            .changes
            .iter()
            .filter(|change| filter.matches(change))
            .cloned();
        page.read(changes, Change::sort_key)
    }
}

#[async_trait]
impl Erasures for InMemoryUserRepository {
    async fn begin_erasure(&self, id: UserId, erasure: Uuid) -> Result<Uuid, AppError> {
        let mut state = self.state.write().unwrap_or_else(PoisonError::into_inner);
        let begun = state.erasures.entry(id).or_insert(Erasure {
            id: erasure,
            first_pass_done: false,
            latest_pass: None,
        });
        Ok(begun.id)
    }

    async fn erasure(&self, id: UserId) -> Result<Option<Erasure>, AppError> {
        let state = self.state.read().unwrap_or_else(PoisonError::into_inner);
        Ok(state.erasures.get(&id).copied())
    }

    async fn set_latest_pass(
        &self,
        id: UserId,
        erasure: Uuid,
        pass: Uuid,
        first_pass_done: bool,
    ) -> Result<bool, AppError> {
        let mut state = self.state.write().unwrap_or_else(PoisonError::into_inner);
        let Some(begun) = state
            .erasures
            .get_mut(&id)
            .filter(|begun| begun.id == erasure)
        else {
            return Ok(false);
        };
        begun.first_pass_done |= first_pass_done;
        begun.latest_pass = Some(pass);
        Ok(true)
    }

    async fn end_erasure(&self, id: UserId, pass: Option<Uuid>) -> Result<bool, AppError> {
        let mut state = self.state.write().unwrap_or_else(PoisonError::into_inner);
        let ends = state.erasures.get(&id).is_some_and(|erasure| match pass {
            Some(pass) => erasure.first_pass_done && erasure.latest_pass == Some(pass),
            None => erasure.latest_pass.is_none(),
        });
        if ends {
            state.erasures.remove(&id);
        }
        Ok(ends)
    }
}
