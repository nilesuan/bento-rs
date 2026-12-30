use std::sync::Arc;

use async_trait::async_trait;
use kernel::AppError;
use users_contracts::{UserDirectory, UserRegistry, UserSummary};
use users_domain::{Email, User, UserId, UserRepository};
use uuid::Uuid;

use crate::{RegisterUser, RegisterUserInput};

/// The users module's implementation of [`UserDirectory`], part of its
/// public contract. `framework` passes it to the modules that need it.
#[derive(Clone)]
pub struct UserDirectoryService {
    users: Arc<dyn UserRepository>,
}

impl UserDirectoryService {
    pub fn new(users: Arc<dyn UserRepository>) -> Self {
        Self { users }
    }
}

#[async_trait]
impl UserDirectory for UserDirectoryService {
    async fn find_user(&self, id: Uuid) -> Result<Option<UserSummary>, AppError> {
        let user = self.users.find_by_id(UserId::from_uuid(id)).await?;
        Ok(user.as_ref().map(summary))
    }

    async fn users_among(&self, ids: &[Uuid]) -> Result<Vec<Uuid>, AppError> {
        let ids: Vec<UserId> = ids.iter().copied().map(UserId::from_uuid).collect();
        let users = self.users.among(&ids).await?;
        Ok(users.into_iter().map(UserId::as_uuid).collect())
    }

    async fn find_user_by_email(&self, email: &str) -> Result<Option<UserSummary>, AppError> {
        // As a stored one: whoever signed up on an earlier release, with an
        // address that no new user may have, still finds their account by
        // it. An address that is not valid cannot belong to anyone.
        let Ok(email) = Email::from_stored(email) else {
            return Ok(None);
        };
        let user = self.users.find_by_email(&email).await?;
        Ok(user.as_ref().map(summary))
    }
}

/// The users module's implementation of [`UserRegistry`], part of its
/// public contract: registration, for the identity module.
#[derive(Clone)]
pub struct UserRegistryService {
    register_user: RegisterUser,
}

impl UserRegistryService {
    pub fn new(register_user: RegisterUser) -> Self {
        Self { register_user }
    }
}

#[async_trait]
impl UserRegistry for UserRegistryService {
    async fn register_user(&self, email: &str, name: &str) -> Result<UserSummary, AppError> {
        self.register(None, email, name).await
    }

    async fn register_user_with_id(
        &self,
        id: Uuid,
        email: &str,
        name: &str,
    ) -> Result<UserSummary, AppError> {
        self.register(Some(id), email, name).await
    }
}

impl UserRegistryService {
    async fn register(
        &self,
        id: Option<Uuid>,
        email: &str,
        name: &str,
    ) -> Result<UserSummary, AppError> {
        let user = self
            .register_user
            .execute(RegisterUserInput {
                id,
                email: email.to_owned(),
                name: name.to_owned(),
            })
            .await?;
        Ok(UserSummary {
            id: user.id,
            email: user.email.as_str().to_owned(),
            name: user.name,
        })
    }
}

fn summary(user: &User) -> UserSummary {
    UserSummary {
        id: user.id().as_uuid(),
        email: user.email().as_str().to_owned(),
        name: user.name().as_str().to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use kernel::{SystemClock, Timestamp};
    use users_domain::UserName;
    use users_infrastructure::InMemoryUserRepository;

    use super::*;

    #[tokio::test]
    async fn registered_users_can_be_found_by_id_and_email() {
        let users = Arc::new(InMemoryUserRepository::default());
        let registry = UserRegistryService::new(RegisterUser::new(
            users.clone(),
            users.clone(),
            Arc::new(SystemClock),
            std::time::Duration::from_secs(60),
        ));
        let directory = UserDirectoryService::new(users);

        let ada = registry
            .register_user("Ada@Example.com", "Ada Lovelace")
            .await
            .unwrap();

        assert_eq!(ada.email, "ada@example.com");
        assert_eq!(
            directory.find_user(ada.id).await.unwrap(),
            Some(ada.clone())
        );
        assert_eq!(
            directory
                .find_user_by_email("ADA@example.com")
                .await
                .unwrap(),
            Some(ada.clone())
        );
        assert_eq!(
            directory.find_user_by_email("not an email").await.unwrap(),
            None
        );
        assert_eq!(
            directory
                .users_among(&[Uuid::now_v7(), ada.id])
                .await
                .unwrap(),
            [ada.id]
        );
    }

    #[tokio::test]
    async fn a_user_registered_under_an_id_is_registered_once() {
        let users = Arc::new(InMemoryUserRepository::default());
        let registry = UserRegistryService::new(RegisterUser::new(
            users.clone(),
            users,
            Arc::new(SystemClock),
            std::time::Duration::from_secs(60),
        ));
        let id = Uuid::now_v7();

        let ada = registry
            .register_user_with_id(id, "ada@example.com", "Ada Lovelace")
            .await
            .unwrap();
        let again = registry
            .register_user_with_id(id, "ada@example.com", "Ada Lovelace")
            .await
            .unwrap();

        assert_eq!(ada.id, id);
        assert_eq!(again, ada);
    }

    #[tokio::test]
    async fn a_user_with_an_address_that_no_new_user_may_have_is_still_found_by_it() {
        // An earlier release took it, with its zero-width joiner.
        let address = "ada\u{200d}@example.com";
        let users = Arc::new(InMemoryUserRepository::default());
        let ada = User::register(
            Email::from_stored(address).unwrap(),
            UserName::parse("Ada Lovelace").unwrap(),
            Timestamp::UNIX_EPOCH,
        );
        users.insert(&ada).await.unwrap();
        let id = ada.id().as_uuid();
        let registry = UserRegistryService::new(RegisterUser::new(
            users.clone(),
            users.clone(),
            Arc::new(SystemClock),
            std::time::Duration::from_secs(60),
        ));
        let directory = UserDirectoryService::new(users);

        let found = directory
            .find_user_by_email("Ada\u{200d}@Example.com")
            .await
            .unwrap()
            .expect("she types what she signed up with");
        assert_eq!(found.id, id);
        assert_eq!(found.email, address, "exactly, to send to");
        assert_eq!(directory.find_user(id).await.unwrap(), Some(found.clone()));
        assert_eq!(
            registry
                .register_user_with_id(id, address, "Ada Lovelace")
                .await
                .unwrap(),
            found
        );
        // Neither what it looks like, nor what it is shown as, finds her.
        for other in ["ada@example.com", "ada\u{fffd}@example.com"] {
            assert_eq!(directory.find_user_by_email(other).await.unwrap(), None);
        }
    }
}
