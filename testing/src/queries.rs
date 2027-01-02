//! How many queries each list makes, and that it makes no more for more
//! rows.
//!
//! A list that asks the database again for each of its rows answers right,
//! and passes every other test, since those have few rows. It is slow for
//! whoever has many (ADR 0235). So a program's tests keep a row for each
//! [`List`] of its own modules, over REST and GraphQL, which says what makes
//! a row of it. [`check_queries`] asks for each on Postgres when it has 2
//! rows, and again when it has 20, and fails where that takes more queries,
//! with the name of the list and the query that repeats. How many each makes
//! is committed in `server/queries.txt`, so that a review sees a list begin
//! to ask for more.
//!
//! The tests find the lists by their shape, in what the program's OpenAPI
//! document and its GraphQL schema say: a list, or a page of one. One that
//! the table leaves out fails ([`check_lists`]).
//!
//! `server/tests/api/queries.rs` of a project holds its table, and imports
//! everything here. [`every_statement_of`] is for a test of its own: it tells
//! what a request, or anything else, asks of the database.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    fs,
    path::Path,
    pin::Pin,
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
};

use axum::{
    body::Body,
    http::{Method, header},
};
use framework::{Program, Settings};
use serde_json::{Value, json};

pub use platform::testing::every_statement_of;

use crate::{
    Database, Options, PASSWORD, TestApp, TestUser, bearer,
    openapi::{document, operations, resolve},
    refusals::{route, without_modules},
    snapshots,
};

/// How many rows a list has the first time that it is asked for, and the
/// second. Each is a page's size too.
const FEW: usize = 2;
const MANY: usize = 20;

/// How deep the fields go that the tests select, as deep as the API lets
/// them.
const MAX_DEPTH: usize = 10;

/// What the tests run, to write `server/queries.txt` anew.
const UPDATE: &str = "UPDATE_SNAPSHOTS=1 cargo test -p server --test api -- --ignored queries";

/// What makes something: the method and the path, with the body, if it has
/// one, in JSON. An admin sends it.
///
/// In it, `<n>` stands for a number that no other row has, `<admin>` for the
/// id of the admin, who also asks for each list, `<user>` for that of
/// somebody else, and `<password>` for a password that an account may have.
/// `<parent>` stands for the id of what the last request of [`List::after`]
/// made, and `<made>` for that of what the request before it made, of those
/// that make one row.
pub type Request = (&'static str, Option<&'static str>);

/// Makes the row of this number, where no request can. Its number is one that
/// no other row has.
pub type MakeRow = for<'a> fn(&'a World, usize) -> Pin<Box<dyn Future<Output = ()> + 'a>>;

/// A list of the API: the REST route, and the GraphQL field that answers the
/// same, with what makes its rows.
#[derive(Clone, Copy)]
pub struct List {
    /// The method and the path, as `GET /api/v1/orders`.
    rest: Option<&'static str>,
    /// The field, with the arguments that it must be given, as
    /// `groupMembers(group: "staff")`.
    graphql: Option<&'static str>,
    after: &'static [Request],
    rows: Rows,
    /// The most rows that it ever has, if it has such a number.
    at_most: usize,
}

#[derive(Clone, Copy)]
enum Rows {
    MadeBy(&'static [Request]),
    Made(MakeRow),
    /// The code says which there are, and why.
    Set(#[expect(dead_code, reason = "for whoever reads the table")] &'static str),
}

/// A row of the table: `rest` is the request for a list, a method and a path,
/// and `graphql` the field that answers the same. Of a field, the tests
/// select everything that needs no argument, in depth, so that they also see
/// what one of them loads for each row. Give one that needs another selection
/// its own: `search(text: "a") { ... on Book { title } }`.
///
/// Say what makes its rows, with [`List::rows`] or [`List::rows_made_by`].
pub const fn list(rest: &'static str, graphql: &'static str) -> List {
    List {
        rest: Some(rest),
        graphql: Some(graphql),
        after: &[],
        rows: Rows::MadeBy(&[]),
        at_most: usize::MAX,
    }
}

/// The same, for a route that no field answers the same as.
pub const fn rest_only(rest: &'static str) -> List {
    List {
        graphql: None,
        ..list(rest, "")
    }
}

/// The same, for a field that no route answers the same as.
pub const fn graphql_only(graphql: &'static str) -> List {
    List {
        rest: None,
        ..list("", graphql)
    }
}

impl List {
    /// The list, once an admin has sent these, one time: what its rows need,
    /// such as a group for its members, or a feature turned on.
    pub const fn after(self, requests: &'static [Request]) -> Self {
        Self {
            after: requests,
            ..self
        }
    }

    /// The list, which has one more row each time that an admin has sent
    /// these.
    ///
    /// Give each row what it refers to of its own, such as another customer
    /// for each order, where the API lets it: a list that asks once for each
    /// different customer, and not for each order, passes with 20 orders of
    /// one customer.
    pub const fn rows(self, requests: &'static [Request]) -> Self {
        Self {
            rows: Rows::MadeBy(requests),
            ..self
        }
    }

    /// The list, whose rows no request makes: `make` makes one, as the
    /// system or a job would.
    pub const fn rows_made_by(self, make: MakeRow) -> Self {
        Self {
            rows: Rows::Made(make),
            ..self
        }
    }

    /// The list, whose rows are in the code, for which `reason` says what
    /// they are: no data makes it longer. How many queries it makes is kept
    /// all the same.
    pub const fn rows_in_the_code(self, reason: &'static str) -> Self {
        Self {
            rows: Rows::Set(reason),
            ..self
        }
    }

    /// The list, which never has more rows than `max`, as the domain says,
    /// 2 at least: it is asked for with one row, and with `max`.
    pub const fn at_most(self, max: usize) -> Self {
        Self {
            at_most: max,
            ..self
        }
    }

    /// Its name, for a failure that is about neither request alone.
    fn name(&self) -> &'static str {
        self.rest.or(self.graphql).unwrap_or_default()
    }
}

/// What makes the rows that no request makes ([`List::rows_made_by`]).
pub struct World {
    pub app: TestApp,
    /// Asks for each list.
    pub admin: TestUser,
    pub user: TestUser,
    /// The address of the database that all of it is in.
    pub database_url: String,
}

/// Fails unless each list of the program's own modules is one of `lists`, and
/// each of `lists` is there.
pub async fn check_lists(program: &Program, lists: &[List]) {
    let all = Api::of(program).await;
    let others = Api::of(&without_modules(program)).await.names();
    all.check_listed(&(&all.names() - &others), lists);
}

/// The same for each list of the framework's modules too, whose rows Bento's
/// own tests keep.
pub async fn check_every_list(program: &Program, lists: &[List]) {
    let all = Api::of(program).await;
    all.check_listed(&all.names(), lists);
}

/// Asks for each of `lists` on Postgres, with few rows, and again with more.
/// Fails where that takes more queries, and then unless `queries.txt` in
/// `folder`, which is the `server` crate's own (`env!("CARGO_MANIFEST_DIR")`),
/// says how many each makes. With `UPDATE_SNAPSHOTS` set it writes the file
/// instead, and so it does where there is none yet, but not in CI.
///
/// Call it from a `#[test]`, not an async one: it has a runtime of one
/// thread, so that it sees each query, and a database of its own, next to
/// `DATABASE_URL`'s.
///
/// # Panics
///
/// As it fails, and where `DATABASE_URL` names no Postgres server that it can
/// make a database in.
pub fn check_queries(program: &Program, lists: &[List], folder: impl AsRef<Path>) {
    let server = std::env::var("DATABASE_URL").expect("DATABASE_URL, of a Postgres server");
    // A test binary may have more than one such test.
    static DATABASES: AtomicUsize = AtomicUsize::new(0);
    let name = format!("queries_{}", DATABASES.fetch_add(1, Relaxed));
    let database = Database::create(&name, &server);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime");

    let asked = runtime.block_on(ask_for_each(program, lists, &database.url));

    let repeating: Vec<String> = asked.iter().filter_map(Asked::repeats).collect();
    assert!(
        repeating.is_empty(),
        "a list asks the database again for each of its rows. Load what they all need in one \
         query, such as with `WHERE id = ANY($1)`.\n\n{}",
        repeating.join("\n")
    );
    let path = folder.as_ref().join("queries.txt");
    let committed = fs::read_to_string(&path).unwrap_or_default();
    snapshots::check(
        &path,
        &written(&asked),
        UPDATE,
        &format!(
            "server/queries.txt is out of date. How many queries these lists make now:\n\n{}\n\
             If the change is intended, run, with DATABASE_URL set,",
            changes(&asked, &committed)
        ),
    );
}

/// Signs up who asks, on a database of their own, and asks for each list.
async fn ask_for_each(program: &Program, lists: &[List], database_url: &str) -> Vec<Asked> {
    let api = Api::of(program).await;
    let options = Options {
        // So many sign up from one address.
        settings: Settings::for_tests().with_attempt_limits(|limits| {
            limits.sign_up = Default::default();
        }),
        ..Options::default()
    };
    let app = TestApp::on_postgres(program, database_url, options).await;
    let admin = app.admin("admin@example.com").await;
    let (user, queries) = every_statement_of(app.sign_up("user@example.com")).await;
    assert!(
        !queries.is_empty(),
        "no query of a sign-up was seen, so none of a list would be: something keeps sqlx from \
         logging them"
    );
    let mut rows = Filling {
        world: World {
            app,
            admin,
            user,
            database_url: database_url.to_owned(),
        },
        numbered: 0,
    };

    let mut asked = Vec::new();
    for list in lists {
        asked.extend(rows.ask_for(list, &api).await);
    }
    asked.sort_unstable_by(|one, other| one.name.cmp(&other.name));
    asked
}

/// The world that the lists are asked for in, as their rows are made.
struct Filling {
    world: World,
    /// What `<n>` stands for.
    numbered: usize,
}

impl Filling {
    /// Asks for `list`, over REST and GraphQL, with few rows, and then with
    /// more.
    async fn ask_for(&mut self, list: &List, api: &Api) -> Vec<Asked> {
        self.numbered += 1;
        let parent = self.send(list.after, "").await;
        let fill = |text: &str| self.fill(text, &parent, "");
        let mut requests = Vec::new();
        if let Some(rest) = list.rest {
            requests.push(api.rest(rest, &fill(rest)));
        }
        if let Some(graphql) = list.graphql {
            requests.push(api.graphql(&fill(graphql)));
        }

        let sizes = match list.rows {
            Rows::Set(_) => vec![0],
            _ => vec![FEW.min(list.at_most - 1), MANY.min(list.at_most)],
        };
        let mut asked: Vec<Asked> = Vec::new();
        let mut has = 0;
        for size in sizes {
            while has < size {
                self.make_row(list, &parent).await;
                has += 1;
            }
            // The jobs that making them queued, which no request waits for.
            self.world.app.modules().queue.settled().await;
            for (at, request) in requests.iter().enumerate() {
                let (rows, cold) = self.ask(request, size).await;
                let (_, warm) = self.ask(request, size).await;
                let answer = Answer { rows, cold, warm };
                match asked.get_mut(at) {
                    None => asked.push(Asked {
                        name: request.name.clone(),
                        few: answer,
                        many: None,
                    }),
                    Some(asked) => asked.many = Some(answer),
                }
            }
        }
        for Asked { name, few, many } in &asked {
            let Some(many) = many else {
                continue;
            };
            assert!(
                many.rows > few.rows,
                "{name}: it has {}, and {} once there are more. Say in LISTS what makes a row \
                 that an admin sees there",
                count(few.rows, "row", "rows"),
                many.rows
            );
        }
        asked
    }

    /// Sends `request` for `size` rows, and returns how many came, with the
    /// queries that it made.
    async fn ask(&self, request: &Ask, size: usize) -> (usize, Vec<String>) {
        let World { app, admin, .. } = &self.world;
        let text = request.text.replace("<size>", &size.to_string());
        let (answer, queries) = if request.is_graphql {
            every_statement_of(app.graphql_as(admin, &text, json!({}))).await
        } else {
            let (answer, queries) = every_statement_of(app.get_as(admin, &text)).await;
            assert!(answer.status.is_success(), "{}: {answer:?}", request.name);
            (answer.body, queries)
        };
        assert!(
            answer.get("errors").is_none(),
            "{}: {text}: {}",
            request.name,
            answer["errors"]
        );
        let rows = items(&answer, request.is_graphql);
        let rows = rows.unwrap_or_else(|| panic!("{}: it answered no list", request.name));
        assert!(
            rows.len() >= size,
            "{}: {size} were made, and it has {}. Say in LISTS what makes a row that an admin \
             sees there",
            request.name,
            count(rows.len(), "row", "rows")
        );
        (rows.len(), queries)
    }

    async fn make_row(&mut self, list: &List, parent: &str) {
        self.numbered += 1;
        match list.rows {
            Rows::MadeBy(requests) => {
                assert!(
                    !requests.is_empty(),
                    "{}: LISTS does not say what makes its rows",
                    list.name()
                );
                self.send(requests, parent).await;
            }
            Rows::Made(make) => make(&self.world, self.numbered).await,
            Rows::Set(_) => {}
        }
    }

    /// Sends `requests` as the admin, in order, and returns the id of what
    /// the last made that has one.
    async fn send(&self, requests: &[Request], parent: &str) -> String {
        let World { app, admin, .. } = &self.world;
        let mut made = String::new();
        for (request, body) in requests {
            let request = self.fill(request, parent, &made);
            let (method, path) = request.split_once(' ').expect("a method and a path");
            let mut headers = vec![(header::AUTHORIZATION, bearer(admin))];
            if body.is_some() {
                headers.push((header::CONTENT_TYPE, "application/json".to_owned()));
            }
            let body = self.fill(body.unwrap_or_default(), parent, &made);
            let method = Method::from_bytes(method.as_bytes()).expect("a method");
            let answer = app.send_raw(method, path, Body::from(body), &headers).await;
            let answer = answer.json_or_null();
            assert!(answer.status.is_success(), "{request}: {answer:?}");
            if let Some(id) = answer.body["id"].as_str() {
                id.clone_into(&mut made);
            }
        }
        made
    }

    /// `text`, with what each name in it stands for.
    fn fill(&self, text: &str, parent: &str, made: &str) -> String {
        let World { admin, user, .. } = &self.world;
        [
            ("<n>", self.numbered.to_string().as_str()),
            ("<admin>", &admin.id),
            ("<user>", &user.id),
            ("<password>", PASSWORD),
            ("<parent>", parent),
            ("<made>", made),
        ]
        .into_iter()
        .fold(text.to_owned(), |text, (name, value)| {
            text.replace(name, value)
        })
    }
}

/// The rows of an answer: a list, or a page of one.
fn items(answer: &Value, is_graphql: bool) -> Option<&Vec<Value>> {
    let answer = if is_graphql {
        answer["data"].as_object()?.values().next()?
    } else {
        answer
    };
    let nodes = ["items", "nodes", "edges"].map(|name| &answer[name]);
    [answer].into_iter().chain(nodes).find_map(Value::as_array)
}

/// What a list asked of the database.
struct Asked {
    /// `GET /api/v1/orders`, or `query orders`.
    name: String,
    /// While it had few rows.
    few: Answer,
    /// Once it had more, if it ever has.
    many: Option<Answer>,
}

/// What a list answered with, each of the two times that it was asked for.
struct Answer {
    /// How many rows came.
    rows: usize,
    /// The queries of the first time.
    cold: Vec<String>,
    /// Those of the second.
    warm: Vec<String>,
}

impl Answer {
    /// The queries that the list itself makes: those of the time with fewer.
    /// What the server reads again now and then, such as the versions of a
    /// module's key once a minute, falls to whichever list comes next, and
    /// so to one of the two at most.
    fn queries(&self) -> &[String] {
        if self.warm.len() < self.cold.len() {
            &self.warm
        } else {
            &self.cold
        }
    }
}

impl Asked {
    /// What to say of a list that made more queries for more rows.
    fn repeats(&self) -> Option<String> {
        let (few, many) = (&self.few, self.many.as_ref()?);
        let more = many.rows - few.rows;
        let (before, after, when) = if many.queries().len() > few.queries().len() {
            (few.queries(), many.queries(), "")
        } else if more >= MANY - FEW && repeats_for(more, &few.cold, &many.cold) {
            // It keeps in the process what it asked for each row.
            (
                &*few.cold,
                &*many.cold,
                ", the first time that they are asked for",
            )
        } else {
            return None;
        };
        let mut text = format!(
            "{}: {} for {}, and {} for {}{when}. More often than before:\n",
            self.name,
            count(before.len(), "query", "queries"),
            count(few.rows, "row", "rows"),
            after.len(),
            many.rows
        );
        let before = times(before);
        for (query, times) in times(after) {
            let before = before.get(query).copied().unwrap_or_default();
            if times > before {
                let _ = writeln!(text, "  {times} times, not {before}: {}", one_line(query));
            }
        }
        Some(text)
    }
}

/// Whether one query was made for each of `more` rows, of `after`, and not as
/// often before them.
fn repeats_for(more: usize, before: &[String], after: &[String]) -> bool {
    let before = times(before);
    times(after).into_iter().any(|(query, times)| {
        times >= more && times > before.get(query).copied().unwrap_or_default()
    })
}

/// `1 query`, or `2 queries`.
fn count(number: usize, one: &str, many: &str) -> String {
    format!("{number} {}", if number == 1 { one } else { many })
}

/// How often each query was made.
fn times(queries: &[String]) -> BTreeMap<&str, usize> {
    queries.iter().fold(BTreeMap::new(), |mut times, query| {
        *times.entry(query.as_str()).or_default() += 1;
        times
    })
}

/// A query, as a failure prints it.
fn one_line(query: &str) -> String {
    const LONGEST: usize = 300;
    let line = query.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(LONGEST) {
        Some((end, _)) => format!("{} …", &line[..end]),
        None => line,
    }
}

/// The text of `server/queries.txt`.
fn written(asked: &[Asked]) -> String {
    let mut text = format!(
        "# How many queries each list makes of its database, however many rows it has\n\
         # (server/tests/api/queries.rs). The tests write this file, with DATABASE_URL set:\n\
         # {UPDATE}\n"
    );
    for asked in asked {
        let _ = writeln!(text, "{} {}", asked.name, asked.few.queries().len());
    }
    text
}

/// Each list that is not as `committed` says, a line for each, with the
/// queries of one that makes more of them.
fn changes(asked: &[Asked], committed: &str) -> String {
    let mut before: BTreeMap<&str, &str> = committed
        .lines()
        .filter(|line| !line.starts_with('#'))
        .filter_map(|line| line.rsplit_once(' '))
        .collect();
    let mut text = String::new();
    for asked in asked {
        let now = asked.few.queries().len();
        let was = before.remove(asked.name.as_str());
        if was == Some(now.to_string().as_str()) {
            continue;
        }
        let _ = match was {
            Some(was) => writeln!(text, "  {}: {now}, not {was}", asked.name),
            None => writeln!(
                text,
                "  {}: {now}, and the file has no line for it",
                asked.name
            ),
        };
        if was.is_some_and(|was| was.parse().is_ok_and(|was: usize| was < now)) {
            for query in asked.few.queries() {
                let _ = writeln!(text, "      {}", one_line(query));
            }
        }
    }
    for name in before.keys() {
        let _ = writeln!(text, "  {name}: none, since LISTS has no row for it");
    }
    if text.is_empty() {
        text.push_str("  the text around its lines\n");
    }
    text
}

/// How to ask for a list.
struct Ask {
    /// As [`Asked::name`].
    name: String,
    /// The path, or the operation. `<size>` stands for how many rows a page
    /// has.
    text: String,
    is_graphql: bool,
}

/// What a program's document and its schema say of its lists.
struct Api {
    /// Each REST route that answers a list, and whether it is read a page at
    /// a time.
    routes: BTreeMap<String, bool>,
    /// The fields of `Query` that answer one, by name.
    fields: BTreeMap<String, Value>,
    /// The types of the schema, by name.
    types: BTreeMap<String, Value>,
}

impl Api {
    async fn of(program: &Program) -> Self {
        let document = document(program).await;
        let routes = operations(&document)
            .into_iter()
            .filter(|(_, method, operation)| method == "get" && is_list(&document, operation))
            .map(|(path, _, operation)| {
                let parameters = operation["parameters"].as_array().into_iter().flatten();
                let mut names = parameters.map(|parameter| &resolve(&document, parameter)["name"]);
                (format!("GET {path}"), names.any(|name| name == "limit"))
            })
            .collect();

        let options = Options {
            introspection: true,
            ..Options::default()
        };
        let app = TestApp::with(program, options).await;
        let schema = app.graphql(INTROSPECTION, json!({})).await;
        let schema = &schema["data"]["__schema"];
        let types: BTreeMap<String, Value> = by_name(&schema["types"]);
        let query = schema["queryType"]["name"].as_str().expect("its queries");
        let mut fields = by_name(&types[query]["fields"]);
        fields.retain(|_, field| match &unwrapped(&field["type"])["kind"] {
            kind if kind == "LIST" => true,
            _ => {
                let answer = by_name(&types[base(&field["type"])]["fields"]);
                answer.contains_key("pageInfo")
            }
        });
        Self {
            routes,
            fields,
            types,
        }
    }

    /// The lists, each as [`Asked::name`].
    fn names(&self) -> BTreeSet<String> {
        let fields = self.fields.keys().map(|field| format!("query {field}"));
        self.routes.keys().cloned().chain(fields).collect()
    }

    /// Fails, naming them, unless `lists` are every one of `own`, and nothing
    /// that the API has not.
    fn check_listed(&self, own: &BTreeSet<String>, lists: &[List]) {
        let listed: BTreeSet<String> = lists
            .iter()
            .flat_map(|list| {
                let rest = list.rest.map(|rest| self.route(rest));
                let graphql = list.graphql.map(|text| format!("query {}", field(text)));
                rest.into_iter().chain(graphql)
            })
            .collect();
        let missing: Vec<&String> = own.difference(&listed).collect();
        assert!(
            missing.is_empty(),
            "server/tests/api/queries.rs leaves out the lists {missing:?}: add each to LISTS, \
             with the requests that make a row of it, then run, with DATABASE_URL set,\n\n    \
             {UPDATE}\n\nand commit server/queries.txt."
        );
        let all = self.names();
        let unknown: Vec<&String> = listed.difference(&all).collect();
        assert!(
            unknown.is_empty(),
            "server/tests/api/queries.rs lists {unknown:?}, which no module has, or which is no \
             list"
        );
    }

    /// The route that `request` reaches, as `GET /api/v1/groups/{group}`.
    fn route(&self, request: &str) -> String {
        route(&self.routes.keys().cloned().collect(), request)
    }

    /// How to ask for the list `listed`, a row's, with what its names stand
    /// for in `request`.
    fn rest(&self, listed: &str, request: &str) -> Ask {
        let name = self.route(listed);
        let (_, path) = request.split_once(' ').expect("a method and a path");
        let paged = *self
            .routes
            .get(&name)
            .unwrap_or_else(|| panic!("{name} answers no list"));
        let and = if path.contains('?') { '&' } else { '?' };
        Ask {
            text: if paged {
                format!("{path}{and}limit=<size>")
            } else {
                path.to_owned()
            },
            name,
            is_graphql: false,
        }
    }

    /// The same for a field, with everything selected that it answers, unless
    /// `text` has a selection.
    fn graphql(&self, text: &str) -> Ask {
        let name = field(text);
        let of = self
            .fields
            .get(name)
            .unwrap_or_else(|| panic!("the field {name} answers no list"));
        let selection = if text.ends_with('}') {
            String::new()
        } else {
            self.selection(&of["type"], &[])
        };
        let paged = by_name(&of["args"]).contains_key("first");
        let rest = &text[name.len()..];
        let call = match rest.strip_prefix('(') {
            _ if !paged => text.to_owned(),
            Some(arguments) => format!("{name}(first: <size>, {arguments}"),
            None => format!("{name}(first: <size>){rest}"),
        };
        Ask {
            name: format!("query {name}"),
            text: format!("{{ {call} {selection} }}"),
            is_graphql: true,
        }
    }

    /// Selects each field of `answer`, a type, that needs no argument, with
    /// what it holds, but not a type in itself, which would never end.
    /// `within` are the types that it is in.
    fn selection(&self, answer: &Value, within: &[&str]) -> String {
        let name = base(answer);
        let fields = by_name(&self.types[name]["fields"]);
        if fields.is_empty() {
            // A number, a text, one of some names.
            return match &self.types[name]["kind"] {
                kind if kind == "UNION" => "{ __typename }".to_owned(),
                _ => String::new(),
            };
        }
        let within = [within, &[name]].concat();
        let mut selected = String::from("{ __typename");
        for (field, of) in &fields {
            let needs_one = of["args"].as_array().into_iter().flatten().any(|argument| {
                argument["type"]["kind"] == "NON_NULL" && argument["defaultValue"].is_null()
            });
            let answer = base(&of["type"]);
            let holds_more = !by_name(&self.types[answer]["fields"]).is_empty();
            let too_deep = holds_more && (within.len() + 2 > MAX_DEPTH || within.contains(&answer));
            // The rows of a page, twice.
            let again = field == "edges" && fields.contains_key("nodes");
            if needs_one || too_deep || again {
                continue;
            }
            let _ = write!(
                selected,
                " {field} {}",
                self.selection(&of["type"], &within)
            );
        }
        selected + " }"
    }
}

/// Asks for every type of a schema, and each field's, those included that
/// are still served for a while (ADR 0037). A list of a list of things that
/// are never null is five deep.
const INTROSPECTION: &str = "
    query {
        __schema {
            queryType { name }
            types {
                name
                kind
                fields(includeDeprecated: true) {
                    name
                    args { name defaultValue type { kind } }
                    type { ...Wrapped }
                }
            }
        }
    }
    fragment Wrapped on __Type {
        kind name ofType { kind name ofType { kind name ofType { kind name ofType { kind name } } } }
    }";

/// Each of `things`, which have a `name`, by it.
fn by_name(things: &Value) -> BTreeMap<String, Value> {
    let things = things.as_array().into_iter().flatten();
    things
        .filter_map(|thing| Some((thing["name"].as_str()?.to_owned(), thing.clone())))
        .collect()
}

/// A type of the schema, whether it may be null or not.
fn unwrapped(of: &Value) -> &Value {
    if of["kind"] == "NON_NULL" {
        &of["ofType"]
    } else {
        of
    }
}

/// The name of the type that `of` is, or is a list of.
fn base(of: &Value) -> &str {
    match of["name"].as_str() {
        Some(name) => name,
        None => base(&of["ofType"]),
    }
}

/// The field that `text` names, with its arguments or without.
fn field(text: &str) -> &str {
    let end = text.find(|letter: char| !letter.is_alphanumeric() && letter != '_');
    &text[..end.unwrap_or(text.len())]
}

/// Whether `operation` of `document` answers a list, or a page of one.
fn is_list(document: &Value, operation: &Value) -> bool {
    let answer = resolve(document, &operation["responses"]["200"]);
    holds_a_list(document, &answer["content"]["application/json"]["schema"])
}

/// The same of a schema, or of one that it is put together from, as a page
/// with something beside it is, by `#[serde(flatten)]`.
fn holds_a_list(document: &Value, schema: &Value) -> bool {
    let schema = resolve(document, schema);
    let items = resolve(document, &schema["properties"]["items"]);
    let mut parts = schema["allOf"].as_array().into_iter().flatten();
    schema["type"] == "array"
        || items["type"] == "array"
        || parts.any(|part| holds_a_list(document, part))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An answer of `rows` rows, whose queries were these, `,` between two,
    /// the first time and the second.
    fn answer(rows: usize, cold: &str, warm: &str) -> Answer {
        let queries = |text: &str| text.split_terminator(',').map(str::to_owned).collect();
        Answer {
            rows,
            cold: queries(cold),
            warm: queries(warm),
        }
    }

    fn said_of(few: Answer, many: Answer) -> Option<String> {
        let list = Asked {
            name: "query books".to_owned(),
            few,
            many: Some(many),
        };
        list.repeats()
    }

    #[test]
    fn what_the_server_reads_again_now_and_then_is_no_query_of_the_list() {
        let page = "the page";
        let keys = "BEGIN,a key,COMMIT,another key,COMMIT,the page";
        for (few, many) in [
            (answer(2, page, page), answer(20, page, page)),
            (answer(2, page, page), answer(20, keys, page)),
            (answer(2, page, page), answer(20, page, keys)),
            (answer(2, keys, page), answer(20, page, page)),
            (answer(2, page, keys), answer(20, keys, page)),
        ] {
            assert_eq!(few.queries(), [page]);
            assert_eq!(said_of(few, many), None);
        }
    }

    #[test]
    fn a_query_for_each_row_is_told_though_the_process_keeps_what_it_read() {
        let each = |times: usize| "a shelf,".repeat(times);
        let said = said_of(
            answer(2, &each(2), &each(2)),
            answer(20, &each(20), &each(20)),
        );
        let twenty = "query books: 2 queries for 2 rows, and 20 for 20. More often than before:\n  \
                      20 times, not 2: a shelf\n";
        assert_eq!(said.as_deref(), Some(twenty));

        // Of the 20, it has read 2 already.
        let said = said_of(answer(2, &each(2), ""), answer(20, &each(18), ""));
        let kept = "query books: 2 queries for 2 rows, and 18 for 20, the first time that they \
                    are asked for. More often than before:\n  18 times, not 2: a shelf\n";
        assert_eq!(said.as_deref(), Some(kept));
    }

    #[test]
    fn a_page_is_a_list_whatever_stands_beside_it() {
        let document = json!({ "components": { "schemas": {
            "Books": { "type": "array", "items": { "type": "object" } },
            "Page": { "type": "object", "properties": {
                "items": { "$ref": "#/components/schemas/Books" },
                "nextCursor": { "type": ["string", "null"] },
            } },
            "Counted": { "allOf": [
                { "$ref": "#/components/schemas/Page" },
                { "type": "object", "properties": { "total": { "type": "integer" } } },
            ] },
            "Book": { "type": "object", "properties": {
                "authors": { "type": "array", "items": { "type": "string" } },
            } },
        } } });
        let answers = |schema: &str| {
            let schema = json!({ "$ref": format!("#/components/schemas/{schema}") });
            let content = json!({ "application/json": { "schema": schema } });
            json!({ "responses": { "200": { "content": content } } })
        };

        for list in ["Books", "Page", "Counted"] {
            assert!(is_list(&document, &answers(list)), "{list}");
        }
        assert!(!is_list(&document, &answers("Book")));
        assert!(!is_list(&document, &json!({ "responses": { "204": {} } })));
    }

    /// Of a field that is read a page at a time.
    #[test]
    fn a_page_is_asked_for_beside_the_fields_own_arguments_and_nowhere_else() {
        let named = |name: &str| json!({ "kind": "OBJECT", "name": name, "ofType": null });
        let books =
            json!({ "name": "books", "args": [{ "name": "first" }], "type": named("Books") });
        let id = json!({ "name": "id", "args": [], "type": named("Int") });
        let types = json!([
            { "name": "Books", "kind": "OBJECT", "fields": [id] },
            { "name": "Int", "kind": "SCALAR", "fields": null },
        ]);
        let api = Api {
            routes: BTreeMap::new(),
            fields: BTreeMap::from([("books".to_owned(), books)]),
            types: by_name(&types),
        };

        for (row, asked) in [
            ("books", "{ books(first: <size>) { __typename id  } }"),
            (
                r#"books(of: "ada")"#,
                r#"{ books(first: <size>, of: "ada") { __typename id  } }"#,
            ),
            (
                "books { nodes { near(away: 1) } }",
                "{ books(first: <size>) { nodes { near(away: 1) } }  }",
            ),
            (
                r#"books(of: "ada") { nodes { near(away: 1) } }"#,
                r#"{ books(first: <size>, of: "ada") { nodes { near(away: 1) } }  }"#,
            ),
        ] {
            assert_eq!(api.graphql(row).text, asked, "{row}");
        }
    }
}
