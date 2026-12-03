use std::sync::Arc;

use kernel::{AppError, Clock};
use users_domain::{Email, User, UserError, UserName, UserRepository};

use crate::UserView;

/// Input of [`RegisterUser`]. Raw strings: validating them is the domain's job.
#[derive(Debug, Clone)]
pub struct RegisterUserInput {
    pub email: String,
    pub name: String,
}

/// Registers a user, refusing an email that is already taken.
#[derive(Clone)]
pub struct RegisterUser {
    users: Arc<dyn UserRepository>,
    clock: Arc<dyn Clock>,
}

impl RegisterUser {
    pub fn new(users: Arc<dyn UserRepository>, clock: Arc<dyn Clock>) -> Self {
        Self { users, clock }
    }

    pub async fn execute(&self, input: RegisterUserInput) -> Result<UserView, AppError> {
        let email = Email::parse(&input.email)?;
        let name = UserName::parse(&input.name)?;
        if self.users.find_by_email(&email).await?.is_some() {
            return Err(UserError::EmailTaken.into());
        }

        let user = User::register(email, name, self.clock.now());
        // The repository also enforces unique emails, which covers two
        // registrations racing past the check above.
        self.users.insert(&user).await?;
        Ok(UserView::from(&user))
    }
}

#[cfg(test)]
mod tests {
    use chrono::DateTime;
    use kernel::{ErrorKind, FixedClock};
    use users_infrastructure::InMemoryUserRepository;

    use super::*;

    fn register_user() -> RegisterUser {
        let now = DateTime::from_timestamp(1_767_225_600, 0).unwrap();
        RegisterUser::new(
            Arc::new(InMemoryUserRepository::default()),
            Arc::new(FixedClock(now)),
        )
    }

    fn input(email: &str) -> RegisterUserInput {
        RegisterUserInput {
            email: email.to_owned(),
            name: "Ada Lovelace".to_owned(),
        }
    }

    #[tokio::test]
    async fn registers_a_user_with_a_normalised_email() {
        let user = register_user()
            .execute(input("Ada@Example.com"))
            .await
            .unwrap();

        assert_eq!(user.email, "ada@example.com");
        assert_eq!(user.name, "Ada Lovelace");
        assert_eq!(user.created_at.timestamp(), 1_767_225_600);
    }

    #[tokio::test]
    async fn refuses_an_email_that_is_already_taken() {
        let register = register_user();
        register.execute(input("ada@example.com")).await.unwrap();

        let err = register
            .execute(input("ADA@example.com"))
            .await
            .unwrap_err();

        assert_eq!(err.kind(), ErrorKind::Conflict);
        assert_eq!(err.code(), "users.email_taken");
    }

    #[tokio::test]
    async fn rejects_an_invalid_email() {
        let err = register_user()
            .execute(input("not-an-email"))
            .await
            .unwrap_err();

        assert_eq!(err.kind(), ErrorKind::Validation);
        assert_eq!(err.code(), "users.invalid_email");
    }
}
