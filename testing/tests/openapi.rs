//! What the checks of a program's REST API send, and what they find, shown
//! on the routes of a library, which take and answer more than Bento's own:
//! a number in a path, parameters that a list requires, in its query and its
//! headers, and a body that is not JSON.

use std::panic::{AssertUnwindSafe, catch_unwind};

use axum::{
    http::{HeaderMap, HeaderValue, header},
    response::IntoResponse,
};
use framework::{Bento, Host, Manifest, Module, NoFields, Parts, Program, Service};
use kernel::{AppError, PageRequest};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use testing::{TestApp, openapi};
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::{router::OpenApiRouter, routes};
use web::{ApiError, ApiResult, Json, PageDto, Path, Query};

/// The project's module.
struct Loans {
    /// Whether its list refuses a `limit` out of range, as each must.
    limits: bool,
}

impl Module for Loans {
    type Query = NoFields;
    type Mutation = NoFields;

    fn manifest(&self) -> Manifest {
        Manifest::new("loans")
    }

    async fn build(&self, _: Host) -> anyhow::Result<Parts<NoFields, NoFields>> {
        let routes = OpenApiRouter::new().routes(routes!(export_loans));
        let routes = if self.limits {
            routes.routes(routes!(list_loans))
        } else {
            routes.routes(routes!(list_all_loans))
        };
        Ok(Parts::new(routes, NoFields(), NoFields()))
    }
}

#[derive(Debug, Serialize, ToSchema)]
struct Loan {
    title: String,
}

#[derive(Debug, PartialEq, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
enum Genre {
    ScienceFiction,
    Poetry,
}

#[derive(Debug, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ListLoansParams {
    #[param(inline)]
    genre: Genre,
    returned: bool,
    #[param(minimum = 14)]
    days: u8,
    #[param(value_type = String, format = DateTime)]
    lent_after: String,
    /// The branch that lent them, by its code.
    #[param(example = "GB & IE/1")]
    branch: String,
    #[param(max_length = 8)]
    shelf: String,
    #[param(value_type = u32, required = false, minimum = 1, maximum = 100, default = 20)]
    limit: Option<String>,
}

impl ListLoansParams {
    /// Refuses what the document says that a parameter does not take, and a
    /// branch that is not its example, which is all that shows its form.
    fn check(&self) -> Result<(), AppError> {
        let wrong = [
            ("genre", self.genre != Genre::ScienceFiction),
            ("returned", !self.returned),
            ("days", self.days < 14),
            ("lentAfter", !self.lent_after.contains('T')),
            ("branch", self.branch != "GB & IE/1"),
            ("shelf", self.shelf.len() > 8),
        ];
        match wrong.into_iter().find(|(_, wrong)| *wrong) {
            Some((name, _)) => Err(AppError::validation("loans.invalid", name)),
            None => Ok(()),
        }
    }
}

/// A page of a year's loans.
#[utoipa::path(
    get,
    path = "/api/v1/years/{year}/loans",
    tag = "loans",
    params(
        ("year" = u16, Path),
        ListLoansParams,
        ("X-Library" = u16, Header, description = "Which library lent them."),
        ("desk" = String, Cookie, example = "front"),
    ),
    responses((status = OK, description = "A page of loans.", body = PageDto<Loan>))
)]
async fn list_loans(
    Path(_year): Path<u16>,
    Query(params): Query<ListLoansParams>,
    headers: HeaderMap,
) -> ApiResult<Json<PageDto<Loan>>> {
    params.check()?;
    if headers.get("x-library") != Some(&HeaderValue::from_static("0"))
        || headers.get(header::COOKIE) != Some(&HeaderValue::from_static("desk=front"))
    {
        return Err(AppError::validation("loans.invalid", "headers").into());
    }
    PageRequest::new(params.limit.as_deref(), None, None)?;
    Ok(Json(no_loans()))
}

/// The same, whatever its limit.
#[utoipa::path(
    get,
    path = "/api/v1/years/{year}/loans",
    tag = "loans",
    params(("year" = u16, Path), ListLoansParams),
    responses((status = OK, description = "A page of loans.", body = PageDto<Loan>))
)]
async fn list_all_loans(
    Path(_year): Path<u16>,
    Query(_params): Query<ListLoansParams>,
) -> Json<PageDto<Loan>> {
    Json(no_loans())
}

fn no_loans() -> PageDto<Loan> {
    PageDto {
        items: Vec::new(),
        next_cursor: None,
        previous_cursor: None,
    }
}

/// A year's loans, for a spreadsheet.
#[utoipa::path(
    get,
    path = "/api/v1/years/{year}/loans.csv",
    tag = "loans",
    params(("year" = u16, Path)),
    responses((status = OK, description = "The loans.", body = String, content_type = "text/csv"))
)]
async fn export_loans(Path(_year): Path<u16>) -> Result<impl IntoResponse, ApiError> {
    Ok(([(header::CONTENT_TYPE, "text/csv")], "title\nEmma\n"))
}

fn program(limits: bool) -> Program {
    let service = Service {
        name: "library",
        version: "1.2.3",
        commit: None,
    };
    Bento::new(service).module(Loans { limits }).build()
}

#[tokio::test]
async fn the_checks_send_each_route_what_it_requires() {
    let program = program(true);

    openapi::check_rules(&program).await;

    let app = TestApp::of(&program).await;
    let lists = openapi::check_limits(&app, &openapi::document(&program).await).await;
    assert!(
        lists.contains(&"/api/v1/years/{year}/loans".to_owned()),
        "{lists:?}"
    );
}

#[tokio::test]
#[should_panic(expected = "was answered 200")]
async fn a_list_that_takes_any_limit_fails() {
    openapi::check_rules(&program(false)).await;
}

/// The document of the library, which follows every rule, with one thing
/// about its export changed: the check that `rule` names fails, and no other.
#[tokio::test]
async fn each_rule_fails_on_a_document_that_breaks_it() {
    let document = openapi::document(&program(true)).await;
    let export = "/paths/~1api~1v1~1years~1{year}~1loans.csv";
    let at = |rest: &str| format!("{export}/get{rest}");
    let broken = [
        ("names", at("/operationId"), json!("list_loans")),
        ("names", at("/operationId"), Value::Null),
        ("names", at("/summary"), json!("")),
        (
            "errors",
            at("/responses/default"),
            json!({ "description": "Any." }),
        ),
        ("security", at("/security"), json!([{ "bearer": [] }])),
        (
            "security",
            "/security".to_owned(),
            json!([{ "bearer": [] }]),
        ),
    ];
    for (rule, pointer, value) in broken {
        let mut document = document.clone();
        set(&mut document, &pointer, value);
        assert_eq!(failing(&document), [rule], "{pointer}");
    }

    let mut moved = document.clone();
    let paths = moved["paths"].as_object_mut().expect("paths");
    let route = paths.remove("/api/v1/years/{year}/loans.csv");
    paths.insert("/loans.csv".to_owned(), route.expect("the export"));
    assert_eq!(failing(&moved), ["versions"]);
    assert!(failing(&document).is_empty());
}

/// A check that reads the document alone.
type Rule = fn(&Value);

/// Those of these rules, by name, that `document` breaks.
fn failing(document: &Value) -> Vec<&'static str> {
    let rules: [(&'static str, Rule); 4] = [
        ("versions", openapi::check_versions),
        ("names", openapi::check_names),
        ("errors", openapi::check_errors),
        ("security", openapi::check_security),
    ];
    let fails = |rule: Rule| catch_unwind(AssertUnwindSafe(|| rule(document))).is_err();
    let failing = rules.into_iter().filter(|(_, rule)| fails(*rule));
    failing.map(|(name, _)| name).collect()
}

/// Puts `value` where `pointer` points, in an object that is there.
fn set(document: &mut Value, pointer: &str, value: Value) {
    let (parent, key) = pointer.rsplit_once('/').expect("a pointer");
    let parent = document.pointer_mut(parent).expect("it is there");
    parent
        .as_object_mut()
        .expect("an object")
        .insert(key.to_owned(), value);
}
