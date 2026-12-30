use std::sync::Arc;

use identity_domain::{IdentityError, RefreshTokenRepository, UserAccounts, jobs::RevocationFlow};
use kernel::{AppError, Clock};

use crate::{
    IdentityPorts, accounts::find_account, refresh_tokens::PresentedTokens,
    revocations::SessionRevocations, sessions::REVOCATION_TTL,
};

/// Signs a user out everywhere but here: ends each of their sessions but
/// the one whose refresh token they send, refresh tokens and access tokens
/// alike, which stop working at once (ADR 0026, ADR 0131). That token is not
/// spent: its session goes on as it was.
///
/// The token proves whose sessions they are, and names the one to keep. It
/// must be one that could refresh its session: any other is refused, and
/// ends no other session. A used one ends its own session, as at a refresh,
/// since someone has a copy of it.
///
/// Two sessions that each sign out of the others at once don't both end:
/// the first to come goes on, and the other is refused, since it has ended.
///
/// The refresh tokens first, which need only the database: while the list
/// of revoked tokens cannot answer, the other sessions can no longer
/// refresh, the client is told to try again (500), and a job lists their
/// access tokens once the list answers (ADR 0093). Trying again lists at
/// once those that ended within the time that an access token may live, by
/// whatever flow. While the list cannot, one job at most waits to list the
/// same sessions for the calls made again, however many they are.
#[derive(Clone)]
pub struct SignOutOtherSessions {
    refresh_tokens: Arc<dyn RefreshTokenRepository>,
    accounts: Arc<dyn UserAccounts>,
    presented: PresentedTokens,
    revocations: SessionRevocations,
    clock: Arc<dyn Clock>,
}

impl SignOutOtherSessions {
    pub fn new(ports: &IdentityPorts) -> Self {
        Self {
            refresh_tokens: ports.refresh_tokens.clone(),
            accounts: ports.accounts.clone(),
            presented: PresentedTokens::new(ports, RevocationFlow::SignOutOthers.as_str()),
            revocations: SessionRevocations::new(ports),
            clock: ports.clock.clone(),
        }
    }

    pub async fn execute(&self, refresh_token: &str) -> Result<(), AppError> {
        let now = self.clock.now();
        let token = self.presented.active(refresh_token, now).await?;
        let user_id = token.user_id();
        // The user was deleted: their sessions went with their account.
        if find_account(&*self.accounts, user_id).await?.is_none() {
            return Err(IdentityError::InvalidRefreshToken.into());
        }
        // A session that issued its last token before then has no access
        // token that works.
        let issued_since = now - REVOCATION_TTL;
        let others = self
            .refresh_tokens
            .revoke_others(user_id, token.session_id(), now, issued_since)
            .await?;
        // The session ended since its token was found.
        let Some(others) = others else {
            return Err(IdentityError::InvalidRefreshToken.into());
        };
        self.revocations
            .revoke_and_list_again(
                RevocationFlow::SignOutOthers,
                user_id,
                &others.ended,
                &others.ended_before,
            )
            .await
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use async_trait::async_trait;
    use identity_domain::{Account, SessionId, UserAccounts, jobs::RevocationToList};
    use kernel::{AppError, ErrorKind, TimeDelta};
    use uuid::Uuid;

    use super::SignOutOtherSessions;
    use crate::{
        IdentityPorts, Session,
        sessions::REVOCATION_TTL,
        testing::{Harness, PASSWORD, TracedWarnings, UNLISTED},
    };

    /// Whether the session's access token works, and its refresh token,
    /// which this spends: both, or neither.
    async fn goes_on(harness: &Harness, session: &Session) -> bool {
        // The access token first: refreshing a session that has ended
        // lists it once more.
        let works = harness.works(&session.access_token).await;
        let refresh = &harness.accounts.refresh_session;
        let refreshed = refresh.execute(&session.refresh_token).await;
        if let Err(err) = &refreshed {
            assert_eq!(err.code(), "identity.invalid_refresh_token");
        }
        assert_eq!(works, refreshed.is_ok(), "one kind of token works alone");
        works
    }

    #[tokio::test]
    async fn every_other_session_ends_and_this_one_goes_on_as_it_was() {
        let harness = Harness::new();
        let first = harness.sign_up("ada@example.com").await;
        let refresh = &harness.accounts.refresh_session;
        let here = refresh.execute(&first.refresh_token).await.unwrap();
        let there = harness.sign_in("ada@example.com", PASSWORD).await.unwrap();
        let elsewhere = harness.sign_in("ada@example.com", PASSWORD).await.unwrap();
        let grace = harness.sign_up("grace@example.com").await;

        // While the access tokens still have a minute to live.
        let later = harness.accounts_at(TimeDelta::minutes(14));
        let sign_out_others = &later.sign_out_other_sessions;
        sign_out_others.execute(&here.refresh_token).await.unwrap();
        // Again, as a client that lost the answer does.
        sign_out_others.execute(&here.refresh_token).await.unwrap();

        assert!(!goes_on(&harness, &there).await);
        assert!(!goes_on(&harness, &elsewhere).await);
        assert!(
            harness.works(&first.access_token).await,
            "an earlier access token of this session"
        );
        assert!(goes_on(&harness, &here).await, "its token was not spent");
        assert!(goes_on(&harness, &grace).await, "another user's session");
        assert_eq!(harness.revocations_to_list(), [], "each was listed");
    }

    #[tokio::test]
    async fn a_token_that_could_not_refresh_its_session_is_refused_and_ends_no_other() {
        for case in ["unknown", "expired", "signed out", "of a deleted user"] {
            let harness = Harness::new();
            let here = harness.sign_up("ada@example.com").await;
            let there = harness.sign_in("ada@example.com", PASSWORD).await.unwrap();
            let mut accounts = harness.accounts.clone();
            let mut token = here.refresh_token.as_str();
            match case {
                "unknown" => token = "made up",
                "expired" => accounts = harness.accounts_at(TimeDelta::days(31)),
                "signed out" => accounts.sign_out.execute(token).await.unwrap(),
                _ => harness.users.remove(here.user_id),
            }

            let refused = accounts.sign_out_other_sessions.execute(token).await;

            let code = refused.unwrap_err().code();
            assert_eq!(code, "identity.invalid_refresh_token", "{case}");
            if case == "of a deleted user" {
                harness.users.add_with_id(here.user_id, "ada@example.com");
            }
            assert!(goes_on(&harness, &there).await, "{case}");
        }
    }

    #[tokio::test]
    async fn a_used_token_that_comes_back_ends_its_own_session_and_no_other() {
        let harness = Harness::new();
        let stolen = harness.sign_up("ada@example.com").await;
        let refresh = &harness.accounts.refresh_session;
        let here = refresh.execute(&stolen.refresh_token).await.unwrap();
        let there = harness.sign_in("ada@example.com", PASSWORD).await.unwrap();

        let sign_out_others = &harness.accounts.sign_out_other_sessions;
        let refused = sign_out_others.execute(&stolen.refresh_token).await;

        assert_eq!(
            refused.unwrap_err().code(),
            "identity.invalid_refresh_token"
        );
        assert!(!goes_on(&harness, &here).await, "someone has a copy");
        assert!(goes_on(&harness, &there).await);
    }

    /// Accounts that, once asked for the user, end the session of the call
    /// under way, as a sign-out of every other session from `there` does.
    struct SignedOutMeanwhile {
        accounts: Arc<dyn UserAccounts>,
        there: String,
        sign_out_others: SignOutOtherSessions,
    }

    #[async_trait]
    impl UserAccounts for SignedOutMeanwhile {
        async fn find(&self, id: Uuid) -> Result<Option<Account>, AppError> {
            self.sign_out_others.execute(&self.there).await?;
            self.accounts.find(id).await
        }

        async fn is_there(&self, id: Uuid) -> Result<bool, AppError> {
            self.accounts.is_there(id).await
        }

        async fn find_by_email(&self, email: &str) -> Result<Option<Account>, AppError> {
            self.accounts.find_by_email(email).await
        }

        async fn register(&self, email: &str, name: &str) -> Result<Account, AppError> {
            self.accounts.register(email, name).await
        }

        async fn register_with_id(
            &self,
            id: Uuid,
            email: &str,
            name: &str,
        ) -> Result<Account, AppError> {
            self.accounts.register_with_id(id, email, name).await
        }
    }

    #[tokio::test]
    async fn of_two_sessions_that_sign_out_of_the_others_at_once_one_goes_on() {
        let harness = Harness::new();
        let here = harness.sign_up("ada@example.com").await;
        let there = harness.sign_in("ada@example.com", PASSWORD).await.unwrap();
        let overtaken = SignOutOtherSessions::new(&IdentityPorts {
            accounts: Arc::new(SignedOutMeanwhile {
                accounts: harness.ports().accounts,
                there: there.refresh_token.clone(),
                sign_out_others: harness.accounts.sign_out_other_sessions.clone(),
            }),
            ..harness.ports()
        });

        let refused = overtaken.execute(&here.refresh_token).await;

        assert_eq!(
            refused.unwrap_err().code(),
            "identity.invalid_refresh_token"
        );
        assert!(!goes_on(&harness, &here).await);
        assert!(goes_on(&harness, &there).await, "the first to come goes on");
    }

    #[tokio::test]
    async fn while_the_list_refuses_a_job_lists_the_sessions_once_it_answers() {
        let harness = Harness::new();
        let here = harness.sign_up("ada@example.com").await;
        let there = harness.sign_in("ada@example.com", PASSWORD).await.unwrap();
        let list = harness.refusing_writes();
        let refusing = harness.with_revoked_tokens(list.clone());
        let outage = refusing.accounts().unwrap();
        let traced = TracedWarnings::start();

        // A client that tries again, and again.
        for _ in 0..3 {
            let sign_out_others = &outage.sign_out_other_sessions;
            let refused = sign_out_others.execute(&here.refresh_token).await;
            assert_eq!(refused.unwrap_err().kind(), ErrorKind::Internal);
        }

        assert_eq!(list.sessions().len(), 3, "each tried the list at once");
        let revocation = RevocationToList {
            flow: "sign_out_others".to_owned(),
            principal: here.user_id,
            sessions: vec![harness.session_of(&there.access_token)],
            until: harness.now() + REVOCATION_TTL,
        };
        assert_eq!(
            harness.revocations_to_list(),
            [revocation.clone(), revocation],
            "a job for the call that ended the session, and one for those made again"
        );
        let logged = traced.saying(UNLISTED);
        let [ended, again, once_more] = &logged[..] else {
            panic!("one event a call: {:?}", traced.events());
        };
        assert_ne!(ended.fields["job.id"], again.fields["job.id"]);
        assert_eq!(again.fields["job.id"], once_more.fields["job.id"]);
        for event in &logged {
            assert_eq!(event.fields["flow"], "sign_out_others");
            for secret in [&here.refresh_token, &there.refresh_token] {
                assert!(!event.text().contains(secret.as_str()), "{event:?}");
            }
        }
        assert!(harness.works(&there.access_token).await, "not listed yet");
        let refreshed = outage.refresh_session.execute(&there.refresh_token).await;
        assert!(refreshed.is_err(), "but it no longer refreshes");

        harness.run_listing_jobs().await;

        assert!(!harness.works(&there.access_token).await);
        assert!(goes_on(&harness, &here).await);
    }

    #[tokio::test]
    async fn trying_again_queues_the_job_that_a_dropped_call_did_not() {
        let harness = Harness::new();
        let here = harness.sign_up("ada@example.com").await;
        let there = harness.sign_in("ada@example.com", PASSWORD).await.unwrap();
        // What a call leaves that is dropped, as its client disconnects,
        // once it has ended the others.
        let keep = SessionId::from_uuid(harness.session_of(&here.access_token));
        let (tokens, now) = (harness.ports().refresh_tokens, harness.now());
        let others = tokens
            .revoke_others(here.user_id, keep, now, now - REVOCATION_TTL)
            .await
            .unwrap();
        assert_eq!(others.expect("this one goes on").ended.len(), 1);
        let refusing = harness.with_revoked_tokens(harness.refusing_writes());
        let outage = refusing.accounts().unwrap();

        let sign_out_others = &outage.sign_out_other_sessions;
        assert!(sign_out_others.execute(&here.refresh_token).await.is_err());
        harness.run_listing_jobs().await;

        assert!(!goes_on(&harness, &there).await);
        assert!(goes_on(&harness, &here).await);
    }

    #[tokio::test]
    async fn trying_again_lists_the_sessions_that_an_earlier_call_could_not() {
        let harness = Harness::new();
        let here = harness.sign_up("ada@example.com").await;
        let there = harness.sign_in("ada@example.com", PASSWORD).await.unwrap();
        let unreachable = harness.with_revocations_unreachable();
        let outage = &unreachable.accounts().unwrap().sign_out_other_sessions;
        assert!(outage.execute(&here.refresh_token).await.is_err());
        assert!(harness.works(&there.access_token).await, "not listed yet");

        let sign_out_others = &harness.accounts.sign_out_other_sessions;
        sign_out_others.execute(&here.refresh_token).await.unwrap();

        assert!(!goes_on(&harness, &there).await);
        assert!(goes_on(&harness, &here).await);
    }
}
