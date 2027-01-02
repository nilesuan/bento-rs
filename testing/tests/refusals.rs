//! What the check of a program's refusals asks of a project's table, and
//! what it finds, shown on a module that lends books.

use std::sync::Arc;

use async_graphql::{Context, Object};
use axum::{extract::State, http::StatusCode};
use framework::{
    Bento, Host, Manifest, Module, NoFields, Parts, Program, Service,
    notifications::{EmailMessage, Notifier},
};
use kernel::{Action, Actor, AppError, Authorizer, ModuleAccess, ResourceType};
use testing::{
    TestApp,
    refusals::{Ask, Denied, Table, World, ask, rest_only},
};
use utoipa_axum::{router::OpenApiRouter, routes};
use web::{ApiResult, CurrentActor, Path, graphql_actor, graphql_error};

const LEND_BOOK: Action = Action::new("books:LendBook");

/// No built-in policy allows anyone to lend a book, but an admin.
const ACCESS: ModuleAccess = ModuleAccess {
    module: "books",
    actions: &[LEND_BOOK],
    resource_types: &[ResourceType::new("book")],
    condition_keys: &[],
    policies: &[],
    revision: 1,
    retired_policies: &[],
};

/// The project's module.
struct Books {
    /// Whether its use case asks who may, as each must.
    asks: bool,
}

impl Module for Books {
    type Query = NoFields;
    type Mutation = BooksMutation;

    fn manifest(&self) -> Manifest {
        Manifest::new("books").access(ACCESS)
    }

    async fn build(&self, host: Host) -> anyhow::Result<Parts<NoFields, BooksMutation>> {
        let library = Arc::new(Library {
            authorizer: self.asks.then_some(host.authorizer),
            notifier: host.notifier,
        });
        let routes = OpenApiRouter::new()
            .routes(routes!(lend_book))
            .with_state(library.clone());
        Ok(Parts::new(routes, NoFields(), BooksMutation(library)))
    }
}

struct Library {
    authorizer: Option<Arc<dyn Authorizer>>,
    notifier: Arc<dyn Notifier>,
}

impl Library {
    /// Lends a book, which an email says.
    async fn lend_book(&self, actor: &Actor, title: String) -> Result<(), AppError> {
        if let Some(authorizer) = &self.authorizer {
            let book = LEND_BOOK.on(kernel::urn("books", "book", &title));
            authorizer.authorize(actor, &book).await?;
        }
        let lent = EmailMessage {
            account_id: None,
            to: "library@example.com".to_owned(),
            subject: "A book is on loan".to_owned(),
            body: title,
        };
        self.notifier.send_email(lent).await
    }
}

/// Lends a book.
#[utoipa::path(
    post,
    path = "/api/v1/books/{title}/lend",
    tag = "books",
    params(("title" = String, Path)),
    responses((status = NO_CONTENT, description = "It is on loan."))
)]
async fn lend_book(
    State(library): State<Arc<Library>>,
    CurrentActor(actor): CurrentActor,
    Path(title): Path<String>,
) -> ApiResult<StatusCode> {
    library.lend_book(&actor, title).await?;
    Ok(StatusCode::NO_CONTENT)
}

struct BooksMutation(Arc<Library>);

#[Object]
impl BooksMutation {
    /// Lends a book.
    async fn lend_book(&self, ctx: &Context<'_>, title: String) -> async_graphql::Result<bool> {
        self.0
            .lend_book(graphql_actor(ctx), title)
            .await
            .map_err(graphql_error)?;
        Ok(true)
    }
}

fn program(asks: bool) -> Program {
    let service = Service {
        name: "library",
        version: "1.2.3",
        commit: None,
    };
    Bento::new(service).module(Books { asks }).build()
}

async fn world_of(program: Program) -> World {
    let app = TestApp::of(&program).await;
    let admin = app.admin("admin@example.com").await;
    let owner = app.sign_up("owner@example.com").await;
    World::new(Box::new(app), admin, owner, Vec::new())
}

async fn world() -> World {
    world_of(program(true)).await
}

async fn world_where_nothing_asks() -> World {
    world_of(program(false)).await
}

/// A project's table of `asks`: it lists the module's alone.
const fn table(asks: &'static [Ask]) -> Table {
    Table {
        asks,
        no_request_asks: &[],
        ask_for_nothing: &[],
        setup: &[],
        state: &[],
    }
}

const LEND: Ask = ask(
    "books:LendBook",
    "books:book/Emma",
    Denied,
    "POST /api/v1/books/Emma/lend",
    r#"mutation { lendBook(title: "Emma") }"#,
);

#[tokio::test(flavor = "multi_thread")]
async fn a_table_of_the_programs_own_modules_is_complete() {
    let table = table(&[LEND]);

    table.check_actions(&program(true));
    table.check_routes_and_fields(&program(true)).await;
    table.check_requests(world).await;
}

#[test]
#[should_panic(expected = r#"leaves out the actions ["books:LendBook"]: add to ASKS"#)]
fn an_action_without_a_row_fails() {
    table(&[]).check_actions(&program(true));
}

#[tokio::test]
#[should_panic(expected = r#"leaves out the routes ["POST /api/v1/books/{title}/lend"]: add to"#)]
async fn a_route_without_a_row_fails() {
    table(&[]).check_routes_and_fields(&program(true)).await;
}

#[tokio::test]
#[should_panic(expected = r#"leaves out the fields ["lendBook"]: add to ASKS"#)]
async fn a_field_without_a_row_fails() {
    const OVER_REST: Ask = rest_only(
        "books:LendBook",
        "books:book/Emma",
        Denied,
        "POST /api/v1/books/Emma/lend",
    );
    let table = table(&[OVER_REST]);

    table.check_routes_and_fields(&program(true)).await;
}

/// A project that a new release of Bento, or a change of its own, leaves
/// with a row for what is no longer there hears of it.
#[test]
#[should_panic(expected = r#"lists the actions ["books:BurnBook"], which no module has"#)]
fn a_row_for_an_action_that_is_gone_fails() {
    const BURN: Ask = rest_only(
        "books:BurnBook",
        "books:book/Emma",
        Denied,
        "DELETE /api/v1/books/Emma",
    );
    table(&[LEND, BURN]).check_actions(&program(true));
}

/// The rows of Bento's own modules are in Bento's tests: only there must a
/// table have them.
#[test]
#[should_panic(expected = r#""access:AssignRole""#)]
fn a_table_of_every_module_has_the_frameworks_rows_too() {
    table(&[LEND]).check_every_action(&program(true));
}

#[tokio::test(flavor = "multi_thread")]
#[should_panic(expected = "a caller who may do what every user may got done, not 403")]
async fn a_use_case_that_asks_for_nothing_fails() {
    table(&[LEND])
        .check_requests(world_where_nothing_asks)
        .await;
}
