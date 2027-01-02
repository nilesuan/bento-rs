//! Test doubles for the kernel's ports. Enabled by the `testing` feature,
//! which crates turn on in their `[dev-dependencies]` only:
//!
//! ```toml
//! [dev-dependencies]
//! kernel = { workspace = true, features = ["testing"] }
//! ```

mod webhooks;

use std::{
    cell::RefCell,
    collections::BTreeMap,
    error::Error as StdError,
    fmt,
    sync::{
        Mutex, Once, PoisonError,
        atomic::{AtomicUsize, Ordering},
    },
};

use async_trait::async_trait;

use uuid::Uuid;

pub use webhooks::webhook_headers;

use crate::{
    AccessRequest, Actor, AppError, Authorizer, Change, ChangeFilter, ChangeRecords, Cursor,
    Decider, Decision, ErasedUser, Feature, FeatureFlags, Jobs, NewJob, Page, PageRequest,
    UserEraser,
};

type Rule = Box<dyn Fn(&Actor, &AccessRequest) -> bool + Send + Sync>;

/// An [`Authorizer`] for use-case tests: it allows what its rule allows (and
/// the system everything), and records every request it is asked about.
///
/// Use-case tests check that the use case asks the right question and acts
/// on each answer. What the real policies allow is tested in the access
/// module and end to end.
pub struct FakeAuthorizer {
    rule: Rule,
    asked: Mutex<Vec<AccessRequest>>,
    reads: AtomicUsize,
}

impl FakeAuthorizer {
    /// Allows whatever `rule` returns true for.
    pub fn allowing(rule: impl Fn(&Actor, &AccessRequest) -> bool + Send + Sync + 'static) -> Self {
        Self {
            rule: Box::new(rule),
            asked: Mutex::default(),
            reads: AtomicUsize::default(),
        }
    }

    pub fn allow_all() -> Self {
        Self::allowing(|_, _| true)
    }

    pub fn deny_all() -> Self {
        Self::allowing(|_, _| false)
    }

    /// Every request asked about so far, oldest first.
    pub fn asked(&self) -> Vec<AccessRequest> {
        self.asked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// How often the access module's authorizer would have read a caller's
    /// policies for that: once each time that it was asked, about however
    /// many requests, and not for what [`Permissions`] were asked, which hold
    /// what was read for the first. A list reads them once (ADR 0234). The
    /// system has none to read.
    ///
    /// [`Permissions`]: crate::Permissions
    pub fn reads(&self) -> usize {
        self.reads.load(Ordering::SeqCst)
    }

    fn read(&self, actor: &Actor) {
        if !actor.is_system() {
            self.reads.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn answer(&self, actor: &Actor, request: &AccessRequest) -> Decision {
        self.asked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(request.clone());
        if actor.is_system() || (self.rule)(actor, request) {
            Decision::Allow
        } else {
            Decision::ImplicitDeny
        }
    }

    fn first<'a>(
        &self,
        actor: &Actor,
        requests: &'a [AccessRequest],
    ) -> Option<(&'a AccessRequest, Decision)> {
        requests
            .iter()
            .map(|request| (request, self.answer(actor, request)))
            .find(|(_, decision)| !decision.is_allowed())
    }
}

#[async_trait]
impl Authorizer for FakeAuthorizer {
    async fn decide(&self, actor: &Actor, request: &AccessRequest) -> Result<Decision, AppError> {
        self.read(actor);
        Ok(self.answer(actor, request))
    }

    async fn first_denied<'a>(
        &self,
        actor: &Actor,
        requests: &'a [AccessRequest],
    ) -> Result<Option<(&'a AccessRequest, Decision)>, AppError> {
        if !requests.is_empty() {
            self.read(actor);
        }
        Ok(self.first(actor, requests))
    }

    async fn decider_for<'a>(
        &'a self,
        actor: &'a Actor,
    ) -> Result<Box<dyn Decider + 'a>, AppError> {
        self.read(actor);
        Ok(Box::new(FakeDecider {
            authorizer: self,
            actor,
        }))
    }
}

/// A [`FakeAuthorizer`] that has read what it decides one caller's requests
/// from.
struct FakeDecider<'a> {
    authorizer: &'a FakeAuthorizer,
    actor: &'a Actor,
}

#[async_trait]
impl Decider for FakeDecider<'_> {
    async fn first_denied<'a>(
        &self,
        requests: &'a [AccessRequest],
    ) -> Result<Option<(&'a AccessRequest, Decision)>, AppError> {
        Ok(self.authorizer.first(self.actor, requests))
    }
}

/// [`FeatureFlags`] for use-case tests: every feature is off, as it is until
/// someone turns it on, except those given to [`FakeFeatures::on`], which
/// are on for everyone, or to [`FakeFeatures::on_for`], for one user. With
/// [`FakeFeatures::unreadable`], nobody can tell.
///
/// Test a use case behind a feature both ways: what callers get while it is
/// off, and what it does when it is on. Who a rollout includes is tested in
/// the features module.
#[derive(Debug, Default)]
pub struct FakeFeatures {
    on: Vec<Feature>,
    /// The only user whom they are on for, if they are not for everyone.
    user: Option<Uuid>,
    unreadable: bool,
}

impl FakeFeatures {
    /// Every feature off.
    pub fn off() -> Self {
        Self::default()
    }

    /// `features` on for everyone; every other one off.
    pub fn on(features: &[Feature]) -> Self {
        Self {
            on: features.to_vec(),
            ..Self::default()
        }
    }

    /// `features` on for `user` alone; every other one off.
    pub fn on_for(user: Uuid, features: &[Feature]) -> Self {
        Self {
            on: features.to_vec(),
            user: Some(user),
            ..Self::default()
        }
    }

    /// Whether a feature is on cannot be read, as when the database does not
    /// answer: a request takes each for off, and [`FeatureFlags::check`]
    /// fails.
    pub fn unreadable() -> Self {
        Self {
            unreadable: true,
            ..Self::default()
        }
    }
}

#[async_trait]
impl FeatureFlags for FakeFeatures {
    async fn is_on(&self, actor: &Actor, feature: Feature) -> bool {
        self.on.contains(&feature) && self.user.is_none_or(|user| actor.is(user))
    }

    async fn is_on_for_anyone(&self, feature: Feature) -> bool {
        self.on.contains(&feature)
    }

    async fn check(&self, actor: &Actor, feature: Feature) -> Result<bool, AppError> {
        if self.unreadable {
            return Err(AppError::internal("whether it is on cannot be read"));
        }
        Ok(self.is_on(actor, feature).await)
    }
}

/// A [`Jobs`] for use-case tests: it keeps the jobs it is given, and runs
/// none. Check what a use case queues with [`enqueued`](Self::enqueued),
/// and test each job's handler on its own. What the worker does with a job
/// is tested in the jobs module and end to end.
///
/// Since every job it keeps waits for good, a job [unique by a
/// key](NewJob::unique_by) holds its key for good: another of its kind with
/// that key is not kept, and gets the id of the first, as from the jobs
/// module while the first waits.
#[derive(Debug, Default)]
pub struct FakeJobs {
    /// Each job kept, with the id it was given.
    enqueued: Mutex<Vec<(NewJob, Uuid)>>,
    down: bool,
}

impl FakeJobs {
    /// Takes every job.
    pub fn new() -> Self {
        Self::default()
    }

    /// Fails to queue anything, as a queue that does not answer would.
    pub fn down() -> Self {
        Self {
            down: true,
            ..Self::default()
        }
    }

    /// Every job queued so far, oldest first.
    pub fn enqueued(&self) -> Vec<NewJob> {
        self.enqueued
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|(job, _)| job.clone())
            .collect()
    }

    /// Keeps `job`, unless this is down or holds one with its key.
    fn keep(&self, job: NewJob) -> Result<Uuid, AppError> {
        if self.down {
            return Err(AppError::internal("the queue does not answer"));
        }
        let mut enqueued = self.enqueued.lock().unwrap_or_else(PoisonError::into_inner);
        let holder = job.unique_key().and_then(|key| {
            enqueued.iter().find(|(kept, _)| {
                kept.kind().name() == job.kind().name() && kept.unique_key() == Some(key)
            })
        });
        if let Some((_, id)) = holder {
            return Ok(*id);
        }
        let id = Uuid::now_v7();
        enqueued.push((job, id));
        Ok(id)
    }
}

#[async_trait]
impl Jobs for FakeJobs {
    async fn enqueue(&self, job: NewJob) -> Result<Uuid, AppError> {
        self.keep(job)
    }

    /// The job is kept, or `failed` called, before this returns.
    fn enqueue_without_waiting(&self, job: NewJob, failed: Box<dyn FnOnce(AppError) + Send>) {
        if let Err(err) = self.keep(job) {
            failed(err);
        }
    }
}

/// A [`UserEraser`] for use-case tests: it records each user it is asked
/// to erase, and erases nothing. What each module's eraser erases is tested
/// in that module.
#[derive(Debug, Default)]
pub struct FakeUserEraser {
    erased: Mutex<Vec<ErasedUser>>,
    down: bool,
}

impl FakeUserEraser {
    /// Succeeds every time.
    pub fn new() -> Self {
        Self::default()
    }

    /// Fails every time, as a module whose store does not answer would. It
    /// still records each user it was asked to erase.
    pub fn down() -> Self {
        Self {
            down: true,
            ..Self::default()
        }
    }

    /// Every user it was asked to erase so far, oldest first, repeats
    /// included.
    pub fn erased(&self) -> Vec<ErasedUser> {
        self.erased
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

#[async_trait]
impl UserEraser for FakeUserEraser {
    async fn erase_user(&self, user: &ErasedUser) -> Result<(), AppError> {
        self.erased
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(user.clone());
        if self.down {
            return Err(AppError::internal("the store does not answer"));
        }
        Ok(())
    }
}

/// [`ChangeRecords`] for use-case tests: a module's records, held in
/// memory and listed as the module lists its own, the newest first. What
/// each module lists is tested in that module.
#[derive(Debug, Default)]
pub struct FakeChangeRecords {
    changes: Vec<Change>,
    down: bool,
    own_list: Option<AccessRequest>,
}

impl FakeChangeRecords {
    /// Holds `changes`.
    pub fn new(changes: impl IntoIterator<Item = Change>) -> Self {
        Self {
            changes: changes.into_iter().collect(),
            ..Self::default()
        }
    }

    /// Fails every time, as a module whose store does not answer would.
    pub fn down() -> Self {
        Self {
            down: true,
            ..Self::default()
        }
    }

    /// As a module whose own list asks for `request`.
    pub fn with_own_list(mut self, request: AccessRequest) -> Self {
        self.own_list = Some(request);
        self
    }
}

#[async_trait]
impl ChangeRecords for FakeChangeRecords {
    async fn list_changes(
        &self,
        filter: &ChangeFilter,
        page: &PageRequest,
    ) -> Result<Page<Change>, AppError> {
        if self.down {
            return Err(AppError::internal("the store does not answer"));
        }
        page.read(
            self.changes
                .iter()
                .filter(|change| filter.matches(change))
                .cloned(),
            Change::sort_key,
        )
    }

    fn own_list(&self) -> Option<AccessRequest> {
        self.own_list.clone()
    }
}

/// A request for a page after a cursor that no page gave, so that reading the
/// page fails, with `page.invalid_cursor`. A list refuses a caller who may not
/// list before it reads any page: asked for this one, it still answers them
/// `authorization.denied`.
pub fn unreadable_page() -> PageRequest {
    let cursor = Cursor::encode(u8::MAX, b"no page gave it");
    PageRequest::after(cursor, 1).expect("a page has at least one item")
}

/// Catches the `change recorded` events that [`Change::trace`](crate::Change::trace)
/// emits on this thread while it is held, for tests that check what a use
/// case logged. A `#[tokio::test]` runs on one thread, so it catches what
/// the use cases it awaits log, and nothing from the tests beside it.
///
/// The first one, or the first [`TracedErrors`], makes itself the test
/// binary's global subscriber. `tracing` asks whether anyone listens at a
/// call site once, and keeps the answer for every thread, asking the
/// subscriber of the thread that reaches it first: a subscriber set on one
/// thread only would lose the event whenever another test got there first.
pub struct TracedChanges(());

thread_local! {
    /// The actions caught on this thread, while a [`TracedChanges`] is held.
    static CAUGHT: RefCell<Option<Vec<String>>> = const { RefCell::new(None) };
    /// The `ERROR` events caught on this thread, while a [`TracedErrors`]
    /// is held.
    static ERRORS: RefCell<Option<Vec<ErrorEvent>>> = const { RefCell::new(None) };
}

impl TracedChanges {
    /// Starts catching them on this thread.
    ///
    /// # Panics
    ///
    /// If something else in the test binary set a global subscriber.
    #[must_use]
    pub fn start() -> Self {
        subscribe();
        CAUGHT.with_borrow_mut(|caught| *caught = Some(Vec::new()));
        Self(())
    }

    /// The action of each one caught so far, oldest first.
    pub fn actions(&self) -> Vec<String> {
        CAUGHT.with_borrow(|caught| caught.clone().unwrap_or_default())
    }
}

impl Drop for TracedChanges {
    fn drop(&mut self) {
        CAUGHT.with_borrow_mut(|caught| *caught = None);
    }
}

/// Catches the `ERROR` events logged on this thread while it is held, for
/// tests that check how a failure is logged. An error tracker such as
/// Sentry makes an issue's exception, with the errors that caused it, only
/// of a field recorded as an error value,
/// `error = &err as &dyn std::error::Error`: [`ErrorEvent::errors`] holds
/// those fields, and [`ErrorEvent::fields`] the others. A
/// `#[tokio::test]` runs on one thread, so it catches what the code it
/// awaits logs, and nothing from the tests beside it.
///
/// It shares the test binary's global subscriber with [`TracedChanges`].
/// A subscriber that a test sets for its own thread, with
/// `tracing::subscriber::set_default`, takes that thread's events instead.
pub struct TracedErrors(());

impl TracedErrors {
    /// Starts catching them on this thread.
    ///
    /// # Panics
    ///
    /// If something else in the test binary set a global subscriber.
    #[must_use]
    pub fn start() -> Self {
        subscribe();
        ERRORS.with_borrow_mut(|caught| *caught = Some(Vec::new()));
        Self(())
    }

    /// Each one caught so far, oldest first.
    pub fn events(&self) -> Vec<ErrorEvent> {
        ERRORS.with_borrow(|caught| caught.clone().unwrap_or_default())
    }
}

impl Drop for TracedErrors {
    fn drop(&mut self) {
        ERRORS.with_borrow_mut(|caught| *caught = None);
    }
}

/// An `ERROR` event that a [`TracedErrors`] caught.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ErrorEvent {
    /// What it says.
    pub message: String,
    /// Each field recorded as an error value, by name: the error's message,
    /// then that of each error that caused it, in turn.
    pub errors: BTreeMap<String, Vec<String>>,
    /// Each other field, by name: a string as it is, any other value as its
    /// `Debug` writes it.
    pub fields: BTreeMap<String, String>,
}

/// Makes [`CaughtEvents`] the test binary's global subscriber, the first
/// time.
fn subscribe() {
    static SUBSCRIBED: Once = Once::new();
    SUBSCRIBED.call_once(|| {
        tracing::subscriber::set_global_default(CaughtEvents).expect(
            "no other global subscriber in a test binary that uses TracedChanges or TracedErrors",
        );
        // A call site reached while it was being set asked no one.
        tracing::callsite::rebuild_interest_cache();
    });
}

/// Where [`Change::trace`](crate::Change::trace) emits its event.
const AUDIT: &str = "kernel::audit";

/// Listens to `kernel::audit` and to every `ERROR` event. On a thread that
/// holds a [`TracedChanges`], it keeps the action of each `change recorded`
/// event; on one that holds a [`TracedErrors`], each `ERROR` event.
struct CaughtEvents;

impl tracing::Subscriber for CaughtEvents {
    fn register_callsite(
        &self,
        metadata: &'static tracing::Metadata<'static>,
    ) -> tracing::subscriber::Interest {
        if self.enabled(metadata) {
            tracing::subscriber::Interest::always()
        } else {
            tracing::subscriber::Interest::never()
        }
    }

    fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
        metadata.target() == AUDIT
            || (metadata.is_event() && *metadata.level() == tracing::Level::ERROR)
    }

    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }

    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}

    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}

    fn event(&self, event: &tracing::Event<'_>) {
        let metadata = event.metadata();
        if metadata.target() == AUDIT {
            let mut fields = ChangeFields::default();
            event.record(&mut fields);
            if let (Some("change recorded"), Some(action)) =
                (fields.message.as_deref(), fields.action)
            {
                CAUGHT.with_borrow_mut(|caught| {
                    if let Some(caught) = caught {
                        caught.push(action);
                    }
                });
            }
        }
        if *metadata.level() == tracing::Level::ERROR && ERRORS.with_borrow(Option::is_some) {
            let mut fields = ErrorFields::default();
            event.record(&mut fields);
            ERRORS.with_borrow_mut(|caught| {
                if let Some(caught) = caught {
                    caught.push(fields.0);
                }
            });
        }
    }

    fn enter(&self, _: &tracing::span::Id) {}

    fn exit(&self, _: &tracing::span::Id) {}
}

#[derive(Default)]
struct ChangeFields {
    message: Option<String>,
    action: Option<String>,
}

impl tracing::field::Visit for ChangeFields {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn fmt::Debug) {
        match field.name() {
            "message" => self.message = Some(format!("{value:?}")),
            "action" => self.action = Some(format!("{value:?}")),
            _ => {}
        }
    }
}

#[derive(Default)]
struct ErrorFields(ErrorEvent);

impl ErrorFields {
    fn insert(&mut self, field: &tracing::field::Field, value: String) {
        if field.name() == "message" {
            self.0.message = value;
        } else {
            self.0.fields.insert(field.name().to_owned(), value);
        }
    }
}

impl tracing::field::Visit for ErrorFields {
    fn record_error(&mut self, field: &tracing::field::Field, value: &(dyn StdError + 'static)) {
        let mut chain = vec![value.to_string()];
        let mut cause = value.source();
        while let Some(error) = cause {
            chain.push(error.to_string());
            cause = error.source();
        }
        self.0.errors.insert(field.name().to_owned(), chain);
    }

    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
        self.insert(field, value.to_owned());
    }

    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn fmt::Debug) {
        self.insert(field, format!("{value:?}"));
    }
}

/// Runs a port's contract against each of its adapters, so that one can
/// replace another. Each check is an `async fn` that takes the port
/// (`users: &dyn UserRepository`) and panics when the adapter breaks the
/// contract. Each adapter becomes a module with one test per check, built
/// with the attributes and the constructor given:
///
/// ```ignore
/// kernel::contract_tests! {
///     checks: [stores_and_finds_users, lists_users_newest_first];
///
///     #[tokio::test]
///     in_memory() => InMemoryUserRepository::default();
///
///     #[sqlx::test(migrator = "users_infrastructure::MIGRATOR")]
///     #[ignore = "needs DATABASE_URL; run with --include-ignored"]
///     postgres(pool: PgPool) => PgUserRepository::new(pool);
/// }
/// ```
///
/// That makes four tests: `in_memory::stores_and_finds_users`,
/// `postgres::stores_and_finds_users`, and so on. A check added to the
/// list runs against every adapter. A constructor may `.await`, and the
/// temporaries it makes live until the check returns, so a guard such as
/// `tempfile::tempdir()` can be created inline.
///
/// xtask parses each call to find the tests it ignores, and why, which is
/// how a pull request selects them (`ContractTests`, in
/// `xtask/src/integrations.rs`): change that parser with this grammar.
#[macro_export]
macro_rules! contract_tests {
    (
        checks: $checks:tt;
        $(
            $(#[$attr:meta])+
            $adapter:ident($($arg:ident: $ty:ty),* $(,)?) => $make:expr;
        )+
    ) => {
        $(
            mod $adapter {
                // The checks and what the constructors name live in the
                // module that uses the macro; a constructor may use none of it.
                #[allow(unused_imports)]
                use super::*;

                $crate::contract_tests!(@checks $checks [$(#[$attr])+] [$($arg: $ty),*] [$make]);
            }
        )+
    };
    (@checks [$($check:ident),+ $(,)?] $attrs:tt $args:tt $make:tt) => {
        $( $crate::contract_tests!(@check $check $attrs $args $make); )+
    };
    (@check $check:ident [$(#[$attr:meta])+] [$($arg:ident: $ty:ty),*] [$make:expr]) => {
        $(#[$attr])+
        async fn $check($($arg: $ty),*) {
            // One statement, so the temporaries of `$make` outlive the check.
            super::$check(&$make).await;
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Action, JobKind};

    const SWEEP: JobKind = JobKind::new("reports:Sweep");
    const BUILD: JobKind = JobKind::new("reports:Build");

    /// A job of `kind` unique by `key`.
    fn unique(kind: JobKind, key: &str) -> NewJob {
        NewJob::new(kind, &key).unwrap().unique_by(key)
    }

    #[tokio::test]
    async fn the_fake_authorizer_counts_the_reads_of_a_callers_policies() {
        let list = Action::new("orders:ListOrders").on("urn:bento::orders:order/*");
        let page = [list.clone(), list.clone()];
        let read_by = async |actor: &Actor| {
            let authorizer = FakeAuthorizer::allow_all();
            let mut read = Vec::new();

            authorizer.authorize(actor, &list).await.unwrap();
            read.push(authorizer.reads());
            authorizer.authorize_each(actor, &page).await.unwrap();
            read.push(authorizer.reads());
            authorizer.authorize_each(actor, &[]).await.unwrap();
            read.push(authorizer.reads());
            let first = authorizer.authorize_first(actor, &list).await;
            first.unwrap().authorize_each(&page).await.unwrap();
            read.push(authorizer.reads());
            assert_eq!(authorizer.asked().len(), 1 + 2 + 3, "each of them");
            read
        };

        let once_each = [1, 2, 2, 3];
        assert_eq!(read_by(&Actor::user(Uuid::now_v7())).await, once_each);
        assert_eq!(read_by(&Actor::anonymous()).await, once_each);
        assert_eq!(read_by(&Actor::system()).await, [0; 4], "it has none");
    }

    #[test]
    fn no_list_reads_the_page_that_is_unreadable() {
        let changes: [Change; 0] = [];

        let read = unreadable_page().read(changes, Change::sort_key);

        assert_eq!(read.unwrap_err().code(), "page.invalid_cursor");
    }

    #[tokio::test]
    async fn fake_features_are_on_for_whom_a_test_says() {
        const EXPORT: Feature = Feature::new("reports:Export", "Export a report.");
        const SHARE: Feature = Feature::new("reports:Share", "Share a report.");
        let ada = Uuid::now_v7();
        let others = [Actor::user(Uuid::now_v7()), Actor::anonymous()];

        for (features, for_ada, for_others) in [
            (FakeFeatures::off(), false, false),
            (FakeFeatures::on_for(ada, &[EXPORT]), true, false),
            (FakeFeatures::on(&[EXPORT]), true, true),
        ] {
            assert_eq!(features.is_on(&Actor::user(ada), EXPORT).await, for_ada);
            assert_eq!(features.is_on_for_anyone(EXPORT).await, for_ada);
            for other in &others {
                assert_eq!(features.is_on(other, EXPORT).await, for_others, "{other:?}");
            }
            assert!(!features.is_on(&Actor::user(ada), SHARE).await);
            assert!(!features.is_on_for_anyone(SHARE).await);
        }
    }

    #[tokio::test]
    async fn fake_jobs_keep_one_job_of_a_kind_for_each_key_as_jobs_do() {
        let jobs = FakeJobs::new();

        let first = jobs.enqueue(unique(SWEEP, "reports/1")).await.unwrap();
        let again = jobs.enqueue(unique(SWEEP, "reports/1")).await.unwrap();
        let other_key = jobs.enqueue(unique(SWEEP, "reports/2")).await.unwrap();
        let other_kind = jobs.enqueue(unique(BUILD, "reports/1")).await.unwrap();
        let plain = NewJob::new(SWEEP, &"reports/1").unwrap();
        let twice = [
            jobs.enqueue(plain.clone()).await.unwrap(),
            jobs.enqueue(plain).await.unwrap(),
        ];

        assert_eq!(again, first, "the id of the job that holds the key");
        assert_ne!(other_key, first);
        assert_ne!(other_kind, first, "keys are per kind");
        assert_ne!(twice[0], twice[1], "a job unique by nothing");
        assert_eq!(jobs.enqueued().len(), 5, "all but the second");
    }
}
