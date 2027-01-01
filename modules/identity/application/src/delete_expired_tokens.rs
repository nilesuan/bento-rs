use std::sync::Arc;

use identity_domain::{
    AttemptLimiter, ClientSecretRepository, ConnectedAppRepository, OneTimeTokenRepository,
    RefreshTokenRepository, RevokedTokens,
};
use kernel::{AppError, Clock, TimeDelta};

use crate::{IdentityPorts, SessionSettings};

/// How many rows of each store [`DeleteExpiredTokens`] deleted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DeletedTokens {
    pub refresh_tokens: u64,
    /// The tokens of email links.
    pub link_tokens: u64,
    pub client_secrets: u64,
    /// What was known of apps whose tokens all stopped working.
    pub connected_apps: u64,
    /// The entries of the list of revoked access tokens whose tokens have
    /// all expired by now.
    pub revocations: u64,
    /// The counts of attempts whose window has ended.
    pub attempt_counts: u64,
}

impl DeletedTokens {
    /// Whether, in the counts of one run, a store had a whole batch to
    /// delete, and may hold more.
    pub fn is_full(&self) -> bool {
        let full = u64::from(DeleteExpiredTokens::BATCH_SIZE);
        self.refresh_tokens >= full
            || self.link_tokens >= full
            || self.client_secrets >= full
            || self.connected_apps >= full
            || self.revocations >= full
            || self.attempt_counts >= full
    }
}

/// Deletes the tokens that stopped working more than the retention period
/// ago ([`SessionSettings::token_retention`]): refresh tokens and the
/// tokens of email links once they expired, used or not, client secrets once
/// they expired or were revoked (ADR 0039), and connected apps once the last
/// of their tokens expired (ADR 0165).
///
/// Until then a token is kept: a used refresh token that comes back still
/// ends its session as a reuse, and a revoked secret can be revoked again.
/// The retention period is a day at least, longer than any revocation must
/// be repeatable (an hour and a minute).
///
/// It also deletes what the list of revoked access tokens and the counts of
/// attempts hold past their time, which is of no more use: at once, by the
/// store's own clock, and only where the store does not forget by itself
/// (ADR 0231, ADR 0232).
///
/// Each run deletes at most [`Self::BATCH_SIZE`] rows of each store, so that
/// no statement holds its locks for long; `framework` runs it again while a
/// batch is full, and every hour. Only the system runs it, so it takes no
/// actor (ADR 0033). Several instances may run it at once: each deletes
/// other rows.
#[derive(Clone)]
pub struct DeleteExpiredTokens {
    refresh_tokens: Arc<dyn RefreshTokenRepository>,
    one_time_tokens: Arc<dyn OneTimeTokenRepository>,
    client_secrets: Arc<dyn ClientSecretRepository>,
    connected_apps: Arc<dyn ConnectedAppRepository>,
    revoked_tokens: Arc<dyn RevokedTokens>,
    attempts: Arc<dyn AttemptLimiter>,
    clock: Arc<dyn Clock>,
    retention: TimeDelta,
}

impl DeleteExpiredTokens {
    /// The most rows of one store that a run deletes.
    pub const BATCH_SIZE: u32 = 1000;

    pub fn new(ports: &IdentityPorts, settings: SessionSettings) -> Self {
        Self {
            refresh_tokens: ports.refresh_tokens.clone(),
            one_time_tokens: ports.one_time_tokens.clone(),
            client_secrets: ports.client_secrets.clone(),
            connected_apps: ports.connected_apps.clone(),
            revoked_tokens: ports.revoked_tokens.clone(),
            attempts: ports.attempts.clone(),
            clock: ports.clock.clone(),
            retention: settings.token_retention,
        }
    }

    /// Deletes a batch from each store, one after the other, and adds to
    /// `deleted` what each deleted, as soon as it has. Each store's delete
    /// commits on its own: when one fails, its error comes back, and
    /// `deleted` still counts the rows that the stores before it deleted,
    /// as [`std::io::Read::read_to_end`] keeps what it read. The error is an
    /// [`AppError`], as every use case's is (rule 6).
    pub async fn execute(&self, deleted: &mut DeletedTokens) -> Result<(), AppError> {
        let before = self.clock.now() - self.retention;
        deleted.refresh_tokens += self
            .refresh_tokens
            .delete_expired(before, Self::BATCH_SIZE)
            .await?;
        deleted.link_tokens += self
            .one_time_tokens
            .delete_expired(before, Self::BATCH_SIZE)
            .await?;
        deleted.client_secrets += self
            .client_secrets
            .delete_stopped(before, Self::BATCH_SIZE)
            .await?;
        deleted.connected_apps += self
            .connected_apps
            .delete_expired(before, Self::BATCH_SIZE)
            .await?;
        deleted.revocations += self.revoked_tokens.delete_expired(Self::BATCH_SIZE).await?;
        deleted.attempt_counts += self.attempts.delete_ended(Self::BATCH_SIZE).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use async_trait::async_trait;
    use identity_domain::{
        OneTimeToken, OneTimeTokenRepository, PasswordChange, PasswordHash, RefreshToken,
        SessionId, TokenHash, TokenPurpose,
    };
    use kernel::{AppError, ErrorKind, FixedClock, TimeDelta, Timestamp};
    use uuid::Uuid;

    use super::{DeleteExpiredTokens, DeletedTokens};
    use crate::{SessionSettings, testing::Harness};

    /// Thirty days, the default.
    fn retention() -> TimeDelta {
        SessionSettings::default().token_retention
    }

    /// A session's lifetime, the default.
    fn lifetime() -> TimeDelta {
        SessionSettings::default().refresh_token_ttl
    }

    /// Runs the sweep once, `later` than the harness's clock.
    async fn sweep(harness: &Harness, later: TimeDelta) -> DeletedTokens {
        once(
            harness
                .at(later)
                .delete_expired_tokens()
                .expect("this server keeps the accounts"),
        )
        .await
    }

    /// Runs `sweep` once, and returns what it deleted.
    async fn once(sweep: &DeleteExpiredTokens) -> DeletedTokens {
        let mut deleted = DeletedTokens::default();
        sweep.execute(&mut deleted).await.unwrap();
        deleted
    }

    #[test]
    fn a_whole_batch_of_one_store_is_enough_to_run_again() {
        let batch = u64::from(DeleteExpiredTokens::BATCH_SIZE);
        let of_each = |rows: [u64; 6]| {
            let [
                refresh_tokens,
                link_tokens,
                client_secrets,
                connected_apps,
                revocations,
                attempt_counts,
            ] = rows;
            DeletedTokens {
                refresh_tokens,
                link_tokens,
                client_secrets,
                connected_apps,
                revocations,
                attempt_counts,
            }
        };

        for store in 0..6 {
            let mut rows = [0; 6];
            rows[store] = batch;
            let full = of_each(rows);
            assert!(full.is_full(), "{full:?}");
        }
        assert!(!of_each([batch - 1; 6]).is_full());
    }

    #[tokio::test]
    async fn keeps_tokens_until_the_retention_period_after_they_expire() {
        let harness = Harness::new();
        let session = harness.sign_up("ada@example.com").await;
        let refresh = TokenHash::of(&session.refresh_token);
        let link = TokenHash::of(
            &harness
                .mailer
                .last_link("verify-email", "ada@example.com")
                .unwrap(),
        );
        let ports = harness.ports();

        // The link expired after 48 hours, the session after 30 days.
        let early = sweep(&harness, lifetime() + retention()).await;
        assert_eq!(
            early,
            DeletedTokens {
                link_tokens: 1,
                ..DeletedTokens::default()
            },
            "only the link expired more than the retention period ago"
        );
        assert!(ports.one_time_tokens.find(&link).await.unwrap().is_none());
        assert!(ports.refresh_tokens.find(&refresh).await.unwrap().is_some());

        let deleted = sweep(&harness, lifetime() + retention() + TimeDelta::seconds(1)).await;
        assert_eq!(
            deleted,
            DeletedTokens {
                refresh_tokens: 1,
                ..DeletedTokens::default()
            }
        );
        assert!(ports.refresh_tokens.find(&refresh).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn a_used_refresh_token_is_kept_until_the_retention_period_after_it_expires() {
        let harness = Harness::new();
        let stolen = harness.sign_up("ada@example.com").await.refresh_token;
        // Used a day later: the token it is exchanged for expires a day
        // after it.
        let refreshed = harness
            .accounts_at(TimeDelta::days(1))
            .refresh_session
            .execute(&stolen)
            .await
            .unwrap();
        let ports = harness.ports();

        // Kept for the retention period after it expired, so that coming
        // back it would still end its session as a reuse.
        sweep(&harness, lifetime() + retention()).await;
        assert!(
            ports
                .refresh_tokens
                .find(&TokenHash::of(&stolen))
                .await
                .unwrap()
                .is_some()
        );

        // Then it goes. Coming back, it is refused as an unknown token,
        // and the session that went on is not ended.
        let deleted = sweep(&harness, lifetime() + retention() + TimeDelta::seconds(1)).await;
        assert_eq!(deleted.refresh_tokens, 1);
        let reused = harness
            .accounts_at(lifetime() + retention() + TimeDelta::seconds(1))
            .refresh_session
            .execute(&stolen)
            .await
            .unwrap_err();
        assert_eq!(reused.code(), "identity.invalid_refresh_token");
        let kept = ports
            .refresh_tokens
            .find(&TokenHash::of(&refreshed.refresh_token))
            .await
            .unwrap()
            .expect("the session's newest token is kept");
        assert!(kept.revoked_at().is_none());
    }

    #[tokio::test]
    async fn a_client_secret_is_kept_until_the_retention_period_after_it_stops_working() {
        let harness = Harness::new();
        let account = harness.service_account("billing-worker").await;
        let expiring = harness.secret_for_days(account, 1).await;
        let revoked = harness.secret(account).await;
        let admin = harness.admin();
        harness
            .service_accounts_at(TimeDelta::hours(1))
            .revoke_client_secret
            .execute(&admin, account, revoked.secret.id)
            .await
            .unwrap();
        let secrets = harness.ports().client_secrets;
        let find = |secret: &str| {
            let secrets = secrets.clone();
            let hash = TokenHash::of(secret);
            async move { secrets.find_by_hash(&hash).await.unwrap() }
        };
        let swept = |later| sweep(&harness, later);

        assert_eq!(
            swept(TimeDelta::hours(1) + retention())
                .await
                .client_secrets,
            0
        );
        assert_eq!(
            swept(TimeDelta::hours(1) + retention() + TimeDelta::seconds(1))
                .await
                .client_secrets,
            1,
            "revoked after an hour"
        );
        assert!(find(&revoked.value).await.is_none());
        assert!(find(&expiring.value).await.is_some());

        assert_eq!(
            swept(TimeDelta::days(1) + retention() + TimeDelta::seconds(1))
                .await
                .client_secrets,
            1,
            "expired after a day"
        );
        assert!(find(&expiring.value).await.is_none());
        let gone = harness
            .service_accounts_at(TimeDelta::days(1) + retention() + TimeDelta::seconds(1))
            .revoke_client_secret
            .execute(&admin, account, revoked.secret.id)
            .await
            .unwrap_err();
        assert_eq!(gone.code(), "identity.unknown_client_secret");
    }

    #[tokio::test]
    async fn an_app_is_kept_until_the_retention_period_after_its_last_token_expires() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await.user_id;
        let app = harness.connected("ada@example.com").await;
        let id = SessionId::from_uuid(harness.session_of(&app.access_token));
        let apps = harness.ports().connected_apps;

        let early = sweep(&harness, lifetime() + retention()).await;
        assert_eq!(early.connected_apps, 0);
        let kept = apps.find(id).await.unwrap().expect("kept that long");
        assert_eq!(kept.user_id(), ada);

        let deleted = sweep(&harness, lifetime() + retention() + TimeDelta::seconds(1)).await;
        assert_eq!(deleted.connected_apps, 1);
        assert_eq!(apps.find(id).await.unwrap(), None);
    }

    #[tokio::test]
    async fn deletes_a_batch_of_each_at_most() {
        let harness = Harness::new();
        let batch = DeleteExpiredTokens::BATCH_SIZE;
        for i in 0..=batch {
            harness.sign_up(&format!("user{i}@example.com")).await;
        }
        let later = lifetime() + retention() + TimeDelta::seconds(1);
        let use_cases = harness.at(later);
        let sweep = use_cases.delete_expired_tokens().unwrap();

        let first = once(sweep).await;
        assert_eq!(
            (first.refresh_tokens, first.link_tokens),
            (u64::from(batch), u64::from(batch))
        );
        assert!(first.is_full());
        let rest = once(sweep).await;
        assert_eq!((rest.refresh_tokens, rest.link_tokens), (1, 1));
        assert!(!rest.is_full());
        assert_eq!(once(sweep).await, DeletedTokens::default());
    }

    #[tokio::test]
    async fn a_later_store_failure_reports_the_refresh_tokens_already_deleted() {
        let harness = Harness::new();
        let session = harness.sign_up("ada@example.com").await;
        let refresh = TokenHash::of(&session.refresh_token);
        let mut ports = harness.ports();
        ports.clock = Arc::new(FixedClock(
            ports.clock.now() + lifetime() + retention() + TimeDelta::seconds(1),
        ));
        ports.one_time_tokens = Arc::new(UnavailableLinkStore);

        let mut deleted = DeletedTokens::default();
        let failure = DeleteExpiredTokens::new(&ports, SessionSettings::default())
            .execute(&mut deleted)
            .await
            .expect_err("the email link store failed");

        assert_eq!(failure.kind(), ErrorKind::Internal);
        assert_eq!(
            deleted,
            DeletedTokens {
                refresh_tokens: 1,
                ..DeletedTokens::default()
            }
        );
        assert!(ports.refresh_tokens.find(&refresh).await.unwrap().is_none());
    }

    struct UnavailableLinkStore;

    #[async_trait]
    impl OneTimeTokenRepository for UnavailableLinkStore {
        async fn insert(&self, _: &OneTimeToken) -> Result<(), AppError> {
            unreachable!("a sweep only deletes")
        }

        async fn find(&self, _: &TokenHash) -> Result<Option<OneTimeToken>, AppError> {
            unreachable!("a sweep only deletes")
        }

        async fn mark_used(&self, _: &TokenHash, _: Timestamp) -> Result<bool, AppError> {
            unreachable!("a sweep only deletes")
        }

        async fn claim_for_reset(
            &self,
            _: &TokenHash,
            _: Timestamp,
        ) -> Result<Option<Uuid>, AppError> {
            unreachable!("a sweep only deletes")
        }

        async fn complete_reset(
            &self,
            _: &TokenHash,
            _: Uuid,
            _: PasswordHash,
            _: Timestamp,
            _: Timestamp,
        ) -> Result<Option<Vec<SessionId>>, AppError> {
            unreachable!("a sweep only deletes")
        }

        async fn change_password(
            &self,
            _: SessionId,
            _: &PasswordHash,
            _: PasswordHash,
            _: &RefreshToken,
            _: Timestamp,
        ) -> Result<PasswordChange, AppError> {
            unreachable!("a sweep only deletes")
        }

        async fn delete_all_and_end_sessions(
            &self,
            _: Uuid,
            _: Timestamp,
            _: Timestamp,
        ) -> Result<Vec<SessionId>, AppError> {
            unreachable!("a sweep deletes only what expired")
        }

        async fn invalidate_all(
            &self,
            _: Uuid,
            _: TokenPurpose,
            _: Timestamp,
        ) -> Result<(), AppError> {
            unreachable!("a sweep only deletes")
        }

        async fn delete_expired(&self, _: Timestamp, _: u32) -> Result<u64, AppError> {
            Err(AppError::internal("email link store unavailable"))
        }

        async fn delete_all(&self, _: Uuid) -> Result<(), AppError> {
            unreachable!("a sweep deletes only what expired")
        }
    }

    #[tokio::test]
    async fn there_is_nothing_to_sweep_behind_an_identity_provider() {
        let harness = crate::testing::ProviderHarness::new();
        assert!(harness.use_cases.delete_expired_tokens().is_none());
    }

    #[test]
    fn a_batch_is_full_when_any_store_filled_it() {
        let full = DeletedTokens {
            client_secrets: u64::from(DeleteExpiredTokens::BATCH_SIZE),
            ..DeletedTokens::default()
        };
        assert!(full.is_full());
        assert!(!DeletedTokens::default().is_full());
    }
}
