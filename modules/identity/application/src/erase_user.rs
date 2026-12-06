use std::sync::Arc;

use async_trait::async_trait;
use identity_domain::{
    CredentialRepository, ExternalIdentityRepository, OneTimeTokenRepository,
    RefreshTokenRepository, RevokedTokens,
};
use kernel::{AppError, ErasedUser, UserEraser};

use crate::sessions::REVOCATION_TTL;

/// Every store in which the identity module keeps something about a user,
/// whoever keeps the accounts: a project that moved from passwords to an
/// identity provider, or back, still holds what the other kept. `server`
/// builds it from the same adapters as the use cases.
#[derive(Clone)]
pub struct IdentityStores {
    pub credentials: Arc<dyn CredentialRepository>,
    pub refresh_tokens: Arc<dyn RefreshTokenRepository>,
    pub one_time_tokens: Arc<dyn OneTimeTokenRepository>,
    pub external_identities: Arc<dyn ExternalIdentityRepository>,
    pub revoked_tokens: Arc<dyn RevokedTokens>,
}

/// The identity module's [`UserEraser`]: stops a deleted user's access
/// tokens, then deletes their sessions, the tokens of their email links,
/// their password and the links to their identity at a provider. It runs
/// first, so that nothing the user does with a token they still hold
/// outlasts the erasure of the rest (ADR 0042).
///
/// The access tokens stop at once, as a deleted service account's do
/// (ADR 0026): they name the user, and are refused until they expire.
/// Behind an identity provider, the provider keeps the account: a token it
/// issues makes a new account here, so delete the user there first.
#[derive(Clone)]
pub struct EraseUserIdentity {
    stores: IdentityStores,
}

impl EraseUserIdentity {
    pub fn new(stores: IdentityStores) -> Self {
        Self { stores }
    }
}

#[async_trait]
impl UserEraser for EraseUserIdentity {
    async fn erase_user(&self, user: &ErasedUser) -> Result<(), AppError> {
        // The list first, so that the user's tokens stop even if a store
        // fails afterwards; the next try deletes the rest.
        self.stores
            .revoked_tokens
            .revoke_principal(user.id, REVOCATION_TTL)
            .await?;
        self.stores.refresh_tokens.delete_all(user.id).await?;
        self.stores.one_time_tokens.delete_all(user.id).await?;
        self.stores.credentials.delete(user.id).await?;
        self.stores.external_identities.unlink_all(user.id).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use identity_domain::{ExternalIdentityRepository, TokenHash};
    use identity_infrastructure::InMemoryExternalIdentityRepository;
    use kernel::ErrorKind;
    use uuid::Uuid;

    use super::*;
    use crate::testing::{Harness, PASSWORD, UnreachableRevokedTokens, provider_claims};

    fn stores(
        harness: &Harness,
        identities: &Arc<InMemoryExternalIdentityRepository>,
    ) -> IdentityStores {
        let ports = harness.ports();
        IdentityStores {
            credentials: ports.credentials,
            refresh_tokens: ports.refresh_tokens,
            one_time_tokens: ports.one_time_tokens,
            external_identities: identities.clone(),
            revoked_tokens: ports.revoked_tokens,
        }
    }

    fn erased(id: Uuid) -> ErasedUser {
        ErasedUser {
            id,
            email: "ada@example.com".to_owned(),
            deleted_at: kernel::Clock::now(&kernel::SystemClock),
        }
    }

    #[tokio::test]
    async fn stops_the_users_tokens_and_deletes_what_identity_kept_about_them() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await;
        let bob = harness.sign_up("bob@example.com").await;
        let link = harness
            .mailer
            .last_link("verify-email", "ada@example.com")
            .expect("a verification link");
        let identities = Arc::new(InMemoryExternalIdentityRepository::default());
        let at_the_provider = provider_claims("ada").identity;
        identities
            .link(&at_the_provider, ada.user_id, harness.now())
            .await
            .unwrap();
        let eraser = EraseUserIdentity::new(stores(&harness, &identities));
        let ports = harness.ports();

        eraser.erase_user(&erased(ada.user_id)).await.unwrap();
        eraser.erase_user(&erased(ada.user_id)).await.unwrap();

        assert!(!harness.works(&ada.access_token).await, "refused at once");
        assert_eq!(ports.credentials.find(ada.user_id).await.unwrap(), None);
        assert_eq!(
            ports
                .refresh_tokens
                .find(&TokenHash::of(&ada.refresh_token))
                .await
                .unwrap(),
            None
        );
        assert_eq!(
            ports
                .one_time_tokens
                .find(&TokenHash::of(&link))
                .await
                .unwrap(),
            None
        );
        assert_eq!(identities.find(&at_the_provider).await.unwrap(), None);
        assert!(
            harness.works(&bob.access_token).await,
            "others are left alone"
        );
        assert!(harness.sign_in("bob@example.com", PASSWORD).await.is_ok());
    }

    #[tokio::test]
    async fn changes_nothing_while_the_list_of_revoked_tokens_cannot_answer() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await;
        let identities = Arc::new(InMemoryExternalIdentityRepository::default());
        let eraser = EraseUserIdentity::new(IdentityStores {
            revoked_tokens: Arc::new(UnreachableRevokedTokens),
            ..stores(&harness, &identities)
        });

        let err = eraser.erase_user(&erased(ada.user_id)).await.unwrap_err();

        assert_eq!(err.kind(), ErrorKind::Internal, "tried again");
        assert!(
            harness
                .ports()
                .credentials
                .find(ada.user_id)
                .await
                .unwrap()
                .is_some(),
            "nothing is deleted before the tokens stop"
        );
    }
}
