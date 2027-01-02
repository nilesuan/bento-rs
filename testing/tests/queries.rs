//! What counts the queries of a program's lists, and what it finds, shown on
//! a module that tells which shelf each of its books stands on.

use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicI32, Ordering::SeqCst},
    },
};

use async_graphql::Object;
use axum::{extract::State, http::StatusCode};
use framework::{Bento, Host, Manifest, Module, NoFields, Parts, Program, Service};
use platform::database::Database;
use serde::Serialize;
use sqlx::PgPool;
use testing::queries::*;
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};
use web::Json;

/// How the module asks the database where its books stand.
#[derive(Clone, Copy, PartialEq)]
enum Shelves {
    /// With one query for all of them.
    AtOnce,
    /// With a query for each.
    OneByOne,
    /// With a query for each, once: the process keeps the answer.
    Kept,
}

/// The project's module.
struct Books {
    of_the_route: Shelves,
    of_the_field: Shelves,
}

impl Module for Books {
    type Query = BooksQuery;
    type Mutation = NoFields;

    fn manifest(&self) -> Manifest {
        Manifest::new("books")
    }

    async fn build(&self, host: Host) -> anyhow::Result<Parts<BooksQuery, NoFields>> {
        let library = |shelves| Library {
            shelves,
            database: host.database.clone(),
            books: Arc::default(),
            kept: Arc::default(),
        };
        let over_rest = library(self.of_the_route);
        let over_graphql = Library {
            books: over_rest.books.clone(),
            ..library(self.of_the_field)
        };
        let routes = OpenApiRouter::new()
            .routes(routes!(list_books, add_book))
            .with_state(over_rest);
        Ok(Parts::new(routes, BooksQuery(over_graphql), NoFields()))
    }
}

#[derive(Clone)]
struct Library {
    shelves: Shelves,
    /// `None` where the program only says what its API is.
    database: Option<Database>,
    /// How many there are, whose ids are 1 and on.
    books: Arc<AtomicI32>,
    /// The shelf of each that was asked for, by its id.
    kept: Arc<Mutex<BTreeMap<i32, i32>>>,
}

impl Library {
    async fn list(&self) -> Vec<Book> {
        let ids: Vec<i32> = (1..=self.books.load(SeqCst)).collect();
        let shelves = match self.shelves {
            Shelves::AtOnce => self.shelves_of(&ids).await,
            Shelves::OneByOne | Shelves::Kept => vec![None; ids.len()],
        };
        let books = ids.into_iter().zip(shelves);
        books.map(|(id, shelf)| Book { id, shelf }).collect()
    }

    async fn shelves_of(&self, books: &[i32]) -> Vec<Option<i32>> {
        sqlx::query_scalar("SELECT book % 3 FROM unnest($1::int[]) AS books (book)")
            .bind(books)
            .fetch_all(self.database.as_ref().expect("a database").reader())
            .await
            .expect("their shelves")
    }

    async fn shelf_of(&self, book: &Book) -> i32 {
        let kept = || self.kept.lock().expect("no panic");
        let known = book.shelf.or_else(|| kept().get(&book.id).copied());
        if let Some(shelf) = known {
            return shelf;
        }
        let shelf = sqlx::query_scalar("SELECT $1 % 3")
            .bind(book.id)
            .fetch_one(self.database.as_ref().expect("a database").reader())
            .await
            .expect("its shelf");
        if self.shelves == Shelves::Kept {
            kept().insert(book.id, shelf);
        }
        shelf
    }
}

#[derive(Clone)]
struct Book {
    id: i32,
    /// `None` until something asks.
    shelf: Option<i32>,
}

#[derive(Serialize, ToSchema)]
struct BookDto {
    id: i32,
    shelf: i32,
}

/// Every book.
#[utoipa::path(
    get,
    path = "/api/v1/books",
    tag = "books",
    responses((status = OK, description = "The books.", body = Vec<BookDto>))
)]
async fn list_books(State(library): State<Library>) -> Json<Vec<BookDto>> {
    let mut books = Vec::new();
    for book in library.list().await {
        let (id, shelf) = (book.id, library.shelf_of(&book).await);
        books.push(BookDto { id, shelf });
    }
    Json(books)
}

/// Adds one.
#[utoipa::path(
    post,
    path = "/api/v1/books",
    tag = "books",
    responses((status = NO_CONTENT, description = "It is there."))
)]
async fn add_book(State(library): State<Library>) -> StatusCode {
    library.books.fetch_add(1, SeqCst);
    StatusCode::NO_CONTENT
}

struct BooksQuery(Library);

/// It is asked for as long as it is served (ADR 0037).
#[Object]
impl BooksQuery {
    /// Every book.
    #[graphql(deprecation = "Use `library`.")]
    async fn books(&self) -> Vec<OnItsShelf> {
        let books = self.0.list().await.into_iter();
        let library = &self.0;
        books
            .map(|book| OnItsShelf(book, library.clone()))
            .collect()
    }
}

struct OnItsShelf(Book, Library);

/// A book.
#[Object(name = "Book")]
impl OnItsShelf {
    /// Its number.
    async fn id(&self) -> i32 {
        self.0.id
    }

    /// Where it stands.
    #[graphql(deprecation = "Use `library`.")]
    async fn shelf(&self) -> i32 {
        self.1.shelf_of(&self.0).await
    }

    /// Those that stand `away` from it: nothing selects it unasked.
    async fn near(&self, away: i32) -> i32 {
        self.1.shelf_of(&self.0).await + away
    }
}

fn program(of_the_route: Shelves, of_the_field: Shelves) -> Program {
    let service = Service {
        name: "library",
        version: "1.2.3",
        commit: None,
    };
    let books = Books {
        of_the_route,
        of_the_field,
    };
    Bento::new(service).module(books).build()
}

/// The module's list, over REST and GraphQL.
const BOOKS: List = list("GET /api/v1/books", "books").rows(&[("POST /api/v1/books", None)]);

#[tokio::test]
async fn a_table_of_the_programs_own_lists_is_complete() {
    check_lists(&program(Shelves::AtOnce, Shelves::AtOnce), &[BOOKS]).await;
}

#[tokio::test]
#[should_panic(expected = r#"leaves out the lists ["query books"]: add each to LISTS"#)]
async fn a_list_without_a_row_fails() {
    let table = [rest_only("GET /api/v1/books")];
    check_lists(&program(Shelves::AtOnce, Shelves::AtOnce), &table).await;
}

#[tokio::test]
#[should_panic(expected = r#"lists ["GET /api/v1/shelves", "query shelves"], which no module has"#)]
async fn a_row_of_no_list_fails() {
    let table = [BOOKS, list("GET /api/v1/shelves", "shelves")];
    check_lists(&program(Shelves::AtOnce, Shelves::AtOnce), &table).await;
}

/// Those of Bento's modules are in Bento's own tests.
#[tokio::test]
#[should_panic(expected = "\"GET /api/v1/users\", ")]
async fn every_list_is_the_frameworks_too() {
    check_every_list(&program(Shelves::AtOnce, Shelves::AtOnce), &[BOOKS]).await;
}

/// A statement that another thread ran would be missed, and nobody told.
#[tokio::test(flavor = "multi_thread")]
#[should_panic(expected = "a task on another thread would run its statements unseen")]
async fn nothing_is_counted_on_several_threads() {
    every_statement_of(async {}).await;
}

// The tests that need Postgres are in a module named after it, which CI
// selects them by (xtask/src/integrations.rs).
mod postgres {
    use super::*;

    /// The server's own database, where nothing is changed.
    async fn pool() -> PgPool {
        let url = std::env::var("DATABASE_URL").expect("DATABASE_URL");
        PgPool::connect(&url).await.expect("the database")
    }

    async fn run(pool: &PgPool, statement: &'static str) {
        sqlx::query(statement).execute(pool).await.expect(statement);
    }

    /// As another test does, in a thread of its own, for as long as `work`
    /// takes.
    async fn beside_another_test<T>(work: impl Future<Output = T>) -> T {
        let (begun, has_begun) = tokio::sync::oneshot::channel();
        let (end, mut ended) = tokio::sync::oneshot::channel::<()>();
        let other = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("a runtime");
            runtime.block_on(async {
                let pool = pool().await;
                run(&pool, "SELECT 'theirs'").await;
                begun.send(()).expect("the test waits");
                while ended.try_recv().is_err() {
                    run(&pool, "SELECT 'theirs'").await;
                }
            });
        });
        has_begun.await.expect("it runs");
        let done = work.await;
        end.send(()).expect("it still runs");
        other.join().expect("no panic");
        done
    }

    /// Each that the work runs and no other, in their order, though another
    /// thread was the first to run one, which is when tracing asks who wants
    /// to know: those of a task that it spawns too, but what that one runs
    /// once the work is done.
    #[tokio::test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn every_statement_of_a_piece_of_work_is_told() {
        beside_another_test(async {
            let pool = pool().await;
            let in_a_task = pool.clone();

            let mut later = None;
            let ((), queries) = every_statement_of(async {
                run(&pool, "SELECT 1").await;
                let task = tokio::spawn(async move {
                    run(&in_a_task, "SELECT 2").await;
                    in_a_task
                });
                let in_a_task = task.await.expect("no panic");
                run(&pool, "SELECT 1").await;
                // It runs once the test waits for something.
                later = Some(tokio::spawn(async move {
                    run(&in_a_task, "SELECT 3").await;
                }));
            })
            .await;
            later.expect("a task").await.expect("no panic");

            assert_eq!(queries, ["SELECT 1", "SELECT 2", "SELECT 1"]);
            let (_, again) = every_statement_of(run(&pool, "SELECT 4")).await;
            assert_eq!(again, ["SELECT 4"]);
        })
        .await;
    }

    /// Each connection asks Postgres for a type that is new to it, such as an
    /// enum of a module's, so which list that falls to is chance.
    #[tokio::test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn what_sqlx_asks_for_itself_is_not_told() {
        // sqlx does not know the type of a table's name either.
        let query = "SELECT 'pg_class'::regclass";
        let pool = pool().await;
        let (_, queries) = every_statement_of(run(&pool, query)).await;
        assert_eq!(queries, [query]);
    }

    /// Checks the list of a program that asks where its books stand as told,
    /// beside a file that says `counts`. One query of each is whether the
    /// caller's token was revoked.
    fn check(of_the_route: Shelves, of_the_field: Shelves, counts: &str) {
        let folder = tempfile::tempdir().expect("a folder");
        let about = "# How many queries each list makes of its database, however many rows it has
# (server/tests/api/queries.rs). The tests write this file, with DATABASE_URL set:
# UPDATE_SNAPSHOTS=1 cargo test -p server --test api -- --ignored queries
";
        std::fs::write(folder.path().join("queries.txt"), about.to_owned() + counts)
            .expect("the file");
        check_queries(
            &program(of_the_route, of_the_field),
            &[BOOKS],
            folder.path(),
        );
    }

    #[test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    fn a_list_that_asks_once_for_all_its_rows_passes() {
        let counts = "GET /api/v1/books 2\nquery books 2\n";
        check(Shelves::AtOnce, Shelves::AtOnce, counts);
    }

    #[test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    #[should_panic(
        expected = "GET /api/v1/books: 3 queries for 2 rows, and 21 for 20. More often than \
                    before:\n  20 times, not 2: SELECT $1 % 3\n"
    )]
    fn a_route_that_asks_for_each_row_fails() {
        check(Shelves::OneByOne, Shelves::AtOnce, "");
    }

    /// Asked for a second time it makes no query, which must not hide them.
    #[test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    #[should_panic(
        expected = "GET /api/v1/books: 3 queries for 2 rows, and 19 for 20, the first time that \
                    they are asked for. More often than before:\n  18 times, not 2: SELECT $1 % 3\n"
    )]
    fn a_route_that_asks_for_each_row_once_fails() {
        check(Shelves::Kept, Shelves::AtOnce, "");
    }

    /// Nothing names the field: the test selects all that the schema has.
    #[test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    #[should_panic(
        expected = "query books: 3 queries for 2 rows, and 21 for 20. More often than \
                    before:\n  20 times, not 2: SELECT $1 % 3\n"
    )]
    fn a_field_that_asks_for_each_row_fails() {
        check(Shelves::AtOnce, Shelves::OneByOne, "");
    }

    /// As `UPDATE_SNAPSHOTS` says, which has the file written.
    #[test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    fn a_list_that_makes_other_queries_than_the_file_says_fails() {
        let counts = "GET /api/v1/books 1\nGET /api/v1/shelves 3\nquery books 2\n";
        let found = std::panic::catch_unwind(|| check(Shelves::AtOnce, Shelves::AtOnce, counts));
        if std::env::var_os("UPDATE_SNAPSHOTS").is_some() {
            return found.expect("it wrote the file");
        }
        let said = found.expect_err("the file is out of date");
        let said = said.downcast_ref::<String>().expect("a message");
        let start = "server/queries.txt is out of date. How many queries these lists make now:

  GET /api/v1/books: 2, not 1
      SELECT "; // whether the caller's token was revoked
        let end = "
      SELECT book % 3 FROM unnest($1::int[]) AS books (book)
  GET /api/v1/shelves: none, since LISTS has no row for it

If the change is intended, run, with DATABASE_URL set,

    UPDATE_SNAPSHOTS=1 cargo test -p server --test api -- --ignored queries

and commit the updated file.";
        assert!(said.starts_with(start) && said.ends_with(end), "{said}");
    }
}
