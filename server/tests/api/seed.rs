//! What `bento seed` leaves in an empty database, as a developer finds it
//! over REST, and what it refuses.

use axum::http::StatusCode;
use framework::seed;
use identity_infrastructure::testing::FakeProvider;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::support::{TestApp, TestUser};

/// A password for the seed. It is of no constant: CodeQL takes one that
/// reaches the `password` of a function for a secret in the code.
fn new_password() -> String {
    Uuid::now_v7().to_string()
}

/// Whom `address` signs in as, with the `password` that the seed was given.
async fn signed_in(app: &TestApp, address: &str, password: &str) -> TestUser {
    let session = app.sign_in(address, password).await;
    assert_eq!(session.status, StatusCode::OK, "{address}: {session:?}");
    TestUser::from_session(address, &session.body)
}

/// The `field` of each of `items`, in alphabetical order.
fn each(items: &Value, field: &str) -> Vec<String> {
    let items = items.as_array().expect("a list");
    let mut texts: Vec<_> = items
        .iter()
        .map(|item| item[field].as_str().expect("a text").to_owned())
        .collect();
    texts.sort();
    texts
}

/// The addresses of the users that `admin` lists.
async fn users(app: &TestApp, admin: &TestUser) -> Vec<String> {
    let listed = app.get_as(admin, "/api/v1/users?limit=100").await;
    assert_eq!(listed.status, StatusCode::OK, "{listed:?}");
    each(&listed.body["items"], "email")
}

/// The names of the roles that `user` was given, as they read them.
async fn roles(app: &TestApp, user: &TestUser) -> Vec<String> {
    let own = format!("/api/v1/users/{}/roles", user.id);
    let given = app.get_as(user, &own).await;
    assert_eq!(given.status, StatusCode::OK, "{given:?}");
    each(&given.body, "name")
}

#[tokio::test]
async fn it_makes_an_admin_and_customers_who_sign_in_and_see_their_own_orders() {
    let app = TestApp::in_memory().await;
    let password = new_password();

    let printed = seed(app.modules(), &password).await.expect("it is empty");

    let addresses: Vec<_> = printed.lines().collect();
    assert_eq!(addresses.len(), 6, "{printed}");
    assert!(addresses.is_sorted(), "{printed}");
    let (admin, customers) = addresses.split_first().expect("the admin's");
    let admin = signed_in(&app, admin, &password).await;
    assert_eq!(roles(&app, &admin).await, ["admin"]);
    assert_eq!(users(&app, &admin).await, addresses, "nobody else");

    let mut cancelled = 0;
    let mut anothers: Option<String> = None;
    for address in customers {
        let customer = signed_in(&app, address, &password).await;
        let listed = app.get_as(&customer, "/api/v1/orders").await;
        assert_eq!(listed.status, StatusCode::OK, "{address}: {listed:?}");
        let orders = listed.body["items"].as_array().expect("a page");
        assert!((2..=3).contains(&orders.len()), "{address}: {orders:?}");
        for order in orders {
            assert_eq!(order["customerId"], customer.id, "{address}");
            match order["status"].as_str() {
                Some("PLACED") => {}
                Some("CANCELLED") => cancelled += 1,
                _ => panic!("{address}: {order}"),
            }
        }
        assert!(roles(&app, &customer).await.is_empty(), "{address}");
        if let Some(order) = anothers {
            let hidden = app
                .get_as(&customer, &format!("/api/v1/orders/{order}"))
                .await;
            assert_eq!(hidden.status, StatusCode::NOT_FOUND, "{address}");
        }
        anothers = orders[0]["id"].as_str().map(str::to_owned);
    }
    assert_eq!(cancelled, 1);
}

#[tokio::test]
async fn it_leaves_every_feature_off_and_each_address_to_be_confirmed() {
    let app = TestApp::in_memory().await;
    let password = new_password();

    let printed = seed(app.modules(), &password).await.expect("it is empty");

    let admin = signed_in(&app, "admin@example.com", &password).await;
    let features = app.get_as(&admin, "/api/v1/features").await;
    assert_eq!(features.status, StatusCode::OK, "{features:?}");
    let features = features.body.as_array().expect("the features");
    assert!(!features.is_empty());
    for feature in features {
        assert_eq!(feature["updatedAt"], Value::Null, "{feature}");
    }

    // As any sign-up does, once the workers run.
    let emails = app.emails().await;
    let mut to: Vec<_> = emails.iter().map(|email| email.to().as_str()).collect();
    to.sort_unstable();
    assert_eq!(to, printed.lines().collect::<Vec<_>>());
}

#[tokio::test]
async fn it_makes_nothing_where_there_is_a_user_or_the_password_is_too_short() {
    let app = TestApp::in_memory().await;
    let password = new_password();

    // One character fewer than a password needs.
    let short = &password[..14];
    let weak = seed(app.modules(), short).await.expect_err("too short");
    assert_eq!(weak.code(), "identity.weak_password");

    // Had it made anyone, this would be refused for that.
    let ada = app.admin("ada@example.com").await;
    let taken = seed(app.modules(), &password).await.expect_err("a user");
    assert_eq!(taken.code(), "seed.users_exist");
    assert_eq!(users(&app, &ada).await, ["ada@example.com"]);
    assert_eq!(app.emails().await.len(), 1, "ada's own");
}

/// Their own name is easy to guess for one of them alone, the last.
#[tokio::test]
async fn it_makes_nothing_where_one_of_them_may_not_have_the_password() {
    let app = TestApp::in_memory().await;
    let password = new_password();
    seed(app.modules(), &password).await.expect("it is empty");
    let admin = signed_in(&app, "admin@example.com", &password).await;
    let listed = app.get_as(&admin, "/api/v1/users?limit=100").await;
    let last = each(&listed.body["items"], "name").pop().expect("a name");
    let named = last.repeat(2);

    let app = TestApp::in_memory().await;
    let refused = seed(app.modules(), &named).await.expect_err("their name");

    assert_eq!(refused.code(), "identity.weak_password", "{last}");
    let another = json!({ "email": "bob@example.com", "name": "Bob", "password": named });
    let signed_up = app.post("/api/v1/auth/sign-up", another).await;
    assert_eq!(signed_up.status, StatusCode::CREATED, "{signed_up:?}");
    let ada = app.admin("ada@example.com").await;
    assert_eq!(
        users(&app, &ada).await,
        ["ada@example.com", "bob@example.com"]
    );
}

#[tokio::test]
async fn it_makes_no_account_where_an_identity_provider_keeps_them() {
    let provider = FakeProvider::start().await;
    let app = TestApp::with_provider(&provider).await;

    let refused = seed(app.modules(), &new_password()).await;
    let refused = refused.expect_err("a provider");

    assert_eq!(refused.code(), "identity.provider_managed");
}
