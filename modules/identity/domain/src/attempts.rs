//! How often a caller may try what costs the service something real: a
//! password checked or hashed, an email sent, a client secret looked up
//! (ADR 0038).
//!
//! Attempts are counted by [`AttemptKey`]: where they come from, and whom
//! they aim at. A key is a keyed hash, so the store that counts them holds
//! no email, address or id, and nothing that a list of them could be
//! matched against.

use std::{fmt, net::IpAddr, num::NonZeroU32};

use async_trait::async_trait;
use hmac::{Hmac, KeyInit, Mac};
use kernel::{AppError, TimeDelta};
use sha2::Sha256;
use uuid::Uuid;

/// What an attempt is at. Each flow counts its attempts apart, against
/// limits of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AttemptFlow {
    /// Signing in with an email and a password: a password checked.
    SignIn,
    /// Signing up: a password hashed, and an email sent.
    SignUp,
    /// Asking for a link to reset the password: an email sent.
    PasswordReset,
    /// Asking for a new link to confirm the email address: an email sent.
    EmailVerification,
    /// Exchanging a client secret for an access token: a database read.
    ClientCredentials,
}

impl AttemptFlow {
    pub const ALL: [Self; 5] = [
        Self::SignIn,
        Self::SignUp,
        Self::PasswordReset,
        Self::EmailVerification,
        Self::ClientCredentials,
    ];

    /// Its name in logs and metrics: `sign_in`, `sign_up`,
    /// `password_reset`, `email_verification` or `client_credentials`.
    pub const fn name(self) -> &'static str {
        match self {
            Self::SignIn => "sign_in",
            Self::SignUp => "sign_up",
            Self::PasswordReset => "password_reset",
            Self::EmailVerification => "email_verification",
            Self::ClientCredentials => "client_credentials",
        }
    }
}

impl fmt::Display for AttemptFlow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// What attempts are counted by: a flow, and where its attempts come from
/// or whom they aim at, hashed by [`AttemptKeys`]. Its 32 bytes, written
/// in hex, name it in a store.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct AttemptKey([u8; 32]);

impl AttemptKey {
    /// The key in lowercase hex: 64 characters.
    pub fn to_hex(&self) -> String {
        use fmt::Write as _;
        self.0
            .iter()
            .fold(String::with_capacity(64), |mut hex, byte| {
                let _ = write!(hex, "{byte:02x}");
                hex
            })
    }
}

impl fmt::Debug for AttemptKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "AttemptKey({})", self.to_hex())
    }
}

/// Makes [`AttemptKey`]s, with HMAC-SHA-256 under a key of the server's.
///
/// A plain hash would hide nothing: there are only 2³² IPv4 addresses,
/// and a list of emails is easily had, so anyone who could read the store
/// could hash them all and match. Every instance of the server must make
/// the same keys, or each counts apart: `server` derives them from
/// `AUTH_ATTEMPTS_KEY`, or, while it is unset, from the secret that signs
/// access tokens, which they all share (ADR 0085).
#[derive(Clone)]
pub struct AttemptKeys {
    key: [u8; 32],
}

impl AttemptKeys {
    /// Keys derived from `secret`, which every instance shares and nobody
    /// else knows, such as `AUTH_JWT_SECRET`. Derived, so that the secret
    /// itself is used for nothing else. Another secret starts every count
    /// again.
    pub fn derived_from(secret: &[u8]) -> Self {
        Self {
            key: hmac(secret, &[b"bento identity attempt keys"]),
        }
    }

    /// Attempts at `flow` from `ip`: an IPv4 address alone, an IPv6
    /// address by its /64, the least a provider gives one subscriber.
    pub fn address(&self, flow: AttemptFlow, ip: IpAddr) -> AttemptKey {
        match ip.to_canonical() {
            IpAddr::V4(v4) => self.key(flow, b"ipv4", &v4.octets()),
            IpAddr::V6(v6) => self.key(flow, b"ipv6/64", &v6.octets()[..8]),
        }
    }

    /// Attempts at `flow` aimed at the account with this email, whether or
    /// not it has one, trimmed and in lower case, as the users module
    /// compares them: a caller cannot get a count of its own by writing
    /// the address another way.
    pub fn email(&self, flow: AttemptFlow, email: &str) -> AttemptKey {
        self.key(flow, b"email", email.trim().to_lowercase().as_bytes())
    }

    /// Attempts at `flow` aimed at the user or service account `id`.
    pub fn principal(&self, flow: AttemptFlow, id: Uuid) -> AttemptKey {
        self.key(flow, b"principal", id.as_bytes())
    }

    fn key(&self, flow: AttemptFlow, kind: &[u8], value: &[u8]) -> AttemptKey {
        AttemptKey(hmac(
            &self.key,
            &[flow.name().as_bytes(), b"\0", kind, b"\0", value],
        ))
    }
}

fn hmac(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC takes a key of any length");
    for part in parts {
        mac.update(part);
    }
    mac.finalize().into_bytes().into()
}

/// Written by hand so the key never reaches the logs.
impl fmt::Debug for AttemptKeys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AttemptKeys(<redacted>)")
    }
}

/// How many attempts a key may make in a window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limit {
    pub max: NonZeroU32,
    /// Starts with the first attempt counted after the last one ended.
    pub window: TimeDelta,
}

/// A key, and the limit its attempts are held to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AttemptLimit {
    pub key: AttemptKey,
    pub limit: Limit,
}

/// What became of an attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Attempt {
    /// It was counted, and may go ahead.
    Allowed,
    /// A key had made its most attempts already: nothing was counted, and
    /// no attempt by that key is allowed for `retry_after`.
    Refused { retry_after: TimeDelta },
}

/// Counts attempts, each key in a window of its own (ADR 0038). In memory
/// (`InMemoryAttemptLimiter`), for one instance and tests, or on the
/// identity module's cache server (`RedisAttemptLimiter`), which every
/// instance shares.
///
/// A key's window starts with the first attempt counted after its last
/// window ended, and lasts its limit's `window`: then its count starts
/// again, so nobody is locked out for good. Give a key the same limit
/// each time.
///
/// It fails, rather than allow, when it cannot count: the use cases then
/// fail too, so an outage of the store never lifts the limits.
#[async_trait]
pub trait AttemptLimiter: Send + Sync {
    /// Counts an attempt at `flow` against every key of `limits`, unless
    /// one of them has made its `max` attempts in its window already. Then
    /// it counts nothing, against no key, and says how long until each key
    /// that is full allows one again: the longest of their waits, at least
    /// a millisecond. Checks and counts at once, so that attempts made
    /// together are never allowed past a limit. `flow` names the attempt
    /// in what the limiter records, never in its keys, which hold it
    /// already.
    async fn attempt(
        &self,
        flow: AttemptFlow,
        limits: &[AttemptLimit],
    ) -> Result<Attempt, AppError>;
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, Ipv6Addr};

    use super::*;

    fn keys() -> AttemptKeys {
        AttemptKeys::derived_from(b"a secret")
    }

    #[test]
    fn the_same_attempt_gets_the_same_key_and_another_does_not() {
        let keys = keys();
        let ada = keys.email(AttemptFlow::SignIn, "ada@example.com");

        assert_eq!(ada, keys.email(AttemptFlow::SignIn, " ADA@Example.com "));
        assert_ne!(ada, keys.email(AttemptFlow::SignIn, "bob@example.com"));
        assert_ne!(
            ada,
            keys.email(AttemptFlow::PasswordReset, "ada@example.com")
        );
        assert_ne!(
            ada,
            AttemptKeys::derived_from(b"another secret")
                .email(AttemptFlow::SignIn, "ada@example.com")
        );
        let id = Uuid::now_v7();
        assert_eq!(
            keys.principal(AttemptFlow::EmailVerification, id),
            keys.principal(AttemptFlow::EmailVerification, id)
        );
        assert_ne!(
            keys.principal(AttemptFlow::EmailVerification, id),
            keys.principal(AttemptFlow::EmailVerification, Uuid::now_v7())
        );
    }

    #[test]
    fn an_ipv6_address_counts_as_its_slash_64() {
        let keys = keys();
        let address = |ip: &str| keys.address(AttemptFlow::SignIn, ip.parse().unwrap());

        assert_eq!(address("2001:db8:1:2::1"), address("2001:db8:1:2:ffff::9"));
        assert_ne!(address("2001:db8:1:2::1"), address("2001:db8:1:3::1"));
        assert_ne!(address("203.0.113.7"), address("203.0.113.8"));
        assert_eq!(
            keys.address(
                AttemptFlow::SignIn,
                IpAddr::V4(Ipv4Addr::new(203, 0, 113, 7))
            ),
            keys.address(
                AttemptFlow::SignIn,
                IpAddr::V6(Ipv4Addr::new(203, 0, 113, 7).to_ipv6_mapped())
            ),
            "an IPv4 address mapped into IPv6 is the IPv4 address"
        );
        assert_ne!(
            address("::"),
            keys.address(AttemptFlow::SignIn, IpAddr::V4(Ipv4Addr::UNSPECIFIED)),
        );
        assert_ne!(
            keys.address(AttemptFlow::SignIn, IpAddr::V6(Ipv6Addr::LOCALHOST)),
            keys.address(AttemptFlow::SignUp, IpAddr::V6(Ipv6Addr::LOCALHOST)),
        );
    }

    #[test]
    fn keys_show_neither_what_they_count_nor_the_key() {
        let keys = keys();
        let key = keys.email(AttemptFlow::SignIn, "ada@example.com");

        assert_eq!(key.to_hex().len(), 64);
        // Not `ada`, which is hex, so a key can hold it by chance.
        assert!(!format!("{key:?}").contains("example"));
        assert_eq!(format!("{keys:?}"), "AttemptKeys(<redacted>)");
    }

    #[test]
    fn flows_have_distinct_names() {
        let mut names: Vec<_> = AttemptFlow::ALL.iter().map(|flow| flow.name()).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), AttemptFlow::ALL.len());
    }
}
