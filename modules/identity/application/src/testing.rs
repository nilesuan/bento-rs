//! Test doubles for the ports that other modules answer, and a harness
//! that wires the use cases to the in-memory adapters.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use async_trait::async_trait;
use chrono::{DateTime, TimeDelta, Utc};
use identity_domain::{
    Account, ExternalClaims, ExternalIdentity, ExternalTokens, IdentityMailer, SecretToken,
    UserAccounts,
};
use identity_infrastructure::{
    Argon2PasswordHasher, InMemoryCredentialRepository, InMemoryExternalIdentityRepository,
    InMemoryOneTimeTokenRepository, InMemoryRefreshTokenRepository, JwtAccessTokens,
};
use kernel::{Actor, AppError, Clock, FixedClock, SystemClock};
use uuid::Uuid;

use crate::{
    AccountUseCases, IdentityPorts, IdentityUseCases, ProviderPorts, Session, SessionSettings,
    SignInInput, SignUpInput,
};

/// The password every test user signs up with.
pub const PASSWORD: &str = "correct horse battery staple";

/// Stands in for the users module.
#[derive(Default)]
pub struct Accounts(Mutex<Vec<Account>>);

impl Accounts {
    pub fn all(&self) -> Vec<Account> {
        self.0.lock().unwrap().clone()
    }

    /// Adds a user, as signing up elsewhere would, and returns their id.
    pub fn add(&self, email: &str) -> Uuid {
        let id = Uuid::now_v7();
        self.add_with_id(id, email);
        id
    }

    pub fn add_with_id(&self, id: Uuid, email: &str) {
        self.0.lock().unwrap().push(Account {
            id,
            email: email.to_owned(),
            name: "Ada Lovelace".to_owned(),
        });
    }

    fn insert(&self, id: Uuid, email: &str, name: &str) -> Result<Account, AppError> {
        let mut accounts = self.0.lock().unwrap();
        if let Some(account) = accounts.iter().find(|account| account.id == id) {
            return Ok(account.clone());
        }
        if accounts
            .iter()
            .any(|account| account.email.eq_ignore_ascii_case(email))
        {
            return Err(AppError::conflict("users.email_taken", "email taken"));
        }
        let account = Account {
            id,
            email: email.to_lowercase(),
            name: name.to_owned(),
        };
        accounts.push(account.clone());
        Ok(account)
    }
}

#[async_trait]
impl UserAccounts for Accounts {
    async fn register(&self, email: &str, name: &str) -> Result<Account, AppError> {
        self.insert(Uuid::now_v7(), email, name)
    }

    async fn register_with_id(
        &self,
        id: Uuid,
        email: &str,
        name: &str,
    ) -> Result<Account, AppError> {
        self.insert(id, email, name)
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

/// The use cases on in-memory adapters and a fixed clock, with this server
/// keeping the accounts.
pub struct Harness {
    pub use_cases: IdentityUseCases,
    /// The account flows of `use_cases`.
    pub accounts: AccountUseCases,
    pub users: Arc<Accounts>,
    pub mailer: Arc<Mailer>,
    ports: IdentityPorts,
    now: DateTime<Utc>,
}

impl Harness {
    pub fn new() -> Self {
        let now = SystemClock.now();
        let users = Arc::new(Accounts::default());
        let mailer = Arc::new(Mailer::default());
        let credentials = InMemoryCredentialRepository::default();
        let refresh = InMemoryRefreshTokenRepository::default();
        let ports = IdentityPorts {
            credentials: Arc::new(credentials.clone()),
            refresh_tokens: Arc::new(refresh.clone()),
            one_time_tokens: Arc::new(InMemoryOneTimeTokenRepository::new(credentials, refresh)),
            passwords: Arc::new(Argon2PasswordHasher::insecure_fast()),
            access_tokens: Arc::new(
                JwtAccessTokens::new(b"a test secret, at least 32 bytes long", "test").unwrap(),
            ),
            accounts: users.clone(),
            mailer: mailer.clone(),
            clock: Arc::new(FixedClock(now)),
        };
        Self {
            use_cases: IdentityUseCases::new(&ports, SessionSettings::default()),
            accounts: AccountUseCases::new(&ports, SessionSettings::default()),
            users,
            mailer,
            ports,
            now,
        }
    }

    /// The ports the use cases run on.
    pub fn ports(&self) -> IdentityPorts {
        self.ports.clone()
    }

    /// The same use cases and stores, `later` than the harness's clock.
    pub fn at(&self, later: TimeDelta) -> IdentityUseCases {
        IdentityUseCases::new(&self.ports_at(later), SessionSettings::default())
    }

    /// The same account flows and stores, `later` than the harness's clock.
    pub fn accounts_at(&self, later: TimeDelta) -> AccountUseCases {
        AccountUseCases::new(&self.ports_at(later), SessionSettings::default())
    }

    fn ports_at(&self, later: TimeDelta) -> IdentityPorts {
        IdentityPorts {
            clock: Arc::new(FixedClock(self.now + later)),
            ..self.ports.clone()
        }
    }

    pub async fn sign_up(&self, email: &str) -> Session {
        self.accounts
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
        self.accounts
            .sign_in
            .execute(SignInInput {
                email: email.to_owned(),
                password: password.to_owned(),
            })
            .await
    }
}

/// Stands in for an identity provider: the tokens it issued, each with what
/// it says.
#[derive(Default)]
pub struct FakeExternalTokens(Mutex<HashMap<String, ExternalClaims>>);

impl FakeExternalTokens {
    /// A new token that says `claims`.
    pub fn issue(&self, claims: ExternalClaims) -> String {
        let token = format!("token-{}", Uuid::now_v7());
        self.0.lock().unwrap().insert(token.clone(), claims);
        token
    }
}

#[async_trait]
impl ExternalTokens for FakeExternalTokens {
    async fn verify(&self, token: &str) -> Result<Option<ExternalClaims>, AppError> {
        Ok(self.0.lock().unwrap().get(token).cloned())
    }
}

/// What the provider says about `subject`, whose email is
/// `<subject>@example.com`, in a token that is valid for an hour.
pub fn provider_claims(subject: &str) -> ExternalClaims {
    ExternalClaims {
        identity: ExternalIdentity {
            issuer: "https://issuer.example".to_owned(),
            subject: subject.to_owned(),
        },
        email: Some(format!("{subject}@example.com")),
        email_verified: Some(true),
        name: Some("Ada Lovelace".to_owned()),
        expires_at: SystemClock.now() + TimeDelta::hours(1),
    }
}

/// The use cases on in-memory adapters and a fixed clock, with an identity
/// provider keeping the accounts.
pub struct ProviderHarness {
    pub use_cases: IdentityUseCases,
    pub tokens: Arc<FakeExternalTokens>,
    pub identities: Arc<InMemoryExternalIdentityRepository>,
    pub users: Arc<Accounts>,
    pub now: DateTime<Utc>,
}

impl ProviderHarness {
    pub fn new() -> Self {
        let now = SystemClock.now();
        let tokens = Arc::new(FakeExternalTokens::default());
        let identities = Arc::new(InMemoryExternalIdentityRepository::default());
        let users = Arc::new(Accounts::default());
        let use_cases = IdentityUseCases::with_provider(&ProviderPorts {
            tokens: tokens.clone(),
            identities: identities.clone(),
            accounts: users.clone(),
            clock: Arc::new(FixedClock(now)),
        });
        Self {
            use_cases,
            tokens,
            identities,
            users,
            now,
        }
    }

    pub async fn authenticate(&self, token: &str) -> Result<Actor, AppError> {
        self.use_cases.authenticate.execute(token).await
    }
}
