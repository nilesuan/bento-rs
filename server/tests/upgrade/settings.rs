//! What an admin has set up before the upgrade: who may do what, a service
//! account, a feature that is on, and the record of it all. Either release
//! has to show it as it was, and to heed it.

use serde_json::{Map, Value, json};

use crate::{
    deployment::Deployment,
    mail::REFUSED,
    people::Person,
    releases::Release,
    requests::{Desk, Failed, Request},
};

/// The policy that lets its holder see the orders of others.
const SEES: &str = "sees-orders";
/// The one that keeps its holder from placing any.
const STOPS: &str = "stops-orders";
const ROLE: &str = "order_desk";
const GROUP: &str = "helpers";

/// What the code says of a feature, and no admin.
const SAID_OF_A_FEATURE: [&str; 3] = ["allOrNothing", "description", "lasting"];

pub struct Settings {
    pub admin: Person,
    /// Of the group, whose role lets its members see everybody's orders.
    helper: Person,
    /// Somebody who has one order, and may not place another.
    stopped: Person,
    /// The service account's id and secret, as it sends them.
    client: String,
    /// What the last release showed of it all, by the path that shows it.
    shown: Vec<(String, Value)>,
}

impl Settings {
    /// How many jobs have died. One did, as this was set up: that of an email
    /// which was refused.
    pub const DEAD_JOBS: &str = "SELECT count(*) FROM jobs.dead_jobs";

    /// Sets everything up in `deployment`, where only `last` runs.
    pub fn make(deployment: &Deployment, last: &Release) -> Result<Self, String> {
        let desk = &deployment.desk;
        let failed = |_: Failed| "the admin's requests".to_owned();
        let admin = Person::sign_up(desk, "admin").map_err(failed)?;
        deployment.run(last, &["grant-role", &admin.id, "admin"])?;
        let mut made = Self::ask_for_all(deployment, admin).map_err(failed)?;
        deployment.wait_until("the job of an email that is refused is dead", || {
            deployment.count(Self::DEAD_JOBS) == 1
        })?;
        made.remember(desk).map_err(failed)?;
        Ok(made)
    }

    fn ask_for_all(deployment: &Deployment, admin: Person) -> Result<Self, Failed> {
        let (desk, mail) = (&deployment.desk, &*deployment.mail);
        let helper = Person::sign_up(desk, "helper")?;
        let mut stopped = Person::sign_up(desk, "stopped")?;
        stopped.order(desk, mail)?;
        // Nobody gets an email there, so the job that sends it is dead.
        Person::sign_up(desk, REFUSED)?;

        let token = &*admin.token;
        let put = |path: String, body: Value, status| {
            desk.ask(&Request::put(&path, token, &body), status)
                .map(drop)
        };
        let policy = |effect: &str, actions: &[&str]| {
            let statement = json!({ "Effect": effect, "Action": actions, "Resource": "*" });
            let document = json!({ "Statement": [statement] });
            json!({ "description": "Made before the upgrade", "document": document })
        };
        let described = json!({ "description": "Made before the upgrade" });
        let sees = policy("Allow", &["orders:GetOrder", "orders:ListOrders"]);
        put(format!("/policies/{SEES}"), sees, 200)?;
        put(
            format!("/policies/{STOPS}"),
            policy("Deny", &["orders:PlaceOrder"]),
            200,
        )?;
        put(format!("/roles/{ROLE}"), described.clone(), 200)?;
        put(format!("/roles/{ROLE}/policies/{SEES}"), Value::Null, 204)?;
        put(format!("/groups/{GROUP}"), described, 200)?;
        put(format!("/groups/{GROUP}/roles/{ROLE}"), Value::Null, 204)?;
        put(
            format!("/groups/{GROUP}/members/{}", helper.id),
            Value::Null,
            204,
        )?;
        put(
            format!("/users/{}/policies/{STOPS}", stopped.id),
            Value::Null,
            204,
        )?;
        put(
            "/features/orders:Reorder".to_owned(),
            json!({ "everyone": true }),
            200,
        )?;

        let account = json!({ "name": "reports", "description": "Made before the upgrade" });
        let account = desk.ask(&Request::post("/service-accounts", token, &account), 201)?;
        let account = format!("/service-accounts/{}", account.text("id"));
        put(format!("{account}/roles/{ROLE}"), Value::Null, 204)?;
        let secrets = format!("{account}/secrets");
        let secret = desk.ask(&Request::post(&secrets, token, &json!({})), 201)?;
        let client = format!(
            "grant_type=client_credentials&client_id={}&client_secret={}",
            secret.text("clientId"),
            secret.text("clientSecret")
        );

        let paths = [
            "/policies".to_owned(),
            format!("/policies/{SEES}"),
            "/roles".to_owned(),
            "/groups".to_owned(),
            format!("/groups/{GROUP}/members"),
            format!("/users/{}/groups", helper.id),
            format!("/users/{}/policies", stopped.id),
            account.clone(),
            format!("{account}/roles"),
            secrets,
            "/features".to_owned(),
            "/jobs/dead".to_owned(),
            format!("/access/changes?limit=100&actor={}", admin.id),
            format!("/audit/changes?limit=100&actor={}", admin.id),
            format!("/identity/changes?limit=100&actor={}", admin.id),
        ];
        Ok(Self {
            shown: paths.map(|path| (path, Value::Null)).into(),
            admin,
            helper,
            stopped,
            client,
        })
    }

    fn remember(&mut self, desk: &Desk) -> Result<(), Failed> {
        for (path, shown) in &mut self.shown {
            let answer = desk.ask(&Request::get(path, &self.admin.token), 200)?;
            let mut now = answer.json();
            forget_what_no_admin_set_up(&mut now);
            let rows = now["items"].as_array().or(now.as_array());
            if rows.is_some_and(Vec::is_empty) {
                return Err(desk.wrong(&answer, "it shows nothing of what the admin set up"));
            }
            *shown = now;
        }
        Ok(())
    }

    /// All of it is there, and counts.
    pub fn check(&mut self, desk: &Desk) -> Result<(), Failed> {
        for person in [&mut self.admin, &mut self.helper, &mut self.stopped] {
            person.start_session(desk)?;
        }
        for (path, shown) in &self.shown {
            let answer = desk.ask(&Request::get(path, &self.admin.token), 200)?;
            if let Some(lost) = lost(&answer.json(), shown) {
                return Err(desk.wrong(&answer, &format!("of what an admin set up, {lost}")));
            }
        }
        let theirs = format!("/orders?customerId={}", self.stopped.id);
        let signed_in = desk.ask(&Request::form("/auth/token", &self.client), 200)?;
        for token in [&self.helper.token, &signed_in.text("access_token")] {
            let seen = desk.ask(&Request::get(&theirs, token), 200)?;
            let orders = seen.json()["items"].as_array().map_or(0, Vec::len);
            if orders != 1 {
                return Err(desk.wrong(&seen, &format!("it shows {orders} orders, not one")));
            }
        }
        let order = json!({ "totalCents": 1 });
        desk.ask(&Request::post("/orders", &self.stopped.token, &order), 403)?;
        let others = format!("/orders?customerId={}", self.helper.id);
        desk.ask(&Request::get(&others, &self.stopped.token), 403)
            .map(drop)
    }
}

/// Takes away what another release may well show in another way: what is built
/// in, the features that nobody has set, what the code says of the others,
/// and when a secret was last used.
fn forget_what_no_admin_set_up(value: &mut Value) {
    let is_feature = |fields: &Map<String, Value>| fields.contains_key("rollout");
    match value {
        Value::Array(items) => {
            items.retain(|item| {
                let untouched =
                    item.as_object().is_some_and(is_feature) && item["updatedAt"].is_null();
                item["builtIn"] != json!(true) && !untouched
            });
            items.iter_mut().for_each(forget_what_no_admin_set_up);
        }
        Value::Object(fields) => {
            fields.remove("lastUsedAt");
            if is_feature(fields) {
                fields.retain(|name, _| !SAID_OF_A_FEATURE.contains(&name.as_str()));
            }
            fields.values_mut().for_each(forget_what_no_admin_set_up);
        }
        _ => {}
    }
}

/// What `known` has that `seen` has not, if anything: a field with that
/// value, or an item of a list, wherever it is in it.
pub fn lost(seen: &Value, known: &Value) -> Option<String> {
    match (seen, known) {
        (Value::Object(seen), Value::Object(known)) => known.iter().find_map(|(name, known)| {
            let lost = lost(seen.get(name).unwrap_or(&Value::Null), known)?;
            Some(format!("{name}: {lost}"))
        }),
        (Value::Array(seen), Value::Array(known)) => {
            let gone = |known: &&Value| seen.iter().all(|seen| lost(seen, known).is_some());
            known
                .iter()
                .find(gone)
                .map(|known| format!("nothing is {known}"))
        }
        _ => (seen != known).then(|| format!("{seen} instead of {known}")),
    }
}

#[test]
fn what_the_code_says_is_nothing_that_an_admin_set_up() {
    let desk = json!({ "name": "desk", "description": "Ours", "builtIn": false });
    let set = json!({ "name": "a:On", "rollout": { "everyone": true }, "updatedAt": "2027" });
    let mut on = set.clone();
    on["description"] = json!("What it does");
    on["lasting"] = json!(true);
    let mut shown = json!([
        { "name": "admin", "description": "Everything", "builtIn": true },
        desk,
        on,
        { "name": "a:Off", "rollout": { "everyone": false }, "updatedAt": null },
        { "id": 1, "lastUsedAt": null },
    ]);

    forget_what_no_admin_set_up(&mut shown);

    assert_eq!(shown, json!([desk, set, { "id": 1 }]));
}

#[test]
fn what_is_lost_is_what_was_known_and_is_not_there() {
    let known = json!({ "items": [{ "id": 1, "total": 5 }] });
    let more = json!({ "items": [{ "id": 2 }, { "id": 1, "total": 5, "new": 0 }], "next": 3 });
    assert_eq!(lost(&more, &known), None);
    let changed = json!({ "items": [{ "id": 1, "total": 6 }] });
    let gone = r#"items: nothing is {"id":1,"total":5}"#;
    assert_eq!(lost(&changed, &known).as_deref(), Some(gone));
    assert_eq!(
        lost(&json!({}), &json!({ "id": 1 })).as_deref(),
        Some("id: null instead of 1")
    );
}
