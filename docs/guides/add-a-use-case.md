# Add a use case

Settle first, in the issue, what the use case needs: [Decide before you build](../decide-first.md) asks the questions, and [answers them](../decide-first.md#an-example) for the one that this guide writes by hand.

A command writes a use case that acts on one of what a module keeps. The [walkthrough](#the-walkthrough) after it writes one by hand, file by file, and says why each part is there: read it for what the command leaves to you, and for any other use case.

## Generate it

```sh
cargo xtask new-use-case billing GetInvoice
```

The name is a verb and what it acts on, here an invoice of a [`billing` module](add-a-module.md). The verb says what is written:

| Name | Over REST | In GraphQL | What it does |
| --- | --- | --- | --- |
| `GetInvoice` | `GET /api/v1/invoices/{id}` | `invoice(id)` | Reads it. This one is whole |
| `DeleteInvoice` | `DELETE /api/v1/invoices/{id}` | `deleteInvoice(id)` | The deletion is for you to write |
| `CancelInvoice`, or any other verb | `POST /api/v1/invoices/{id}/cancel` | `cancelInvoice(id)` | The change is for you to write |

Each finds the invoice by its id, and asks for an action of its own, such as `billing:CancelInvoice`, with the invoice's facts. A caller whom no policy allows it gets the invoice's 404, or a 403 if they may read it. It comes with its unit tests and its row in the table of refusals, and is registered wherever a use case is. Where the module's resolvers answer with a `NullableIntObject`, as orders' do for a total that may not fit GraphQL's `Int`, so does this one. Then the command formats, updates the API's snapshots and checks the architecture.

**What is left to you**, for a use case that changes something:

1. **What it does**, at the `TODO` in `application/src/cancel_invoice.rs`. Until then it answers with an internal error, and so its row in `server/tests/api/refusals.rs` fails. The rule goes in the entity, as in [step 1](#1-domain-the-behaviour-and-the-action), and a new method of the port saves the change in every adapter, as in steps [2](#2-domain-the-port) and [3](#3-infrastructure-both-adapters-and-a-test). `CancelOrder`, in `modules/orders`, shows two things that a change often needs: it refuses one that raced another, and [records](add-a-module.md#7-record-who-changes-what) one of someone else's order.
2. **Who may do it.** Only admins may, until you add the action to a policy in `domain/policies/`, and raise the module's `revision`, as step 1 does too.
3. **What it takes**, if it needs more than an id: a wire type for the body, as in [step 5](#5-api-rest-and-graphql).
4. **Its end-to-end tests**, as in [step 6](#6-end-to-end-tests), and the documents that [step 7](#7-snapshot-and-checks) ends with.

The command refuses a use case that acts on no single thing, such as one that creates or lists, and a module that keeps what it has in another way than `orders` and the modules that `new-module` writes, such as `users`. It says what it did not find. Write those by hand. In the functions that it calls, such as `find_by_id`, the types of the arguments have to match, not their names.

## The walkthrough

This walkthrough adds **renaming a user** to the users module and exposes it as `PATCH /api/v1/users/{id}` and as the `renameUser` mutation. It is a new action, `users:UpdateUser`: a built-in policy lets users rename themselves, and admins may rename anyone. A rename of someone else is recorded, as [ADR 0054](../adr/0054-record-what-someone-does-to-another-users-data.md) says. Every step names a file and shows the code. Other use cases follow the same path. In a project that takes Bento as packages, `users` is not there to change: take the same steps in a module of your own.

## 1. Domain: the behaviour and the action

`modules/users/domain/src/user.rs`, in `impl User`:

```rust
/// Changes the display name.
pub fn rename(&mut self, name: UserName) {
    self.name = name;
}
```

No new error is needed: `UserName::parse` already rejects bad names with `users.invalid_name`. A new kind of failure would get a variant in `UserError` and its code in the `From<UserError> for AppError` impl in `error.rs`.

`modules/users/domain/src/authorization.rs`: declare the action, next to `GET_USER`, and add it to what the module can be asked:

```rust
pub const UPDATE_USER: Action = Action::new("users:UpdateUser");
```

```rust
pub const MODULE_ACCESS: ModuleAccess = ModuleAccess {
    module: "users",
    actions: &[GET_USER, LIST_USERS, DELETE_USER, CORRECT_USER, UPDATE_USER],
    // ...
```

Then decide who may do it by default. Every signed-in user holds `UsersSelfService`, through the `authenticated` role, so a statement there lets users rename themselves. In `modules/users/domain/policies/UsersSelfService.json`:

```json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Sid": "ReadYourself",
      "Effect": "Allow",
      "Action": "users:GetUser",
      "Resource": "urn:bento::users:user/${principal:Id}"
    },
    {
      "Sid": "RenameYourself",
      "Effect": "Allow",
      "Action": "users:UpdateUser",
      "Resource": "urn:bento::users:user/${principal:Id}"
    }
  ]
}
```

and in `MODULE_ACCESS`, its description becomes `"Read and rename yourself."`. The next startup installs the changed policy. A built-in policy changed, so raise `revision`, in the same `MODULE_ACCESS`, by one: an older release then leaves the new version as it is ([ADR 0040](../adr/0040-leave-a-newer-releases-jobs-and-built-ins.md)), and the test `built_ins` fails until you do. Step 7 updates its snapshot. Admins may rename anyone already, through `AdministratorAccess`. To let another role do it, an admin writes a policy and attaches it to that role at run time; see "Add an action or a policy" in [modules/AGENTS.md](../../modules/AGENTS.md#add-an-action-or-a-policy).

## 2. Domain: the port

The repository can correct a user, which is an operator's to do, and always recorded, but not update one. A rename of someone else is recorded, and the record is saved in the rename's own transaction, as a deletion's is, so the new method takes it too. In `modules/users/domain/src/ports.rs`, add to `trait UserRepository`:

```rust
/// Saves the changes to an existing user, and `change`, the record of the
/// action that made them, if there is one, in the same transaction
/// (ADR 0054). Fails with [`UserError::NotFound`](crate::UserError::NotFound),
/// and saves nothing, if the user does not exist.
async fn update(&self, user: &User, change: Option<&Change>) -> Result<(), AppError>;
```

## 3. Infrastructure: both adapters, and a test

`modules/users/infrastructure/src/postgres.rs`, in `impl UserRepository for PgUserRepository`. A name is encrypted, together with the address in the same row, so an `UPDATE` of the name alone would leave a row that does not open ([encrypt sensitive data](encrypt-sensitive-data.md#3-encrypt-a-column-of-your-module)). The adapter has a method that writes both, `put`, which saves the record in the same transaction, and which `correct` calls too:

```rust
async fn update(&self, user: &User, change: Option<&Change>) -> Result<(), AppError> {
    let name = Correction::Name(user.name().clone());
    if self.put(user.id(), &name, change).await? {
        Ok(())
    } else {
        Err(UserError::NotFound.into())
    }
}
```

`modules/users/infrastructure/src/memory.rs`, in `impl UserRepository for InMemoryUserRepository`. The users and their records share one lock, so it saves both or neither:

```rust
async fn update(&self, user: &User, change: Option<&Change>) -> Result<(), AppError> {
    let mut state = self.state.write().unwrap_or_else(PoisonError::into_inner);
    let State { users, changes, .. } = &mut *state;
    let stored = users
        .iter_mut()
        .find(|stored| stored.id() == user.id())
        .ok_or(UserError::NotFound)?;
    if let Some(change) = change {
        // Refused before anything changes, as Postgres refuses the record
        // and rolls the rename back with it.
        if changes.iter().any(|existing| existing.id == change.id) {
            return Err(AppError::internal(format!(
                "a change with id {} exists",
                change.id
            )));
        }
        changes.push(change.clone());
    }
    *stored = user.clone();
    Ok(())
}
```

The application's tests have stores of their own that implement the port: `Racing` in `modules/users/application/src/register_user.rs`, `SlowLookup`, `DeletedMeanwhile` and `CannotDelete` in `delete_user.rs`, and `AccountsDown` in `erase_user_data.rs`. Each needs `update` too. Those that wrap the in-memory repository pass the call on, as they do `insert`: `self.inner.update(user, change).await` in `Racing`, `self.users.update(user, change).await` in `SlowLookup`, and `self.0.update(user, change).await` in the other two. `AccountsDown` fails, as its other methods do:

```rust
async fn update(&self, _: &User, _: Option<&Change>) -> Result<(), AppError> {
    Err(down())
}
```

`modules/users/infrastructure/tests/contract.rs` holds the port's contract: checks that every adapter must pass. Add `UPDATE_USER` to its import of `users_domain::authorization`, and four checks, which `contract_tests!` runs against the in-memory adapter and against Postgres. `Store` is the file's name for an adapter of both `UserRepository` and `ChangeLog`, and `recorded` reads what one saved:

```rust
/// The record of `by` renaming `user`, `at`.
fn renamed_by(by: &Actor, user: &User, at: Timestamp) -> Change {
    let id = user.id().as_uuid();
    Change::new(by, UPDATE_USER, authorization::user(id), at).principal(id)
}

async fn updates_a_users_name(users: &dyn Store) {
    let mut ada = user("ada@example.com");
    users.insert(&ada).await.expect("insert");

    ada.rename(UserName::parse("Ada King").expect("valid name"));
    users.update(&ada, None).await.expect("update");

    assert_eq!(users.find_by_id(ada.id()).await.expect("find"), Some(ada));
    assert!(
        recorded(users, &ChangeFilter::default()).await.is_empty(),
        "no record given, none saved"
    );
}

async fn records_who_renamed_a_user(users: &dyn Store) {
    let mut ada = user("ada@example.com");
    users.insert(&ada).await.expect("insert");
    let admin = Actor::user(Uuid::now_v7());

    ada.rename(UserName::parse("Ada King").expect("valid name"));
    let rename = renamed_by(&admin, &ada, SystemClock.now());
    users.update(&ada, Some(&rename)).await.expect("update");

    assert_eq!(users.find_by_id(ada.id()).await.expect("find"), Some(ada));
    assert_eq!(recorded(users, &ChangeFilter::default()).await, [rename]);
}

async fn updating_a_missing_user_is_not_found(users: &dyn Store) {
    let ada = user("ada@example.com");
    let rename = renamed_by(&Actor::user(Uuid::now_v7()), &ada, SystemClock.now());

    let err = users
        .update(&ada, Some(&rename))
        .await
        .expect_err("missing user");

    assert_eq!(err.code(), "users.not_found");
    assert!(
        recorded(users, &ChangeFilter::default()).await.is_empty(),
        "nothing changed, nothing recorded"
    );
}

async fn a_duplicate_record_leaves_the_user_as_they_were(users: &dyn Store) {
    let mut ada = user("ada@example.com");
    users.insert(&ada).await.expect("insert");
    let admin = Actor::user(Uuid::now_v7());
    ada.rename(UserName::parse("Ada King").expect("valid name"));
    let first = renamed_by(&admin, &ada, SystemClock.now());
    users.update(&ada, Some(&first)).await.expect("update");
    let renamed = ada.clone();

    ada.rename(UserName::parse("Countess of Lovelace").expect("valid name"));
    let mut duplicate = renamed_by(&admin, &ada, SystemClock.now());
    duplicate.id = first.id;
    let err = users
        .update(&ada, Some(&duplicate))
        .await
        .expect_err("duplicate change id");

    assert_eq!(err.code(), "internal");
    assert_eq!(
        users.find_by_id(ada.id()).await.expect("find"),
        Some(renamed)
    );
    assert_eq!(recorded(users, &ChangeFilter::default()).await, [first]);
}
```

and list them in the macro at the top of the file:

```rust
kernel::contract_tests! {
    checks: [
        stores_and_finds_users,
        // ...
        updates_a_users_name,
        records_who_renamed_a_user,
        updating_a_missing_user_is_not_found,
        a_duplicate_record_leaves_the_user_as_they_were,
    ];
    // ...
```

No migration is needed, because the columns for the name exist. A schema change would be a new migration, which `cargo xtask new-migration users <description>` starts, written as [Change the database schema](change-the-database-schema.md) says.

## 4. Application: the use case

The use case takes the caller, `&Actor`, as its first argument and asks the authorizer before anything else: may this caller perform `users:UpdateUser` on `urn:bento::users:user/<id>`? A user is someone's data, so it asks with `authorize_or_hide_unless_readable`, as `DeleteUser` does ([What they may do](../architecture.md#what-they-may-do)). Anonymous callers get a 401, and callers who may read the user but not rename them, such as support staff, a 403. To everyone else the user does not exist: they get its 404, `users.not_found`, as `GetUser` gives them. The question needs nothing from the stored user, so it comes before the lookup.

A rename of someone else is recorded ([ADR 0054](../adr/0054-record-what-someone-does-to-another-users-data.md)). When the caller is not the user they rename, `!actor.is(input.id)`, the use case makes a record of it, a `kernel::Change`, as `DeleteUser` does, and the repository saves it with the rename. A user's rename of themselves is not recorded, so the records do not grow with users' own requests. This is not a check of the caller's roles, which rule 13 forbids: the policies have already decided who may rename whom, and this asks only whose name it is. The record's time comes from a `Clock`.

Every signed-in user can rename themselves as soon as this is deployed. A use case that should reach users gradually, or that an admin should be able to switch off, goes behind a feature, and asks for it before it asks the authorizer: [Put a feature behind a flag](../../modules/AGENTS.md#put-a-feature-behind-a-flag) has the steps.

New file `modules/users/application/src/rename_user.rs`:

```rust
use std::sync::Arc;

use kernel::{Actor, AppError, Authorizer, Change, Clock};
use users_domain::{
    UserError, UserId, UserName, UserRepository,
    authorization::{self, GET_USER, UPDATE_USER},
};
use uuid::Uuid;

use crate::UserView;

#[derive(Debug, Clone)]
pub struct RenameUserInput {
    pub id: Uuid,
    pub name: String,
}

/// Changes a user's display name. Needs `users:UpdateUser` on
/// `urn:bento::users:user/<id>`: users rename themselves through `UsersSelfService`.
/// A rename of someone else is recorded (ADR 0054).
#[derive(Clone)]
pub struct RenameUser {
    authorizer: Arc<dyn Authorizer>,
    users: Arc<dyn UserRepository>,
    clock: Arc<dyn Clock>,
}

impl RenameUser {
    pub fn new(
        authorizer: Arc<dyn Authorizer>,
        users: Arc<dyn UserRepository>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            authorizer,
            users,
            clock,
        }
    }

    pub async fn execute(
        &self,
        actor: &Actor,
        input: RenameUserInput,
    ) -> Result<UserView, AppError> {
        let resource = authorization::user(input.id);
        self.authorizer
            .authorize_or_hide_unless_readable(
                actor,
                &UPDATE_USER.on(resource.clone()),
                Some(&GET_USER.on(resource.clone())),
                UserError::NotFound.into(),
            )
            .await?;
        let name = UserName::parse(&input.name)?;
        let mut user = self
            .users
            .find_by_id(UserId::from_uuid(input.id))
            .await?
            .ok_or(UserError::NotFound)?;
        user.rename(name);
        // Whose name it is, not who may change it: the policies decided that.
        let change = if actor.is(input.id) {
            None
        } else {
            Some(Change::new(actor, UPDATE_USER, resource, self.clock.now()).principal(input.id))
        };
        self.users.update(&user, change.as_ref()).await?;
        if let Some(change) = change {
            change.trace();
        }
        Ok(UserView::from(&user))
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use kernel::{
        Author, ChangeFilter, PageRequest, SystemClock,
        testing::{FakeAuthorizer, TracedChanges},
    };
    use users_domain::ChangeLog;
    use users_infrastructure::InMemoryUserRepository;

    use super::*;
    use crate::{RegisterUser, RegisterUserInput};

    /// The use case, the authorizer it asks, the store it saves to, and a
    /// stored user, Ada.
    struct Setup {
        rename_user: RenameUser,
        authorizer: Arc<FakeAuthorizer>,
        users: Arc<InMemoryUserRepository>,
        ada: Uuid,
    }

    impl Setup {
        async fn new(authorizer: FakeAuthorizer) -> Self {
            let users = Arc::new(InMemoryUserRepository::default());
            // The store keeps the users and their erasures; the longest a
            // request or a job may run says how long a deleted user's id
            // stays refused once their erasure has ended.
            let ada = RegisterUser::new(
                users.clone(),
                users.clone(),
                Arc::new(SystemClock),
                Duration::from_secs(60),
            )
            .execute(RegisterUserInput {
                id: None,
                email: "ada@example.com".to_owned(),
                name: "Ada".to_owned(),
            })
            .await
            .unwrap()
            .id;
            let authorizer = Arc::new(authorizer);
            Self {
                rename_user: RenameUser::new(
                    authorizer.clone(),
                    users.clone(),
                    Arc::new(SystemClock),
                ),
                authorizer,
                users,
                ada,
            }
        }

        async fn records(&self) -> Vec<Change> {
            ChangeLog::list(
                &*self.users,
                &ChangeFilter::default(),
                PageRequest::first(100).unwrap(),
            )
            .await
            .unwrap()
            .into_items()
        }
    }

    fn rename(id: Uuid) -> RenameUserInput {
        RenameUserInput {
            id,
            name: "Ada King".to_owned(),
        }
    }

    #[tokio::test]
    async fn asks_to_update_the_user_then_renames_them() {
        let setup = Setup::new(FakeAuthorizer::allow_all()).await;

        let renamed = setup
            .rename_user
            .execute(&Actor::user(setup.ada), rename(setup.ada))
            .await
            .unwrap();

        assert_eq!(renamed.name, "Ada King");
        assert_eq!(
            setup.authorizer.asked(),
            [UPDATE_USER.on(format!("urn:bento::users:user/{}", setup.ada))]
        );
        assert!(setup.records().await.is_empty(), "her own name: no record");
    }

    #[tokio::test]
    async fn a_rename_of_someone_else_is_recorded() {
        let setup = Setup::new(FakeAuthorizer::allow_all()).await;
        let admin = Uuid::now_v7();
        let traced = TracedChanges::start();

        setup
            .rename_user
            .execute(&Actor::user(admin), rename(setup.ada))
            .await
            .unwrap();

        let [record] = setup.records().await.try_into().expect("one record");
        assert_eq!(
            (
                record.by,
                record.action.as_str(),
                record.resource,
                record.principal
            ),
            (
                Author::User(admin),
                "users:UpdateUser",
                format!("urn:bento::users:user/{}", setup.ada),
                Some(setup.ada),
            ),
            "who renamed whom"
        );
        assert_eq!(traced.actions(), ["users:UpdateUser"], "and logged");
    }

    #[tokio::test]
    async fn callers_who_may_read_the_user_are_told_they_may_not_rename_them() {
        let setup = Setup::new(FakeAuthorizer::allowing(|_, request| {
            request.action() == GET_USER
        }))
        .await;

        let support = setup
            .rename_user
            .execute(&Actor::user(Uuid::now_v7()), rename(setup.ada))
            .await
            .unwrap_err();

        assert_eq!(support.code(), "authorization.denied");
    }

    #[tokio::test]
    async fn to_everyone_else_the_user_does_not_exist() {
        let setup = Setup::new(FakeAuthorizer::deny_all()).await;

        let stranger = setup
            .rename_user
            .execute(&Actor::user(Uuid::now_v7()), rename(setup.ada))
            .await
            .unwrap_err();
        let anonymous = setup
            .rename_user
            .execute(&Actor::anonymous(), rename(setup.ada))
            .await
            .unwrap_err();

        assert_eq!(stranger.code(), "users.not_found");
        assert_eq!(anonymous.code(), "authentication.required");
        assert!(
            setup.records().await.is_empty(),
            "nothing changed, nothing recorded"
        );
    }
}
```

The fake authorizer stands in for the policies: `allow_all()`, `deny_all()`, or `allowing(|actor, request| …)` for a rule of your own, and `asked()` returns what the use case asked. `TracedChanges` catches the `change recorded` events that `change.trace()` logs. What the policies themselves allow is tested end to end, in step 6.

Register it in `modules/users/application/src/lib.rs`:

```rust
mod rename_user;
pub use rename_user::{RenameUser, RenameUserInput};

pub struct UsersUseCases {
    // ...
    pub rename_user: RenameUser,
}

// in UsersUseCases::new, above `delete_user`, which takes `authorizer`
// itself:
rename_user: RenameUser::new(authorizer.clone(), users.clone(), clock.clone()),
```

## 5. API: REST and GraphQL

Handlers and resolvers only pass the caller along; they never decide.

Wire type in `modules/users/api/src/dto.rs`:

```rust
/// Body of `PATCH /api/v1/users/{id}`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RenameUserRequest {
    /// The user's new display name.
    pub name: String,
}
```

Add `Deserialize` to the file's `serde` import if it is not there yet. `ToSchema` puts the type in the [OpenAPI document](../adr/0078-describe-the-rest-api-with-a-generated-openapi-document.md), with its doc comments as descriptions.

Route and handler in `modules/users/api/src/rest.rs`, importing `crate::dto::RenameUserRequest` and `users_application::RenameUserInput`. `routes!` registers the handler with its entry in the OpenAPI document, which `#[utoipa::path]` describes; the body's schema comes from `Json<RenameUserRequest>`:

```rust
.routes(routes!(get_user, rename_user, delete_user))
```

```rust
/// Renames a user.
///
/// Yourself, or anyone a policy lets you rename (`users:UpdateUser`).
#[utoipa::path(
    patch,
    path = "/api/v1/users/{id}",
    tag = "users",
    params(("id" = Uuid, Path, description = "The user's id.")),
    responses((status = OK, description = "The user, renamed.", body = UserDto))
)]
async fn rename_user(
    State(use_cases): State<UsersUseCases>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<Uuid>,
    Json(request): Json<RenameUserRequest>,
) -> ApiResult<Json<UserDto>> {
    let input = RenameUserInput {
        id,
        name: request.name,
    };
    let user = use_cases.rename_user.execute(&actor, input).await?;
    Ok(Json(user.into()))
}
```

Add the field to `UsersMutation` in `modules/users/api/src/graphql.rs`, beside `delete_user`, importing `users_application::RenameUserInput`:

```rust
#[Object]
impl UsersMutation {
    // ... delete_user

    /// Changes a user's display name. Needs `users:UpdateUser`: by default,
    /// on yourself.
    async fn rename_user(&self, ctx: &Context<'_>, id: Uuid, name: String) -> Result<UserDto> {
        let user = self
            .use_cases
            .rename_user
            .execute(graphql_actor(ctx), RenameUserInput { id, name })
            .await
            .map_err(graphql_error)?;
        Ok(user.into())
    }
}
```

Renaming is cheap. A field whose use case hashes or checks a password, or sends an email, would also take `#[graphql(guard = "Costly")]` (from `web`), so that one HTTP request runs only one such field, however many aliases or batched operations ask for it.

`UsersMutation` is already in the schema's `Mutation`. The first mutation of a module of yours needs an object of its own, `BillingMutation`, which the module's file in `server/src/` names as its `type Mutation`, in place of `NoFields`, and gives to `Parts::new` ([plug it in](add-a-module.md#4-plug-it-into-the-program)).

## 6. End-to-end tests

Requests like `post_as` come with `testing::TestApp`, which has none for `PATCH`. Add a `patch_as` helper to the `TestApp` of `server/tests/api/support.rs`, which imports `axum::http::Method` and `serde_json::Value` for it:

```rust
pub async fn patch_as(&self, user: &TestUser, uri: &str, body: Value) -> TestResponse {
    self.send(
        Method::PATCH,
        uri,
        Some(body.to_string()),
        Some(&bearer(user)),
    )
    .await
}
```

Then in `server/tests/api/rest.rs`, covering both sides of the rule:

```rust
#[tokio::test]
async fn users_rename_themselves_and_admins_rename_anyone() {
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;
    let bob = app.sign_up("bob@example.com").await;
    let support = app.user_with_role("support@example.com", "support").await;
    let admin = app.admin("admin@example.com").await;
    let uri = format!("/api/v1/users/{}", ada.id);

    let renamed = app
        .patch_as(&ada, &uri, json!({ "name": "Ada King" }))
        .await;
    assert_eq!(renamed.status, StatusCode::OK);
    assert_eq!(renamed.body["name"], "Ada King");

    let other = app.patch_as(&bob, &uri, json!({ "name": "Mallory" })).await;
    assert_eq!(other.status, StatusCode::NOT_FOUND);
    assert_eq!(other.body["code"], "users.not_found");

    let by_support = app
        .patch_as(&support, &uri, json!({ "name": "Mallory" }))
        .await;
    assert_eq!(by_support.status, StatusCode::FORBIDDEN);
    assert_eq!(by_support.body["code"], "authorization.denied");

    let by_admin = app
        .patch_as(&admin, &uri, json!({ "name": "Countess of Lovelace" }))
        .await;
    assert_eq!(by_admin.status, StatusCode::OK);
}
```

And in `server/tests/api/graphql.rs`:

```rust
#[tokio::test]
async fn renames_the_signed_in_user() {
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;

    let response = app
        .graphql_as(
            &ada,
            "mutation($id: UUID!) { renameUser(id: $id, name: \"Ada King\") { name } }",
            json!({ "id": ada.id }),
        )
        .await;

    assert_eq!(
        response["data"]["renameUser"]["name"], "Ada King",
        "{response}"
    );
}
```

And in `server/tests/api/changes.rs`, which reads admins' one list of changes: the admin's rename of Ada is recorded, and hers is not.

```rust
#[tokio::test]
async fn the_one_list_says_who_renamed_someone_else() {
    let app = TestApp::in_memory().await;
    let admin = app.admin("admin@example.com").await;
    let ada = app.sign_up("ada@example.com").await;
    let uri = format!("/api/v1/users/{}", ada.id);

    let own = app
        .patch_as(&ada, &uri, json!({ "name": "Ada King" }))
        .await;
    assert_eq!(own.status, StatusCode::OK, "{own:?}");
    let by_admin = app
        .patch_as(&admin, &uri, json!({ "name": "Countess of Lovelace" }))
        .await;
    assert_eq!(by_admin.status, StatusCode::OK, "{by_admin:?}");

    let about_ada = app
        .get_as(
            &admin,
            &format!("/api/v1/audit/changes?principal={}", ada.id),
        )
        .await;
    assert_eq!(about_ada.status, StatusCode::OK, "{about_ada:?}");
    let ada_urn = format!("urn:bento::users:user/{}", ada.id);
    assert_eq!(
        records(&about_ada.body["items"]),
        [record("USER", &admin, "users:UpdateUser", &ada_urn, None)],
        "the admin's rename; Ada's own is not recorded"
    );
}
```

And in `server/tests/api/refusals.rs`, a row in `ASKS`, which says what each route and field asks for. The test sends both requests as callers whom no policy allows it, and checks that they are refused and change nothing:

```rust
    ask(
        "users:UpdateUser",
        "users:user/<owner>",
        HiddenUnlessReadable("users.not_found"),
        "PATCH /api/v1/users/<owner>",
        r#"mutation { renameUser(id: "<owner>", name: "New") { name } }"#,
    )
    .with_body(r#"{ "name": "New" }"#),
```

A list gets a row in `LISTS` too, in `server/tests/api/queries.rs`, so that a test counts its queries of the database ([testing](../testing.md#writing-tests)). `renameUser` is none.

## 7. Snapshot and checks

The route adds an operation on a path the API already has: raise `OPERATIONS`, in `server/tests/api/openapi.rs`, by one, and leave `PATHS` as it is.

```sh
UPDATE_SNAPSHOTS=1 cargo test -p server --test api -- schema openapi
git diff server/schema.graphql      # expect only the new renameUser mutation
git diff server/openapi.json        # expect only PATCH /api/v1/users/{id} and RenameUserRequest
UPDATE_SNAPSHOTS=1 cargo test -p server --test api built_ins
git diff server/built-ins.json      # expect the new revision, and UsersSelfService's statement and description
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
docker compose up -d --wait postgres
DATABASE_URL=postgres://bento:bento@localhost:5432/bento cargo test -p bento-users-infrastructure -- --include-ignored
```

`cargo test --workspace` skips what needs a database, so the last command is what runs the new SQL: the contract's four checks, on Postgres.

Then update what describes the module: the routes in the `router` doc comment of `modules/users/api/src/rest.rs`, what users may do in the module doc of `modules/users/domain/src/authorization.rs`, the users row of the table of actions in [What they may do](../architecture.md#what-they-may-do), the [HTTP surface](../architecture.md#http-surface), and what is recorded: renaming someone else, beside deleting a user, in "Changes are recorded" under [What they may do](../architecture.md#what-they-may-do), and in the records row of `docs/product/privacy.md`. Add an entry to the Unreleased section of `CHANGELOG.md`, and commit it as `feat(users): rename users`.
