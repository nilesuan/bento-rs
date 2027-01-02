//! What a project may plug into its program (ADR 0134): each hook of
//! [`Module`] and [`Bento`](framework::Bento), used through what this crate
//! exports alone, and what it brings about. The two that only a process
//! uses, the email sender and the file store, are tested in
//! `src/commands.rs`.

// These are tests: a panic in one, or in a helper of one, fails that
// test, as it should (ADR 0063).
#![allow(clippy::indexing_slicing)]

mod app;
mod busy;
mod flags;
mod library;
mod schedules;
mod switches;

use std::{marker::PhantomData, sync::Arc, time::Duration};

use async_graphql::{ID, Object, ObjectType, SimpleObject};
use async_trait::async_trait;
use axum::{
    http::{HeaderValue, Method, StatusCode},
    middleware,
    response::Response,
    routing::post,
};
use framework::{
    Bento, Host, MailerHost, Manifest, Module, NoFields, Parts, RouteLimit, Seed, Service,
    identity::{Account, IdentityMailer, SecretToken},
    notifications::{EmailMessage, Notifier},
};
use kernel::{Actor, AppError, ModuleAccess, NewJob, TimeDelta};
use platform::crypto::{EncryptedColumn, SignedList, SignedTable};
use serde_json::json;
use utoipa_axum::router::OpenApiRouter;

use app::{a_program, start, try_start};
use library::{BooksOnLoan, Counter, Giveaways, Loans, Shelf, TAKE_STOCK};

/// Its routes and its fields are the program's, with their entries in the
/// OpenAPI document, and its own policy says who may use them.
#[tokio::test]
async fn a_module_serves_rest_and_graphql_to_whom_its_policy_allows() {
    let program = a_program().module(Loans::default()).build();
    let app = start(&program).await;
    let ada = app.sign_up("ada").await;
    let bob = app.sign_up("bob").await;

    let anonymous = app.borrow_book(None, "Emma").await;
    let borrowed = app.borrow_book(Some(&ada), "Emma").await;
    let mutation = r#"mutation { borrowBook(title: "Ulysses") }"#;
    let borrowed_too = app.graphql(Some(&bob), mutation).await;

    assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED);
    assert_eq!(borrowed.status, StatusCode::CREATED, "{}", borrowed.body);
    assert_eq!(borrowed_too, json!({ "borrowBook": "Ulysses" }));
    let loans = app.graphql(Some(&ada), "{ loans }").await;
    assert_eq!(loans, json!({ "loans": ["Emma"] }));
    let document = app.get("/api/openapi.json", None).await.body;
    assert_eq!(document["info"]["title"], "my-library");
    assert!(document["paths"]["/api/v1/loans/{title}"]["post"].is_object());

    // An admin changes who may, as with any policy.
    let admin = app.admin().await;
    let detach = "/api/v1/roles/authenticated/policies/LoansSelfService";
    let detached = app.send(Method::DELETE, detach, Some(&admin), None).await;
    assert_eq!(detached.status, StatusCode::NO_CONTENT);
    let denied = app.borrow_book(Some(&bob), "Persuasion").await;
    assert_eq!(denied.status, StatusCode::NOT_FOUND, "a second book");
    let eve = app.sign_up("eve").await;
    let denied = app.borrow_book(Some(&eve), "Persuasion").await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn a_modules_feature_is_off_until_an_admin_turns_it_on() {
    let program = a_program().module(Loans::default()).build();
    let app = start(&program).await;
    let ada = app.sign_up("ada").await;
    app.borrow_book(Some(&ada), "Emma").await;

    let off = app.borrow_book(Some(&ada), "Ulysses").await;
    let admin = app.admin().await;
    let everyone = Some(json!({ "percent": 100 }));
    let feature = "/api/v1/features/loans:Several";
    let set = app.send(Method::PUT, feature, Some(&admin), everyone).await;
    let on = app.borrow_book(Some(&ada), "Ulysses").await;

    assert_eq!(off.status, StatusCode::NOT_FOUND);
    assert_eq!(off.body["code"], "feature.unavailable");
    assert_eq!(set.status, StatusCode::OK, "{}", set.body);
    assert_eq!(on.status, StatusCode::CREATED, "{}", on.body);
}

/// The job waits for its time, and finds the user, the web app's address
/// and the module's own settings through the host.
#[tokio::test]
async fn a_modules_job_sends_an_email_of_its_own() {
    let program = a_program().module(Loans::default()).build();
    let variables = [
        ("LOANS_DAYS", "7"),
        ("LOANS_DESK", "Your friends at Main St"),
    ];
    let app = try_start(&program, &variables).await.expect("it starts");
    let ada = app.sign_up("ada").await;
    app.borrow_book(Some(&ada), "Emma").await;
    app.run_jobs().await;

    app.advance(TimeDelta::days(6));
    assert_eq!(app.run_jobs().await, [], "it is not due");
    app.advance(TimeDelta::days(1));
    let sent = app.run_jobs().await;

    let [reminder] = sent.as_slice() else {
        panic!("one reminder: {sent:?}");
    };
    assert_eq!(reminder.to().as_str(), "ada@example.com");
    assert_eq!(reminder.subject().as_str(), "Your book is due back");
    assert_eq!(
        reminder.body(),
        "ada: see http://localhost:3000/loans.\nYour friends at Main St"
    );
}

#[tokio::test]
async fn a_modules_wrong_setting_stops_the_start_and_is_named() {
    let program = a_program().module(Loans::default()).build();

    let err = try_start(&program, &[("LOANS_DAYS", "a week")])
        .await
        .err()
        .expect("it does not start");

    let said = format!("{err:#}");
    assert!(said.contains("building the loans module"), "{said}");
    assert!(said.contains("invalid value for LOANS_DAYS"), "{said}");
    assert!(!said.contains("a week"), "{said}");
}

/// Two jobs that take stock run in turn, though the worker has room.
#[tokio::test]
async fn a_module_limits_how_many_of_its_jobs_run_at_once() {
    let shelf = Arc::new(Shelf::default());
    let loans = Loans {
        shelf: shelf.clone(),
    };
    let app = start(&a_program().module(loans).build()).await;
    for _ in 0..2 {
        app.enqueue(NewJob::new(TAKE_STOCK, &()).unwrap()).await;
    }

    app.run_jobs().await;

    assert_eq!(shelf.most_counting(), 1);
}

#[tokio::test]
async fn a_deleted_users_data_in_the_module_goes_with_them() {
    let shelf = Arc::new(Shelf::default());
    let loans = Loans {
        shelf: shelf.clone(),
    };
    let app = start(&a_program().module(loans).build()).await;
    let ada = app.sign_up("ada").await;
    let bob = app.sign_up("bob").await;
    app.borrow_book(Some(&ada), "Emma").await;
    app.borrow_book(Some(&bob), "Ulysses").await;
    let admin = app.admin().await;

    let user = format!("/api/v1/users/{}", ada.id);
    let deleted = app.send(Method::DELETE, &user, Some(&admin), None).await;
    app.run_jobs().await;

    assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{}", deleted.body);
    let left: Vec<_> = shelf.loans().iter().map(|loan| loan.borrower).collect();
    assert_eq!(left, [bob.id]);
}

#[tokio::test]
async fn a_modules_records_are_in_the_admins_one_list() {
    let program = a_program().module(Loans::default()).build();
    let app = start(&program).await;
    let ada = app.sign_up("ada").await;
    app.borrow_book(Some(&ada), "Emma").await;
    let admin = app.admin().await;

    let uri = format!("/api/v1/audit/changes?actor={}", ada.id);
    let changes = app.get(&uri, Some(&admin)).await;

    assert_eq!(changes.status, StatusCode::OK, "{}", changes.body);
    let recorded = &changes.body["items"][0];
    assert_eq!(recorded["action"], "loans:BorrowBook");
    assert_eq!(recorded["resource"], kernel::urn("loans", "loan", "Emma"));
}

#[tokio::test]
async fn a_modules_old_rows_are_swept_with_the_rest() {
    let program = a_program().module(Loans::default()).build();
    let app = start(&program).await;
    let ada = app.sign_up("ada").await;
    app.borrow_book(Some(&ada), "Emma").await;

    let swept_early = app.sweep().await.project;
    app.advance(TimeDelta::days(21));
    let swept = app.sweep().await.project;

    assert!(swept_early.is_empty(), "{swept_early:?}");
    assert_eq!(swept, [(("loans", "returned loans"), 1)].into());
}

#[tokio::test]
async fn a_module_seeds_something_for_each_customer() {
    let shelf = Arc::new(Shelf::default());
    let loans = Loans {
        shelf: shelf.clone(),
    };
    let app = start(&a_program().module(loans).build()).await;

    let addresses = app.seed().await;

    // Its first line is the admin's.
    assert_eq!(shelf.loans().len(), addresses.lines().count() - 1);
}

/// As when it keeps them in two databases. None is dropped for the next.
#[tokio::test]
async fn a_module_may_give_two_erasers_and_two_lists_of_records() {
    let places: [Arc<Shelf>; 2] = Default::default();
    let program = a_program().module(Giveaways(places.clone())).build();
    let app = start(&program).await;
    let ada = app.sign_up("ada").await;
    let bob = app.sign_up("bob").await;
    let customers = [Actor::user(ada.id), Actor::user(bob.id)];
    for place in &places {
        place.seed(&customers).await.unwrap();
    }
    let admin = app.admin().await;

    let uri = format!("/api/v1/audit/changes?actor={}", ada.id);
    let changes = app.get(&uri, Some(&admin)).await;
    let user = format!("/api/v1/users/{}", ada.id);
    let deleted = app.send(Method::DELETE, &user, Some(&admin), None).await;
    app.run_jobs().await;

    let recorded = changes.body["items"].as_array().map(Vec::len);
    assert_eq!(recorded, Some(2), "{}", changes.body);
    assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{}", deleted.body);
    for place in &places {
        let left: Vec<_> = place.loans().iter().map(|loan| loan.borrower).collect();
        assert_eq!(left, [bob.id]);
    }
}

#[tokio::test]
async fn a_module_may_seed_in_two_parts() {
    let places: [Arc<Shelf>; 2] = Default::default();
    let program = a_program().module(Giveaways(places.clone())).build();
    let app = start(&program).await;

    let addresses = app.seed().await;

    // Its first line is the admin's.
    let customers = addresses.lines().count() - 1;
    assert_eq!(places.map(|place| place.loans().len()), [customers; 2]);
}

/// A module that needs another of the project's asks for its contract, and
/// is given that one of all that are offered.
#[tokio::test]
async fn a_module_uses_what_one_listed_before_it_offers() {
    let offering = a_program().module(Couriers).module(Loans::default());
    let app = start(&offering.module(Counter).build()).await;
    let ada = app.sign_up("ada").await;

    app.borrow_book(Some(&ada), "Emma").await;

    let counted = app.graphql(None, "{ booksOnLoan }").await;
    assert_eq!(counted, json!({ "booksOnLoan": 1 }));
}

/// The module that sends books by courier, whom it reaches over TLS with
/// the process's own cryptography, and offers that to the others.
struct Couriers;

trait Deliveries: Send + Sync {}

impl Deliveries for Couriers {}

impl Module for Couriers {
    type Query = NoFields;
    type Mutation = NoFields;

    fn manifest(&self) -> Manifest {
        Manifest::new("couriers")
    }

    async fn build(&self, _: Host) -> anyhow::Result<Parts<NoFields, NoFields>> {
        // Where none is set, a client of rustls's works here, and panics in a
        // project whose crates bring a second one.
        let set = rustls::crypto::CryptoProvider::get_default();
        anyhow::ensure!(set.is_some(), "the process has no crypto provider");
        let parts = Parts::new(OpenApiRouter::new(), NoFields(), NoFields());
        Ok(parts.contract::<dyn Deliveries>(Arc::new(Self)))
    }
}

/// `bento routes` builds the modules as this does.
#[tokio::test]
async fn a_module_may_make_a_tls_client_wherever_it_is_built() {
    start(&a_program().module(Couriers).build()).await;
}

/// The module that loans books too, or says so, as often as this.
struct Rival(usize);

impl Module for Rival {
    type Query = NoFields;
    type Mutation = NoFields;

    fn manifest(&self) -> Manifest {
        Manifest::new("rival")
    }

    async fn build(&self, _: Host) -> anyhow::Result<Parts<NoFields, NoFields>> {
        let mut parts = Parts::new(OpenApiRouter::new(), NoFields(), NoFields());
        for _ in 0..self.0 {
            parts = parts.contract::<dyn BooksOnLoan>(Arc::new(Shelf::default()));
        }
        Ok(parts)
    }
}

#[tokio::test]
async fn a_contract_that_nobody_offers_before_or_is_offered_twice_stops_the_start() {
    let loans = Loans::default;
    let too_late = a_program().module(Counter).module(loans()).build();
    let by_two = a_program().module(loans()).module(Rival(1)).build();
    let by_one = a_program().module(Rival(2)).build();
    let twice = "the rival module offers dyn hooks::library::BooksOnLoan, which it, or a module \
                 that is listed before it, offers already";

    for (program, reason) in [
        (
            too_late,
            "building the counter module: no module that is listed before this one offers dyn \
             hooks::library::BooksOnLoan: list the one that does first",
        ),
        (by_two, twice),
        (by_one, twice),
    ] {
        let err = try_start(&program, &[]).await.err();
        let said = format!("{:#}", err.expect("it does not start"));
        assert_eq!(said, reason);
    }
}

/// A module with nothing but its name, and the one that its actions are of.
struct Named(&'static str, &'static str);

impl Module for Named {
    type Query = NoFields;
    type Mutation = NoFields;

    fn manifest(&self) -> Manifest {
        Manifest::new(self.0).access(ModuleAccess {
            module: self.1,
            actions: &[],
            resource_types: &[],
            condition_keys: &[],
            policies: &[],
            revision: 1,
            retired_policies: &[],
        })
    }

    async fn build(&self, _: Host) -> anyhow::Result<Parts<NoFields, NoFields>> {
        Ok(Parts::new(OpenApiRouter::new(), NoFields(), NoFields()))
    }
}

/// A module that would protect what is in a schema of another's.
struct Protecting(fn(Manifest) -> Manifest);

const BOOK: EncryptedColumn = EncryptedColumn::new("loans_archive.loans", "book");
const TITLE: EncryptedColumn = EncryptedColumn::new("loans.loans", "title");
const ARCHIVED: SignedTable = SignedTable::new("loans_archive.loans", &["book_id"]);
const LOANS: SignedTable = SignedTable::new("loans.loans", &["book_id"])
    .with_lists(&[SignedList::new("users.users", "loan_id", "id")]);
const BOOKS: SignedTable = SignedTable::new("loans.books", &["title"]);
const READERS_OF_BOOKS: SignedTable = SignedTable::new("loans.books", &["reader_id"]);
/// Which books a book goes on from, and which go on from it.
const SERIES: SignedTable = SignedTable::new("loans.books", &["title"]).with_lists(&[
    SignedList::new("loans.sequels", "book_id", "sequel_id"),
    SignedList::new("loans.sequels", "sequel_id", "book_id"),
]);

impl Module for Protecting {
    type Query = NoFields;
    type Mutation = NoFields;

    fn manifest(&self) -> Manifest {
        self.0(Manifest::new("loans"))
    }

    async fn build(&self, _: Host) -> anyhow::Result<Parts<NoFields, NoFields>> {
        Ok(Parts::new(OpenApiRouter::new(), NoFields(), NoFields()))
    }
}

/// Each module nests the type of the program's list one deeper, and rustc
/// gives up at 128. So nothing else may nest with it, such as the futures
/// that look for a GraphQL field.
#[tokio::test]
async fn a_program_may_have_a_hundred_modules() {
    let mut names = (1..).map(|number| &*format!("module_{number}").leak());
    let mut next = || {
        let name = names.next().expect("the names never end");
        Named(name, name)
    };
    macro_rules! and_eleven {
        ($program:expr) => {
            $program
                .module(next())
                .module(next())
                .module(next())
                .module(next())
                .module(next())
                .module(next())
                .module(next())
                .module(next())
                .module(next())
                .module(next())
                .module(next())
        };
    }
    let program = and_eleven!(a_program().module(Loans::default()));
    let program = and_eleven!(and_eleven!(and_eleven!(and_eleven!(program))));
    let program = and_eleven!(and_eleven!(and_eleven!(and_eleven!(program))));

    let app = start(&program.build()).await;

    let ada = app.sign_up("ada").await;
    app.borrow_book(Some(&ada), "Emma").await;
    let loans = app.graphql(Some(&ada), "{ loans }").await;
    assert_eq!(loans, json!({ "loans": ["Emma"] }));
}

#[tokio::test]
async fn a_name_that_cannot_be_used_stops_the_start() {
    let called = |name| {
        let service = Service {
            name,
            version: "1.2.3",
            commit: None,
        };
        (
            Bento::new(service).build(),
            format!("the program is called {name:?}: "),
        )
    };
    let named = |name| {
        let program = a_program().module(Named(name, name)).build();
        (program, format!("a module is called {name:?}: "))
    };
    let users = a_program().module(Named("users", "users"));
    let twice = a_program()
        .module(Named("loans", "loans"))
        .module(Named("loans", "loans"));
    let of_another = a_program().module(Named("loans", "lending"));
    let protecting = |lists, thing| {
        (
            a_program().module(Protecting(lists)).build(),
            format!("the loans module {thing}, which is not in its own schema: "),
        )
    };

    for (program, reason) in [
        called(""),
        called("my library"),
        called("my/library"),
        named(""),
        named("Loans"),
        named("book-loans"),
        named("2nd_hand"),
        (users.build(), "two modules are called users".to_owned()),
        (twice.build(), "two modules are called loans".to_owned()),
        (
            of_another.build(),
            "the loans module declares the actions of lending: ".to_owned(),
        ),
        protecting(
            |loans| loans.encrypted(&[BOOK]),
            "encrypts loans_archive.loans.book",
        ),
        protecting(
            |loans| loans.signed(&[ARCHIVED]),
            "signs loans_archive.loans",
        ),
        protecting(|loans| loans.signed(&[LOANS]), "signs users.users"),
        (
            a_program()
                .module(Protecting(|loans| loans.signed(&[BOOKS, READERS_OF_BOOKS])))
                .build(),
            "the loans module signs loans.books twice: ".to_owned(),
        ),
        (
            a_program()
                .module(Protecting(|loans| loans.signed(&[SERIES])))
                .build(),
            "the loans module signs two lists of loans.sequels for a row of loans.books: "
                .to_owned(),
        ),
        (
            a_program()
                .module(Protecting(|loans| loans.encrypted(&[TITLE])))
                .build(),
            "the loans module encrypts or signs something, and has no migrations: ".to_owned(),
        ),
    ] {
        let err = try_start(&program, &[]).await.err();
        let said = format!("{:#}", err.expect("it does not start"));
        assert!(said.starts_with(&reason), "{said}");
    }
}

/// A module that gives GraphQL these fields.
struct Giving<Query, Mutation>(&'static str, PhantomData<(Query, Mutation)>);

impl<Query, Mutation> Module for Giving<Query, Mutation>
where
    Query: ObjectType + Default + 'static,
    Mutation: ObjectType + Default + 'static,
{
    type Query = Query;
    type Mutation = Mutation;

    fn manifest(&self) -> Manifest {
        Manifest::new(self.0)
    }

    async fn build(&self, _: Host) -> anyhow::Result<Parts<Query, Mutation>> {
        let (query, mutation) = Default::default();
        Ok(Parts::new(OpenApiRouter::new(), query, mutation))
    }
}

#[derive(Default)]
struct Titles;

#[Object]
impl Titles {
    async fn all_titles(&self) -> [&str; 2] {
        ["Emma", "Ulysses"]
    }
}

#[derive(Default)]
struct SignOut;

#[Object]
impl SignOut {
    async fn sign_out(&self) -> bool {
        true
    }
}

/// async-graphql would answer with one of the two, and never say so.
#[tokio::test]
async fn a_graphql_field_that_two_modules_give_stops_the_start() {
    let titles = |name| Giving::<Titles, NoFields>(name, PhantomData);
    let signs_out = Giving::<NoFields, SignOut>("loans", PhantomData);
    let twice = a_program().module(titles("loans")).module(titles("sales"));

    for (program, reason) in [
        (
            twice.build(),
            "the sales module gives GraphQL's Query the field allTitles, which another module \
             gives it already: call one of them something else",
        ),
        (
            a_program().module(signs_out).build(),
            "the loans module gives GraphQL's Mutation the field signOut, which another module \
             gives it already: call one of them something else",
        ),
    ] {
        let err = try_start(&program, &[]).await.err();
        let said = format!("{:#}", err.expect("it does not start"));
        assert_eq!(said, reason);
    }
}

#[derive(SimpleObject)]
struct Book {
    isbn: ID,
}

#[derive(Default)]
struct Books;

#[Object]
impl Books {
    #[graphql(entity)]
    async fn book_by_isbn(&self, isbn: ID) -> Book {
        Book { isbn }
    }
}

/// A gateway that joins schemas (Apollo Federation) asks each of them for
/// the entities that it has.
#[tokio::test]
async fn a_gateway_finds_a_modules_entity() {
    let books = Giving::<Books, NoFields>("books", PhantomData);
    let program = a_program().module(Loans::default()).module(books).build();
    let app = start(&program).await;

    let query = r#"{
        _entities(representations: [{ __typename: "Book", isbn: "0141439580" }]) {
            ... on Book { isbn }
        }
    }"#;
    let found = app.graphql(None, query).await;

    assert_eq!(found, json!({ "_entities": [{ "isbn": "0141439580" }] }));
}

/// Writes in the project's own words.
struct Librarian {
    notifier: Arc<dyn Notifier>,
    signature: String,
}

impl Librarian {
    async fn write(&self, to: &Account, about: &str, token: &str) -> Result<(), AppError> {
        self.notifier
            .send_email(EmailMessage {
                account_id: Some(to.id),
                to: to.email.clone(),
                subject: about.to_owned(),
                body: format!("{token}\n{}", self.signature),
            })
            .await
    }
}

#[async_trait]
impl IdentityMailer for Librarian {
    async fn send_email_verification(
        &self,
        to: &Account,
        token: &SecretToken,
    ) -> Result<(), AppError> {
        self.write(to, "Is this you?", token.expose()).await
    }

    async fn send_password_reset(&self, to: &Account, token: &SecretToken) -> Result<(), AppError> {
        self.write(to, "Forgot it?", token.expose()).await
    }
}

fn librarian(host: MailerHost) -> anyhow::Result<Arc<dyn IdentityMailer>> {
    Ok(Arc::new(Librarian {
        signature: host.settings("MAIL").required("SIGNATURE")?,
        notifier: host.notifier,
    }))
}

/// Its link's token still works: identity makes it, and only the words are
/// the project's.
#[tokio::test]
async fn the_project_writes_the_emails_that_verify_an_address_and_reset_a_password() {
    let program = a_program().identity_mailer(librarian).build();
    let variables = [("MAIL_SIGNATURE", "The librarian")];
    let app = try_start(&program, &variables).await.expect("it starts");
    app.sign_up("ada").await;
    let forgot = Some(json!({ "email": "ada@example.com" }));
    let uri = "/api/v1/auth/request-password-reset";
    let asked = app.send(Method::POST, uri, None, forgot).await;
    assert!(asked.status.is_success(), "{}", asked.body);

    let sent = app.run_jobs().await;

    let mut subjects: Vec<_> = sent.iter().map(|email| email.subject().as_str()).collect();
    subjects.sort_unstable();
    assert_eq!(subjects, ["Forgot it?", "Is this you?"]);
    let verify = sent
        .iter()
        .find(|email| email.subject().as_str() == "Is this you?")
        .expect("the email that verifies the address");
    let (token, signature) = verify.body().split_once('\n').expect("two lines");
    assert_eq!(signature, "The librarian");
    let uri = "/api/v1/auth/verify-email";
    let token = Some(json!({ "token": token }));
    let verified = app.send(Method::POST, uri, None, token).await;
    assert!(verified.status.is_success(), "{}", verified.body);

    let unset = try_start(&program, &[]).await.err();
    let said = format!("{:#}", unset.expect("it does not start"));
    assert_eq!(
        said,
        "making the project's identity mailer: missing required environment variable \
         MAIL_SIGNATURE"
    );
}

/// What it adds is around everything else: the route gets no caller, and the
/// layer sees each answer, a probe's too, and that of the route, which was
/// added before it.
#[tokio::test]
async fn the_project_adds_a_route_and_then_a_layer_around_the_whole_api() {
    async fn marked(mut response: Response) -> Response {
        let mark = HeaderValue::from_static("a library");
        response.headers_mut().insert("x-served-by", mark);
        response
    }
    let program = a_program()
        .router(|router| router.route("/webhooks/returned", post(|| async { "Thank you." })))
        .router(|router| router.layer(middleware::map_response(marked)))
        .build();
    let app = start(&program).await;

    let hooked = app
        .send(Method::POST, "/webhooks/returned", None, None)
        .await;
    let probed = app.get("/health/live", None).await;
    let unknown = app.get("/webhooks/unknown", None).await;

    assert_eq!(hooked.status, StatusCode::OK);
    assert_eq!(hooked.body, json!("Thank you."));
    assert_eq!(unknown.body["code"], "request.unknown_route");
    for answer in [hooked, probed, unknown] {
        assert_eq!(answer.headers["x-served-by"], "a library");
    }
    let document = app.get("/api/openapi.json", None).await.body;
    assert!(document["paths"].get("/webhooks/returned").is_none());
}

#[tokio::test]
async fn the_project_limits_the_requests_to_a_route() {
    let limit = RouteLimit {
        method: Method::POST,
        route: "/api/v1/loans/{title}",
        per_principal: 1,
        per_address: 0,
        window: Duration::from_secs(60),
    };
    let program = a_program()
        .module(Loans::default())
        .route_limits([limit])
        .build();
    let app = start(&program).await;
    let ada = app.sign_up("ada").await;
    let bob = app.sign_up("bob").await;

    let first = app.borrow_book(Some(&ada), "Emma").await;
    let second = app.borrow_book(Some(&ada), "Ulysses").await;
    let another = app.borrow_book(Some(&bob), "Ulysses").await;

    assert_eq!(first.status, StatusCode::CREATED);
    assert_eq!(second.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(another.status, StatusCode::CREATED);
}

/// Those of a module that is gone, whichever revision it had come to: the
/// access module's own tests show what becomes of them.
#[test]
fn the_project_retires_the_policies_of_a_module_that_is_gone() {
    let gone = a_program().retired_policies(["LoansSelfService"]).build();
    let catalog = gone.catalog().expect("a valid catalog");
    assert_eq!(catalog.retires("LoansSelfService"), Some(u32::MAX));

    let still_there = a_program()
        .module(Loans::default())
        .retired_policies(["LoansSelfService"])
        .build();
    let err = still_there.catalog().expect_err("it is shipped");
    let said = format!("{err:#}");
    assert!(said.contains("both shipped and retired"), "{said}");
}
