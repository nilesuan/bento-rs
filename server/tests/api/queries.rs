//! How many queries each list of the API makes, of Bento's own modules too,
//! and that none makes more when it has more rows (ADR 0235).

use std::pin::Pin;

use files_domain::jobs::DELETE_CONTENT;
use identity_domain::{
    AppAddress, AppName, CodeChallenge, ConnectedApp, ConnectedAppRepository as _, Connection,
    ReturnAddress,
    authorization::{self, CONNECT_APP},
};
use identity_infrastructure::{ENCRYPTED, PgConnectedAppRepository, SIGNED};
use kernel::{Actor, Change, Clock as _, NewJob, SystemClock};
use platform::{config::EncryptionMode, crypto::Protected, testing::module_keys};
use serde_json::json;
use sqlx::PgPool;
use testing::queries::*;

use crate::support::{APP, APP_RESOURCE, APP_RETURN};

/// Every list, with what makes a row of it.
const LISTS: &[List] = &[
    // access
    list("GET /api/v1/policies", "policies").rows(&[POLICY]),
    list("GET /api/v1/roles", "roles").rows(&[ROLE]),
    list("GET /api/v1/groups", "groups").rows(&[GROUP]),
    list(
        "GET /api/v1/groups/staff/members",
        r#"groupMembers(group: "staff")"#,
    )
    .after(&[("PUT /api/v1/groups/staff", Some("{}"))])
    .rows(&[
        SERVICE_ACCOUNT,
        ("PUT /api/v1/groups/staff/members/<made>", None),
    ]),
    list(
        "GET /api/v1/users/<user>/roles",
        r#"userRoles(userId: "<user>")"#,
    )
    .rows(&[ROLE, ("PUT /api/v1/users/<user>/roles/role_<n>", None)]),
    list(
        "GET /api/v1/users/<user>/groups",
        r#"userGroups(userId: "<user>")"#,
    )
    .rows(&[GROUP, ("PUT /api/v1/groups/group_<n>/members/<user>", None)]),
    list(
        "GET /api/v1/users/<user>/policies",
        r#"userPolicies(userId: "<user>")"#,
    )
    .rows(&[
        POLICY,
        ("PUT /api/v1/users/<user>/policies/Policy<n>", None),
    ]),
    list(
        "GET /api/v1/service-accounts/<parent>/roles",
        r#"serviceAccountRoles(serviceAccountId: "<parent>")"#,
    )
    .after(&[SERVICE_ACCOUNT])
    .rows(&[
        ROLE,
        (
            "PUT /api/v1/service-accounts/<parent>/roles/role_<n>",
            None,
        ),
    ]),
    list(
        "GET /api/v1/service-accounts/<parent>/groups",
        r#"serviceAccountGroups(serviceAccountId: "<parent>")"#,
    )
    .after(&[SERVICE_ACCOUNT])
    .rows(&[
        GROUP,
        ("PUT /api/v1/groups/group_<n>/members/<parent>", None),
    ]),
    list(
        "GET /api/v1/service-accounts/<parent>/policies",
        r#"serviceAccountPolicies(serviceAccountId: "<parent>")"#,
    )
    .after(&[SERVICE_ACCOUNT])
    .rows(&[
        POLICY,
        (
            "PUT /api/v1/service-accounts/<parent>/policies/Policy<n>",
            None,
        ),
    ]),
    list("GET /api/v1/access/changes", "accessChanges").rows(&[ROLE]),
    // audit
    list("GET /api/v1/audit/changes", "auditChanges").rows(&[ROLE]),
    // features
    list("GET /api/v1/features", "features")
        .rows_in_the_code("the features that the modules declare"),
    list("GET /api/v1/features/enabled", "enabledFeatures")
        .rows_made_by(turn_a_feature_on)
        .at_most(FEATURES.len()),
    // files
    list("GET /api/v1/files", "files")
        .rows(&[("POST /api/v1/files?name=notes-<n>.json", Some("{}"))]),
    // identity
    list("GET /api/v1/service-accounts", "serviceAccounts").rows(&[SERVICE_ACCOUNT]),
    list(
        "GET /api/v1/service-accounts/<parent>/secrets",
        r#"clientSecrets(serviceAccountId: "<parent>")"#,
    )
    .after(&[SERVICE_ACCOUNT])
    .rows(&[(
        "POST /api/v1/service-accounts/<parent>/secrets",
        Some("{}"),
    )])
    .at_most(identity_domain::ClientSecret::MAX_WORKING),
    list("GET /api/v1/auth/connected-apps", "connectedApps").rows_made_by(connect_an_app),
    list("GET /api/v1/identity/changes", "identityChanges").rows(&[SERVICE_ACCOUNT]),
    // jobs
    list("GET /api/v1/jobs/dead", "deadJobs").rows_made_by(have_a_job_die),
    // orders
    list("GET /api/v1/orders", "orders")
        .rows(&[("POST /api/v1/orders", Some(r#"{ "totalCents": 1250 }"#))]),
    // users
    list("GET /api/v1/users", "users").rows(&[(
        "POST /api/v1/auth/sign-up",
        Some(
            r#"{ "email": "user-<n>@example.com", "name": "Ada Lovelace", "password": "<password>" }"#,
        ),
    )]),
];

const ROLE: Request = ("PUT /api/v1/roles/role_<n>", Some("{}"));
const GROUP: Request = ("PUT /api/v1/groups/group_<n>", Some("{}"));
const POLICY: Request = (
    "PUT /api/v1/policies/Policy<n>",
    Some(
        r#"{ "document": { "Statement": [{ "Effect": "Allow", "Action": "users:GetUser", "Resource": "*" }] } }"#,
    ),
);
const SERVICE_ACCOUNT: Request = (
    "POST /api/v1/service-accounts",
    Some(r#"{ "name": "account-<n>" }"#),
);

type Made<'a> = Pin<Box<dyn Future<Output = ()> + 'a>>;

/// The features that are turned on, one for each row.
const FEATURES: [&str; 2] = ["files:SweepUnusedContent", "identity:ConnectedApps"];

fn turn_a_feature_on(world: &World, n: usize) -> Made<'_> {
    Box::pin(world.app.turn_on(FEATURES[n % FEATURES.len()]))
}

/// No request lets an app in here: the server reads what one says of itself
/// over HTTPS, from where it says.
fn connect_an_app(world: &World, _: usize) -> Made<'_> {
    Box::pin(async {
        let admin = world.admin.uuid();
        let now = SystemClock.now();
        let asked = Connection {
            address: AppAddress::parse(APP).expect("an address"),
            name: AppName::parse("Claude"),
            resource: APP_RESOURCE.to_owned(),
            return_address: ReturnAddress::parse(APP_RETURN).expect("an address"),
            challenge: CodeChallenge::from_slice(&[7; 32]).expect("32 bytes"),
        };
        let (app, _, code) = ConnectedApp::connect(admin, asked, now);
        let change = Change::new(
            &Actor::user(admin),
            CONNECT_APP,
            authorization::connected_app(app.id()),
            now,
        );
        let pool = PgPool::connect(&world.database_url)
            .await
            .expect("the database");
        let protected = Protected {
            encrypted: ENCRYPTED,
            signed: SIGNED,
        };
        let keys = module_keys(&pool, "identity", protected, EncryptionMode::On).await;
        PgConnectedAppRepository::new(pool.clone(), keys)
            .insert(&app, &code, &change)
            .await
            .expect("the connection is saved");
        pool.close().await;
    })
}

/// A job whose payload names no content can never succeed.
fn have_a_job_die(world: &World, _: usize) -> Made<'_> {
    Box::pin(async {
        let job = NewJob::new(DELETE_CONTENT, &json!({ "key": "../etc" })).expect("a payload");
        world.app.enqueue(job).await;
        world.app.run_jobs().await;
    })
}

/// A list that the table leaves out would make as many queries as it likes.
#[tokio::test]
async fn every_list_of_the_api_has_a_row() {
    check_every_list(&server::program(), LISTS).await;
}

// The test that needs Postgres is in a module named after it, which CI selects
// it by (xtask/src/integrations.rs).
mod postgres {
    use super::*;

    /// 2 rows and 20 take the same, as many as `server/queries.txt` says.
    #[test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    fn no_list_makes_more_queries_for_more_rows() {
        check_queries(&server::program(), LISTS, env!("CARGO_MANIFEST_DIR"));
    }
}
