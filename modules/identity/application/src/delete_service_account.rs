use std::{sync::Arc, time::Duration};

use identity_domain::{
    ClientSecret, ClientSecretRepository, IdentityError, PrincipalGrants, RevokedTokens,
    ServiceAccountRepository, SessionId, UserAccounts,
    authorization::{self, DELETE_SERVICE_ACCOUNT},
};
use kernel::{Actor, AppError, Authorizer, Change, Clock, TimeDelta};
use uuid::Uuid;

use crate::{IdentityPorts, sessions::deleted_principal_revocation};

/// Deletes a service account, its client secrets, and the roles, groups
/// and policies it was given. Its secrets and its access tokens stop
/// working at once (ADR 0026), and so does a token that a secret buys while
/// this runs (ADR 0144). Needs `identity:DeleteServiceAccount` on
/// `urn:bento::identity:service-account/<id>`. Records who deleted it, and
/// when, twice (ADR 0041): the access module records taking away what it
/// was given, with its own changes, and this module the deletion.
///
/// One whose row somebody changed in the database goes as well, though
/// nothing else finds it (ADR 0182). But where that row has the id of a user,
/// somebody added it, and it goes alone, with its secrets and the tokens that
/// they bought: what that id was given is the user's, and so are its other
/// tokens.
#[derive(Clone)]
pub struct DeleteServiceAccount {
    authorizer: Arc<dyn Authorizer>,
    accounts: Arc<dyn ServiceAccountRepository>,
    secrets: Arc<dyn ClientSecretRepository>,
    users: Arc<dyn UserAccounts>,
    grants: Arc<dyn PrincipalGrants>,
    revoked: Arc<dyn RevokedTokens>,
    clock: Arc<dyn Clock>,
    /// How long the account stays on the list of revoked tokens.
    revocation: TimeDelta,
}

impl DeleteServiceAccount {
    /// `request_timeout` is the longest a request may run
    /// (`APP_REQUEST_TIMEOUT_SECS`). The account's secrets buy tokens until
    /// it goes, which may be that long after it was listed, so its entry
    /// covers that, and the life of the last token bought (ADR 0144).
    pub fn new(ports: &IdentityPorts, request_timeout: Duration) -> Self {
        Self {
            authorizer: ports.authorizer.clone(),
            accounts: ports.service_accounts.clone(),
            secrets: ports.client_secrets.clone(),
            users: ports.accounts.clone(),
            grants: ports.grants.clone(),
            revoked: ports.revoked_tokens.clone(),
            clock: ports.clock.clone(),
            revocation: deleted_principal_revocation(request_timeout),
        }
    }

    pub async fn execute(&self, actor: &Actor, id: Uuid) -> Result<(), AppError> {
        let resource = authorization::service_account(id);
        self.authorizer
            .authorize(actor, &DELETE_SERVICE_ACCOUNT.on(&resource))
            .await?;
        if !self.accounts.is_there(id).await? {
            return Err(IdentityError::UnknownServiceAccount.into());
        }
        // Its tokens, then its grants, then the account: if a step fails,
        // deleting again finishes the job, and what is done stays done. The
        // grants and the account are written in two modules' transactions,
        // each with a record of its own, so whichever step fails, what was
        // done is recorded. Until the account goes, its secrets buy tokens,
        // which its entry on the list refuses for as long as they live.
        let now = self.clock.now();
        let deletion =
            || Change::new(actor, DELETE_SERVICE_ACCOUNT, resource.clone(), now).principal(id);
        if self.is_added_to_a_user(id).await? {
            // While `APP_ENCRYPTION` is `both` or `off`, its secrets have
            // bought tokens, which let their holder do what the user may.
            // They carry the id of the secret as their session.
            let secrets = self.secrets.list_working(id, now).await?;
            let sessions = secrets.iter().map(ClientSecret::id);
            let sessions: Vec<_> = sessions.map(SessionId::from_uuid).collect();
            self.revoked
                .revoke_sessions(&sessions, self.revocation)
                .await?;
        } else {
            self.revoked.revoke_principal(id, self.revocation).await?;
            self.grants.forget(id, &deletion()).await?;
        }
        let change = deletion();
        // Two deletions that race: the one that deletes it records it.
        if self.accounts.delete(id, &change).await? {
            change.trace();
        }
        Ok(())
    }

    /// Whether a user has the account's id, and nothing shows that this module
    /// wrote its row, be it one that counts while `APP_ENCRYPTION` is `both`.
    /// No service account ever gets the id of a user, so somebody added the
    /// row in the database, for an admin to find and to delete. That is so too
    /// where nothing of the user can be read: else neither of two broken rows
    /// could be deleted while the other is there (ADR 0184).
    async fn is_added_to_a_user(&self, id: Uuid) -> Result<bool, AppError> {
        Ok(!self.accounts.checks_out(id).await? && self.users.is_there(id).await?)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use async_trait::async_trait;
    use identity_domain::{
        ChangeLog, ClientSecretRepository, ServiceAccount, TokenHash,
        authorization::CREATE_SERVICE_ACCOUNT,
    };
    use kernel::{ChangeFilter, ErrorKind, PageRequest};

    use super::*;
    use crate::{
        AppSettings, IssueServiceToken, MAX_ACCESS_TOKEN_TTL, SessionSettings,
        testing::{Harness, MovingClock, NotedRevocations},
    };

    /// The access module, while it takes its time: before it answers, `takes`
    /// passes, and the account's program buys an access token with its client
    /// secret, which works until the account goes.
    struct SlowGrants {
        takes: TimeDelta,
        clock: Arc<MovingClock>,
        issue: IssueServiceToken,
        secret: String,
        bought: Mutex<Option<String>>,
    }

    #[async_trait]
    impl PrincipalGrants for SlowGrants {
        async fn forget(&self, id: Uuid, _: &Change) -> Result<(), AppError> {
            self.clock.advance(self.takes);
            let token = self
                .issue
                .execute(&Actor::anonymous(), &id.to_string(), &self.secret, None)
                .await?;
            *self.bought.lock().unwrap() = Some(token.access_token);
            Ok(())
        }
    }

    #[tokio::test]
    async fn a_token_bought_while_the_account_is_deleted_is_refused_until_it_expires() {
        // Two minutes: longer than the minute that a revocation is kept past
        // a token's longest life.
        let request_timeout = Duration::from_secs(120);
        let harness = Harness::new();
        let id = harness.service_account("etl").await;
        let secret = harness.secret(id).await.value;
        let clock = Arc::new(MovingClock::at(harness.now()));
        let listed = Arc::new(NotedRevocations::new(harness.ports().revoked_tokens));
        let ports = IdentityPorts {
            clock: clock.clone(),
            revoked_tokens: listed.clone(),
            ..harness.ports()
        };
        // The account goes only as the deletion's time runs out, and the
        // token lives as long as a token may.
        let grants = Arc::new(SlowGrants {
            takes: TimeDelta::from_std(request_timeout).unwrap(),
            clock,
            issue: IssueServiceToken::new(
                &ports,
                SessionSettings {
                    access_token_ttl: MAX_ACCESS_TOKEN_TTL,
                    ..SessionSettings::default()
                },
                &harness.limits(),
                &AppSettings::default(),
            ),
            secret,
            bought: Mutex::default(),
        });
        let ports = IdentityPorts {
            grants: grants.clone(),
            ..ports
        };

        DeleteServiceAccount::new(&ports, request_timeout)
            .execute(&harness.admin(), id)
            .await
            .unwrap();

        let token = grants.bought.lock().unwrap().take().expect("a token");
        assert!(!harness.works(&token).await, "refused as it was bought");
        let expires = ports.access_tokens.read(&token).unwrap().expires_at;
        let noted = listed.principals();
        let [(principal, kept_for)] = noted[..] else {
            panic!("one revocation: {noted:?}");
        };
        assert_eq!(principal, id);
        let kept_until = harness.now() + kept_for;
        assert!(
            kept_until >= expires + TimeDelta::minutes(1),
            "the entry alone refuses the token until it has expired: kept until \
             {kept_until}, expires at {expires}"
        );
    }

    /// The only way to be rid of it, but for SQL.
    #[tokio::test]
    async fn deletes_an_account_that_somebody_changed_in_the_database() {
        let harness = Harness::new();
        let id = harness.service_account("etl").await;
        let secret = harness.secret(id).await;
        let changed = harness.with_changed_service_accounts();
        let admin = harness.admin();
        let delete = |id| changed.delete_service_account.execute(&admin, id);

        let unknown = delete(Uuid::now_v7()).await.unwrap_err();
        assert_eq!(unknown.code(), "identity.unknown_service_account");
        assert!(harness.grants.forgotten().is_empty(), "it may be a user's");
        delete(id).await.unwrap();

        assert_eq!(harness.grants.forgotten(), [id]);
        let hash = TokenHash::of(&secret.value);
        assert_eq!(harness.store.find_by_hash(&hash).await.unwrap(), None);
    }

    /// Somebody added a service account under her id in the database, for an
    /// admin to find and delete. What she holds in access may bind her too.
    /// Its secret bought a token meanwhile, as one does while `APP_ENCRYPTION`
    /// is `both`.
    #[tokio::test]
    async fn an_account_that_somebody_added_under_the_id_of_a_user_goes_alone() {
        let harness = Harness::new();
        let (admin, ada) = (harness.admin(), harness.sign_up("ada@example.com").await);
        let add = async || {
            let (id, now) = (ada.user_id, harness.now());
            let added = ServiceAccount::restore(id, "etl".to_owned(), String::new(), now);
            let resource = authorization::service_account(id);
            let change = Change::new(&admin, CREATE_SERVICE_ACCOUNT, resource, now);
            let inserted = ServiceAccountRepository::insert(&harness.store, &added, &change);
            inserted.await.unwrap();
            let secret = harness.secret(id).await.value;
            let issue = &harness.service_accounts.issue_service_token;
            let (program, id) = (Actor::anonymous(), id.to_string());
            let issued = issue.execute(&program, &id, &secret, None).await;
            issued.unwrap().access_token
        };

        let bought = add().await;
        assert!(harness.works(&bought).await);
        let changed = harness.with_changed_service_accounts();
        let delete = &changed.delete_service_account;
        delete.execute(&admin, ada.user_id).await.unwrap();

        assert!(!harness.store.is_there(ada.user_id).await.unwrap());
        assert!(!harness.works(&bought).await, "it is the account's");
        assert!(harness.grants.forgotten().is_empty(), "it is hers");
        assert!(harness.works(&ada.access_token).await, "she is signed in");

        // One that the module wrote is the account's own, and somebody added
        // the user.
        let bought = add().await;
        let delete = &harness.service_accounts.delete_service_account;
        delete.execute(&admin, ada.user_id).await.unwrap();
        assert_eq!(harness.grants.forgotten(), [ada.user_id]);
        for token in [&bought, &ada.access_token] {
            assert!(!harness.works(token).await);
        }
    }

    #[tokio::test]
    async fn deletes_the_account_its_secrets_its_tokens_and_its_grants() {
        let harness = Harness::new();
        let admin = harness.admin();
        let id = harness.service_account("etl").await;
        let secret = harness.secret(id).await;
        let token = harness
            .service_accounts
            .issue_service_token
            .execute(&Actor::anonymous(), &id.to_string(), &secret.value, None)
            .await
            .unwrap()
            .access_token;
        let delete = || {
            harness
                .service_accounts
                .delete_service_account
                .execute(&admin, id)
        };

        let unanswered = harness
            .with_revocations_unreachable()
            .service_accounts()
            .unwrap()
            .delete_service_account
            .execute(&admin, id)
            .await
            .unwrap_err();
        assert_eq!(unanswered.kind(), ErrorKind::Internal);
        assert!(harness.grants.forgotten().is_empty(), "nothing was done");
        assert!(harness.works(&token).await);

        delete().await.unwrap();

        assert!(!harness.works(&token).await, "its access tokens stop");
        assert_eq!(harness.grants.forgotten(), [id]);
        let deleted = ChangeLog::list(
            &harness.store,
            &ChangeFilter::default(),
            PageRequest::default(),
        )
        .await
        .unwrap()
        .into_items()
        .remove(0);
        assert_eq!(deleted.action, "identity:DeleteServiceAccount");
        let forgotten = harness.grants.changes().remove(0);
        assert_ne!(forgotten.id, deleted.id, "each module's record is its own");
        assert_eq!(
            Change {
                id: deleted.id,
                ..forgotten
            },
            deleted,
            "access records the same change: who deleted it, how, and when"
        );
        let hash = TokenHash::of(&secret.value);
        assert_eq!(harness.store.find_by_hash(&hash).await.unwrap(), None);
        assert_eq!(
            delete().await.unwrap_err().code(),
            "identity.unknown_service_account"
        );
        assert_eq!(harness.grants.forgotten(), [id], "nothing more to forget");
    }
}
