//! The load tests, against servers with a fault each, which they must find.

use std::{
    net::Ipv4Addr,
    path::Path,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
        mpsc,
    },
    thread,
    time::Duration,
};

use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode, Uri},
};
use serde_json::{Value, json};
use tokio::net::TcpSocket;

use crate::{
    operations::Operation,
    options,
    run::{LOADS, Plan, Results, measure},
    server::allow_many_connections,
    target::Target,
    traffic::{Outcome, Pace, Traffic, send},
};

/// What is wrong with a server.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Fault {
    /// It confirms an order that it does not keep.
    LosesAnOrder,
    /// It keeps an order twice.
    KeepsItTwice,
    /// It places a second order, as a retry that forgets the first does.
    PlacesTwo,
    /// It answers with somebody else's order.
    MixesUp,
    Fails,
    /// It refuses a request that it has room for.
    Refuses,
    /// It gives up on what it has no room for, and says so, as it may: an
    /// order is placed by then.
    GivesUp,
    /// It refuses to sign in the many who ask for it at once after a flood, as
    /// it may.
    RefusesSignIns,
    /// It does not say that it runs, once it has had much to do.
    SeemsDead,
    /// It never gets over having had much to do.
    StaysSlow,
    /// It answers one request at a time, each in 5 ms.
    Queues,
}

/// A server that answers as Bento does, but for its faults.
struct Fake {
    /// None yet while its users sign up.
    faults: OnceLock<&'static [Fault]>,
    /// The email of each user, which is their id too, and their orders. An
    /// access token is its user's place here.
    users: Mutex<Vec<(String, Vec<Value>)>>,
    requests: AtomicUsize,
    at_once: AtomicUsize,
    was_busy: AtomicBool,
    turn: tokio::sync::Mutex<()>,
}

/// More requests at once than any load but a flood sends.
const BUSY: usize = 200;

/// Starts a server on threads of its own, as another program would run, until
/// the tests end. Its users sign up before its faults show.
async fn server(faults: &'static [Fault]) -> Target {
    allow_many_connections().unwrap();
    let fake = Arc::new(Fake {
        faults: OnceLock::new(),
        users: Mutex::default(),
        requests: AtomicUsize::new(0),
        at_once: AtomicUsize::new(0),
        was_busy: AtomicBool::new(false),
        turn: tokio::sync::Mutex::default(),
    });
    let router = Router::new().fallback(answer).with_state(Arc::clone(&fake));
    let (say, address) = mpsc::channel();
    thread::spawn(move || {
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            // As many connections can wait for it as come at once, as for
            // Bento: tokio's own listener takes 128 (ADR 0163).
            let socket = TcpSocket::new_v4().unwrap();
            socket.bind((Ipv4Addr::LOCALHOST, 0).into()).unwrap();
            let listener = socket.listen(1024).unwrap();
            say.send(listener.local_addr().unwrap()).unwrap();
            axum::serve(listener, router).await.unwrap();
        });
    });
    let target = Target::new(address.recv().unwrap(), None).await.unwrap();
    fake.faults.set(faults).unwrap();
    target
}

/// Takes as long for an answer as the server does.
async fn answer(
    State(fake): State<Arc<Fake>>,
    headers: HeaderMap,
    uri: Uri,
    body: String,
) -> (StatusCode, Json<Value>) {
    let faults = fake.faults.get().copied();
    let has = |fault| faults.is_some_and(|faults| faults.contains(&fault));
    let others = fake.at_once.fetch_add(1, Relaxed);
    let busy = others >= BUSY;
    let was_busy = fake.was_busy.fetch_or(busy, Relaxed) || busy;
    let live = uri.path() == "/health/live";

    if has(Fault::Queues) {
        let _turn = fake.turn.lock().await;
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    if faults.is_some() {
        let time = if live && was_busy && has(Fault::SeemsDead) {
            Duration::from_secs(60)
        } else if was_busy && has(Fault::StaysSlow) {
            Duration::from_millis(50)
        } else {
            // The longer, the more it has to do: so a flood piles up, however
            // slow the machine is that sends it.
            Duration::from_micros(1000 + 100 * u64::try_from(others).unwrap())
        };
        tokio::time::sleep(time).await;
    }
    fake.at_once.fetch_sub(1, Relaxed);

    let body = serde_json::from_str(&body).unwrap_or_default();
    let (mut status, mut answer) = match headers.get("authorization") {
        _ if live => (200, json!({ "status": "ok" })),
        None if was_busy && has(Fault::RefusesSignIns) => (429, json!({ "code": "too_many" })),
        None => fake.session(&body),
        Some(token) => {
            let token = token.to_str().unwrap().strip_prefix("Bearer ");
            // One of the faults shows in each tenth request, in turn.
            let number = fake.requests.fetch_add(1, Relaxed);
            let fault = faults
                .filter(|faults| !faults.is_empty() && number % 10 == 0)
                .map(|faults| faults[number / 10 % faults.len()]);
            fake.answer_user(token.unwrap().parse().unwrap(), &uri, &body, fault)
        }
    };
    if busy && !live && has(Fault::GivesUp) {
        (status, answer) = (503, json!({ "code": "request.timeout" }));
    }
    (StatusCode::from_u16(status).unwrap(), Json(answer))
}

impl Fake {
    /// Signs a user up, who comes with a name, or in.
    fn session(&self, body: &Value) -> (u16, Value) {
        let email = body["email"].as_str().unwrap();
        let mut users = self.users.lock().unwrap();
        let session = json!({ "userId": email, "accessToken": users.len().to_string() });
        if body.get("name").is_none() {
            return (200, session);
        }
        users.push((email.to_owned(), Vec::new()));
        (201, session)
    }

    fn answer_user(
        &self,
        user: usize,
        uri: &Uri,
        body: &Value,
        fault: Option<Fault>,
    ) -> (u16, Value) {
        let mut users = self.users.lock().unwrap();
        // Somebody else, where the fault is to mix up two users.
        let seen = (user + usize::from(fault == Some(Fault::MixesUp))) % users.len();
        let newest = |from: usize, count: usize| -> Vec<Value> {
            let orders = users[seen].1.iter().rev();
            orders.skip(from).take(count).cloned().collect()
        };
        match (uri.path(), uri.query()) {
            _ if fault == Some(Fault::Fails) => (500, json!({ "code": "internal" })),
            _ if fault == Some(Fault::Refuses) => (503, json!({ "code": "full" })),
            ("/api/v1/users/me", _) => (200, json!({ "id": users[seen].0 })),
            ("/graphql", _) => {
                let nodes = newest(0, 20);
                (200, json!({ "data": { "orders": { "nodes": nodes } } }))
            }
            ("/api/v1/orders", Some("limit=20")) => (200, json!({ "items": newest(0, 20) })),
            // All of them, in pages of 30.
            ("/api/v1/orders", Some(query)) => {
                let after = query.split_once("after=").map_or("0", |(_, after)| after);
                let after: usize = after.parse().unwrap();
                let next = after + 30;
                let more = next < users[user].1.len();
                let cursor = more.then(|| next.to_string());
                let page = json!({ "items": newest(after, 30), "nextCursor": cursor });
                (200, page)
            }
            ("/api/v1/orders", None) => {
                assert_eq!(body, &json!({ "totalCents": body["totalCents"] }));
                let (email, orders) = &mut users[user];
                let order = |number: usize| json!({ "id": format!("{email}/{number}"), "customerId": email });
                let placed = order(self.requests.fetch_add(1, Relaxed));
                let kept = match fault {
                    Some(Fault::LosesAnOrder) => vec![],
                    Some(Fault::KeepsItTwice) => vec![placed.clone(), placed.clone()],
                    Some(Fault::PlacesTwo) => {
                        vec![placed.clone(), order(self.requests.fetch_add(1, Relaxed))]
                    }
                    _ => vec![placed.clone()],
                };
                orders.extend(kept);
                (201, placed)
            }
            (path, _) => {
                let id = path.strip_prefix("/api/v1/orders/").unwrap();
                let theirs = users[seen].1.iter().find(|order| order["id"] == id);
                (200, theirs.or(users[seen].1.first()).unwrap().clone())
            }
        }
    }
}

#[test]
fn options_say_what_to_measure() {
    let read = |line: &str| options(line.split_whitespace().map(str::to_owned));

    let none = read("").unwrap().unwrap();
    let all = read(
        "--bento a --set APP_ENV=b --beside c --set D=e=f --quick \
         --report g",
    );
    let all = all.unwrap().unwrap();

    assert_eq!(none.programs.len(), 1);
    assert_eq!(none.programs[0].path, Path::new("target/release/bento"));
    assert_eq!(none.plan.rounds, Plan::FULL.rounds);
    assert!(none.report.is_none());
    // The settings are the first program's alone.
    let [this, that] = all.programs.as_slice() else {
        panic!("two programs");
    };
    assert_eq!(
        (this.path.as_path(), that.path.as_path()),
        (Path::new("a"), Path::new("c"))
    );
    let settings = [("APP_ENV", "b"), ("D", "e=f")];
    assert_eq!(
        this.settings,
        settings.map(|(name, value)| (name.to_owned(), value.to_owned()))
    );
    assert!(that.settings.is_empty());
    assert_eq!(all.plan.rounds, Plan::QUICK.rounds);
    assert_eq!(all.report.as_deref(), Some(Path::new("g")));
    assert!(read("--quick --help").unwrap().is_none());
    for wrong in [
        "--besides c",
        "--beside",
        "--set NAME",
        "--set LOG_FORMAT=pretty",
        "--set DATABASE_URL=postgres://db.example.com/app",
        "--set ORDERS_DATABASE_READ_URL=postgres://db.example.com/app",
        "c",
    ] {
        assert!(read(wrong).is_err(), "{wrong}");
    }
}

/// Only one test at a time measures: another's load would slow its server.
static ALONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Too short to say how fast a server is, and long enough for its fault to
/// show.
const SHORT: Plan = Plan {
    rounds: 1,
    round: Duration::from_millis(25),
    step: Duration::from_millis(40),
    flood: Duration::from_millis(100),
};

async fn results(faults: &'static [Fault]) -> Results {
    let targets = vec![server(faults).await];
    measure(targets, SHORT).await.unwrap().pop().unwrap()
}

#[tokio::test]
async fn a_server_that_does_all_right_is_measured_and_has_no_fault() {
    let _alone = ALONE.lock().await;

    let results = results(&[]).await;

    assert!(results.faults.is_empty());
    assert_eq!(results.rounds.len(), LOADS.len());
    for (load, rounds) in LOADS.iter().zip(&results.rounds) {
        assert_eq!(rounds.len(), 1, "{}", load.name);
        assert!(rounds[0].a_second > 100.0, "{}", load.name);
        // The server takes a millisecond for each.
        assert!(
            rounds[0].median >= Duration::from_millis(1),
            "{}",
            load.name
        );
        assert!(rounds[0].p99 >= rounds[0].median, "{}", load.name);
    }
    let flood = results.flood.unwrap();
    assert_eq!(flood.refused, 0);
    assert!(flood.answers.a_second > 100.0);
}

/// Each server here has faults that do not hide each other.
#[tokio::test]
async fn each_fault_is_found() {
    use Fault::*;
    let _alone = ALONE.lock().await;
    for signs in [
        &[
            (LosesAnOrder, "that it confirmed are not in the user's list"),
            (KeepsItTwice, "are in the user's list more than once"),
            (
                PlacesTwo,
                "are in a user's list, and it confirmed none of them",
            ),
        ][..],
        &[
            (MixesUp, ": not what this user asked for"),
            (Fails, ": 500 internal"),
            (Refuses, "with no more than it can take: "),
        ],
        &[
            (SeemsDead, "GET /health/live during a flood"),
            (StaysSlow, "a light load still took"),
        ],
    ] {
        let faults: Vec<_> = signs.iter().map(|(fault, _)| *fault).collect();

        let found = results(faults.leak()).await.faults;

        for (fault, sign) in signs {
            let is_found = found.iter().any(|found| found.contains(sign));
            assert!(is_found, "{fault:?} is not in {found:?}");
        }
    }
}

#[tokio::test]
async fn a_server_may_give_up_on_what_it_has_no_room_for() {
    let _alone = ALONE.lock().await;

    let results = results(&[Fault::GivesUp, Fault::RefusesSignIns]).await;

    let flood = results.flood.unwrap();
    assert!(flood.refused > 0);
    assert!(flood.sign_ins_refused > 0);
    assert!(results.faults.is_empty(), "{:?}", results.faults);
}

/// From where more comes in than it can take, a refusal is no fault, and the
/// report says how many there were.
#[tokio::test]
async fn a_server_may_refuse_some_of_more_than_it_can_take() {
    let _alone = ALONE.lock().await;

    let results = results(&[Fault::Refuses]).await;

    let refused: Vec<_> = results.steps.iter().map(|step| step.refused).collect();
    assert_eq!(refused[..5], [0; 5]);
    assert!(refused[5] + refused[6] > 0);
}

/// Requests that come in while the server is behind wait for it, though no
/// connection has sent them yet.
#[tokio::test]
async fn an_answers_time_counts_from_when_its_request_came_in() {
    let _alone = ALONE.lock().await;
    let target = Arc::new(server(&[Fault::Queues]).await);
    let half_within = async |pace| -> (Outcome, Duration) {
        let traffic = Traffic {
            mix: &[Operation::ReadMe],
            connections: 1,
            time: Duration::from_millis(300),
            pace,
        };
        let mut outcome = send(&target, traffic).await.unwrap();
        outcome.times.sort_unstable();
        let median = outcome.times[outcome.times.len() / 2];
        (outcome, median)
    };

    // It answers no more than 170 a second, one after another.
    let (_, as_answered) = half_within(Pace::AsAnswered).await;
    let (outcome, arriving) = half_within(Pace::Arriving(400.0)).await;

    // Half of some 120 requests, at 5 ms each at least, less the time within
    // which they came.
    assert!(arriving > Duration::from_millis(100), "{arriving:?}");
    assert!(as_answered < arriving / 4, "{as_answered:?}");
    assert!(outcome.took > Duration::from_millis(500));
    assert!(
        (90..150).contains(&outcome.times.len()),
        "{}",
        outcome.times.len()
    );
}
