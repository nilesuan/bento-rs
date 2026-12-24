//! What `bento seed` does: it fills an empty development database with an
//! admin, five customers and their orders, through the use cases that the
//! API calls, so that a developer can sign in and try the routes at once
//! (ADR 0129).

use access_application::Principal;
use identity_application::SignUpInput;
use kernel::{Actor, AppError, PageRequest};
use orders_application::PlaceOrderInput;
use platform::database::reading_from_writer;

use crate::Modules;

/// Who manages the rest: an address and a name. `example.com` is kept for
/// examples (RFC 2606), so an email to it reaches nobody.
const ADMIN: (&str, &str) = ("admin@example.com", "Admin");

/// The customers, and what each of their orders comes to, in cents. None is
/// `ada@example.com`, whom the README's quick start signs up by hand.
const CUSTOMERS: [(&str, &str, &[i64]); 5] = [
    ("alice@example.com", "Alice Martin", &[4_200, 12_900, 1_550]),
    ("bruno@example.com", "Bruno Costa", &[2_350, 8_990]),
    ("chen@example.com", "Chen Wei", &[19_900, 640, 3_275]),
    ("dana@example.com", "Dana Cohen", &[5_400, 7_750]),
    ("emeka@example.com", "Emeka Okafor", &[990, 26_000]),
];

/// Signs them up, each with `password`, gives the admin the `admin` role,
/// places the orders and cancels the last. Returns what to print: the
/// addresses to sign in with, a line each, the admin's first.
///
/// It makes nothing where an identity provider keeps the accounts, where
/// there is a user already, or when `password` breaks the rules. What stops
/// it later leaves what it has made, which the next call does not add to.
pub async fn seed(modules: &Modules, password: &str) -> Result<String, AppError> {
    let system = Actor::system();
    let accounts = modules.identity.accounts()?;
    // Asked of the writer: a replica may lack a user of a moment ago.
    let first = PageRequest::first(1)?;
    let users = reading_from_writer(modules.users.list_users.execute(&system, first)).await?;
    if !users.items().is_empty() {
        return Err(AppError::conflict(
            "seed.users_exist",
            "there are users already, and `bento seed` fills only a database that has none",
        ));
    }

    // Each sign-up begins a session, whose tokens nobody gets: it ends unused.
    let sign_up = async |email: &str, name: &str| {
        let input = SignUpInput {
            email: email.to_owned(),
            name: name.to_owned(),
            password: password.to_owned(),
        };
        let session = accounts.sign_up.execute(&system, input).await?;
        Ok::<_, AppError>(session.user_id)
    };

    let (email, name) = ADMIN;
    let admin = Principal::User(sign_up(email, name).await?);
    modules
        .access
        .assign_role
        .execute(&system, admin, "admin")
        .await?;
    let mut addresses = format!("{email}\n");

    let mut last = None;
    for (email, name, orders) in CUSTOMERS {
        // Only a user can place an order. This one was made just above, so
        // the command may act as them (ADR 0129).
        let customer = Actor::user(sign_up(email, name).await?);
        for &total_cents in orders {
            let input = PlaceOrderInput { total_cents };
            let order = modules.orders.place_order.execute(&customer, input).await?;
            last = Some((customer.clone(), order.id));
        }
        addresses.push_str(email);
        addresses.push('\n');
    }
    if let Some((customer, order)) = last {
        modules
            .orders
            .cancel_order
            .execute(&customer, order)
            .await?;
    }
    Ok(addresses)
}
