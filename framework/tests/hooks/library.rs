//! Three modules of a project's: a library lends books, counts those on
//! loan, and gives some away. A real one keeps its layers in crates of its
//! own (`docs/guides/add-a-module.md`). Here each is one type that needs no
//! more than the hook that it is there to show.

use std::{
    num::NonZeroU32,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use async_graphql::{Context, Object};
use async_trait::async_trait;
use axum::{extract::State, http::StatusCode};
use framework::{
    Host, Manifest, Module, NoFields, Parts, Seed,
    notifications::{EmailMessage, Notifier},
    users::UserDirectory,
};
use kernel::{
    Action, Actor, AppError, Authorizer, BuiltInPolicy, Change, ChangeFilter, ChangeRecords, Clock,
    ErasedUser, Feature, FeatureFlags, Job, JobHandler, JobKind, Jobs, ModuleAccess, NewJob, Page,
    PageRequest, ResourceType, Sweep, SweptBatch, TimeDelta, Timestamp, UserEraser,
};
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;
use web::{ApiResult, CurrentActor, Path, graphql_actor, graphql_error};

pub const BORROW_BOOK: Action = Action::new("loans:BorrowBook");

/// Every signed-in user may borrow books.
const ACCESS: ModuleAccess = ModuleAccess {
    module: "loans",
    actions: &[BORROW_BOOK],
    resource_types: &[ResourceType::new("loan")],
    condition_keys: &[],
    policies: &[BuiltInPolicy {
        name: "LoansSelfService",
        description: "Borrow books.",
        document: r#"{ "Statement": {
            "Effect": "Allow", "Action": "loans:BorrowBook", "Resource": "*"
        } }"#,
        attach_to: &["authenticated"],
    }],
    revision: 1,
    retired_policies: &[],
};

/// Behind it: borrowing a second book.
pub const SEVERAL: Feature = Feature::new("loans:Several", "Borrow more than one book.");

/// Emails a borrower when their book is due back.
const REMIND: JobKind = JobKind::new("loans:Remind");

/// Goes through every shelf, which one job at a time may do.
pub const TAKE_STOCK: JobKind = JobKind::new("loans:TakeStock");

/// The module that lends books.
#[derive(Default)]
pub struct Loans {
    /// What keeps the loans: a test looks into it.
    pub shelf: Arc<Shelf>,
}

impl Module for Loans {
    type Query = LoansQuery;
    type Mutation = LoansMutation;

    fn manifest(&self) -> Manifest {
        // It has no migrations, since its database is this process's memory.
        Manifest::new("loans")
            .built_while_off()
            .access(ACCESS)
            .features(&[SEVERAL])
            .jobs(&[REMIND, TAKE_STOCK])
    }

    async fn build(&self, host: Host) -> anyhow::Result<Parts<LoansQuery, LoansMutation>> {
        let settings = host.settings("LOANS");
        let library = Arc::new(Library {
            shelf: self.shelf.clone(),
            days: settings.or("DAYS", 21)?,
            desk: settings.optional("DESK")?,
            authorizer: host.authorizer,
            features: host.features,
            jobs: host.jobs,
            clock: host.clock,
            users: host.users,
            notifier: host.notifier,
            web_url: host.web_url,
        });
        let routes = OpenApiRouter::new()
            .routes(routes!(borrow_book))
            .with_state(library.clone());

        Ok(Parts::new(
            routes,
            LoansQuery(self.shelf.clone()),
            LoansMutation(library.clone()),
        )
        .job_handlers([(REMIND, library.clone() as Arc<dyn JobHandler>)])
        .job_handlers_at_most(
            NonZeroU32::MIN,
            [(TAKE_STOCK, self.shelf.clone() as Arc<dyn JobHandler>)],
        )
        .user_eraser(self.shelf.clone())
        .change_records(self.shelf.clone())
        .sweep("returned loans", library.clone())
        .seed(library)
        .contract::<dyn BooksOnLoan>(self.shelf.clone()))
    }
}

/// The trait that the module's `contracts` crate would hold.
pub trait BooksOnLoan: Send + Sync {
    fn on_loan(&self) -> usize;
}

/// One book that somebody has.
#[derive(Clone)]
pub struct Loan {
    pub borrower: Uuid,
    pub title: String,
    pub since: Timestamp,
}

/// What a database would keep.
#[derive(Default)]
pub struct Shelf {
    loans: Mutex<Vec<Loan>>,
    /// How many jobs take stock at this moment, and at most did at one.
    counting: Mutex<(u32, u32)>,
}

impl Shelf {
    pub fn loans(&self) -> MutexGuard<'_, Vec<Loan>> {
        self.loans.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn counting(&self) -> MutexGuard<'_, (u32, u32)> {
        self.counting.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The most jobs that took stock at once.
    pub fn most_counting(&self) -> u32 {
        self.counting().1
    }
}

impl BooksOnLoan for Shelf {
    fn on_loan(&self) -> usize {
        self.loans().len()
    }
}

#[async_trait]
impl UserEraser for Shelf {
    async fn erase_user(&self, user: &ErasedUser) -> Result<(), AppError> {
        self.loans().retain(|loan| loan.borrower != user.id);
        Ok(())
    }
}

#[async_trait]
impl ChangeRecords for Shelf {
    async fn list_changes(
        &self,
        filter: &ChangeFilter,
        page: &PageRequest,
    ) -> Result<Page<Change>, AppError> {
        let changes: Vec<Change> = self
            .loans()
            .iter()
            .map(|loan| {
                let borrower = Actor::user(loan.borrower);
                let resource = kernel::urn("loans", "loan", &loan.title);
                Change::new(&borrower, BORROW_BOOK, resource, loan.since)
            })
            .filter(|change| filter.matches(change))
            .collect();
        page.read(changes, Change::sort_key)
    }
}

/// Takes stock, long enough for another job to begin meanwhile.
#[async_trait]
impl JobHandler for Shelf {
    async fn handle(&self, _: &Job) -> Result<(), AppError> {
        {
            let mut counting = self.counting();
            counting.0 += 1;
            counting.1 = counting.1.max(counting.0);
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
        self.counting().0 -= 1;
        Ok(())
    }
}

/// The module's use cases.
pub struct Library {
    shelf: Arc<Shelf>,
    /// How long a book is lent for (`LOANS_DAYS`).
    days: i64,
    /// Whom the emails name (`LOANS_DESK`).
    desk: Option<String>,
    authorizer: Arc<dyn Authorizer>,
    features: Arc<dyn FeatureFlags>,
    jobs: Arc<dyn Jobs>,
    clock: Arc<dyn Clock>,
    users: Arc<dyn UserDirectory>,
    notifier: Arc<dyn Notifier>,
    web_url: String,
}

impl Library {
    async fn borrow_book(&self, actor: &Actor, title: String) -> Result<(), AppError> {
        let borrower = actor.require_user()?;
        let has_one = self
            .shelf
            .loans()
            .iter()
            .any(|loan| loan.borrower == borrower);
        if has_one {
            self.features.require(actor, SEVERAL).await?;
        }
        let loan = BORROW_BOOK.on(kernel::urn("loans", "loan", &title));
        self.authorizer.authorize(actor, &loan).await?;
        let since = self.clock.now();
        self.shelf.loans().push(Loan {
            borrower,
            title,
            since,
        });
        let due = since + TimeDelta::days(self.days);
        let reminder = NewJob::new(REMIND, &borrower)?.at(due);
        self.jobs.enqueue(reminder).await?;
        Ok(())
    }
}

/// Reminds the borrower whose id the job holds.
#[async_trait]
impl JobHandler for Library {
    async fn handle(&self, job: &Job) -> Result<(), AppError> {
        let borrower: Uuid = job.payload()?;
        let Some(user) = self.users.find_user(borrower).await? else {
            return Ok(());
        };
        let desk = self.desk.as_deref().unwrap_or("The library");
        self.notifier
            .send_email(EmailMessage {
                account_id: Some(user.id),
                to: user.email,
                subject: "Your book is due back".to_owned(),
                body: format!("{}: see {}/loans.\n{desk}", user.name, self.web_url),
            })
            .await
    }
}

/// Deletes the loans that have run out.
#[async_trait]
impl Sweep for Library {
    async fn sweep(&self) -> Result<SweptBatch, AppError> {
        let before = self.clock.now() - TimeDelta::days(self.days);
        let mut loans = self.shelf.loans();
        let all = loans.len();
        loans.retain(|loan| loan.since > before);
        Ok(SweptBatch::new((all - loans.len()) as u64, 100))
    }
}

/// Lends each customer a book.
#[async_trait]
impl Seed for Library {
    async fn seed(&self, customers: &[Actor]) -> Result<(), AppError> {
        for customer in customers {
            self.borrow_book(customer, "Emma".to_owned()).await?;
        }
        Ok(())
    }
}

/// Borrows a book.
#[utoipa::path(
    post,
    path = "/api/v1/loans/{title}",
    tag = "loans",
    params(("title" = String, Path)),
    responses((status = CREATED, description = "It is yours for now."))
)]
async fn borrow_book(
    State(library): State<Arc<Library>>,
    CurrentActor(actor): CurrentActor,
    Path(title): Path<String>,
) -> ApiResult<StatusCode> {
    library.borrow_book(&actor, title).await?;
    Ok(StatusCode::CREATED)
}

pub struct LoansQuery(Arc<Shelf>);

#[Object]
impl LoansQuery {
    /// The titles of the books that you have.
    async fn loans(&self, ctx: &Context<'_>) -> Vec<String> {
        let borrower = graphql_actor(ctx).user_id();
        self.0
            .loans()
            .iter()
            .filter(|loan| Some(loan.borrower) == borrower)
            .map(|loan| loan.title.clone())
            .collect()
    }
}

pub struct LoansMutation(Arc<Library>);

#[Object]
impl LoansMutation {
    /// Borrows a book.
    async fn borrow_book(&self, ctx: &Context<'_>, title: String) -> async_graphql::Result<String> {
        self.0
            .borrow_book(graphql_actor(ctx), title.clone())
            .await
            .map_err(graphql_error)?;
        Ok(title)
    }
}

/// The module that gives books away, and writes down who took one in two
/// places. It gives the framework what each of them has, one by one.
pub struct Giveaways(pub [Arc<Shelf>; 2]);

impl Module for Giveaways {
    type Query = NoFields;
    type Mutation = NoFields;

    fn manifest(&self) -> Manifest {
        Manifest::new("giveaways").built_while_off()
    }

    async fn build(&self, _: Host) -> anyhow::Result<Parts<NoFields, NoFields>> {
        let parts = Parts::new(OpenApiRouter::new(), NoFields(), NoFields());
        Ok(self.0.iter().fold(parts, |parts, shelf| {
            parts
                .user_eraser(shelf.clone())
                .change_records(shelf.clone())
                .seed(shelf.clone())
        }))
    }
}

/// Gives each customer a book.
#[async_trait]
impl Seed for Shelf {
    async fn seed(&self, customers: &[Actor]) -> Result<(), AppError> {
        for customer in customers {
            self.loans().push(Loan {
                borrower: customer.require_user()?,
                title: "Emma".to_owned(),
                since: Timestamp::UNIX_EPOCH,
            });
        }
        Ok(())
    }
}

/// The module that counts the books on loan, which it asks the loans module.
/// It reads and changes nothing of its own.
#[derive(Default)]
pub struct Counter;

impl Module for Counter {
    type Query = CounterQuery;
    type Mutation = NoFields;

    fn manifest(&self) -> Manifest {
        Manifest::new("counter")
    }

    async fn build(&self, host: Host) -> anyhow::Result<Parts<CounterQuery, NoFields>> {
        let books = host.contract::<dyn BooksOnLoan>()?;
        Ok(Parts::new(
            OpenApiRouter::new(),
            CounterQuery(books),
            NoFields(),
        ))
    }
}

pub struct CounterQuery(Arc<dyn BooksOnLoan>);

#[Object]
impl CounterQuery {
    /// How many books are on loan.
    async fn books_on_loan(&self) -> usize {
        self.0.on_loan()
    }
}
