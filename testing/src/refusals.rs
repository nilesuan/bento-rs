//! What every REST route and GraphQL field asks its `Authorizer` for, and
//! that each refuses a caller whom no policy allows it, and changes nothing.
//!
//! `cargo xtask architecture` checks that a use case asks (ADR 0080), but not
//! what. One that asks for the wrong action, for the right one on the wrong
//! resource, or only after it has changed something lets a caller do what no
//! policy allows, and only a request shows it. So a program's tests keep a
//! [`Table`] with a row for each action that a route and its field ask for:
//! a caller who may do everything else is refused, and one who may do what
//! the rows say, and no more, is let through. An action, a route or a field
//! of the program's own modules that the table leaves out fails.
//!
//! `server/tests/api/refusals.rs` of a project holds its table, and imports
//! everything here: what a row is written with, and [`json`] for the bodies
//! that make what the rows name.

use std::{collections::BTreeSet, ops::Deref};

use axum::{
    body::Body,
    http::{Method, header},
};
use framework::{Bento, Program};
use kernel::URN_PREFIX;
use serde_json::Value;
use tokio::task::JoinSet;
use uuid::Uuid;

pub use serde_json::json;

pub use Refusal::{Denied, Hidden, HiddenUnlessReadable};

use crate::{
    Options, PASSWORD, TestApp, TestResponse, TestUser, bearer, names,
    openapi::{document, operations},
};

/// A REST route, and the GraphQL field that does the same, with one action
/// that they ask for. A route that asks for two has a row for each.
///
/// In what it sends, and in the resource, `<order>` and the like stand for
/// the ids that the [`World`] gives. Besides those, `<owner>` stands for the
/// user whose things they are, `<plain>`, `<broad>` and `<allowed>` for those
/// who send the requests, `<caller>` for the email of the one who does,
/// `<password>` for the password that each of them has, and `<new password>`
/// for one that nobody has.
#[derive(Clone, Copy)]
pub struct Ask {
    action: &'static str,
    /// The resource it is asked on, after `urn:bento::`: someone else's, every
    /// one of a type (`orders:order/*`), the caller's own, or the one that the
    /// request makes (`files:file/<new>`).
    resource: &'static str,
    refusal: Refusal,
    /// The method and the path.
    rest: &'static str,
    /// The route's body, if it takes one.
    body: Option<&'static str>,
    /// `None` where only REST does it.
    graphql: Option<&'static str>,
    /// The built-in policy that allows every user this, if one does. It is
    /// detached first.
    self_service: Option<&'static str>,
}

/// How a use case refuses: which of the `Authorizer`'s methods it asks with.
#[derive(Clone, Copy)]
pub enum Refusal {
    /// `authorize`: 403.
    Denied,
    /// `authorize_or_hide`: 404 with this code, as if there were no such
    /// resource.
    Hidden(&'static str),
    /// `authorize_or_hide_unless_readable`: the same 404, but 403 for a
    /// caller who may read the resource.
    HiddenUnlessReadable(&'static str),
}

/// A row: `action` is asked on `resource`, which is what follows
/// `urn:bento::`, by the request `rest`, a method and a path, and by the
/// operation `graphql`, which does the same.
pub const fn ask(
    action: &'static str,
    resource: &'static str,
    refusal: Refusal,
    rest: &'static str,
    graphql: &'static str,
) -> Ask {
    Ask {
        graphql: Some(graphql),
        ..rest_only(action, resource, refusal, rest)
    }
}

/// The same, for a route that no field does the same as.
pub const fn rest_only(
    action: &'static str,
    resource: &'static str,
    refusal: Refusal,
    rest: &'static str,
) -> Ask {
    Ask {
        action,
        resource,
        refusal,
        rest,
        body: None,
        graphql: None,
        self_service: None,
    }
}

impl Ask {
    /// The row, whose route takes `body`, in JSON.
    pub const fn with_body(self, body: &'static str) -> Self {
        Self {
            body: Some(body),
            ..self
        }
    }

    /// The row, whose action the built-in `policy` allows every user: it is
    /// detached before the request, so that nothing but the callers' own
    /// policies decides.
    pub const fn allowed_to_all_by(self, policy: &'static str) -> Self {
        Self {
            self_service: Some(policy),
            ..self
        }
    }
}

/// What a program's tests know of what its API asks: the constants of
/// `server/tests/api/refusals.rs`.
#[derive(Clone, Copy)]
pub struct Table {
    /// `ASKS`: a row for each action that a route and its field ask for.
    pub asks: &'static [Ask],
    /// `NO_REQUEST_ASKS`: the actions that no request asks for, such as
    /// those that only the system or a bridge asks for, each with the reason
    /// (ADR 0033).
    pub no_request_asks: &'static [(&'static str, &'static str)],
    /// `ASK_FOR_NOTHING`: the routes that ask for no action, and their
    /// GraphQL fields, each with the reason.
    pub ask_for_nothing: &'static [(&'static str, Option<&'static str>, &'static str)],
    /// `SETUP`: what an admin sends before each request, the method and the
    /// path, with the body: what the rows need besides what the [`World`]
    /// holds, such as a feature turned on.
    pub setup: &'static [(&'static str, Option<&'static str>)],
    /// `STATE`: the paths that an admin reads before and after the requests,
    /// to see what they changed.
    pub state: &'static [&'static str],
}

/// Which of a program's modules a [`Table`] must be complete for.
#[derive(Clone, Copy, PartialEq)]
enum Modules {
    /// The program's own: what it has and the framework alone has not.
    Own,
    /// The framework's as well.
    All,
}

impl Table {
    /// Sends each row's requests, over REST and over GraphQL, each to a
    /// `world` of its own, first as callers whom no policy allows what the
    /// row says, and then as one whom a policy does. Fails, saying what was
    /// wrong, unless the first are refused, as the row says, and change
    /// nothing, and the last is let through. Call it from a
    /// `#[tokio::test(flavor = "multi_thread")]`.
    pub async fn check_requests<Made>(self, world: fn() -> Made)
    where
        Made: Future<Output = World> + Send + 'static,
    {
        let mut checks = JoinSet::new();
        for ask in self.asks {
            for request in ask.requests() {
                checks.spawn(async move { self.check(world().await, ask, request).await });
            }
        }

        let answers = checks.join_all().await;

        let mut wrong: Vec<String> = answers.into_iter().filter_map(Result::err).collect();
        wrong.sort_unstable();
        assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
    }

    /// Fails unless a request asks for each action that the program's own
    /// modules declare, or the table says why none does.
    pub fn check_actions(&self, program: &Program) {
        self.check_actions_of(Modules::Own, program);
    }

    /// The same for each action of the framework's modules too, whose rows
    /// Bento's own tests keep.
    pub fn check_every_action(&self, program: &Program) {
        self.check_actions_of(Modules::All, program);
    }

    fn check_actions_of(&self, modules: Modules, program: &Program) {
        let all = actions(program);
        let own = match modules {
            Modules::Own => &all - &actions(&without_modules(program)),
            Modules::All => all.clone(),
        };
        let asked = self.asks.iter().map(|ask| ask.action);
        let listed = asked
            .chain(self.no_request_asks.iter().map(|(action, _)| *action))
            .map(str::to_owned)
            .collect();
        let fix = "add to ASKS the requests that ask for each, or, if none does, add it to \
                   NO_REQUEST_ASKS with the reason";
        assert_listed("actions", &own, &all, &listed, fix);
    }

    /// Fails unless each route and field of the program's own modules has a
    /// row, or the table says why it asks for nothing: two routes can ask for
    /// one action, and either can ask for it wrongly.
    pub async fn check_routes_and_fields(&self, program: &Program) {
        self.check_routes_and_fields_of(Modules::Own, program).await;
    }

    /// The same for each route and field of the framework's modules too,
    /// whose rows Bento's own tests keep.
    pub async fn check_every_route_and_field(&self, program: &Program) {
        self.check_routes_and_fields_of(Modules::All, program).await;
    }

    async fn check_routes_and_fields_of(&self, modules: Modules, program: &Program) {
        let (routes, fields) = (routes(program).await, fields(program).await);
        let (own_routes, own_fields) = match modules {
            Modules::Own => {
                let without = without_modules(program);
                (
                    &routes - &self::routes(&without).await,
                    &fields - &self::fields(&without).await,
                )
            }
            Modules::All => (routes.clone(), fields.clone()),
        };

        let fix = "add to ASKS a row for each action that it asks for, or, if it asks for none, \
                   add it to ASK_FOR_NOTHING with the reason";
        let asked = self.asks.iter().map(|ask| route(&routes, ask.rest));
        let exempt = self
            .ask_for_nothing
            .iter()
            .map(|(route, _, _)| (*route).to_owned());
        let listed = asked.chain(exempt).collect();
        assert_listed("routes", &own_routes, &routes, &listed, fix);
        let asked = self.asks.iter().filter_map(|ask| ask.graphql.map(field));
        let exempt = self
            .ask_for_nothing
            .iter()
            .filter_map(|(_, field, _)| *field);
        let listed = asked.chain(exempt).map(str::to_owned).collect();
        assert_listed("fields", &own_fields, &fields, &listed, fix);
    }

    /// Sends `request` to `world` as callers whom no policy allows what `ask`
    /// says, then as one whom a policy does. Says what was wrong, if
    /// anything was.
    async fn check(self, world: World, ask: &Ask, request: Request) -> Result<(), String> {
        let callers = Callers::sign_up(world, self, ask).await;
        let (Request::Rest(text, _) | Request::GraphQl(text)) = request;
        let wrong = |what: String| Err(format!("{}: {text}: {what}", ask.action));

        let before = callers.state().await;
        for (caller, may, may_read) in [
            (&callers.plain, "what every user may", false),
            (&callers.broad, "everything but this", true),
        ] {
            let answers = ask.refusal.answers(may_read);
            let (answer, body) = callers.send(caller, request).await;
            if !answers.contains(&answer) {
                return wrong(format!(
                    "a caller who may do {may} got {answer}, not {}: {body}",
                    answers.join(" or ")
                ));
            }
        }
        let after = callers.state().await;
        let mut both = before.iter().zip(&after);
        if let Some(((what, before), (_, after))) = both.find(|(before, after)| before != after) {
            return wrong(format!(
                "was refused, but changed {what} from {before} to {after}"
            ));
        }

        // So the request is right, what it names is there, only the policies
        // refused it, and the state shows what it changes.
        let (answer, body) = callers.send(&callers.allowed, request).await;
        if answer != DONE {
            return wrong(format!(
                "a caller who may do only what its rows in ASKS say got {answer}: {body}"
            ));
        }
        if request.writes() && callers.state().await == after {
            return wrong("changed nothing that STATE reads: add what shows it".to_owned());
        }
        Ok(())
    }
}

/// The framework's modules alone, as `program` is called.
pub(crate) fn without_modules(program: &Program) -> Program {
    Bento::new(program.service()).build()
}

/// The actions that the modules of `program` declare.
fn actions(program: &Program) -> BTreeSet<String> {
    let catalog = program.catalog().expect("the catalog");
    let actions = catalog.actions();
    actions.map(|action| action.name().to_owned()).collect()
}

/// The routes of `program`, as `GET /api/v1/orders/{id}`.
async fn routes(program: &Program) -> BTreeSet<String> {
    operations(&document(program).await)
        .into_iter()
        .map(|(path, method, _)| format!("{} {path}", method.to_uppercase()))
        .collect()
}

/// The fields of `Query` and `Mutation` that `program` has.
async fn fields(program: &Program) -> BTreeSet<String> {
    let options = Options {
        introspection: true,
        ..Options::default()
    };
    let introspection =
        "{ __schema { queryType { fields { name } } mutationType { fields { name } } } }";
    let schema = TestApp::with(program, options)
        .await
        .graphql(introspection, json!({}))
        .await;
    let root = &schema["data"]["__schema"];
    names(&root["queryType"]["fields"])
        .into_iter()
        .chain(names(&root["mutationType"]["fields"]))
        .map(str::to_owned)
        .collect()
}

/// Fails, naming them, unless `listed` in the table is every one of `own`,
/// and nothing that is not in `all`. `fix` says what to do about one that is
/// missing.
fn assert_listed(
    what: &str,
    own: &BTreeSet<String>,
    all: &BTreeSet<String>,
    listed: &BTreeSet<String>,
    fix: &str,
) {
    let missing: Vec<&String> = own.difference(listed).collect();
    assert!(
        missing.is_empty(),
        "server/tests/api/refusals.rs leaves out the {what} {missing:?}: {fix}"
    );
    let unknown: Vec<&String> = listed.difference(all).collect();
    assert!(
        unknown.is_empty(),
        "server/tests/api/refusals.rs lists the {what} {unknown:?}, which no module has"
    );
}

/// The route of `routes` that `request` reaches: of those whose parameters
/// it fills, the one with the fewest, as the router picks it.
pub(crate) fn route(routes: &BTreeSet<String>, request: &str) -> String {
    let path = request.split('?').next().unwrap_or_default();
    routes
        .iter()
        .filter(|route| {
            route.split('/').count() == path.split('/').count()
                && route
                    .split('/')
                    .zip(path.split('/'))
                    .all(|(route, path)| route == path || route.starts_with('{'))
        })
        .min_by_key(|route| route.matches('{').count())
        .cloned()
        .unwrap_or_else(|| path.to_owned())
}

/// The field of `Query` or `Mutation` that `operation` selects.
fn field(operation: &'static str) -> &'static str {
    let (_, selection) = operation.split_once('{').expect("a selection");
    let mut words = selection.split(|letter: char| !letter.is_alphanumeric());
    words.find(|word| !word.is_empty()).unwrap_or_default()
}

/// The `id` of what a request made, for [`World::new`].
///
/// # Panics
///
/// Where the answer has none. The failure prints nothing of the answer, since
/// it may hold a secret, such as a new service account's.
#[track_caller]
pub fn id(made: TestResponse) -> String {
    let id = made.body["id"].as_str();
    id.expect("an id in the answer").to_owned()
}

/// What the requests of a [`Table`] find: an app where someone has one of
/// everything that the rows name. A program's tests make one for each
/// request.
pub struct World {
    app: Box<dyn Deref<Target = TestApp> + Send + Sync>,
    admin: TestUser,
    /// Has what the rows name.
    owner: TestUser,
    /// What stands for each id or password in a row, and what it is.
    ids: Vec<(&'static str, String)>,
    /// What others than the admin read before and after the requests: what
    /// it is, who reads it, and where.
    sessions: Vec<(&'static str, TestUser, &'static str)>,
}

impl World {
    /// `app`, a program's own `TestApp`, where `owner` has what the rows
    /// name, each with the id that `ids` gives it, as `("<order>", id)`.
    /// `admin` sets up what [`Table::setup`] says, and reads what
    /// [`Table::state`] names.
    pub fn new(
        app: impl Deref<Target = TestApp> + Send + Sync + 'static,
        admin: TestUser,
        owner: TestUser,
        ids: Vec<(&'static str, String)>,
    ) -> Self {
        let sessions = vec![("the owner's session", owner.clone(), "/api/v1/users/me")];
        Self {
            app: Box::new(app),
            admin,
            owner,
            ids,
            sessions,
        }
    }

    /// The same, where `user` also reads `path` before and after the
    /// requests: `what` no admin can read, such as whether they are still
    /// signed in, as the owner's always is.
    pub fn with_session(mut self, what: &'static str, user: TestUser, path: &'static str) -> Self {
        self.sessions.push((what, user, path));
        self
    }
}

/// The callers who send the requests of one row, in its [`World`].
struct Callers {
    world: World,
    table: Table,
    /// May do what every user may.
    plain: TestUser,
    /// May do everything but what the row asks. A use case that asks for
    /// another action, or on another resource, lets them through.
    broad: TestUser,
    /// May do what the request's rows ask, and nothing else, not even what
    /// every user may. A use case that asks for anything else refuses them.
    allowed: TestUser,
}

impl Callers {
    async fn sign_up(mut world: World, table: Table, ask: &Ask) -> Self {
        let app = &**world.app;
        let plain = app.sign_up("plain@example.com").await;
        let broad = app.sign_up("broad@example.com").await;
        let allowed = app.sign_up("allowed@example.com").await;
        app.run_jobs().await;
        world.ids.extend([
            ("<owner>", world.owner.id.clone()),
            ("<plain>", plain.id.clone()),
            ("<broad>", broad.id.clone()),
            ("<allowed>", allowed.id.clone()),
            // For a policy: any id, which is 36 characters long, and no `*`.
            ("<new>", "?".repeat(36)),
            ("<password>", PASSWORD.to_owned()),
            ("<new password>", Uuid::now_v7().to_string()),
        ]);
        let callers = Self {
            world,
            table,
            plain,
            broad,
            allowed,
        };

        for (request, body) in table.setup {
            callers.set_up(request, *body).await;
        }
        if let Some(policy) = ask.self_service {
            let attached = format!("/api/v1/roles/authenticated/policies/{policy}");
            callers.set_up(&format!("DELETE {attached}"), None).await;
        }
        let (all_but, only) = (callers.all_but(ask), callers.only(ask));
        callers.allow(&callers.broad, "Broad", all_but).await;
        callers.allow(&callers.allowed, "Allowed", only).await;
        callers
    }

    fn app(&self) -> &TestApp {
        &self.world.app
    }

    /// Statements that allow everything but what `ask` asks.
    fn all_but(&self, ask: &Ask) -> Value {
        json!([
            { "Effect": "Allow", "NotAction": ask.action, "Resource": "*" },
            { "Effect": "Allow", "Action": ask.action, "NotResource": self.urn(ask) },
        ])
    }

    /// Statements that allow what the rows of `ask`'s request ask, and deny
    /// everything else, also what the built-in policies allow every user.
    fn only(&self, ask: &Ask) -> Value {
        let asks = self.table.asks.iter();
        let rows: Vec<&Ask> = asks.filter(|row| row.rest == ask.rest).collect();
        let actions: BTreeSet<&str> = rows.iter().map(|row| row.action).collect();
        let mut statements = vec![
            json!({ "Effect": "Allow", "Action": "*", "Resource": "*" }),
            json!({ "Effect": "Deny", "NotAction": actions, "Resource": "*" }),
        ];
        for action in actions {
            let same = rows.iter().filter(|row| row.action == action);
            let on: Vec<String> = same.map(|row| self.urn(row)).collect();
            statements.push(json!({ "Effect": "Deny", "Action": action, "NotResource": on }));
        }
        statements.into()
    }

    /// Gives `user` a policy of their own.
    async fn allow(&self, user: &TestUser, policy: &str, statements: Value) {
        let document = json!({ "document": { "Statement": statements } }).to_string();
        let put = format!("PUT /api/v1/policies/{policy}");
        self.set_up(&put, Some(&document)).await;
        let attach = format!("PUT /api/v1/users/{}/policies/{policy}", user.id);
        self.set_up(&attach, None).await;
    }

    /// The resource that `ask` is asked on, for a policy, where a `*` would
    /// match every id too: `${*}` matches only the `*` of a list.
    fn urn(&self, ask: &Ask) -> String {
        let resource = self.fill(ask.resource).replace('*', "${*}");
        format!("{URN_PREFIX}:{resource}")
    }

    async fn set_up(&self, request: &str, body: Option<&str>) {
        let (answer, got) = self.rest(&self.world.admin, request, body).await;
        assert_eq!(answer, DONE, "{request}: {got}");
    }

    /// Sends `request` as `user`. Returns [`DONE`], or how it was refused,
    /// and what the refusal said: an answer to a request that was let
    /// through may hold a secret, such as a new password's session, which no
    /// failure prints.
    async fn send(&self, user: &TestUser, request: Request) -> (String, Value) {
        match request {
            Request::Rest(request, body) => self.rest(user, request, body).await,
            Request::GraphQl(operation) => self.graphql(user, operation).await,
        }
    }

    /// Refusals read `403 authorization.denied`.
    async fn rest(&self, user: &TestUser, request: &str, body: Option<&str>) -> (String, Value) {
        let request = self.fill(request);
        let (method, path) = request.split_once(' ').expect("a method and a path");
        let mut headers = vec![(header::AUTHORIZATION, bearer(user))];
        if body.is_some() {
            headers.push((header::CONTENT_TYPE, "application/json".to_owned()));
        }
        let method = Method::from_bytes(method.as_bytes()).expect("a method");
        let body = body.unwrap_or_default().replace("<caller>", &user.email);
        let body = Body::from(self.fill(&body));
        let response = self.app().send_raw(method, path, body, &headers).await;
        let TestResponse { status, body, .. } = response.json_or_null();
        if status.is_success() {
            return (DONE.to_owned(), Value::Null);
        }
        let code = body["code"].as_str().unwrap_or_default();
        (format!("{} {code}", status.as_u16()), body)
    }

    /// Refusals read `FORBIDDEN authorization.denied`, or `null`.
    async fn graphql(&self, user: &TestUser, operation: &str) -> (String, Value) {
        let operation = self.fill(operation);
        let body = self.app().graphql_as(user, &operation, json!({})).await;
        let value = body["data"]
            .as_object()
            .and_then(|fields| fields.values().next());
        let answer = if let Some(error) = body["errors"].get(0) {
            let text = |key: &str| error["extensions"][key].as_str().unwrap_or_default();
            format!("{} {}", text("code"), text("reason"))
        } else if value.is_none_or(Value::is_null) {
            "null".to_owned()
        } else {
            DONE.to_owned()
        };
        (answer, body["errors"].clone())
    }

    /// `text`, with each id and password in place of what stands for it.
    fn fill(&self, text: &str) -> String {
        self.world
            .ids
            .iter()
            .fold(text.to_owned(), |text, (name, id)| text.replace(name, id))
    }

    /// Whatever a request could change: what an admin reads, which is a 404
    /// for what it deleted; whether others are still signed in, and each
    /// caller still signs in with the password that they signed up with; how
    /// many jobs it queued; and how many emails were sent and files' contents
    /// stored.
    async fn state(&self) -> Vec<(&'static str, Value)> {
        let app = self.app();
        let mut state = Vec::new();
        for path in self.table.state {
            let read = app.get_as(&self.world.admin, &self.fill(path)).await;
            state.push((*path, read.body));
        }
        for (what, user, path) in &self.world.sessions {
            let read = app.get_as(user, &self.fill(path)).await;
            state.push((*what, read.body));
        }
        for caller in [&self.plain, &self.broad, &self.allowed] {
            let signed_in = app.sign_in(&caller.email, PASSWORD).await;
            let status = signed_in.status.as_u16();
            state.push(("whether a caller's password works", json!(status)));
        }
        state.push(("the jobs", json!(app.run_jobs().await)));
        state.push(("the emails", json!(app.emails().await.len())));
        state.push(("the files' contents", json!(app.file_contents())));
        state
    }
}

/// What answers a request that was let through: a 2xx, or a field's value.
const DONE: &str = "done";

/// One request of a row.
#[derive(Clone, Copy)]
enum Request {
    /// The method and the path, and the body.
    Rest(&'static str, Option<&'static str>),
    GraphQl(&'static str),
}

impl Request {
    /// Whether it changes something.
    fn writes(self) -> bool {
        match self {
            Self::Rest(request, _) => !request.starts_with("GET "),
            Self::GraphQl(operation) => operation.starts_with("mutation"),
        }
    }
}

impl Ask {
    fn requests(&self) -> impl Iterator<Item = Request> + use<> {
        let graphql = self.graphql.map(Request::GraphQl);
        [Request::Rest(self.rest, self.body)]
            .into_iter()
            .chain(graphql)
    }
}

impl Refusal {
    /// What refuses a caller who may read the resource, or who may not, over
    /// REST and over GraphQL. A query for one thing is `null` when there is
    /// none that its caller may read.
    fn answers(self, may_read: bool) -> Vec<String> {
        match self {
            Hidden(code) => vec![
                format!("404 {code}"),
                format!("NOT_FOUND {code}"),
                "null".to_owned(),
            ],
            HiddenUnlessReadable(code) if !may_read => Hidden(code).answers(may_read),
            Denied | HiddenUnlessReadable(_) => vec![
                "403 authorization.denied".to_owned(),
                "FORBIDDEN authorization.denied".to_owned(),
            ],
        }
    }
}
