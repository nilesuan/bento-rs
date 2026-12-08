# Add a use case

This walkthrough adds **renaming a user** to the users module and exposes it as `PATCH /api/v1/users/{id}` and as the `renameUser` mutation. It is a new action, `users:UpdateUser`: a built-in policy lets users rename themselves, and admins may rename anyone. Every step names a file and shows the code. Other use cases follow the same path.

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
    actions: &[GET_USER, LIST_USERS, DELETE_USER, UPDATE_USER],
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

and in `MODULE_ACCESS`, its description becomes `"Read and rename yourself."`. The next startup installs the changed policy. A built-in policy changed, so raise `BUILT_INS_REVISION` in `server/src/modules.rs` by one: an older release then leaves the new version as it is ([ADR 0040](../adr/0040-leave-a-newer-releases-jobs-and-built-ins.md)), and the test `built_ins` fails until you do. Step 7 updates its snapshot. Admins may rename anyone already, through `AdministratorAccess`. To let another role do it, an admin writes a policy and attaches it to that role at run time; see "Add an action or a policy" in [modules/AGENTS.md](../../modules/AGENTS.md#add-an-action-or-a-policy).

## 2. Domain: the port

The repository can insert but not update. In `modules/users/domain/src/ports.rs`, add to `trait UserRepository`:

```rust
/// Saves the changes to an existing user. Fails with
/// [`UserError::NotFound`](crate::UserError::NotFound) if it does not exist.
async fn update(&self, user: &User) -> Result<(), AppError>;
```

## 3. Infrastructure: both adapters, and a test

`modules/users/infrastructure/src/postgres.rs`, in `impl UserRepository for PgUserRepository`:

```rust
async fn update(&self, user: &User) -> Result<(), AppError> {
    let result = sqlx::query("UPDATE users.users SET name = $2 WHERE id = $1")
        .bind(user.id().as_uuid())
        .bind(user.name().as_str())
        .execute(self.db.writer())
        .await
        .map_err(AppError::internal)?;
    if result.rows_affected() == 0 {
        return Err(UserError::NotFound.into());
    }
    Ok(())
}
```

`modules/users/infrastructure/src/memory.rs`, in `impl UserRepository for InMemoryUserRepository`:

```rust
async fn update(&self, user: &User) -> Result<(), AppError> {
    let mut state = self.state.write().unwrap_or_else(PoisonError::into_inner);
    let users = &mut state.users;
    let stored = users
        .iter_mut()
        .find(|stored| stored.id() == user.id())
        .ok_or(UserError::NotFound)?;
    *stored = user.clone();
    Ok(())
}
```

The application's tests have stores of their own that implement the port: `Racing` in `modules/users/application/src/register_user.rs`, `SlowLookup`, `DeletedMeanwhile` and `CannotDelete` in `delete_user.rs`, and `AccountsDown` in `erase_user_data.rs`. Each needs `update` too. Those that wrap the in-memory repository pass the call on, as they do `insert`: `self.inner.update(user).await` in `Racing`, `self.users.update(user).await` in `SlowLookup`, and `self.0.update(user).await` in the other two. `AccountsDown` fails, as its other methods do:

```rust
async fn update(&self, _: &User) -> Result<(), AppError> {
    Err(down())
}
```

`modules/users/infrastructure/tests/contract.rs` holds the port's contract: checks that every adapter must pass. Add two, which `contract_tests!` runs against the in-memory adapter and against Postgres:

```rust
async fn updates_a_users_name(users: &dyn UserRepository) {
    let mut ada = user("ada@example.com");
    users.insert(&ada).await.expect("insert");

    ada.rename(UserName::parse("Ada King").expect("valid name"));
    users.update(&ada).await.expect("update");

    assert_eq!(users.find_by_id(ada.id()).await.expect("find"), Some(ada));
}

async fn updating_a_missing_user_is_not_found(users: &dyn UserRepository) {
    let err = users
        .update(&user("ada@example.com"))
        .await
        .expect_err("missing user");

    assert_eq!(err.code(), "users.not_found");
}
```

and list them in the macro at the top of the file:

```rust
kernel::contract_tests! {
    checks: [
        stores_and_finds_users,
        // ...
        updates_a_users_name,
        updating_a_missing_user_is_not_found,
    ];
    // ...
```

No migration is needed because the `name` column exists. A schema change would be a new file, `modules/users/infrastructure/migrations/<date -u +%Y%m%d%H%M%S>_<description>.sql`, written as [Change the database schema](change-the-database-schema.md) says.

## 4. Application: the use case

The use case takes the caller, `&Actor`, as its first argument and asks the authorizer before anything else: may this caller perform `users:UpdateUser` on `urn:bento::users:user/<id>`? A user is someone's data, so it asks with `authorize_or_hide_unless_readable`, as `DeleteUser` does ([What they may do](../architecture.md#what-they-may-do)). Anonymous callers get a 401, and callers who may read the user but not rename them, such as support staff, a 403. To everyone else the user does not exist: they get its 404, `users.not_found`, as `GetUser` gives them. The question needs nothing from the stored user, so it comes before the lookup.

New file `modules/users/application/src/rename_user.rs`:

```rust
use std::sync::Arc;

use kernel::{Actor, AppError, Authorizer};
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
#[derive(Clone)]
pub struct RenameUser {
    authorizer: Arc<dyn Authorizer>,
    users: Arc<dyn UserRepository>,
}

impl RenameUser {
    pub fn new(authorizer: Arc<dyn Authorizer>, users: Arc<dyn UserRepository>) -> Self {
        Self { authorizer, users }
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
                Some(&GET_USER.on(resource)),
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
        self.users.update(&user).await?;
        Ok(UserView::from(&user))
    }
}

#[cfg(test)]
mod tests {
    use kernel::{SystemClock, testing::FakeAuthorizer};
    use users_infrastructure::InMemoryUserRepository;

    use super::*;
    use crate::{RegisterUser, RegisterUserInput};

    /// The use case, the authorizer it asks, and a stored user, Ada.
    async fn setup(authorizer: FakeAuthorizer) -> (RenameUser, Arc<FakeAuthorizer>, Uuid) {
        let users = Arc::new(InMemoryUserRepository::default());
        let ada = RegisterUser::new(users.clone(), Arc::new(SystemClock))
            .execute(RegisterUserInput {
                id: None,
                email: "ada@example.com".to_owned(),
                name: "Ada".to_owned(),
            })
            .await
            .unwrap();
        let authorizer = Arc::new(authorizer);
        (
            RenameUser::new(authorizer.clone(), users),
            authorizer,
            ada.id,
        )
    }

    fn rename(id: Uuid) -> RenameUserInput {
        RenameUserInput {
            id,
            name: "Ada King".to_owned(),
        }
    }

    #[tokio::test]
    async fn asks_to_update_the_user_then_renames_them() {
        let (rename_user, authorizer, ada) = setup(FakeAuthorizer::allow_all()).await;

        let renamed = rename_user
            .execute(&Actor::user(ada), rename(ada))
            .await
            .unwrap();

        assert_eq!(renamed.name, "Ada King");
        assert_eq!(
            authorizer.asked(),
            [UPDATE_USER.on(format!("urn:bento::users:user/{ada}"))]
        );
    }

    #[tokio::test]
    async fn callers_who_may_read_the_user_are_told_they_may_not_rename_them() {
        let (rename_user, _, ada) = setup(FakeAuthorizer::allowing(|_, request| {
            request.action() == GET_USER
        }))
        .await;

        let support = rename_user
            .execute(&Actor::user(Uuid::now_v7()), rename(ada))
            .await
            .unwrap_err();

        assert_eq!(support.code(), "authorization.denied");
    }

    #[tokio::test]
    async fn to_everyone_else_the_user_does_not_exist() {
        let (rename_user, _, ada) = setup(FakeAuthorizer::deny_all()).await;

        let stranger = rename_user
            .execute(&Actor::user(Uuid::now_v7()), rename(ada))
            .await
            .unwrap_err();
        let anonymous = rename_user
            .execute(&Actor::anonymous(), rename(ada))
            .await
            .unwrap_err();

        assert_eq!(stranger.code(), "users.not_found");
        assert_eq!(anonymous.code(), "authentication.required");
    }
}
```

The fake authorizer stands in for the policies: `allow_all()`, `deny_all()`, or `allowing(|actor, request| …)` for a rule of your own, and `asked()` returns what the use case asked. What the policies themselves allow is tested end to end, in step 6.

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
rename_user: RenameUser::new(authorizer.clone(), users.clone()),
```

## 5. API: REST and GraphQL

Handlers and resolvers only pass the caller along; they never decide.

Wire type in `modules/users/api/src/dto.rs`:

```rust
/// Body of `PATCH /api/v1/users/{id}`.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenameUserRequest {
    pub name: String,
}
```

Add `Deserialize` to the file's `serde` import if it is not there yet.

Route and handler in `modules/users/api/src/rest.rs`, importing `crate::dto::RenameUserRequest` and `users_application::RenameUserInput`:

```rust
.route("/api/v1/users/{id}", get(get_user).patch(rename_user).delete(delete_user))
```

```rust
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

`UsersMutation` is already in the `Mutation` root, in `server/src/graphql.rs`. A module's first mutation needs its own object there, as each module's is:

```rust
pub struct Mutation(
    IdentityMutation,
    UsersMutation,
    OrdersMutation,
    // ...
);
```

## 6. End-to-end tests

Add a `patch_as` helper next to `post_as` in `server/tests/api/support.rs`:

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

## 7. Snapshot and checks

```sh
UPDATE_SNAPSHOTS=1 cargo test -p server --test api schema
git diff server/schema.graphql      # expect only the new renameUser mutation
UPDATE_SNAPSHOTS=1 cargo test -p server --test api built_ins
git diff server/built-ins.json      # expect the new revision, and UsersSelfService's statement and description
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
docker compose up -d --wait postgres
DATABASE_URL=postgres://bento:bento@localhost:5432/bento cargo test -p users-infrastructure -- --include-ignored
```

`cargo test --workspace` skips what needs a database, so the last command is what runs the new SQL: the contract's two checks, on Postgres.

Then update what describes the module: the routes in the `router` doc comment of `modules/users/api/src/rest.rs`, what users may do in the module doc of `modules/users/domain/src/authorization.rs`, the users row of the table of actions in [What they may do](../architecture.md#what-they-may-do), and the [HTTP surface](../architecture.md#http-surface). Add an entry to the Unreleased section of `CHANGELOG.md`, and commit it as `feat(users): rename users`.
