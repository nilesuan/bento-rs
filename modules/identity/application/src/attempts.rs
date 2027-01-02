use std::sync::Arc;

use identity_domain::{
    Attempt, AttemptFlow, AttemptKeys, AttemptLimit, AttemptLimiter, IdentityError, Limit,
};
use kernel::{Actor, AppError, Clock};
use uuid::Uuid;

use crate::quiet::{LOG_EVERY, QuietPeriods};

/// How often a flow may be tried in a window: from one address, and at
/// one account, from anywhere. `None` leaves that count out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FlowLimits {
    /// From one address: an IPv4 address, or an IPv6 /64. Not counted when
    /// the server cannot tell the caller's address.
    pub per_address: Option<Limit>,
    /// At one account: by the email given, whether or not an account has
    /// it, to sign in, sign up or ask for a password reset; by the user, to
    /// set a new password with a reset link, to change it, or to send a new
    /// verification link. Never at the token endpoint (ADR 0038), nor to
    /// look up an app.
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
    /// Setting a new password with such a link: the new one judged, which a
    /// link that works lets its holder ask for again and again. Per user
    /// only, whatever `per_address` says: each link is one user's.
    pub reset_link: FlowLimits,
    /// Asking for a new verification link.
    pub email_verification: FlowLimits,
    /// Changing one's password: the current one checked, and the new one
    /// hashed.
    pub password_change: FlowLimits,
    /// Exchanging a client secret for an access token. Per address only,
    /// whatever `per_account` says: a secret cannot be guessed, and a count
    /// per client id would let anyone who knows the id keep its program
    /// from getting tokens.
    pub client_credentials: FlowLimits,
    /// Looking up which app asks a person for their account: its document
    /// is read from wherever the caller says. Per address only: nobody has
    /// signed in yet.
    pub connect_app: FlowLimits,
}

impl AttemptLimits {
    /// No limit at all, with keys made by `keys`: set the limits wanted.
    pub fn unlimited(keys: AttemptKeys) -> Self {
        Self {
            keys,
            sign_in: FlowLimits::default(),
            sign_up: FlowLimits::default(),
            password_reset: FlowLimits::default(),
            reset_link: FlowLimits::default(),
            email_verification: FlowLimits::default(),
            password_change: FlowLimits::default(),
            client_credentials: FlowLimits::default(),
            connect_app: FlowLimits::default(),
        }
    }

    fn of(&self, flow: AttemptFlow) -> FlowLimits {
        match flow {
            AttemptFlow::SignIn => self.sign_in,
            AttemptFlow::SignUp => self.sign_up,
            AttemptFlow::PasswordReset => self.password_reset,
            AttemptFlow::ResetLink => self.reset_link,
            AttemptFlow::EmailVerification => self.email_verification,
            AttemptFlow::PasswordChange => self.password_change,
            AttemptFlow::ClientCredentials => self.client_credentials,
            AttemptFlow::ConnectApp => self.connect_app,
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
    /// When a refusal of each flow was last logged.
    refusals: QuietPeriods,
}

impl Attempts {
    /// `clock` tells when a refusal was last logged.
    pub(crate) fn new(
        limiter: Arc<dyn AttemptLimiter>,
        clock: Arc<dyn Clock>,
        limits: &AttemptLimits,
    ) -> Self {
        Self {
            limiter,
            limits: limits.clone(),
            refusals: QuietPeriods::new(clock),
        }
    }

    /// Counts an attempt at `flow` by `actor`, from its address, at
    /// `target`. Fails with `identity.too_many_attempts` (429) when a limit
    /// is reached, the same whichever it is, and with the limiter's error
    /// when it cannot count: an outage never lifts the limits.
    ///
    /// A refusal is logged once in [`LOG_EVERY`] at most for each flow:
    /// whoever is refused decides how often, but not how much is logged
    /// (ADR 0137). The limiter's own count, `identity.attempts.refused` in
    /// `framework`, counts each.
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
                if self.refusals.is_due(flow.name()) {
                    // The flow only: never the address or the account.
                    tracing::info!(
                        flow = flow.name(),
                        "too many attempts: refused; refusals in this flow in the next {}s are \
                         not logged",
                        LOG_EVERY.num_seconds()
                    );
                }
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
    use kernel::{ErrorKind, SystemClock, TimeDelta};

    use super::*;
    use crate::{
        AccountUseCases, IdentityPorts, SessionSettings, SignInInput,
        quiet::LOG_EVERY,
        testing::{Harness, MovingClock, PASSWORD, TracedWarnings, limit},
    };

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

        async fn delete_ended(&self, _: u32) -> Result<u64, AppError> {
            unreachable!("a flow deletes no count")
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
        let attempts = Attempts::new(limiter.clone(), Arc::new(SystemClock), &limits());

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
        let attempts = Attempts::new(limiter.clone(), Arc::new(SystemClock), &limits());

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
        let attempts = Attempts::new(limiter, Arc::new(SystemClock), &limits());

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

    /// What the log says of an attempt refused past its limit.
    const TOO_MANY: &str =
        "too many attempts: refused; refusals in this flow in the next 5s are not logged";

    /// The flow of each event logged so far of an attempt refused past its
    /// limit, oldest first.
    fn flows_refused(traced: &TracedWarnings) -> Vec<String> {
        traced
            .events()
            .into_iter()
            .filter(|event| event.message.starts_with("too many attempts"))
            .map(|event| event.fields["flow"].clone())
            .collect()
    }

    #[tokio::test]
    async fn each_flow_has_its_own_quiet_period() {
        let limiter = recording(Attempt::Refused {
            retry_after: TimeDelta::seconds(90),
        });
        let both = FlowLimits {
            per_address: Some(LIMIT),
            per_account: Some(LIMIT),
        };
        let limits = AttemptLimits {
            sign_in: both,
            password_reset: both,
            ..AttemptLimits::unlimited(AttemptKeys::random())
        };
        // One `Attempts` for both flows, so that only their names keep their
        // quiet periods apart: each use case has one of its own, but for
        // `ConnectApp`, which shares `SignIn`'s.
        let clock = Arc::new(MovingClock::at(Harness::new().now()));
        let attempts = Attempts::new(limiter, clock, &limits);
        let traced = TracedWarnings::down_to(tracing::Level::INFO);

        for flow in [
            AttemptFlow::SignIn,
            AttemptFlow::PasswordReset,
            AttemptFlow::SignIn,
            AttemptFlow::PasswordReset,
        ] {
            let refused = attempts
                .count(flow, &Actor::anonymous(), Target::Email("ada@example.com"))
                .await
                .unwrap_err();
            assert_eq!(refused.code(), "identity.too_many_attempts");
        }

        assert_eq!(
            flows_refused(&traced),
            ["sign_in", "password_reset"],
            "once for each flow"
        );
    }

    #[tokio::test]
    async fn a_flood_of_refusals_is_logged_once_in_a_while_for_each_flow() {
        let harness = Harness::new();
        let clock = Arc::new(MovingClock::at(harness.now()));
        let ports = IdentityPorts {
            clock: clock.clone(),
            ..harness.ports()
        };
        let once = FlowLimits {
            per_address: limit(1),
            per_account: None,
        };
        let limits = AttemptLimits {
            sign_in: once,
            password_reset: once,
            ..harness.limits()
        };
        let accounts = AccountUseCases::new(&ports, SessionSettings::default(), &limits);
        let from = Actor::anonymous().with_source_ip(IP);
        // As many clones as transports have one.
        let sign_in = async || {
            let input = SignInInput {
                email: "ada@example.com".to_owned(),
                password: PASSWORD.to_owned(),
            };
            accounts.sign_in.clone().execute(&from, input).await
        };
        let ask_for_a_reset = async || {
            let request = accounts.request_password_reset.clone();
            request.execute(&from, "ada@example.com").await
        };
        let flood = async |sign_ins, resets| {
            for _ in 0..sign_ins {
                let refused = sign_in().await.unwrap_err();
                assert_eq!(refused.code(), "identity.too_many_attempts");
            }
            for _ in 0..resets {
                let refused = ask_for_a_reset().await.unwrap_err();
                assert_eq!(refused.code(), "identity.too_many_attempts");
            }
        };
        // Each flow's one attempt in the window.
        assert!(sign_in().await.is_err(), "no account has the email");
        ask_for_a_reset().await.unwrap();
        let traced = TracedWarnings::down_to(tracing::Level::INFO);

        flood(50, 5).await;
        assert_eq!(
            flows_refused(&traced),
            ["sign_in", "password_reset"],
            "once for each flow"
        );
        clock.advance(LOG_EVERY - TimeDelta::milliseconds(1));
        flood(50, 5).await;
        assert_eq!(flows_refused(&traced), ["sign_in", "password_reset"]);
        clock.advance(TimeDelta::milliseconds(1));
        flood(50, 5).await;
        assert_eq!(
            flows_refused(&traced),
            ["sign_in", "password_reset", "sign_in", "password_reset"],
            "again once the time has passed"
        );

        let events = traced.saying(TOO_MANY);
        assert_eq!(events.len(), 4, "{:#?}", traced.events());
        for event in &events {
            assert_eq!(event.level, tracing::Level::INFO);
            assert_eq!(
                event.fields.keys().collect::<Vec<_>>(),
                ["flow"],
                "the flow alone: {event:?}"
            );
            for whose in ["example.com", "203.0.113.7"] {
                assert!(!event.text().contains(whose), "{event:?}");
            }
        }
    }
}
