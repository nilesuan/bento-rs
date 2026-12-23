use std::{
    collections::HashMap,
    fmt,
    sync::{Arc, PoisonError, RwLock},
};

use async_trait::async_trait;
use kernel::{
    AppError, Change, ChangeFilter, Clock, Page, PageRequest, SystemClock, TimeDelta, Timestamp,
};
use users_domain::{ChangeLog, Email, Erasure, Erasures, User, UserError, UserId, UserRepository};
use uuid::Uuid;

/// [`UserRepository`], [`ChangeLog`] and [`Erasures`] kept in memory, for
/// tests and for running the server without a database. Behaves like
/// [`PgUserRepository`](crate::PgUserRepository), with its own clock in the
/// place of the database's: the real one, unless
/// [`with_clock`](Self::with_clock) gives another.
#[derive(Clone)]
pub struct InMemoryUserRepository {
    /// The users, and the records of those deleted, in one lock, so that a
    /// deletion and its record are saved together.
    state: Arc<RwLock<State>>,
    /// When an erasure ends, and how long ago, as the database's clock
    /// tells it in Postgres.
    clock: Arc<dyn Clock>,
}

impl InMemoryUserRepository {
    /// An empty store whose erasures end, and are measured, by `clock`.
    pub fn with_clock(clock: Arc<dyn Clock>) -> Self {
        Self {
            state: Arc::default(),
            clock,
        }
    }
}

impl Default for InMemoryUserRepository {
    fn default() -> Self {
        Self::with_clock(Arc::new(SystemClock))
    }
}

impl fmt::Debug for InMemoryUserRepository {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InMemoryUserRepository")
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Default)]
struct State {
    users: Vec<User>,
    changes: Vec<Change>,
    /// The erasures, by the user's id, with when each ended, if it has.
    erasures: HashMap<UserId, (Erasure, Option<Timestamp>)>,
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
        let begun = Erasure {
            id: erasure,
            first_pass_done: false,
            latest_pass: None,
            ended: false,
        };
        let (kept, ended_at) = state.erasures.entry(id).or_insert((begun, None));
        if kept.ended {
            // One that has ended gives way to the new one.
            (*kept, *ended_at) = (begun, None);
        }
        Ok(kept.id)
    }

    async fn erasure(&self, id: UserId) -> Result<Option<Erasure>, AppError> {
        let state = self.state.read().unwrap_or_else(PoisonError::into_inner);
        Ok(state.erasures.get(&id).map(|(erasure, _)| *erasure))
    }

    async fn set_latest_pass(
        &self,
        id: UserId,
        erasure: Uuid,
        pass: Uuid,
        first_pass_done: bool,
    ) -> Result<bool, AppError> {
        let mut state = self.state.write().unwrap_or_else(PoisonError::into_inner);
        let Some((begun, _)) = state
            .erasures
            .get_mut(&id)
            .filter(|(begun, _)| begun.id == erasure && !begun.ended)
        else {
            return Ok(false);
        };
        begun.first_pass_done |= first_pass_done;
        begun.latest_pass = Some(pass);
        Ok(true)
    }

    async fn end_erasure(&self, id: UserId, pass: Option<Uuid>) -> Result<bool, AppError> {
        let mut state = self.state.write().unwrap_or_else(PoisonError::into_inner);
        let Some((erasure, ended_at)) = state.erasures.get_mut(&id).filter(|(erasure, _)| {
            !erasure.ended
                && match pass {
                    Some(pass) => erasure.first_pass_done && erasure.latest_pass == Some(pass),
                    None => erasure.latest_pass.is_none(),
                }
        }) else {
            return Ok(false);
        };
        erasure.ended = true;
        *ended_at = Some(self.clock.now());
        Ok(true)
    }

    async fn holds(&self, id: UserId, window: TimeDelta) -> Result<bool, AppError> {
        let now = self.clock.now();
        let state = self.state.read().unwrap_or_else(PoisonError::into_inner);
        Ok(state.erasures.get(&id).is_some_and(|(_, ended_at)| {
            ended_at.is_none_or(|at| !ended_long_enough(at, now, window))
        }))
    }

    async fn forget_ended(&self, window: TimeDelta, limit: u32) -> Result<u64, AppError> {
        let now = self.clock.now();
        let mut state = self.state.write().unwrap_or_else(PoisonError::into_inner);
        let past: Vec<UserId> = state
            .erasures
            .iter()
            .filter(|(_, (_, ended_at))| {
                ended_at.is_some_and(|at| ended_long_enough(at, now, window))
            })
            .map(|(id, _)| *id)
            .take(usize::try_from(limit).unwrap_or(usize::MAX))
            .collect();
        for id in &past {
            state.erasures.remove(id);
        }
        Ok(u64::try_from(past.len()).unwrap_or(u64::MAX))
    }
}

/// Whether an erasure that ended `at` did so `window` ago or more, `now`:
/// to the microsecond, as Postgres keeps and compares times.
fn ended_long_enough(at: Timestamp, now: Timestamp, window: TimeDelta) -> bool {
    now.trunc_subsecs(6)
        .signed_duration_since(at.trunc_subsecs(6))
        >= window
}
