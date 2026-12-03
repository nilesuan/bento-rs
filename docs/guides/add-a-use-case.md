# Add a use case

This walkthrough adds **renaming a user** to the users module and exposes it as `PATCH /api/v1/users/{id}` and as the `renameUser` mutation. Every step names a file and shows the code. Other use cases follow the same path.

## 1. Domain: the behaviour

`modules/users/domain/src/user.rs`, in `impl User`:

```rust
/// Changes the display name.
pub fn rename(&mut self, name: UserName) {
    self.name = name;
}
```

No new error is needed: `UserName::parse` already rejects bad names with `users.invalid_name`. A new kind of failure would get a variant in `UserError` and its code in the `From<UserError> for AppError` impl in `error.rs`.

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

New file `modules/users/application/src/rename_user.rs`:

```rust
use std::sync::Arc;

use kernel::AppError;
use users_domain::{UserError, UserId, UserName, UserRepository};
use uuid::Uuid;

use crate::UserView;

#[derive(Debug, Clone)]
pub struct RenameUserInput {
    pub id: Uuid,
    pub name: String,
}

/// Changes a user's display name.
#[derive(Clone)]
pub struct RenameUser {
    users: Arc<dyn UserRepository>,
}

impl RenameUser {
    pub fn new(users: Arc<dyn UserRepository>) -> Self {
        Self { users }
    }

    pub async fn execute(&self, input: RenameUserInput) -> Result<UserView, AppError> {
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

    #[tokio::test]
    async fn renames_a_user() {
        let users = Arc::new(InMemoryUserRepository::default());
        let ada = User::register(
            Email::parse("ada@example.com").unwrap(),
            UserName::parse("Ada").unwrap(),
            SystemClock.now(),
        );
        users.insert(&ada).await.unwrap();

        let renamed = RenameUser::new(users)
            .execute(RenameUserInput { id: ada.id().as_uuid(), name: "Ada King".to_owned() })
            .await
            .unwrap();

        assert_eq!(renamed.name, "Ada King");
    }

    #[tokio::test]
    async fn an_unknown_user_is_not_found() {
        let err = RenameUser::new(Arc::new(InMemoryUserRepository::default()))
            .execute(RenameUserInput { id: Uuid::now_v7(), name: "Ada".to_owned() })
            .await
            .unwrap_err();

        assert_eq!(err.code(), "users.not_found");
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

// in UsersUseCases::new:
rename_user: RenameUser::new(users.clone()),
```

## 5. API: REST and GraphQL

Wire type in `modules/users/api/src/dto.rs`:

```rust
/// Body of `PATCH /api/v1/users/{id}`.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenameUserRequest {
    pub name: String,
}
```

Route and handler in `modules/users/api/src/rest.rs`, importing `RenameUserRequest` and `users_application::RenameUserInput`:

```rust
.route("/api/v1/users/{id}", get(get_user).patch(rename_user))
```

```rust
async fn rename_user(
    State(use_cases): State<UsersUseCases>,
    Path(id): Path<Uuid>,
    Json(request): Json<RenameUserRequest>,
) -> ApiResult<Json<UserDto>> {
    let input = RenameUserInput { id, name: request.name };
    let user = use_cases.rename_user.execute(input).await?;
    Ok(Json(user.into()))
}
```

Mutation in `modules/users/api/src/graphql.rs`, in `impl UsersMutation`:

```rust
/// Changes a user's display name.
async fn rename_user(&self, id: Uuid, name: String) -> Result<UserDto> {
    let user = self
        .use_cases
        .rename_user
        .execute(RenameUserInput { id, name })
        .await
        .map_err(graphql_error)?;
    Ok(user.into())
}
```

## 6. End-to-end tests

Add a `patch` helper next to `post` in `server/tests/api/support.rs`:

```rust
pub async fn patch(&self, uri: &str, body: Value) -> TestResponse {
    self.send(Method::PATCH, uri, Some(body.to_string())).await
}
```

Then in `server/tests/api/rest.rs`:

```rust
#[tokio::test]
async fn renames_a_user() {
    let app = TestApp::in_memory();
    let id = register_user(&app, "ada@example.com").await;

    let renamed = app
        .patch(&format!("/api/v1/users/{id}"), json!({ "name": "Ada King" }))
        .await;

    assert_eq!(renamed.status, StatusCode::OK);
    assert_eq!(renamed.body["name"], "Ada King");
}
```

And in `server/tests/api/graphql.rs`:

```rust
#[tokio::test]
async fn renames_a_user() {
    let app = TestApp::in_memory();
    let id = register_user(&app, "ada@example.com").await;

    let response = app
        .graphql(
            "mutation($id: UUID!) { renameUser(id: $id, name: \"Ada King\") { name } }",
            json!({ "id": id }),
        )
        .await;

    assert_eq!(response["data"]["renameUser"]["name"], "Ada King", "{response}");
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
