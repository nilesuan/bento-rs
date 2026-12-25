//! The users module's ports, answered by other modules.

use std::sync::Arc;

use async_trait::async_trait;
use identity_contracts::TokenRevocation;
use kernel::AppError;
use users_domain::{UserId, UserSessions};

/// Users' [`UserSessions`], answered by the identity module: a user's
/// sessions end when every access token it signed for them is refused. An
/// identity provider's tokens are the provider's: behind one, delete the
/// user there first.
pub struct IdentityUserSessions {
    tokens: Arc<dyn TokenRevocation>,
}

impl IdentityUserSessions {
    pub fn new(tokens: Arc<dyn TokenRevocation>) -> Self {
        Self { tokens }
    }
}

#[async_trait]
impl UserSessions for IdentityUserSessions {
    async fn end_all(&self, id: UserId) -> Result<(), AppError> {
        self.tokens.revoke_user(id.as_uuid()).await
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use identity_application::TokenRevocationService;
    use identity_domain::{RevokedTokens, SessionId};
    use identity_infrastructure::InMemoryRevokedTokens;
    use kernel::{Clock, SystemClock};
    use uuid::Uuid;

    use super::*;

    #[tokio::test]
    async fn a_users_sessions_end_on_identitys_list_of_revoked_tokens() {
        let list = Arc::new(InMemoryRevokedTokens::default());
        let tokens = TokenRevocationService::new(list.clone(), Duration::from_secs(30));
        let sessions = IdentityUserSessions::new(Arc::new(tokens));
        let ada = Uuid::now_v7();
        let bob = Uuid::now_v7();

        sessions.end_all(UserId::from_uuid(ada)).await.unwrap();

        let now = SystemClock.now();
        let session = Some(SessionId::new());
        assert!(list.is_revoked(ada, session, now).await.unwrap());
        assert!(!list.is_revoked(bob, session, now).await.unwrap());
    }
}
