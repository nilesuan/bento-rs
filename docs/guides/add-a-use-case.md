# Add a use case

This walkthrough adds **renaming a user** to the users module and exposes it as `PATCH /api/v1/users/{id}` and as the `renameUser` mutation. Users may rename themselves; renaming anyone else needs a new permission, `users.update_any`. Every step names a file and shows the code. Other use cases follow the same path.

## 1. Domain: the behaviour and the permission

`modules/users/domain/src/user.rs`, in `impl User`:

```rust
/// Changes the display name.
pub fn rename(&mut self, name: UserName) {
    self.name = name;
}
```

No new error is needed: `UserName::parse` already rejects bad names with `users.invalid_name`. A new kind of failure would get a variant in `UserError` and its code in the `From<UserError> for AppError` impl in `error.rs`.

`modules/users/domain/src/permissions.rs`:

```rust
/// Change any user, not only yourself.
pub const UPDATE_ANY_USER: Permission = Permission::new("users.update_any");
```

Admins hold it already, through their `*` grant. To give it to another role, see "Add a permission or a role" in [AGENTS.md](../../AGENTS.md).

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
        .execute(&self.pool)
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
    let mut users = self.users.write().unwrap_or_else(PoisonError::into_inner);
    let stored = users
        .iter_mut()
        .find(|stored| stored.id() == user.id())
        .ok_or(UserError::NotFound)?;
    *stored = user.clone();
    Ok(())
}
```

`modules/users/infrastructure/tests/postgres.rs`:

```rust
#[sqlx::test(migrator = "users_infrastructure::MIGRATOR")]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn updates_a_users_name(pool: PgPool) {
    let users = PgUserRepository::new(pool);
    let mut ada = user("ada@example.com");
    users.insert(&ada).await.expect("insert");

    ada.rename(UserName::parse("Ada King").expect("valid name"));
    users.update(&ada).await.expect("update");

    assert_eq!(users.find_by_id(ada.id()).await.expect("find"), Some(ada));
}
```

No migration is needed because the `name` column exists. A schema change would be a new file, `modules/users/infrastructure/migrations/<date -u +%Y%m%d%H%M%S>_<description>.sql`.

## 4. Application: the use case

The use case takes the caller, `&Actor`, as its first argument and checks it before anything else. `require_owner_or` lets the user themselves through, and anyone holding the permission. Everyone else gets the user's own not-found error, so they cannot tell whether the user exists; anonymous callers get a 401.

New file `modules/users/application/src/rename_user.rs`:

```rust
use std::sync::Arc;

use kernel::{Actor, AppError};
use users_domain::{UserError, UserId, UserName, UserRepository, permissions};
use uuid::Uuid;

use crate::UserView;

#[derive(Debug, Clone)]
pub struct RenameUserInput {
    pub id: Uuid,
    pub name: String,
}

/// Changes a user's display name. Users may rename themselves; renaming
/// anyone else needs [`permissions::UPDATE_ANY_USER`].
#[derive(Clone)]
pub struct RenameUser {
    users: Arc<dyn UserRepository>,
}

impl RenameUser {
    pub fn new(users: Arc<dyn UserRepository>) -> Self {
        Self { users }
    }

    pub async fn execute(
        &self,
        actor: &Actor,
        input: RenameUserInput,
    ) -> Result<UserView, AppError> {
        actor.require_owner_or(input.id, permissions::UPDATE_ANY_USER, UserError::NotFound)?;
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
    use kernel::{Clock, SystemClock};
    use users_domain::{Email, User};
    use users_infrastructure::InMemoryUserRepository;

    use super::*;

    async fn register_ada(users: &InMemoryUserRepository) -> Uuid {
        let ada = User::register(
            Email::parse("ada@example.com").unwrap(),
            UserName::parse("Ada").unwrap(),
            SystemClock.now(),
        );
        users.insert(&ada).await.unwrap();
        ada.id().as_uuid()
    }

    fn rename(id: Uuid) -> RenameUserInput {
        RenameUserInput {
            id,
            name: "Ada King".to_owned(),
        }
    }

    #[tokio::test]
    async fn users_rename_themselves() {
        let users = Arc::new(InMemoryUserRepository::default());
        let id = register_ada(&users).await;
        let ada = Actor::user(id, Vec::<String>::new());

        let renamed = RenameUser::new(users)
            .execute(&ada, rename(id))
            .await
            .unwrap();

        assert_eq!(renamed.name, "Ada King");
    }

    #[tokio::test]
    async fn renaming_someone_else_needs_the_permission() {
        let users = Arc::new(InMemoryUserRepository::default());
        let id = register_ada(&users).await;
        let rename_user = RenameUser::new(users);
        let stranger = Actor::user(Uuid::now_v7(), Vec::<String>::new());
        let admin = Actor::user(Uuid::now_v7(), ["users.update_any"]);

        let err = rename_user
            .execute(&stranger, rename(id))
            .await
            .unwrap_err();
        assert_eq!(err.code(), "users.not_found");
        let err = rename_user
            .execute(&Actor::Anonymous, rename(id))
            .await
            .unwrap_err();
        assert_eq!(err.code(), "authentication.required");
        assert!(rename_user.execute(&admin, rename(id)).await.is_ok());
    }
}
```

Register it in `modules/users/application/src/lib.rs`:

```rust
mod rename_user;
pub use rename_user::{RenameUser, RenameUserInput};

pub struct UsersUseCases {
    // ...
    pub rename_user: RenameUser,
}

// in UsersUseCases::new, above `list_users`, which takes `users` itself:
rename_user: RenameUser::new(users.clone()),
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
.route("/api/v1/users/{id}", get(get_user).patch(rename_user))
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

The users module has no mutations yet, so `modules/users/api/src/graphql.rs` gets a `UsersMutation`, importing `users_application::RenameUserInput`:

```rust
/// The users fields of the GraphQL `Mutation` root.
pub struct UsersMutation {
    use_cases: UsersUseCases,
}

impl UsersMutation {
    pub fn new(use_cases: UsersUseCases) -> Self {
        Self { use_cases }
    }
}

#[Object]
impl UsersMutation {
    /// Changes a user's display name: your own, or anyone's with
    /// `users.update_any`.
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

Export it from `modules/users/api/src/lib.rs` (`pub use graphql::{UsersMutation, UsersQuery};`), then add it to the `Mutation` root in `server/src/graphql.rs`, importing `users_api::UsersMutation`:

```rust
pub struct Mutation(
    IdentityMutation,
    UsersMutation,
    OrdersMutation,
    AccessMutation,
);
```

```rust
Mutation(
    IdentityMutation::new(modules.identity.clone()),
    UsersMutation::new(modules.users.clone()),
    OrdersMutation::new(modules.orders.clone()),
    AccessMutation::new(modules.access.clone()),
),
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
async fn users_rename_themselves_but_nobody_else() {
    let app = TestApp::in_memory();
    let ada = app.sign_up("ada@example.com").await;
    let bob = app.sign_up("bob@example.com").await;
    let uri = format!("/api/v1/users/{}", ada.id);

    let renamed = app
        .patch_as(&ada, &uri, json!({ "name": "Ada King" }))
        .await;
    assert_eq!(renamed.status, StatusCode::OK);
    assert_eq!(renamed.body["name"], "Ada King");

    let other = app.patch_as(&bob, &uri, json!({ "name": "Mallory" })).await;
    assert_eq!(other.status, StatusCode::NOT_FOUND);
}
```

And in `server/tests/api/graphql.rs`:

```rust
#[tokio::test]
async fn renames_the_signed_in_user() {
    let app = TestApp::in_memory();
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
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Commit it as `feat(users): rename users`.
