//! Test doubles for the ports that other modules answer, and a harness
//! that wires the use cases to the in-memory adapters.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{DateTime, TimeDelta, Utc};
use identity_domain::{Account, GrantedPermissions, IdentityMailer, SecretToken, UserAccounts};
use identity_infrastructure::{
    Argon2PasswordHasher, InMemoryCredentialRepository, InMemoryOneTimeTokenRepository,
    InMemoryRefreshTokenRepository, JwtAccessTokens,
};
use kernel::{AppError, Clock, FixedClock, SystemClock};
use uuid::Uuid;

use crate::{IdentityPorts, IdentityUseCases, Session, SessionSettings, SignInInput, SignUpInput};

/// The password every test user signs up with.
pub const PASSWORD: &str = "correct horse battery staple";

/// Stands in for the users module.
#[derive(Default)]
pub struct Accounts(Mutex<Vec<Account>>);

impl Accounts {
    pub fn all(&self) -> Vec<Account> {
        self.0.lock().unwrap().clone()
    }
}

#[async_trait]
impl UserAccounts for Accounts {
    async fn register(&self, email: &str, name: &str) -> Result<Account, AppError> {
        let mut accounts = self.0.lock().unwrap();
        if accounts
            .iter()
            .any(|account| account.email.eq_ignore_ascii_case(email))
        {
            return Err(AppError::conflict("users.email_taken", "email taken"));
        }
        let account = Account {
            id: Uuid::now_v7(),
            email: email.to_lowercase(),
            name: name.to_owned(),
        };
        accounts.push(account.clone());
        Ok(account)
    }

    async fn find(&self, id: Uuid) -> Result<Option<Account>, AppError> {
        Ok(self.all().into_iter().find(|account| account.id == id))
    }

    async fn find_by_email(&self, email: &str) -> Result<Option<Account>, AppError> {
        Ok(self
            .all()
            .into_iter()
            .find(|account| account.email.eq_ignore_ascii_case(email)))
    }
}

/// Stands in for the access module: every user gets the same grants.
#[derive(Default)]
pub struct Grants(Mutex<Vec<String>>);

impl Grants {
    pub fn set(&self, grants: &[&str]) {
        *self.0.lock().unwrap() = grants.iter().map(|grant| (*grant).to_owned()).collect();
    }
}

#[async_trait]
impl GrantedPermissions for Grants {
    async fn grants_of(&self, _user_id: Uuid) -> Result<Vec<String>, AppError> {
        Ok(self.0.lock().unwrap().clone())
    }
}

/// Stands in for the notifications module: keeps the links it is asked to
/// send, as `(kind, recipient, token)`.
#[derive(Default)]
pub struct Mailer(Mutex<Vec<(&'static str, String, String)>>);

impl Mailer {
    /// The token of the last `kind` link (`verify-email`, `reset-password`)
    /// sent to `to`.
    pub fn last_link(&self, kind: &str, to: &str) -> Option<String> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find(|(sent_kind, sent_to, _)| *sent_kind == kind && sent_to == to)
            .map(|(_, _, token)| token.clone())
    }

    pub fn count(&self, kind: &str) -> usize {
        self.0
            .lock()
            .unwrap()
            .iter()
            .filter(|(sent_kind, _, _)| *sent_kind == kind)
            .count()
    }

    fn record(&self, kind: &'static str, to: &Account, token: &SecretToken) {
        self.0
            .lock()
            .unwrap()
            .push((kind, to.email.clone(), token.expose().to_owned()));
    }
}

#[async_trait]
impl IdentityMailer for Mailer {
    async fn send_email_verification(
        &self,
        to: &Account,
        token: &SecretToken,
    ) -> Result<(), AppError> {
        self.record("verify-email", to, token);
        Ok(())
    }

    async fn send_password_reset(&self, to: &Account, token: &SecretToken) -> Result<(), AppError> {
        self.record("reset-password", to, token);
        Ok(())
    }
}

/// The use cases on in-memory adapters and a fixed clock.
pub struct Harness {
    pub use_cases: IdentityUseCases,
    pub accounts: Arc<Accounts>,
    pub grants: Arc<Grants>,
    pub mailer: Arc<Mailer>,
    ports: IdentityPorts,
    now: DateTime<Utc>,
}

impl Harness {
    pub fn new() -> Self {
        let now = SystemClock.now();
        let accounts = Arc::new(Accounts::default());
        let grants = Arc::new(Grants::default());
        let mailer = Arc::new(Mailer::default());
        let ports = IdentityPorts {
            credentials: Arc::new(InMemoryCredentialRepository::default()),
            refresh_tokens: Arc::new(InMemoryRefreshTokenRepository::default()),
            one_time_tokens: Arc::new(InMemoryOneTimeTokenRepository::default()),
            passwords: Arc::new(Argon2PasswordHasher::insecure_fast()),
            access_tokens: Arc::new(
                JwtAccessTokens::new(b"a test secret, at least 32 bytes long", "test").unwrap(),
            ),
            accounts: accounts.clone(),
            permissions: grants.clone(),
            mailer: mailer.clone(),
            clock: Arc::new(FixedClock(now)),
        };
        Self {
            use_cases: IdentityUseCases::new(&ports, SessionSettings::default()),
            accounts,
            grants,
            mailer,
            ports,
            now,
        }
    }

    /// The same use cases and stores, `later` than the harness's clock.
    pub fn at(&self, later: TimeDelta) -> IdentityUseCases {
        let ports = IdentityPorts {
            clock: Arc::new(FixedClock(self.now + later)),
            ..self.ports.clone()
        };
        IdentityUseCases::new(&ports, SessionSettings::default())
    }

    pub async fn sign_up(&self, email: &str) -> Session {
        self.use_cases
            .sign_up
            .execute(SignUpInput {
                email: email.to_owned(),
                name: "Ada Lovelace".to_owned(),
                password: PASSWORD.to_owned(),
            })
            .await
            .unwrap()
    }

    pub async fn sign_in(&self, email: &str, password: &str) -> Result<Session, AppError> {
        self.use_cases
            .sign_in
            .execute(SignInInput {
                email: email.to_owned(),
                password: password.to_owned(),
            })
            .await
    }
}
