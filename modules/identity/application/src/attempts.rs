use std::sync::Arc;

use identity_domain::{
    Attempt, AttemptFlow, AttemptKeys, AttemptLimit, AttemptLimiter, IdentityError, Limit,
};
use kernel::{Actor, AppError};
use uuid::Uuid;

/// How often a flow may be tried in a window: from one address, and at
/// one account, from anywhere. `None` leaves that count out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FlowLimits {
    /// From one address: an IPv4 address, or an IPv6 /64. Not counted when
    /// the server cannot tell the caller's address.
    pub per_address: Option<Limit>,
    /// At one account: by the email given, whether or not an account has
    /// it, to sign in, sign up or reset a password; by the user, to send a
    /// new verification link. Never at the token endpoint (ADR 0038).
    pub per_account: Option<Limit>,
}

/// How often each flow that costs the service something real may be tried
/// (ADR 0038), and the keys its attempts are counted by. `framework` builds it
/// from the `AUTH_LIMIT_*` settings.
#[derive(Debug, Clone)]
pub struct AttemptLimits {
    /// Makes the keys that attempts are counted by. Every instance of the
    /// server must make the same, or each counts apart.
    pub keys: AttemptKeys,
    /// Signing in: a password checked.
    pub sign_in: FlowLimits,
    /// Signing up: a password hashed, and an email sent. The settings
    /// count it per address only: a second sign-up with an email fails
    /// without sending one.
    pub sign_up: FlowLimits,
    /// Asking for a password-reset link.
    pub password_reset: FlowLimits,
    /// Asking for a new verification link.
    pub email_verification: FlowLimits,
    /// Exchanging a client secret for an access token. Per address only,
    /// whatever `per_account` says: a secret cannot be guessed, and a count
    /// per client id would let anyone who knows the id keep its program
    /// from getting tokens.
    pub client_credentials: FlowLimits,
}

impl AttemptLimits {
    /// No limit at all, with keys made by `keys`: set the limits wanted.
    pub fn unlimited(keys: AttemptKeys) -> Self {
        Self {
            keys,
            sign_in: FlowLimits::default(),
            sign_up: FlowLimits::default(),
            password_reset: FlowLimits::default(),
            email_verification: FlowLimits::default(),
            client_credentials: FlowLimits::default(),
        }
    }

    fn of(&self, flow: AttemptFlow) -> FlowLimits {
        match flow {
            AttemptFlow::SignIn => self.sign_in,
            AttemptFlow::SignUp => self.sign_up,
            AttemptFlow::PasswordReset => self.password_reset,
            AttemptFlow::EmailVerification => self.email_verification,
            AttemptFlow::ClientCredentials => self.client_credentials,
            // The server counts requests, against limits of its own
            // (ADR 0084): no use case of this module counts them.
            AttemptFlow::Request => FlowLimits::default(),
        }
    }
}

/// Whom an attempt aims at.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Target<'a> {
    /// The account with this email, if there is one.
    Email(&'a str),
    /// This user.
    User(Uuid),
    /// No account in particular.
    None,
}

/// The limits, and the limiter that counts the attempts held to them: what
/// a use case asks before the work an attempt costs.
#[derive(Clone)]
pub(crate) struct Attempts {
    limiter: Arc<dyn AttemptLimiter>,
    limits: AttemptLimits,
}

impl Attempts {
    pub(crate) fn new(limiter: Arc<dyn AttemptLimiter>, limits: &AttemptLimits) -> Self {
        Self {
            limiter,
            limits: limits.clone(),
        }
    }

    /// Counts an attempt at `flow` by `actor`, from its address, at
    /// `target`. Fails with `identity.too_many_attempts` (429) when a limit
    /// is reached, the same whichever it is, and with the limiter's error
    /// when it cannot count: an outage never lifts the limits.
    pub(crate) async fn count(
        &self,
        flow: AttemptFlow,
        actor: &Actor,
        target: Target<'_>,
    ) -> Result<(), AppError> {
        let limits = self.limits.of(flow);
        let keys = &self.limits.keys;
        let by_address = limits
            .per_address
            .zip(actor.source_ip())
            .map(|(limit, ip)| AttemptLimit {
                key: keys.address(flow, ip),
                limit,
            });
        let by_account = limits.per_account.and_then(|limit| {
            let key = match target {
                Target::Email(email) => keys.email(flow, email),
                Target::User(id) => keys.principal(flow, id),
                Target::None => return None,
            };
            Some(AttemptLimit { key, limit })
        });
        let counted: Vec<_> = by_address.into_iter().chain(by_account).collect();
        if counted.is_empty() {
            return Ok(());
        }
        match self.limiter.attempt(flow, &counted).await? {
            Attempt::Allowed => Ok(()),
            Attempt::Refused { retry_after } => {
                // The flow only: never the address or the account.
                tracing::info!(flow = flow.name(), "too many attempts: refused");
                Err(IdentityError::TooManyAttempts { retry_after }.into())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        net::{IpAddr, Ipv4Addr},
        num::NonZeroU32,
        sync::Mutex,
    };

    use async_trait::async_trait;
    use identity_domain::AttemptKey;
    use kernel::{ErrorKind, TimeDelta};

    use super::*;

    /// Records what it is asked, and answers `answer`.
    struct Recording {
        asked: Mutex<Vec<(AttemptFlow, Vec<AttemptKey>)>>,
        answer: Attempt,
    }

    #[async_trait]
    impl AttemptLimiter for Recording {
        async fn attempt(
            &self,
            flow: AttemptFlow,
            limits: &[AttemptLimit],
        ) -> Result<Attempt, AppError> {
            let keys = limits.iter().map(|limit| limit.key).collect();
            self.asked.lock().unwrap().push((flow, keys));
            Ok(self.answer)
        }
    }

    fn recording(answer: Attempt) -> Arc<Recording> {
        Arc::new(Recording {
            asked: Mutex::default(),
            answer,
        })
    }

    const LIMIT: Limit = Limit {
        max: NonZeroU32::MIN,
        window: TimeDelta::minutes(15),
    };

    fn keys() -> AttemptKeys {
        AttemptKeys::derived_from(b"a secret")
    }

    fn limits() -> AttemptLimits {
        let both = FlowLimits {
            per_address: Some(LIMIT),
            per_account: Some(LIMIT),
        };
        AttemptLimits {
            sign_in: both,
            ..AttemptLimits::unlimited(keys())
        }
    }

    const IP: IpAddr = IpAddr::V4(Ipv4Addr::new(203, 0, 113, 7));

    #[tokio::test]
    async fn counts_the_address_and_the_account() {
        let limiter = recording(Attempt::Allowed);
        let attempts = Attempts::new(limiter.clone(), &limits());

        attempts
            .count(
                AttemptFlow::SignIn,
                &Actor::anonymous().with_source_ip(IP),
                Target::Email("ada@example.com"),
            )
            .await
            .unwrap();
        attempts
            .count(
                AttemptFlow::SignIn,
                &Actor::anonymous(),
                Target::Email("ADA@example.com"),
            )
            .await
            .unwrap();

        let keys = keys();
        let account = keys.email(AttemptFlow::SignIn, "ada@example.com");
        assert_eq!(
            *limiter.asked.lock().unwrap(),
            [
                (
                    AttemptFlow::SignIn,
                    vec![keys.address(AttemptFlow::SignIn, IP), account]
                ),
                (AttemptFlow::SignIn, vec![account]),
            ],
            "without an address, the account alone"
        );
    }

    #[tokio::test]
    async fn a_flow_without_limits_asks_nothing() {
        let limiter = recording(Attempt::Allowed);
        let attempts = Attempts::new(limiter.clone(), &limits());

        attempts
            .count(
                AttemptFlow::PasswordReset,
                &Actor::anonymous().with_source_ip(IP),
                Target::Email("ada@example.com"),
            )
            .await
            .unwrap();

        assert!(limiter.asked.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_refusal_is_a_429_that_says_how_long_to_wait() {
        let limiter = recording(Attempt::Refused {
            retry_after: TimeDelta::seconds(90),
        });
        let attempts = Attempts::new(limiter, &limits());

        let err = attempts
            .count(
                AttemptFlow::SignIn,
                &Actor::anonymous(),
                Target::Email("ada@example.com"),
            )
            .await
            .unwrap_err();

        assert_eq!(err.kind(), ErrorKind::TooManyRequests);
        assert_eq!(err.code(), "identity.too_many_attempts");
        assert_eq!(err.retry_after(), Some(std::time::Duration::from_secs(90)));
    }
}
