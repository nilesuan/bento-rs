//! What a program is while one of its modules is off (ADR 0170), and what
//! the module still does there.

use std::{
    marker::PhantomData,
    path::Path,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use async_trait::async_trait;
use axum::http::{Method, StatusCode};
use files_domain::jobs::DELETE_CONTENT;
use framework::{Host, Manifest, Module, NoFields, Off, OffModules, Parts, Program, build_schema};
use kernel::{
    Action, Actor, AppError, BuiltInPolicy, Clock as _, Feature, FeatureFlags, Job, JobHandler,
    JobKind, ModuleAccess, NewJob, Sweep, SweptBatch, SystemClock, TimeDelta,
};
use platform::switches::Switches;
use serde_json::json;
use utoipa_axum::router::OpenApiRouter;
use uuid::Uuid;

use crate::{
    Giving, Rival, Titles,
    app::{Running, User, a_program, start_without, try_start_without},
    library::{Counter, Loan, Loans, Shelf, TAKE_STOCK},
};

/// The program that lends books, and what keeps the loans.
fn lending() -> (Program, Arc<Shelf>) {
    let shelf = Arc::new(Shelf::default());
    let loans = Loans {
        shelf: shelf.clone(),
    };
    (a_program().module(loans).build(), shelf)
}

/// The modules of `off`, each as it is there.
fn off(modules: &[(&'static str, Off)]) -> OffModules {
    let none = OffModules::default();
    modules
        .iter()
        .fold(none, |off, (module, is)| off.and(module, *is))
}

/// Why `program` does not start with these modules off.
async fn refusal(program: &Program, modules: &[(&'static str, Off)]) -> String {
    let refused = try_start_without(program, off(modules), &[]).await.err();
    format!("{:#}", refused.expect("it does not start"))
}

/// Checks that nobody finds the loans module: no route, no field, no entry
/// in the document, and no feature, whoever asks.
async fn assert_not_served(app: &Running, admin: &User) {
    let admin = Some(admin);
    let borrowed = app.borrow_book(admin, "Emma").await;
    assert_eq!(borrowed.status, StatusCode::NOT_FOUND);
    assert_eq!(borrowed.body["code"], "request.unknown_route");
    let document = app.get("/api/openapi.json", None).await.body;
    assert!(document["paths"].get("/api/v1/loans/{title}").is_none());
    for (operation, unknown) in [
        ("{ loans }", r#"Unknown field "loans" on type "Query""#),
        (
            r#"mutation { borrowBook(title: "Emma") }"#,
            r#"Unknown field "borrowBook" on type "Mutation""#,
        ),
    ] {
        let answer = app.graphql_answer(admin, operation).await;
        let said = answer["errors"][0]["message"].as_str().unwrap_or_default();
        assert!(said.starts_with(unknown), "{answer}");
    }
    let features = app.get("/api/v1/features", admin).await;
    assert_eq!(features.status, StatusCode::OK, "{}", features.body);
    let listed = features.body.to_string();
    assert!(!listed.contains("loans:Several"), "{listed}");
    let feature = "/api/v1/features/loans:Several";
    let everyone = Some(json!({ "percent": 100 }));
    let set = app.send(Method::PUT, feature, admin, everyone).await;
    assert_eq!(set.status, StatusCode::NOT_FOUND, "{}", set.body);
}

/// Whether the loans module's own policy is there.
async fn has_the_policy(app: &Running, admin: &User) -> bool {
    let policy = "/api/v1/policies/LoansSelfService";
    let found = app.get(policy, Some(admin)).await;
    let either = [StatusCode::OK, StatusCode::NOT_FOUND];
    assert!(either.contains(&found.status), "{}", found.body);
    found.status == StatusCode::OK
}

#[tokio::test]
async fn a_module_that_is_off_and_never_ran_is_not_there() {
    let program = lending().0;
    let off = off(&[("loans", Off::NeverRan)]);
    // A setting of its own that would stop it.
    let wrong = [("LOANS_DAYS", "a week")];

    let started = try_start_without(&program, off, &wrong).await;

    let app = started.expect("nothing reads its settings");
    let admin = app.admin().await;
    assert_not_served(&app, &admin).await;
    assert!(!has_the_policy(&app, &admin).await);
}

/// The shelf holds loans from when the module was on.
#[tokio::test]
async fn a_module_that_is_off_and_ran_before_only_looks_after_what_it_kept() {
    let (program, shelf) = lending();
    let app = start_without(&program, "loans", Off::RanBefore).await;
    let admin = app.admin().await;
    let ada = app.sign_up("ada").await;
    let lent = |borrower: Uuid, title: &str, days: i64| Loan {
        borrower,
        title: title.to_owned(),
        since: SystemClock.now() - TimeDelta::days(days),
    };
    let long_ago = lent(admin.id, "Persuasion", 100);
    let loans = [lent(ada.id, "Emma", 1), lent(admin.id, "Ulysses", 1)];
    shelf.loans().extend(loans.into_iter().chain([long_ago]));
    let left = || -> Vec<String> {
        let loans = shelf.loans();
        loans.iter().map(|loan| loan.title.clone()).collect()
    };

    assert_not_served(&app, &admin).await;
    assert!(has_the_policy(&app, &admin).await, "it stays as it was");
    // The records of its changes are in the admins' list.
    let uri = format!("/api/v1/audit/changes?actor={}", ada.id);
    let changes = app.get(&uri, Some(&admin)).await.body;
    assert_eq!(changes["items"][0]["action"], "loans:BorrowBook");
    // What it keeps for a while only goes.
    app.sweep().await;
    assert_eq!(left(), ["Emma", "Ulysses"]);
    // Its jobs run.
    app.enqueue(NewJob::new(TAKE_STOCK, &()).unwrap()).await;
    app.run_jobs().await;
    assert_eq!(shelf.most_counting(), 1);
    // A deleted user's data goes with them.
    let user = format!("/api/v1/users/{}", ada.id);
    let deleted = app.send(Method::DELETE, &user, Some(&admin), None).await;
    assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{}", deleted.body);
    app.run_jobs().await;
    assert_eq!(left(), ["Ulysses"]);
}

#[tokio::test]
async fn a_module_that_is_off_and_ran_before_still_needs_its_settings() {
    let program = lending().0;
    let off = off(&[("loans", Off::RanBefore)]);

    let stopped = try_start_without(&program, off, &[("LOANS_DAYS", "a week")]).await;

    let said = format!("{:#}", stopped.err().expect("it does not start"));
    assert!(
        said.starts_with(
            "building the loans module, which is off, but ran before, and still erases a deleted \
             user's data, so that it needs its settings: invalid value for LOANS_DAYS"
        ),
        "{said}"
    );
}

/// It may be where the settings said before, and then only its job knows of
/// it.
#[tokio::test]
async fn while_files_is_off_a_content_that_is_not_found_waits_for_an_admin() {
    let program = a_program().build();
    let content = json!({ "key": Uuid::now_v7() });

    for (off, dead) in [(off(&[]), 0), (off(&[("files", Off::RanBefore)]), 1)] {
        let app = try_start_without(&program, off, &[]).await.unwrap();
        let removal = NewJob::new(DELETE_CONTENT, &content).unwrap();
        app.enqueue(removal).await;
        for _ in 0..DELETE_CONTENT.max_attempts() {
            app.run_jobs().await;
            app.advance(TimeDelta::hours(1));
        }

        let admin = app.admin().await;
        let listed = app.get("/api/v1/jobs/dead", Some(&admin)).await.body;
        let jobs = listed["items"].as_array().expect("a list");
        assert_eq!(jobs.len(), dead, "{listed}");
        for job in jobs {
            assert_eq!(job["payload"], content);
            let error = job["error"].as_str().unwrap_or_default();
            assert!(error.contains("nothing is stored under"), "{error}");
        }
    }
}

#[tokio::test]
async fn a_module_that_is_off_seeds_nothing() {
    for is in [Off::NeverRan, Off::RanBefore] {
        let (program, shelf) = lending();
        let app = start_without(&program, "loans", is).await;

        app.seed().await;

        assert!(shelf.loans().is_empty(), "{is:?}");
    }
}

/// The module that sorts the returned books, in one long job.
struct Sorting;

impl Module for Sorting {
    type Query = NoFields;
    type Mutation = NoFields;

    fn manifest(&self) -> Manifest {
        const SORT: JobKind =
            JobKind::new("sorting:Sort").with_timeout(Duration::from_secs(8 * 60 * 60));
        Manifest::new("sorting").jobs(&[SORT])
    }

    async fn build(&self, _: Host) -> anyhow::Result<Parts<NoFields, NoFields>> {
        anyhow::bail!("it is off")
    }
}

/// Another process may run it, and be at it as the user is deleted.
#[tokio::test]
async fn an_erasure_waits_for_the_longest_job_of_a_module_that_is_off_too() {
    let shelf = Arc::new(Shelf::default());
    let loans = Loans {
        shelf: shelf.clone(),
    };
    let program = a_program().module(loans).module(Sorting).build();
    let app = start_without(&program, "sorting", Off::NeverRan).await;
    let admin = app.admin().await;
    let ada = app.sign_up("ada").await;
    let user = format!("/api/v1/users/{}", ada.id);
    let deleted = app.send(Method::DELETE, &user, Some(&admin), None).await;
    assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{}", deleted.body);
    app.run_jobs().await;

    // What was still running wrote something about the user.
    shelf.loans().push(Loan {
        borrower: ada.id,
        title: "Emma".to_owned(),
        since: SystemClock.now(),
    });
    app.advance(TimeDelta::hours(7));
    app.run_jobs().await;
    assert_eq!(shelf.loans().len(), 1, "the last pass waits for it");
    app.advance(TimeDelta::hours(2));
    app.run_jobs().await;

    assert!(shelf.loans().is_empty(), "nothing can write any more");
}

const RING: JobKind = JobKind::new("bells:Ring");
const LOUDER: Feature = Feature::new("bells:Louder", "Ring louder.");

/// A module whose job writes down whether the module is on, and whether its
/// feature is.
#[derive(Clone, Default)]
struct Bells(Arc<Mutex<Vec<(bool, bool)>>>);

impl Module for Bells {
    type Query = NoFields;
    type Mutation = NoFields;

    fn manifest(&self) -> Manifest {
        Manifest::new("bells").jobs(&[RING]).features(&[LOUDER])
    }

    async fn build(&self, host: Host) -> anyhow::Result<Parts<NoFields, NoFields>> {
        let ring = Ring {
            on: host.on,
            features: host.features,
            rung: self.clone(),
        };
        let parts = Parts::new(OpenApiRouter::new(), NoFields(), NoFields());
        Ok(parts.job_handlers([(RING, Arc::new(ring) as Arc<dyn JobHandler>)]))
    }
}

struct Ring {
    on: bool,
    features: Arc<dyn FeatureFlags>,
    rung: Bells,
}

#[async_trait]
impl JobHandler for Ring {
    async fn handle(&self, _: &Job) -> Result<(), AppError> {
        let louder = self.features.is_on(&Actor::system(), LOUDER).await
            || self.features.is_on_for_anyone(LOUDER).await;
        let mut rung = self.rung.0.lock().unwrap_or_else(PoisonError::into_inner);
        rung.push((self.on, louder));
        Ok(())
    }
}

/// Its features are off with it, whatever their rollouts say.
#[tokio::test]
async fn a_modules_job_can_ask_whether_the_module_is_on() {
    let bells = Bells::default();
    let program = a_program().module(bells.clone()).build();

    for off in [off(&[]), off(&[("bells", Off::RanBefore)])] {
        let app = try_start_without(&program, off, &[]).await.unwrap();
        app.enqueue(NewJob::new(RING, &()).unwrap()).await;
        app.run_jobs().await;
    }

    let rung = bells.0.lock().unwrap_or_else(PoisonError::into_inner);
    assert_eq!(*rung, [(true, false), (false, false)]);
}

#[tokio::test]
async fn a_module_that_uses_one_that_is_off_stops_the_start_and_names_both() {
    let loans = a_program().module(Loans::default());
    let program = loans.module(Counter).build();

    for is in [Off::NeverRan, Off::RanBefore] {
        assert_eq!(
            refusal(&program, &[("loans", is)]).await,
            "building the counter module: no module that is listed before this one offers dyn \
             hooks::library::BooksOnLoan: list the one that does first, or turn it on, if it is \
             one of those that are off: loans (LOANS_ENABLED)"
        );
    }
    // The one that looks after its data still finds the other's.
    let both = off(&[("loans", Off::RanBefore), ("counter", Off::RanBefore)]);
    assert!(try_start_without(&program, both, &[]).await.is_ok());
    // One that is not built asks for nothing.
    let neither = off(&[("loans", Off::NeverRan), ("counter", Off::NeverRan)]);
    assert!(try_start_without(&program, neither, &[]).await.is_ok());
    // Nor does it offer anything, to one that is off too, but built.
    let one = [("loans", Off::NeverRan), ("counter", Off::RanBefore)];
    assert_eq!(
        refusal(&program, &one).await,
        "building the counter module, which is off, but ran before, and still erases a deleted \
         user's data, so that it needs its settings: no module that is listed before this one \
         offers dyn hooks::library::BooksOnLoan: list the one that does first, or turn it on, or \
         have its manifest say built_while_off(), if it is one of those that are off and never \
         ran: loans (LOANS_ENABLED)"
    );
}

/// Adds what looks after what is on the shelf.
type LooksAfter = fn(Parts<NoFields, NoFields>, Arc<Shelf>) -> Parts<NoFields, NoFields>;

/// A module that only looks after data, which it keeps where no migration
/// tells of it.
struct Elsewhere {
    manifest: fn() -> Manifest,
    gives: LooksAfter,
}

impl Module for Elsewhere {
    type Query = NoFields;
    type Mutation = NoFields;

    fn manifest(&self) -> Manifest {
        (self.manifest)()
    }

    async fn build(&self, _: Host) -> anyhow::Result<Parts<NoFields, NoFields>> {
        let parts = Parts::new(OpenApiRouter::new(), NoFields(), NoFields());
        Ok((self.gives)(parts, Arc::default()))
    }
}

/// Said while the module is on, before anyone turns it off and leaves what
/// it keeps behind.
#[tokio::test]
async fn a_module_that_keeps_data_and_has_no_migrations_says_what_becomes_of_it() {
    let each: [LooksAfter; 3] = [
        |parts, shelf| parts.user_eraser(shelf),
        |parts, shelf| parts.change_records(shelf),
        |parts, _| parts.sweep("cards", Arc::new(NothingLeft)),
    ];
    let start = async |module: Elsewhere| {
        let program = a_program().module(module).build();
        try_start_without(&program, off(&[]), &[]).await.map(drop)
    };

    for gives in each {
        let silent = Elsewhere {
            manifest: || Manifest::new("cards"),
            gives,
        };
        let refused = start(silent).await.expect_err("it does not say");
        assert_eq!(
            refused.to_string(),
            "the cards module gives an eraser, a sweep or records of changes, so it keeps data, \
             but it has no migrations, which would tell that it ran: nothing would look after \
             that data once the module is turned off. Have its manifest say built_while_off(), \
             or always_on()"
        );
        for manifest in [
            || Manifest::new("cards").built_while_off(),
            || Manifest::new("cards").always_on(),
        ] {
            assert!(start(Elsewhere { manifest, gives }).await.is_ok());
        }
    }
}

/// A sweep that finds nothing to delete.
struct NothingLeft;

#[async_trait]
impl Sweep for NothingLeft {
    async fn sweep(&self) -> Result<SweptBatch, AppError> {
        Ok(SweptBatch::new(0, 100))
    }
}

const REVIEW: Action = Action::new("desk:Review");

/// What the desk may do, files included.
const DESK: ModuleAccess = ModuleAccess {
    module: "desk",
    actions: &[REVIEW],
    resource_types: &["review"],
    condition_keys: &[],
    policies: &[BuiltInPolicy {
        name: "DeskReadsFiles",
        description: "Read any file.",
        document: r#"{ "Statement": {
            "Effect": "Allow", "Action": ["desk:Review", "files:GetFile"], "Resource": "*"
        } }"#,
        attach_to: &["support"],
    }],
    revision: 1,
    retired_policies: &[],
};

#[tokio::test]
async fn a_policy_that_ships_may_name_an_action_of_a_module_that_is_off() {
    let desk = Declared(|| Manifest::new("desk").access(DESK));
    let program = a_program().module(desk).build();

    let app = start_without(&program, "files", Off::NeverRan).await;

    let admin = app.admin().await;
    let status = async |policy: &str| {
        let policy = format!("/api/v1/policies/{policy}");
        app.get(&policy, Some(&admin)).await.status
    };
    assert_eq!(status("DeskReadsFiles").await, StatusCode::OK);
    let of_files = "FilesSelfService";
    assert_eq!(status(of_files).await, StatusCode::NOT_FOUND, "it is off");
}

/// No server would start with the module on, if the name were taken.
#[tokio::test]
async fn no_policy_takes_the_name_of_one_of_a_module_that_is_off() {
    let program = a_program().build();
    let app = start_without(&program, "files", Off::NeverRan).await;
    let admin = app.admin().await;
    let anything = json!({ "Effect": "Allow", "Action": "*", "Resource": "*" });
    let policy = json!({ "description": "Mine.", "document": { "Statement": anything } });
    let put = async |name: &str| {
        let path = format!("/api/v1/policies/{name}");
        app.send(Method::PUT, &path, Some(&admin), Some(policy.clone()))
            .await
    };

    let taken = put("FilesSelfService").await;

    assert_eq!(taken.status, StatusCode::CONFLICT, "{}", taken.body);
    assert_eq!(taken.body["code"], "access.built_in_policy");
    assert_eq!(put("Mine").await.status, StatusCode::OK);
}

/// Two that offer the same trait may be in one program, with one of them on.
#[tokio::test]
async fn a_module_that_is_off_offers_nothing_to_those_that_are_on() {
    let loans = a_program().module(Loans::default());
    let program = loans.module(Rival(1)).module(Counter).build();

    for is in [Off::NeverRan, Off::RanBefore] {
        for other in ["loans", "rival"] {
            let app = start_without(&program, other, is).await;
            let counted = app.graphql(None, "{ booksOnLoan }").await;
            assert_eq!(counted, json!({ "booksOnLoan": 0 }));
        }
    }
}

/// Whoever turns the module on in one environment is not the one who finds
/// out.
#[tokio::test]
async fn a_field_that_a_module_that_is_off_gives_is_still_taken() {
    let titles = |name| Giving::<Titles, NoFields>(name, PhantomData);
    let twice = a_program().module(titles("loans")).module(titles("sales"));
    let program = twice.build();

    for module in ["loans", "sales"] {
        assert_eq!(
            refusal(&program, &[(module, Off::NeverRan)]).await,
            "the sales module gives GraphQL's Query the field allTitles, which another module \
             gives it already: call one of them something else"
        );
    }
}

/// Bento's own: whether it ran before or not, nobody finds it.
#[tokio::test]
async fn the_schema_without_files_has_none_of_its_fields_and_types() {
    let program = a_program().build();
    let of_files = |schema: &str| -> Vec<String> {
        let named = schema.lines().filter(|line| line.contains("File"));
        named.map(|line| line.trim().to_owned()).collect()
    };

    let with = try_start_without(&program, off(&[]), &[]).await.unwrap();
    let with = of_files(&build_schema(&with.modules, false).sdl());
    assert!(with.iter().any(|line| line == "type File {"), "{with:#?}");

    for is in [Off::NeverRan, Off::RanBefore] {
        let app = start_without(&program, "files", is).await;
        let schema = build_schema(&app.modules, false).sdl();
        assert_eq!(of_files(&schema), [""; 0]);
        assert!(app.modules.files.is_none());
        let uploads = app.send(Method::POST, "/api/v1/files", None, None).await;
        assert_eq!(uploads.status, StatusCode::NOT_FOUND);
        assert_eq!(uploads.body["code"], "request.unknown_route");
        // Another program beside it in the process still has them.
        let beside = try_start_without(&program, off(&[]), &[]).await.unwrap();
        let beside = of_files(&build_schema(&beside.modules, false).sdl());
        assert_eq!(beside, with);
    }
}

/// A module that is only what it declares.
struct Declared(fn() -> Manifest);

impl Module for Declared {
    type Query = NoFields;
    type Mutation = NoFields;

    fn manifest(&self) -> Manifest {
        (self.0)()
    }

    async fn build(&self, _: Host) -> anyhow::Result<Parts<NoFields, NoFields>> {
        Ok(Parts::new(OpenApiRouter::new(), NoFields(), NoFields()))
    }
}

#[tokio::test]
async fn a_module_says_whether_it_has_a_switch_and_what_it_does_without_a_word() {
    let program = a_program()
        .module(Declared(|| Manifest::new("loans")))
        .module(Declared(|| Manifest::new("fines").off_until_turned_on()))
        .module(Declared(|| Manifest::new("members").always_on()))
        .build();
    let switches = |variables: &[(&str, &str)]| {
        let lookup = |name: &str| {
            let set = variables.iter().find(|(variable, _)| *variable == name);
            set.map(|(_, value)| (*value).to_owned())
        };
        // It holds no file of switches.
        let dir = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src"));
        Switches::from_lookup(program.runs(), lookup, dir)
    };
    let on = |variables: &[(&str, &str)]| {
        let switches = switches(variables).expect("they are switches");
        ["loans", "fines", "members"].map(|module| switches.module(module))
    };

    assert_eq!(on(&[]), [true, false, true]);
    let turned = [("LOANS_ENABLED", "false"), ("FINES_ENABLED", "true")];
    assert_eq!(on(&turned), [false, true, true]);
    let refused = switches(&[("MEMBERS_ENABLED", "false")]).expect_err("it has none");
    assert_eq!(
        refused.to_string(),
        "MEMBERS_ENABLED is set, but the members module always runs, and has no switch: unset \
         MEMBERS_ENABLED"
    );
    // However it is turned off.
    for (module, says) in [
        ("members", "the members module always runs"),
        ("identity", "the identity module always runs"),
        (
            "sales",
            "the program has no module called sales to turn off",
        ),
    ] {
        assert_eq!(refusal(&program, &[(module, Off::RanBefore)]).await, says);
    }
}
