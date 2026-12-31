//! The identity module's limits on attempts (ADR 0038): what the settings
//! say, where the counts are kept, and the metric of what they refuse.

use std::sync::Arc;

use anyhow::Context;
use async_trait::async_trait;
use identity_application::{AttemptLimits, FlowLimits};
use identity_domain::{Attempt, AttemptFlow, AttemptKeys, AttemptLimit, AttemptLimiter, Limit};
use identity_infrastructure::{
    InMemoryAttemptLimiter, JwtAccessTokens, PgAttemptLimiter, RedisAttemptLimiter,
    RememberingAttemptLimiter,
};
use kernel::{AppError, TimeDelta};
use opentelemetry::{
    KeyValue, global,
    metrics::{Counter, Meter},
};
use platform::{
    cache::{RedisCache, Unchecked},
    config::AttemptLimitsConfig,
    database::Database,
};

use crate::{Authentication, rate_limits::MOST_IN_MEMORY};

/// The longest `AUTH_LIMIT_WINDOW_SECS` may be: a day. A count lasts its
/// window, so a longer one would lock a real user out for longer than a
/// person waits.
const MAX_WINDOW: TimeDelta = TimeDelta::days(1);

/// The fewest bytes `AUTH_ATTEMPTS_KEY` may have: 256 bits, as
/// `AUTH_JWT_SECRET`, the size of HMAC-SHA256's key.
const MIN_ATTEMPTS_KEY_BYTES: usize = 32;

/// What the counts are kept by: `AUTH_ATTEMPTS_KEY`, when it is set, so that
/// a new `AUTH_JWT_SECRET` keeps them; else `AUTH_JWT_SECRET`, as before the
/// setting existed (ADR 0085). The key must be at least 32 bytes, and not
/// the example once published. Set to the value of `AUTH_JWT_SECRET`, it
/// keeps the counts made by it.
pub fn attempts_key<'a>(key: Option<&'a str>, jwt_secret: &'a str) -> anyhow::Result<&'a str> {
    match key {
        Some(key) if key.len() < MIN_ATTEMPTS_KEY_BYTES => anyhow::bail!(
            "AUTH_ATTEMPTS_KEY must be at least {MIN_ATTEMPTS_KEY_BYTES} bytes long: generate one \
             with `openssl rand -base64 48`"
        ),
        Some(key) if JwtAccessTokens::is_published(key.as_bytes()) => anyhow::bail!(
            "AUTH_ATTEMPTS_KEY is the example once published in .env.example, so anyone could \
             tell whose a count is: generate one with `openssl rand -base64 48`"
        ),
        Some(key) => Ok(key),
        None => Ok(jwt_secret),
    }
}

/// The limits `config` sets, with keys derived from `key`, which every
/// instance shares, so that each makes the same keys: see
/// [`attempts_key`].
pub fn attempt_limits(config: &AttemptLimitsConfig, key: &str) -> anyhow::Result<AttemptLimits> {
    let window = TimeDelta::from_std(config.window)
        .ok()
        .filter(|window| *window >= TimeDelta::seconds(1) && *window <= MAX_WINDOW)
        .with_context(|| {
            format!(
                "AUTH_LIMIT_WINDOW_SECS must be 1 to {}: a caller past a limit waits until the \
                 window ends",
                MAX_WINDOW.num_seconds()
            )
        })?;
    let limit = |max| std::num::NonZeroU32::new(max).map(|max| Limit { max, window });
    let limits = |per_address, per_account| FlowLimits {
        per_address: limit(per_address),
        per_account: limit(per_account),
    };
    Ok(AttemptLimits {
        sign_in: limits(config.sign_in_per_address, config.sign_in_per_email),
        sign_up: limits(config.sign_up_per_address, 0),
        password_reset: limits(
            config.password_reset_per_address,
            config.password_reset_per_email,
        ),
        password_change: limits(
            config.password_change_per_address,
            config.password_change_per_user,
        ),
        email_verification: limits(
            config.verification_per_address,
            config.verification_per_user,
        ),
        client_credentials: limits(config.token_per_address, 0),
        connect_app: limits(config.connect_app_per_address, 0),
        ..AttemptLimits::unlimited(AttemptKeys::derived_from(key.as_bytes()))
    })
}

/// Where the counts are kept, which every instance shares: on the identity
/// module's cache server, or in its `database` when there is none (ADR 0232).
///
/// Anyone can try as often as they like, and in the database each attempt
/// takes a connection of the pool that every request shares. So once it has
/// refused a key there, each process refuses it by itself until its window
/// ends, and asks the database nothing.
///
/// Behind an identity provider without a cache server, they are in this
/// process's memory: nobody signs in here, so nothing counts an attempt.
pub fn attempt_limiter(
    cache_server: Option<RedisCache>,
    database: Database,
    authentication: &Authentication,
) -> Arc<dyn AttemptLimiter> {
    if let Some(server) = cache_server {
        return Arc::new(RedisAttemptLimiter::new(server));
    }
    match authentication {
        Authentication::Builtin { .. } => {
            let counts = PgAttemptLimiter::new(database);
            Arc::new(RememberingAttemptLimiter::new(counts, MOST_IN_MEMORY))
        }
        Authentication::Provider { .. } => Arc::new(InMemoryAttemptLimiter::default()),
    }
}

/// Runs the script that counts attempts on the identity module's cache
/// server, through [`RedisAttemptLimiter::check`], on one key of the kind
/// that the counts use, `identity:attempts:<hex>`, by which no caller's
/// attempts are counted, for a second (ADR 0096). A server that refuses
/// it, as one whose ACL does not allow `EVAL`, or `GET`, `INCR`, `PTTL`
/// and `PEXPIRE` on `identity:attempts:*`, does, would fail each sign-in,
/// sign-up, change of a password, request for a reset or verification link,
/// and request for a service account's token until it is changed: `serve`
/// and `work` call it once as they start, after the list of revoked tokens'
/// check, and stop on the error it returns, which names the variable that
/// set the server's URL, never the URL, and what the server answered.
/// `work` counts no attempts, but shares the server, and its user, with
/// `serve`. They call it only where this server keeps the accounts and a
/// limit on attempts is on (`BuiltinAuthConfig::counts_attempts`): behind
/// an identity provider, or with every `AUTH_LIMIT_*` count at 0, nothing
/// counts attempts. A server that does not answer is no refusal: it warns,
/// and the command starts. Without a cache server, the counts are in the
/// module's database, and nothing is run: [`check_attempt_table`] counts one
/// there.
pub async fn check_attempt_script(cache_server: Option<&RedisCache>) -> Result<(), Unchecked> {
    let Some(server) = cache_server else {
        return Ok(());
    };
    match RedisAttemptLimiter::new(server.clone()).check().await {
        Err(Unchecked::NoAnswer { cache, error }) => {
            tracing::warn!(
                cache = %cache,
                error,
                "the identity module's cache server did not answer as this process started, so \
                 whether it runs the script that counts attempts was not checked: signing in, \
                 signing up, changing a password, and asking for a link or a token fail while \
                 it does not answer"
            );
            Ok(())
        }
        outcome => outcome,
    }
}

/// Counts an attempt in the identity module's `database`, through
/// [`PgAttemptLimiter::check`], by a key that no caller's attempts are counted
/// by, for a second. A role that may not read the table, or write to it, would
/// fail each sign-in, sign-up, change of a password, request for a reset or
/// verification link, and request for a service account's token: `serve` and
/// `work` call it once as they start, where [`check_attempt_script`] has no
/// cache server to ask, and stop on the error it returns.
pub async fn check_attempt_table(database: &Database) -> Result<(), AppError> {
    PgAttemptLimiter::new(database.clone()).check().await
}

/// An [`AttemptLimiter`] that counts what it refuses, by flow: the
/// `identity.attempts.refused` metric. Never the address or the account.
/// It counts each refusal, which the identity module logs once in a while
/// for each flow (ADR 0137).
pub struct CountedAttempts {
    inner: Arc<dyn AttemptLimiter>,
    refused: Counter<u64>,
}

impl CountedAttempts {
    pub fn new(inner: Arc<dyn AttemptLimiter>) -> Self {
        Self::with_meter(inner, &global::meter(env!("CARGO_CRATE_NAME")))
    }

    fn with_meter(inner: Arc<dyn AttemptLimiter>, meter: &Meter) -> Self {
        Self {
            inner,
            refused: meter
                .u64_counter("identity.attempts.refused")
                .with_unit("{attempt}")
                .with_description(
                    "Attempts refused past their limits, by flow: sign_in, sign_up, \
                     password_reset, password_change, email_verification, client_credentials or \
                     connect_app.",
                )
                .build(),
        }
    }
}

#[async_trait]
impl AttemptLimiter for CountedAttempts {
    async fn attempt(
        &self,
        flow: AttemptFlow,
        limits: &[AttemptLimit],
    ) -> Result<Attempt, AppError> {
        let attempt = self.inner.attempt(flow, limits).await?;
        if let Attempt::Refused { .. } = attempt {
            self.refused.add(1, &[KeyValue::new("flow", flow.name())]);
        }
        Ok(attempt)
    }

    async fn delete_ended(&self, limit: u32) -> Result<u64, AppError> {
        self.inner.delete_ended(limit).await
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use opentelemetry::metrics::MeterProvider as _;
    use opentelemetry_sdk::metrics::{
        InMemoryMetricExporter, SdkMeterProvider,
        data::{AggregatedMetrics, MetricData},
    };
    use uuid::Uuid;

    use super::*;

    #[test]
    fn the_settings_become_limits_and_zero_none() {
        let config = AttemptLimitsConfig {
            sign_in_per_address: 0,
            ..AttemptLimitsConfig::default()
        };

        let limits = attempt_limits(&config, "a secret").unwrap();

        let window = TimeDelta::minutes(15);
        let limit = |max| {
            Some(Limit {
                max: std::num::NonZeroU32::new(max).unwrap(),
                window,
            })
        };
        assert_eq!(limits.sign_in.per_address, None);
        assert_eq!(limits.sign_in.per_account, limit(10));
        assert_eq!(limits.sign_up.per_address, limit(20));
        assert_eq!(limits.sign_up.per_account, None);
        assert_eq!(limits.password_reset.per_account, limit(3));
        assert_eq!(limits.password_change.per_address, limit(50));
        assert_eq!(limits.password_change.per_account, limit(10));
        assert_eq!(limits.email_verification.per_account, limit(3));
        assert_eq!(limits.client_credentials.per_address, limit(300));
        assert_eq!(limits.client_credentials.per_account, None);
        assert_eq!(limits.connect_app.per_address, limit(50));
        assert_eq!(limits.connect_app.per_account, None);
        let id = Uuid::now_v7();
        assert_eq!(
            limits.keys.principal(AttemptFlow::SignIn, id),
            attempt_limits(&config, "a secret")
                .unwrap()
                .keys
                .principal(AttemptFlow::SignIn, id),
            "every instance with the secret makes the same keys"
        );
    }

    #[test]
    fn a_window_is_a_second_to_a_day() {
        for secs in [0, 86_401] {
            let config = AttemptLimitsConfig {
                window: Duration::from_secs(secs),
                ..AttemptLimitsConfig::default()
            };
            let err = attempt_limits(&config, "a secret").unwrap_err();
            assert!(err.to_string().contains("AUTH_LIMIT_WINDOW_SECS"), "{err}");
        }
        for secs in [1, 86_400] {
            let config = AttemptLimitsConfig {
                window: Duration::from_secs(secs),
                ..AttemptLimitsConfig::default()
            };
            assert!(attempt_limits(&config, "a secret").is_ok());
        }
    }

    /// Each refusal of a flood, which the identity module logs once in a
    /// while for each flow (ADR 0137), is counted.
    #[tokio::test]
    async fn every_refusal_is_counted_by_flow() {
        let exporter = InMemoryMetricExporter::default();
        let provider = SdkMeterProvider::builder()
            .with_periodic_exporter(exporter.clone())
            .build();
        let limiter = CountedAttempts::with_meter(
            Arc::new(InMemoryAttemptLimiter::default()),
            &provider.meter("test"),
        );
        let keys = AttemptKeys::random();

        for (flow, attempts) in [(AttemptFlow::SignIn, 51), (AttemptFlow::PasswordReset, 6)] {
            let once = [AttemptLimit {
                key: keys.principal(flow, Uuid::now_v7()),
                limit: Limit {
                    max: std::num::NonZeroU32::MIN,
                    window: TimeDelta::minutes(1),
                },
            }];
            for _ in 0..attempts {
                limiter.attempt(flow, &once).await.unwrap();
            }
        }
        provider.force_flush().unwrap();

        let mut counts = Vec::new();
        for resource in exporter.get_finished_metrics().unwrap() {
            for scope in resource.scope_metrics() {
                for metric in scope.metrics() {
                    assert_eq!(metric.name(), "identity.attempts.refused");
                    let AggregatedMetrics::U64(MetricData::Sum(sum)) = metric.data() else {
                        panic!("not a sum: {metric:?}");
                    };
                    for point in sum.data_points() {
                        let attributes: Vec<_> = point
                            .attributes()
                            .map(|kv| format!("{}={}", kv.key, kv.value))
                            .collect();
                        counts.push((attributes.join(","), point.value()));
                    }
                }
            }
        }
        counts.sort();
        assert_eq!(
            counts,
            [
                ("flow=password_reset".to_owned(), 5),
                ("flow=sign_in".to_owned(), 50)
            ]
        );
    }
}
