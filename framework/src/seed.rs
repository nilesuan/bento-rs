//! What the `seed` command does: it fills an empty development database with
//! an admin and five customers, through the use cases that the API calls, so
//! that a developer can sign in and try the routes at once (ADR 0129), and
//! has the project's modules add what is theirs ([`Seed`](crate::Seed)).

use std::iter;

use access_application::Principal;
use identity_application::SignUpInput;
use kernel::{Actor, AppError, PageRequest};
use platform::database::reading_from_writer;

use crate::Modules;

/// Who manages the rest: an address and a name. `example.com` is kept for
/// examples (RFC 2606), so an email to it reaches nobody.
const ADMIN: (&str, &str) = ("admin@example.com", "Admin");

/// The customers. None is `ada@example.com`, whom the tour in
/// `docs/guides/try-the-api.md` signs up by hand.
const CUSTOMERS: [(&str, &str); 5] = [
    ("alice@example.com", "Alice Martin"),
    ("bruno@example.com", "Bruno Costa"),
    ("chen@example.com", "Chen Wei"),
    ("dana@example.com", "Dana Cohen"),
    ("emeka@example.com", "Emeka Okafor"),
];

/// Signs them up, each with `password`, gives the admin the `admin` role,
/// and has each of the project's modules make what it seeds. Returns what to
/// print: the addresses to sign in with, a line each, the admin's first.
///
/// It makes nothing where an identity provider keeps the accounts, where
/// there is a user already, or when `password` is too short, or easy to
/// guess for any of them, as one that holds their name is. What stops it
/// later leaves what it has made, which the next call does not add to.
pub async fn seed(modules: &Modules, password: &str) -> Result<String, AppError> {
    let system = Actor::system();
    let accounts = modules.identity.accounts()?;
    // Asked of the writer: a replica may lack a user of a moment ago.
    let first = PageRequest::first(1)?;
    let users = reading_from_writer(modules.users.list_users.execute(&system, first)).await?;
    if !users.items().is_empty() {
        return Err(AppError::conflict(
            "seed.users_exist",
            "there are users already, and `seed` fills only a database that has none",
        ));
    }

    let input = |email: &str, name: &str| SignUpInput {
        email: email.to_owned(),
        name: name.to_owned(),
        password: password.to_owned(),
    };
    for (email, name) in iter::once(ADMIN).chain(CUSTOMERS) {
        let input = input(email, name);
        accounts.sign_up.check_password(&input).await?;
    }

    // Each sign-up begins a session, whose tokens nobody gets: it ends unused.
    let sign_up = async |email: &str, name: &str| {
        let sign_up = accounts.sign_up.execute(&system, input(email, name));
        Ok::<_, AppError>(sign_up.await?.user_id)
    };

    let (email, name) = ADMIN;
    let admin = Principal::User(sign_up(email, name).await?);
    modules
        .access
        .assign_role
        .execute(&system, admin, "admin")
        .await?;
    let mut addresses = format!("{email}\n");

    let mut customers = Vec::new();
    for (email, name) in CUSTOMERS {
        // Some things only a user can make. This one was made just above,
        // so the command may act as them (ADR 0129).
        customers.push(Actor::user(sign_up(email, name).await?));
        addresses.push_str(email);
        addresses.push('\n');
    }
    for seed in &modules.plugged.seeds {
        seed.seed(&customers).await?;
    }
    Ok(addresses)
}
