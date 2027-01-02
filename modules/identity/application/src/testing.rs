//! Test doubles for the ports that other modules answer, and a harness
//! that wires the use cases to the in-memory adapters.

use std::{
    collections::{BTreeMap, HashMap},
    fmt,
    net::{IpAddr, Ipv4Addr},
    num::NonZeroU32,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use async_trait::async_trait;
use identity_contracts::{SessionsAndLinks, TokenRevocation};
use identity_domain::{
    AccessClaims, Account, AllowedApps, AppDocumentFields, Attempt, AttemptFlow, AttemptKeys,
    AttemptLimit, AttemptLimiter, Credential, ExternalClaims, ExternalIdentity,
    ExternalIdentityRepository, ExternalTokens, IdentityMailer, KnownWords, Limit, OtherSessions,
    Password, PasswordHash, PasswordHasher, PrincipalGrants, RefreshToken, RefreshTokenRepository,
    Resources, RevokedTokens, SecretToken, ServiceAccount, ServiceAccountRepository, SessionId,
    TokenHash, UserAccounts,
    features::CONNECTED_APPS,
    jobs::{LIST_REVOKED_TOKENS, RevocationToList, SEND_PASSWORD_RESET},
};
use identity_infrastructure::{
    Argon2PasswordHasher, InMemoryAppDocuments, InMemoryAttemptLimiter,
    InMemoryConnectedAppRepository, InMemoryCredentialRepository,
    InMemoryExternalIdentityRepository, InMemoryOneTimeTokenRepository,
    InMemoryRefreshTokenRepository, InMemoryRevokedTokens, InMemoryServiceAccountStore,
    JwtAccessTokens,
};
use kernel::{
    Actor, AppError, Change, ChangeFilter, Clock, FixedClock, Job, JobHandler, JobKind, Page,
    PageRequest, SystemClock, TimeDelta, Timestamp,
    testing::{FakeAuthorizer, FakeFeatures, FakeJobs},
};
use uuid::Uuid;

use crate::{
    AccountUseCases, AppCodeInput, AppRefreshInput, AppRequest, AppSettings, AppSignInSettings,
    AppSignInUseCases, AppTokens, AttemptLimits, ConnectAppInput, ConnectedAppView, IdentityPorts,
    IdentityUseCases, ListRevokedTokens, NewClientSecret, ProviderPorts, ProviderSettings,
    SendPasswordReset, ServiceAccountUseCases, Session, SessionSettings, SessionsAndLinksService,
    SignInInput, SignUpInput, TokenRevocationService,
};

/// The password every test user signs up with.
pub const PASSWORD: &str = "correct horse battery staple";

/// The longest a request may run, by default.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// Where a test's caller calls from.
pub const ADDRESS: IpAddr = IpAddr::V4(Ipv4Addr::new(203, 0, 113, 7));

/// Another address than [`ADDRESS`].
pub const OTHER_ADDRESS: IpAddr = IpAddr::V4(Ipv4Addr::new(198, 51, 100, 1));

/// A hash of [`PASSWORD`] made with twice the memory that the harness's
/// hasher works with, as one stored before a project changed its settings.
pub const HASH_WITH_OTHER_SETTINGS: &str = "$argon2id$v=19$m=16,t=1,p=1$O9Gt4wVJOBUqSyYy+FBIKg\
     $z/3pUH5POOuzVClnxV5ocuGpl5ce5opDYaM9j7IT2/Q";

/// An app that the harness lets in, by the address of its document.
pub const APP: &str = "https://claude.ai/oauth/client";

/// Another app, on another host that the harness lets in.
pub const OTHER_APP: &str = "https://chatgpt.com/oauth/client.json";

/// Where [`APP`] has people sent back to.
pub const APP_RETURN: &str = "https://claude.ai/callback";

/// The part of the API that apps ask for.
pub const RESOURCE: &str = "https://api.example.com/mcp";

/// Another part that a token can be made for.
pub const OTHER_RESOURCE: &str = "https://api.example.com/other";

/// The address of the harness's server, for apps.
pub const ISSUER: &str = "https://api.example.com";

/// The secret that [`APP`] keeps, and the challenge made from it: the
/// example of RFC 7636, appendix B.
pub const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
const CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";

/// What [`APP`] asks with, as it should, with `state` "a state".
pub fn app_request() -> AppRequest {
    let given = |value: &str| Some(value.to_owned());
    AppRequest {
        response_type: given("code"),
        client_id: given(APP),
        redirect_uri: given(APP_RETURN),
        code_challenge: given(CHALLENGE),
        code_challenge_method: given("S256"),
        resource: given(RESOURCE),
        state: given("a state"),
        scope: None,
    }
}

/// What the app at `address` says of itself in its document: that it is
/// "Claude", and sends people back to `returns`.
pub fn document_of(address: &str, returns: &[&str]) -> AppDocumentFields {
    AppDocumentFields {
        client_id: address.to_owned(),
        client_name: Some("Claude".to_owned()),
        redirect_uris: returns.iter().map(|uri| (*uri).to_owned()).collect(),
        ..AppDocumentFields::default()
    }
}

/// The settings that let [`APP`] and [`OTHER_APP`] ask for [`RESOURCE`] and
/// [`OTHER_RESOURCE`].
pub fn app_settings() -> AppSettings {
    AppSettings {
        resources: Resources::new(vec![RESOURCE.to_owned(), OTHER_RESOURCE.to_owned()]),
        sign_in: Some(AppSignInSettings {
            issuer: ISSUER.to_owned(),
            allowed: AllowedApps::parse(&["claude.ai", "chatgpt.com"]).unwrap(),
        }),
    }
}

/// What the app exchanges `code` with, as it should.
pub fn code_input(code: &str) -> AppCodeInput {
    AppCodeInput {
        client_id: APP.to_owned(),
        code: code.to_owned(),
        code_verifier: VERIFIER.to_owned(),
        redirect_uri: None,
        resource: Some(RESOURCE.to_owned()),
    }
}

/// What the app refreshes with, as it should.
pub fn refresh_input(refresh_token: &str) -> AppRefreshInput {
    AppRefreshInput {
        client_id: APP.to_owned(),
        refresh_token: refresh_token.to_owned(),
        resource: Some(RESOURCE.to_owned()),
    }
}

/// The value of the parameter `name` in the query of `url`. None of those
/// that the tests read is percent-encoded.
pub fn parameter<'a>(url: &'a str, name: &str) -> Option<&'a str> {
    let (_, query) = url.split_once('?')?;
    query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .find_map(|(key, value)| (key == name).then_some(value))
}

/// `max` attempts in 15 minutes.
pub fn limit(max: u32) -> Option<Limit> {
    Some(Limit {
        max: NonZeroU32::new(max).expect("not zero"),
        window: TimeDelta::minutes(15),
    })
}

/// A [`PasswordHasher`] that counts the passwords it hashes or checks,
/// decoys included: the work that the limits spare.
pub struct CountingPasswords {
    inner: Argon2PasswordHasher,
    work: AtomicUsize,
}

impl CountingPasswords {
    fn new() -> Self {
        Self {
            inner: Argon2PasswordHasher::insecure_fast(),
            work: AtomicUsize::new(0),
        }
    }

    fn count(&self) {
        self.work.fetch_add(1, Ordering::SeqCst);
    }
}

#[async_trait]
impl PasswordHasher for CountingPasswords {
    async fn hash(&self, password: &Password) -> Result<PasswordHash, AppError> {
        self.count();
        self.inner.hash(password).await
    }

    async fn verify(&self, password: &str, hash: &PasswordHash) -> Result<bool, AppError> {
        self.count();
        self.inner.verify(password, hash).await
    }

    fn needs_rehash(&self, hash: &PasswordHash) -> bool {
        self.inner.needs_rehash(hash)
    }

    async fn try_hash(&self, password: &Password) -> Result<Option<PasswordHash>, AppError> {
        self.count();
        self.inner.try_hash(password).await
    }

    async fn verify_decoy(&self, password: &str) -> Result<(), AppError> {
        self.count();
        self.inner.verify_decoy(password).await
    }
}

/// A [`PasswordHasher`] that has something else happen, once, before the
/// `nth` password that it hashes or checks: what another request, or a job,
/// does from start to end while the flow under test is at that step.
pub struct InterruptedPasswords {
    inner: Arc<dyn PasswordHasher>,
    nth: usize,
    work: AtomicUsize,
    meanwhile: Mutex<Option<Pin<Box<dyn Future<Output = ()> + Send>>>>,
}

impl InterruptedPasswords {
    pub fn at(
        nth: usize,
        inner: Arc<dyn PasswordHasher>,
        meanwhile: impl Future<Output = ()> + Send + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            inner,
            nth,
            work: AtomicUsize::new(0),
            meanwhile: Mutex::new(Some(Box::pin(meanwhile))),
        })
    }

    async fn next(&self) {
        if self.work.fetch_add(1, Ordering::SeqCst) + 1 == self.nth {
            let meanwhile = self.meanwhile.lock().unwrap().take();
            meanwhile.expect("what happens once").await;
        }
    }
}

/// Fails a test whose flow never came to its `nth` password.
impl Drop for InterruptedPasswords {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            assert!(
                self.meanwhile.lock().unwrap().is_none(),
                "the flow came to {} passwords, not to number {}",
                self.work.load(Ordering::SeqCst),
                self.nth,
            );
        }
    }
}

#[async_trait]
impl PasswordHasher for InterruptedPasswords {
    async fn hash(&self, password: &Password) -> Result<PasswordHash, AppError> {
        self.next().await;
        self.inner.hash(password).await
    }

    async fn verify(&self, password: &str, hash: &PasswordHash) -> Result<bool, AppError> {
        self.next().await;
        self.inner.verify(password, hash).await
    }

    fn needs_rehash(&self, hash: &PasswordHash) -> bool {
        self.inner.needs_rehash(hash)
    }

    async fn try_hash(&self, password: &Password) -> Result<Option<PasswordHash>, AppError> {
        self.next().await;
        self.inner.try_hash(password).await
    }

    async fn verify_decoy(&self, password: &str) -> Result<(), AppError> {
        self.next().await;
        self.inner.verify_decoy(password).await
    }
}

/// Counts of attempts that cannot be reached, as Redis in an outage.
pub struct UnreachableAttempts;

#[async_trait]
impl AttemptLimiter for UnreachableAttempts {
    async fn attempt(&self, _: AttemptFlow, _: &[AttemptLimit]) -> Result<Attempt, AppError> {
        Err(uncounted())
    }

    async fn delete_ended(&self, _: u32) -> Result<u64, AppError> {
        Err(uncounted())
    }
}

fn uncounted() -> AppError {
    AppError::internal("the counts of attempts cannot be reached")
}

/// A [`RefreshTokenRepository`] that remembers the tokens it is given, so a
/// test can check what became of a session that a use case did not return.
pub struct IssuedRefreshTokens {
    inner: Arc<dyn RefreshTokenRepository>,
    issued: Mutex<Vec<TokenHash>>,
}

impl IssuedRefreshTokens {
    pub fn new(inner: Arc<dyn RefreshTokenRepository>) -> Self {
        Self {
            inner,
            issued: Mutex::default(),
        }
    }

    /// Whether at least one token was issued, and every one is revoked.
    pub async fn all_revoked(&self) -> bool {
        let issued = self.issued.lock().unwrap().clone();
        let mut revoked = !issued.is_empty();
        for hash in issued {
            let token = self.inner.find(&hash).await.unwrap();
            revoked &= token.is_some_and(|token| token.revoked_at().is_some());
        }
        revoked
    }
}

#[async_trait]
impl RefreshTokenRepository for IssuedRefreshTokens {
    async fn insert(&self, token: &RefreshToken) -> Result<(), AppError> {
        self.issued.lock().unwrap().push(*token.hash());
        self.inner.insert(token).await
    }

    async fn find(&self, hash: &TokenHash) -> Result<Option<RefreshToken>, AppError> {
        self.inner.find(hash).await
    }

    async fn mark_used(&self, hash: &TokenHash, at: Timestamp) -> Result<bool, AppError> {
        self.inner.mark_used(hash, at).await
    }

    async fn revoke_session(&self, session_id: SessionId, at: Timestamp) -> Result<bool, AppError> {
        self.inner.revoke_session(session_id, at).await
    }

    async fn revoke_others(
        &self,
        user_id: Uuid,
        keep: SessionId,
        at: Timestamp,
        issued_since: Timestamp,
    ) -> Result<Option<OtherSessions>, AppError> {
        self.inner
            .revoke_others(user_id, keep, at, issued_since)
            .await
    }

    async fn delete_all(&self, user_id: Uuid) -> Result<(), AppError> {
        self.inner.delete_all(user_id).await
    }

    async fn delete_expired(&self, before: Timestamp, limit: u32) -> Result<u64, AppError> {
        self.inner.delete_expired(before, limit).await
    }
}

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

    /// Deletes a user, as an admin would in the users module.
    pub fn remove(&self, id: Uuid) {
        self.0.lock().unwrap().retain(|account| account.id != id);
    }

    /// Gives a user another address, as an operator would there.
    fn correct(&self, id: Uuid, email: &str) {
        let mut accounts = self.0.lock().unwrap();
        let account = accounts.iter_mut().find(|account| account.id == id);
        account.expect("a user has the id").email = email.to_owned();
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

    async fn is_there(&self, id: Uuid) -> Result<bool, AppError> {
        Ok(self.all().iter().any(|account| account.id == id))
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

/// Stands in for the access module: keeps the ids of the service accounts
/// whose grants it was told to forget, with the record of each.
#[derive(Default)]
pub struct Grants(Mutex<Vec<(Uuid, Change)>>);

impl Grants {
    pub fn forgotten(&self) -> Vec<Uuid> {
        self.0.lock().unwrap().iter().map(|(id, _)| *id).collect()
    }

    /// The records it was given, in order.
    pub fn changes(&self) -> Vec<Change> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .map(|(_, change)| change.clone())
            .collect()
    }
}

#[async_trait]
impl PrincipalGrants for Grants {
    async fn forget(&self, id: Uuid, change: &Change) -> Result<(), AppError> {
        self.0.lock().unwrap().push((id, change.clone()));
        Ok(())
    }
}

/// A list of revoked tokens that cannot be reached, as Redis in an outage.
pub struct UnreachableRevokedTokens;

fn unreachable() -> AppError {
    AppError::internal("the list of revoked tokens cannot be reached")
}

#[async_trait]
impl RevokedTokens for UnreachableRevokedTokens {
    async fn begin(&self) -> Result<(), AppError> {
        Err(unreachable())
    }

    async fn revoke_sessions(&self, _: &[SessionId], _: TimeDelta) -> Result<(), AppError> {
        Err(unreachable())
    }

    async fn revoke_principal(&self, _: Uuid, _: TimeDelta) -> Result<(), AppError> {
        Err(unreachable())
    }

    async fn is_revoked(
        &self,
        _: Uuid,
        _: Option<SessionId>,
        _: Timestamp,
    ) -> Result<bool, AppError> {
        Err(unreachable())
    }

    async fn delete_expired(&self, _: u32) -> Result<u64, AppError> {
        Err(unreachable())
    }
}

/// A list of revoked tokens that has yet to begin, as Redis's after its
/// server restarted: it begins when it is first asked, in the second that
/// `clock` says, and refuses every token issued by then. Nobody is on it.
pub struct RestartedRevocations {
    clock: Arc<MovingClock>,
    began: Mutex<Option<i64>>,
}

impl RestartedRevocations {
    pub fn new(clock: Arc<MovingClock>) -> Self {
        Self {
            clock,
            began: Mutex::default(),
        }
    }

    fn began(&self) -> i64 {
        let now = self.clock.now().timestamp();
        *self.began.lock().unwrap().get_or_insert(now)
    }
}

#[async_trait]
impl RevokedTokens for RestartedRevocations {
    /// The second it began in is over once this returns: the clock moves on
    /// as the adapters wait.
    async fn begin(&self) -> Result<(), AppError> {
        if self.clock.now().timestamp() <= self.began() {
            self.clock.advance(TimeDelta::seconds(1));
        }
        Ok(())
    }

    async fn revoke_sessions(&self, _: &[SessionId], _: TimeDelta) -> Result<(), AppError> {
        Ok(())
    }

    async fn revoke_principal(&self, _: Uuid, _: TimeDelta) -> Result<(), AppError> {
        Ok(())
    }

    async fn is_revoked(
        &self,
        _: Uuid,
        _: Option<SessionId>,
        issued_at: Timestamp,
    ) -> Result<bool, AppError> {
        Ok(issued_at.timestamp() <= self.began())
    }

    async fn delete_expired(&self, _: u32) -> Result<u64, AppError> {
        Ok(0)
    }
}

/// What a flow logs when the list of revoked tokens cannot list what it
/// revoked, and a job will.
pub const UNLISTED: &str =
    "a revocation could not be listed; its access tokens work until a job lists it";

/// A list of revoked tokens that refuses to write, as a Redis server whose
/// ACL stopped allowing the list's script under running instances, and
/// still answers reads from `inner`.
pub struct RefusingWrites(pub Arc<dyn RevokedTokens>);

fn refused() -> AppError {
    AppError::internal("NOPERM this user has no permissions to run the 'eval' command")
}

#[async_trait]
impl RevokedTokens for RefusingWrites {
    async fn begin(&self) -> Result<(), AppError> {
        self.0.begin().await
    }

    async fn revoke_sessions(&self, _: &[SessionId], _: TimeDelta) -> Result<(), AppError> {
        Err(refused())
    }

    async fn revoke_principal(&self, _: Uuid, _: TimeDelta) -> Result<(), AppError> {
        Err(refused())
    }

    async fn is_revoked(
        &self,
        principal: Uuid,
        session: Option<SessionId>,
        issued_at: Timestamp,
    ) -> Result<bool, AppError> {
        self.0.is_revoked(principal, session, issued_at).await
    }

    async fn delete_expired(&self, limit: u32) -> Result<u64, AppError> {
        self.0.delete_expired(limit).await
    }
}

/// An event that [`TracedWarnings`] caught: a `WARN` or an `ERROR`, or
/// an `INFO` too, from [`TracedWarnings::down_to`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Logged {
    pub level: tracing::Level,
    pub message: String,
    /// Each other field, by name: a string as it is, any other value as
    /// its `Debug` or `Display` writes it.
    pub fields: BTreeMap<String, String>,
}

impl Logged {
    /// Everything it says, fields included, for a test that checks what
    /// it leaves out.
    pub fn text(&self) -> String {
        format!("{} {:?}", self.message, self.fields)
    }
}

/// Catches the `WARN` and `ERROR` events that this crate logs on this
/// thread while it is held, or those from the level given to `down_to`. A
/// `#[tokio::test]` runs on one thread, so it catches what the use cases it
/// awaits log, and nothing from the tests beside it. It is the thread's own
/// subscriber, which takes the thread's events from `kernel::testing`'s
/// global one while it is held.
pub struct TracedWarnings {
    caught: Arc<Mutex<Vec<Logged>>>,
    _default: tracing::subscriber::DefaultGuard,
}

impl TracedWarnings {
    #[must_use]
    pub fn start() -> Self {
        Self::down_to(tracing::Level::WARN)
    }

    /// Catches the events of `level` and above: from `INFO`, the `INFO`
    /// events too.
    #[must_use]
    pub fn down_to(level: tracing::Level) -> Self {
        // `kernel::testing`'s global subscriber first, unless a test set it
        // already: while tracing-core knows of one subscriber only, it asks
        // a call site that a thread reaches first only that thread's
        // default, and keeps the answer. A test on another thread that
        // logs this crate's warning first would then turn it off for good,
        // for this one too.
        drop(kernel::testing::TracedErrors::start());
        let caught = Arc::new(Mutex::default());
        let default = tracing::subscriber::set_default(Warnings {
            caught: caught.clone(),
            level,
        });
        Self {
            caught,
            _default: default,
        }
    }

    /// Each event caught so far, oldest first.
    pub fn events(&self) -> Vec<Logged> {
        self.caught.lock().unwrap().clone()
    }

    /// The events caught so far that say `message`.
    pub fn saying(&self, message: &str) -> Vec<Logged> {
        self.events()
            .into_iter()
            .filter(|event| event.message == message)
            .collect()
    }
}

struct Warnings {
    caught: Arc<Mutex<Vec<Logged>>>,
    /// The lowest level caught.
    level: tracing::Level,
}

impl tracing::Subscriber for Warnings {
    fn register_callsite(
        &self,
        metadata: &'static tracing::Metadata<'static>,
    ) -> tracing::subscriber::Interest {
        if self.enabled(metadata) {
            tracing::subscriber::Interest::always()
        } else {
            tracing::subscriber::Interest::never()
        }
    }

    fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
        metadata.is_event()
            && *metadata.level() <= self.level
            && metadata.target().starts_with("identity_application")
    }

    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }

    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}

    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}

    fn event(&self, event: &tracing::Event<'_>) {
        let mut fields = Fields::default();
        event.record(&mut fields);
        self.caught.lock().unwrap().push(Logged {
            level: *event.metadata().level(),
            message: fields.message,
            fields: fields.others,
        });
    }

    fn enter(&self, _: &tracing::span::Id) {}

    fn exit(&self, _: &tracing::span::Id) {}
}

#[derive(Default)]
struct Fields {
    message: String,
    others: BTreeMap<String, String>,
}

impl tracing::field::Visit for Fields {
    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
        self.others
            .insert(field.name().to_owned(), value.to_owned());
    }

    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn fmt::Debug) {
        let value = format!("{value:?}");
        if field.name() == "message" {
            self.message = value;
        } else {
            self.others.insert(field.name().to_owned(), value);
        }
    }
}

/// A list of revoked tokens that notes how long it is asked to keep each
/// principal and session on it, and passes every call on to `inner`.
pub struct NotedRevocations {
    inner: Arc<dyn RevokedTokens>,
    principals: Mutex<Vec<(Uuid, TimeDelta)>>,
    sessions: Mutex<Vec<(Vec<SessionId>, TimeDelta)>>,
}

impl NotedRevocations {
    pub fn new(inner: Arc<dyn RevokedTokens>) -> Self {
        Self {
            inner,
            principals: Mutex::default(),
            sessions: Mutex::default(),
        }
    }

    /// Each principal it was asked to keep on the list, with for how long,
    /// in order.
    pub fn principals(&self) -> Vec<(Uuid, TimeDelta)> {
        self.principals.lock().unwrap().clone()
    }

    /// The sessions of each call that asked it to keep sessions on the
    /// list, with for how long, in order.
    pub fn sessions(&self) -> Vec<(Vec<SessionId>, TimeDelta)> {
        self.sessions.lock().unwrap().clone()
    }
}

#[async_trait]
impl RevokedTokens for NotedRevocations {
    async fn begin(&self) -> Result<(), AppError> {
        self.inner.begin().await
    }

    async fn revoke_sessions(
        &self,
        sessions: &[SessionId],
        ttl: TimeDelta,
    ) -> Result<(), AppError> {
        self.sessions.lock().unwrap().push((sessions.to_vec(), ttl));
        self.inner.revoke_sessions(sessions, ttl).await
    }

    async fn revoke_principal(&self, principal: Uuid, ttl: TimeDelta) -> Result<(), AppError> {
        self.principals.lock().unwrap().push((principal, ttl));
        self.inner.revoke_principal(principal, ttl).await
    }

    async fn is_revoked(
        &self,
        principal: Uuid,
        session: Option<SessionId>,
        issued_at: Timestamp,
    ) -> Result<bool, AppError> {
        self.inner.is_revoked(principal, session, issued_at).await
    }

    async fn delete_expired(&self, limit: u32) -> Result<u64, AppError> {
        self.inner.delete_expired(limit).await
    }
}

/// The service accounts of a store whose rows somebody changed in the
/// database: they are there, and none checks out or counts (ADR 0182).
struct ChangedServiceAccounts(Arc<dyn ServiceAccountRepository>);

#[async_trait]
impl ServiceAccountRepository for ChangedServiceAccounts {
    async fn insert(&self, account: &ServiceAccount, change: &Change) -> Result<(), AppError> {
        self.0.insert(account, change).await
    }

    async fn find(&self, _: Uuid) -> Result<Option<ServiceAccount>, AppError> {
        Ok(None)
    }

    async fn among(&self, _: &[Uuid]) -> Result<Vec<Uuid>, AppError> {
        Ok(Vec::new())
    }

    async fn ever_among(&self, ids: &[Uuid]) -> Result<Vec<Uuid>, AppError> {
        self.0.ever_among(ids).await
    }

    async fn list(&self, _: PageRequest) -> Result<Page<ServiceAccount>, AppError> {
        Ok(Page::empty())
    }

    async fn is_there(&self, id: Uuid) -> Result<bool, AppError> {
        self.0.is_there(id).await
    }

    async fn checks_out(&self, _: Uuid) -> Result<bool, AppError> {
        Ok(false)
    }

    async fn delete(&self, id: Uuid, change: &Change) -> Result<bool, AppError> {
        self.0.delete(id, change).await
    }
}

/// A clock that a test moves on, as the time that a request takes passes.
pub struct MovingClock(Mutex<Timestamp>);

impl MovingClock {
    pub fn at(now: Timestamp) -> Self {
        Self(Mutex::new(now))
    }

    pub fn advance(&self, by: TimeDelta) {
        let mut now = self.0.lock().unwrap();
        *now += by;
    }
}

impl Clock for MovingClock {
    fn now(&self) -> Timestamp {
        *self.0.lock().unwrap()
    }
}

/// Deletes a user while a flow that has found, or made, their account
/// goes on. As `DeleteUser` does, on an instance whose requests may run for
/// `request_timeout`, it lists them, through [`TokenRevocationService`],
/// at the harness's time, then removes their account. Then the flow's own
/// clock, which starts at the harness's time too, moves on by `then`: the
/// time the flow takes to issue its token, on an instance whose requests
/// may run that long.
pub struct DeletedWhileUnderWay {
    users: Arc<Accounts>,
    revocation: TokenRevocationService,
    noted: Arc<NotedRevocations>,
    /// The clock of the flow under way.
    pub clock: Arc<MovingClock>,
    then: TimeDelta,
}

impl DeletedWhileUnderWay {
    pub fn new(harness: &Harness, request_timeout: Duration, then: TimeDelta) -> Self {
        let noted = Arc::new(NotedRevocations::new(harness.ports().revoked_tokens));
        Self {
            users: harness.users.clone(),
            revocation: TokenRevocationService::new(noted.clone(), request_timeout),
            noted,
            clock: Arc::new(MovingClock::at(harness.now())),
            then,
        }
    }

    pub async fn delete(&self, id: Uuid) -> Result<(), AppError> {
        self.revocation.revoke_user(id).await?;
        self.users.remove(id);
        self.clock.advance(self.then);
        Ok(())
    }

    /// Until when the user it deleted, the only one, stays listed, on the
    /// harness's clock.
    pub fn listed_until(&self, harness: &Harness) -> Timestamp {
        let noted = self.noted.principals();
        let [(_, kept_for)] = noted[..] else {
            panic!("one revocation: {noted:?}");
        };
        harness.now() + kept_for
    }
}

/// Accounts whose user is deleted as soon as a flow has found them by their
/// id for the `nth` time, and that then takes long.
pub struct FoundThenDeleted {
    accounts: Arc<dyn UserAccounts>,
    deletion: Arc<DeletedWhileUnderWay>,
    nth: usize,
    found: AtomicUsize,
}

impl FoundThenDeleted {
    pub fn at(
        nth: usize,
        accounts: Arc<dyn UserAccounts>,
        deletion: Arc<DeletedWhileUnderWay>,
    ) -> Self {
        Self {
            accounts,
            deletion,
            nth,
            found: AtomicUsize::new(0),
        }
    }
}

#[async_trait]
impl UserAccounts for FoundThenDeleted {
    async fn find(&self, id: Uuid) -> Result<Option<Account>, AppError> {
        let found = self.accounts.find(id).await?;
        if self.found.fetch_add(1, Ordering::SeqCst) + 1 == self.nth {
            self.deletion.delete(id).await?;
        }
        Ok(found)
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

/// Accounts whose user gets the address `to` as soon as a flow has first
/// found them by their id, while the flow goes on
/// ([`Harness::correction_of`]).
pub struct FoundThenCorrected {
    users: Arc<Accounts>,
    sessions_and_links: SessionsAndLinksService,
    to: Mutex<Option<&'static str>>,
}

impl FoundThenCorrected {
    pub fn new(harness: &Harness, to: &'static str) -> Self {
        Self {
            users: harness.users.clone(),
            sessions_and_links: harness.sessions_and_links(),
            to: Mutex::new(Some(to)),
        }
    }
}

#[async_trait]
impl UserAccounts for FoundThenCorrected {
    async fn find(&self, id: Uuid) -> Result<Option<Account>, AppError> {
        let found = self.users.find(id).await?;
        let corrected = self.to.lock().unwrap().take();
        if let Some(to) = corrected {
            correct(&self.users, &self.sessions_and_links, id, to).await;
        }
        Ok(found)
    }

    async fn is_there(&self, id: Uuid) -> Result<bool, AppError> {
        self.users.is_there(id).await
    }

    async fn find_by_email(&self, email: &str) -> Result<Option<Account>, AppError> {
        self.users.find_by_email(email).await
    }

    async fn register(&self, email: &str, name: &str) -> Result<Account, AppError> {
        self.users.register(email, name).await
    }

    async fn register_with_id(
        &self,
        id: Uuid,
        email: &str,
        name: &str,
    ) -> Result<Account, AppError> {
        self.users.register_with_id(id, email, name).await
    }
}

/// What an operator's correction of an address does, from start to end: it
/// saves the new one, and then ends the sessions and the links that are there
/// (ADR 0186).
async fn correct(users: &Accounts, ending: &SessionsAndLinksService, id: Uuid, to: &str) {
    users.correct(id, to);
    ending.end_all(id).await.unwrap();
}

/// Accounts that answer with this one, whichever is asked for, as a database
/// does that somebody made find what they chose (ADR 0182).
pub struct AnswersWith(pub Account);

#[async_trait]
impl UserAccounts for AnswersWith {
    async fn find(&self, _: Uuid) -> Result<Option<Account>, AppError> {
        Ok(Some(self.0.clone()))
    }

    async fn is_there(&self, id: Uuid) -> Result<bool, AppError> {
        Ok(self.0.id == id)
    }

    async fn find_by_email(&self, _: &str) -> Result<Option<Account>, AppError> {
        Ok(Some(self.0.clone()))
    }

    async fn register(&self, _: &str, _: &str) -> Result<Account, AppError> {
        unreachable!("nobody signs up")
    }

    async fn register_with_id(&self, _: Uuid, _: &str, _: &str) -> Result<Account, AppError> {
        Ok(self.0.clone())
    }
}

/// Links and accounts that fail a test which asks for one.
pub struct NeverAsked;

#[async_trait]
impl ExternalIdentityRepository for NeverAsked {
    async fn find(&self, _: &ExternalIdentity) -> Result<Option<Uuid>, AppError> {
        unreachable!("no link is looked for")
    }

    async fn link(&self, _: &ExternalIdentity, _: Uuid, _: Timestamp) -> Result<Uuid, AppError> {
        unreachable!("nothing is linked")
    }

    async fn unlink_all(&self, _: Uuid) -> Result<(), AppError> {
        unreachable!("nothing is unlinked")
    }
}

#[async_trait]
impl UserAccounts for NeverAsked {
    async fn find(&self, _: Uuid) -> Result<Option<Account>, AppError> {
        unreachable!("no account is looked for")
    }

    async fn is_there(&self, _: Uuid) -> Result<bool, AppError> {
        unreachable!("no account is looked for")
    }

    async fn find_by_email(&self, _: &str) -> Result<Option<Account>, AppError> {
        unreachable!("no account is looked for")
    }

    async fn register(&self, _: &str, _: &str) -> Result<Account, AppError> {
        unreachable!("no account is made")
    }

    async fn register_with_id(&self, _: Uuid, _: &str, _: &str) -> Result<Account, AppError> {
        unreachable!("no account is made")
    }
}

/// The use cases on in-memory adapters and a fixed clock, with this server
/// keeping the accounts. The authorizer allows everything, and records what
/// it was asked. Apps may be connected: the feature is on for everyone,
/// until [`Harness::with_features`] says something else.
pub struct Harness {
    pub use_cases: IdentityUseCases,
    /// The account flows of `use_cases`.
    pub accounts: AccountUseCases,
    /// The service-account use cases of `use_cases`.
    pub service_accounts: ServiceAccountUseCases,
    pub users: Arc<Accounts>,
    pub mailer: Arc<Mailer>,
    pub authorizer: Arc<FakeAuthorizer>,
    /// The service accounts and their secrets.
    pub store: InMemoryServiceAccountStore,
    pub grants: Arc<Grants>,
    /// What apps say of themselves: [`APP`] and [`OTHER_APP`] do.
    pub documents: InMemoryAppDocuments,
    /// The jobs that the use cases queued.
    pub jobs: Arc<FakeJobs>,
    /// How many of the password resets' jobs have run.
    resets_run: AtomicUsize,
    passwords: Arc<CountingPasswords>,
    /// No limit at all, so that a test may try a flow as often as it
    /// likes: [`Harness::accounts_limited`] and
    /// [`Harness::service_accounts_limited`] set some.
    limits: AttemptLimits,
    ports: IdentityPorts,
    now: Timestamp,
}

impl Harness {
    pub fn new() -> Self {
        let now = SystemClock.now();
        let users = Arc::new(Accounts::default());
        let mailer = Arc::new(Mailer::default());
        let authorizer = Arc::new(FakeAuthorizer::allow_all());
        let store = InMemoryServiceAccountStore::default();
        let grants = Arc::new(Grants::default());
        let jobs = Arc::new(FakeJobs::new());
        let passwords = Arc::new(CountingPasswords::new());
        let credentials = InMemoryCredentialRepository::default();
        let refresh = InMemoryRefreshTokenRepository::default();
        let documents = InMemoryAppDocuments::default();
        for (address, returns) in [
            (APP, APP_RETURN),
            (OTHER_APP, "https://chatgpt.com/callback"),
        ] {
            documents.publish(address, document_of(address, &[returns]));
        }
        let ports = IdentityPorts {
            credentials: Arc::new(credentials.clone()),
            refresh_tokens: Arc::new(refresh.clone()),
            one_time_tokens: Arc::new(InMemoryOneTimeTokenRepository::new(
                credentials,
                refresh.clone(),
            )),
            passwords: passwords.clone(),
            access_tokens: Arc::new(
                JwtAccessTokens::new(b"a test secret, at least 32 bytes long", "test").unwrap(),
            ),
            accounts: users.clone(),
            mailer: mailer.clone(),
            authorizer: authorizer.clone(),
            features: Arc::new(FakeFeatures::on(&[CONNECTED_APPS])),
            service_accounts: Arc::new(store.clone()),
            client_secrets: Arc::new(store.clone()),
            changes: Arc::new(store.clone()),
            grants: grants.clone(),
            connected_apps: Arc::new(InMemoryConnectedAppRepository::new(
                refresh.clone(),
                store.clone(),
            )),
            app_documents: Arc::new(documents.clone()),
            revoked_tokens: Arc::new(InMemoryRevokedTokens::default()),
            jobs: jobs.clone(),
            attempts: Arc::new(InMemoryAttemptLimiter::default()),
            clock: Arc::new(FixedClock(now)),
            service: KnownWords::default().with(["bento"]),
        };
        let limits = AttemptLimits::unlimited(AttemptKeys::derived_from(b"a test secret"));
        let sessions = SessionSettings::default();
        Self {
            use_cases: IdentityUseCases::new(
                &ports,
                sessions,
                &limits,
                &app_settings(),
                REQUEST_TIMEOUT,
            ),
            accounts: AccountUseCases::new(&ports, sessions, &limits),
            service_accounts: ServiceAccountUseCases::new(
                &ports,
                sessions,
                &limits,
                &app_settings(),
                REQUEST_TIMEOUT,
            ),
            users,
            mailer,
            authorizer,
            store,
            grants,
            documents,
            jobs,
            resets_run: AtomicUsize::new(0),
            passwords,
            limits,
            ports,
            now,
        }
    }

    /// The use cases on `ports`, held to `limits`, with the harness's other
    /// settings.
    fn use_cases_on(&self, ports: &IdentityPorts, limits: &AttemptLimits) -> IdentityUseCases {
        IdentityUseCases::new(
            ports,
            SessionSettings::default(),
            limits,
            &app_settings(),
            REQUEST_TIMEOUT,
        )
    }

    fn service_accounts_on(
        &self,
        ports: &IdentityPorts,
        limits: &AttemptLimits,
    ) -> ServiceAccountUseCases {
        ServiceAccountUseCases::new(
            ports,
            SessionSettings::default(),
            limits,
            &app_settings(),
            REQUEST_TIMEOUT,
        )
    }

    /// The harness's ports, with `accounts` in the place of its users.
    pub fn ports_on(&self, accounts: Arc<dyn UserAccounts>) -> IdentityPorts {
        IdentityPorts {
            accounts,
            ..self.ports.clone()
        }
    }

    /// The same use cases and stores, finding their users in `accounts`.
    pub fn on(&self, accounts: Arc<dyn UserAccounts>) -> IdentityUseCases {
        self.use_cases_on(&self.ports_on(accounts), &self.limits)
    }

    /// The same use cases and stores, asking `authorizer`.
    pub fn asking(&self, authorizer: Arc<FakeAuthorizer>) -> IdentityUseCases {
        let ports = IdentityPorts {
            authorizer,
            ..self.ports.clone()
        };
        self.use_cases_on(&ports, &self.limits)
    }

    /// The same use cases and stores, with only `features` on.
    pub fn with_features(&self, features: FakeFeatures) -> IdentityUseCases {
        let ports = IdentityPorts {
            features: Arc::new(features),
            ..self.ports.clone()
        };
        self.use_cases_on(&ports, &self.limits)
    }

    /// The same use cases and stores, on a server that lets in the apps of
    /// `apps`.
    pub fn letting_in(&self, apps: &AppSettings) -> IdentityUseCases {
        IdentityUseCases::new(
            &self.ports,
            SessionSettings::default(),
            &self.limits,
            apps,
            REQUEST_TIMEOUT,
        )
    }

    /// The same use cases and stores, held to `limits`, and counted by the
    /// harness's limiter.
    pub fn limited(&self, limits: &AttemptLimits) -> IdentityUseCases {
        self.use_cases_on(&self.ports, limits)
    }

    /// Signing in to an app.
    pub fn app_sign_in(&self) -> &AppSignInUseCases {
        self.use_cases.app_sign_in().unwrap()
    }

    /// Lets [`APP`] into the account with this email, whose password is
    /// [`PASSWORD`], and returns its code.
    pub async fn connect(&self, email: &str) -> String {
        let input = ConnectAppInput {
            request: app_request(),
            email: email.to_owned(),
            password: PASSWORD.to_owned(),
        };
        let connect = &self.app_sign_in().connect_app;
        let back = connect.execute(&Actor::anonymous(), &input).await.unwrap();
        parameter(&back.url, "code").expect("a code").to_owned()
    }

    /// As [`connect`](Self::connect), and has [`APP`] exchange its code.
    pub async fn connected(&self, email: &str) -> AppTokens {
        let code = self.connect(email).await;
        let exchange = &self.app_sign_in().exchange_app_code;
        exchange.execute(&code_input(&code)).await.unwrap()
    }

    /// Whether the access token opens [`RESOURCE`], as an app's must.
    pub async fn opens(&self, access_token: &str) -> bool {
        self.use_cases
            .authenticate
            .for_resource(access_token, RESOURCE)
            .await
            .is_ok()
    }

    /// The code of the refusal that [`APP`] gets for `refresh_token`.
    pub async fn refusal_of(&self, refresh_token: &str) -> String {
        let refresh = &self.app_sign_in().refresh_app_session;
        let refused = refresh.execute(&refresh_input(refresh_token)).await;
        refused.expect_err("no new token").code().to_owned()
    }

    /// The apps connected to the user's account that may still get tokens,
    /// the latest first.
    pub async fn apps_of(&self, user_id: Uuid) -> Vec<ConnectedAppView> {
        let list = &self.use_cases.connected_apps().unwrap().list_connected_apps;
        let page = list
            .execute(
                &Actor::user(user_id),
                None,
                PageRequest::first(100).unwrap(),
            )
            .await
            .unwrap();
        page.into_items()
    }

    /// The records of changes, the newest first.
    pub async fn changes(&self) -> Vec<Change> {
        let list = &self.service_accounts.list_changes;
        let (all, page) = (ChangeFilter::default(), PageRequest::first(100).unwrap());
        let changes = list.execute(&self.admin(), &all, page).await.unwrap();
        changes.into_items()
    }

    /// The harness's limits, none at all, with its keys: set the ones a
    /// test needs.
    pub fn limits(&self) -> AttemptLimits {
        self.limits.clone()
    }

    /// The same account flows and stores, held to `limits`, and counted by
    /// the harness's limiter.
    pub fn accounts_limited(&self, limits: &AttemptLimits) -> AccountUseCases {
        AccountUseCases::new(&self.ports, SessionSettings::default(), limits)
    }

    /// The same service-account use cases and stores, held to `limits`.
    pub fn service_accounts_limited(&self, limits: &AttemptLimits) -> ServiceAccountUseCases {
        self.service_accounts_on(&self.ports, limits)
    }

    /// The same use cases and stores, once somebody has changed the row of
    /// each service account in the database.
    pub fn with_changed_service_accounts(&self) -> ServiceAccountUseCases {
        let accounts = self.ports.service_accounts.clone();
        let ports = IdentityPorts {
            service_accounts: Arc::new(ChangedServiceAccounts(accounts)),
            ..self.ports.clone()
        };
        self.service_accounts_on(&ports, &self.limits)
    }

    /// The same use cases and stores, with a limit of one attempt on each
    /// flow, from each address and at each account, and counts that cannot
    /// be reached.
    pub fn with_attempts_unreachable(&self) -> IdentityUseCases {
        let ports = IdentityPorts {
            attempts: Arc::new(UnreachableAttempts),
            ..self.ports.clone()
        };
        let one = crate::FlowLimits {
            per_address: limit(1),
            per_account: limit(1),
        };
        let limits = AttemptLimits {
            sign_in: one,
            sign_up: one,
            password_reset: one,
            reset_link: one,
            email_verification: one,
            password_change: one,
            client_credentials: one,
            connect_app: one,
            ..self.limits()
        };
        self.use_cases_on(&ports, &limits)
    }

    /// How many passwords the use cases have hashed or checked so far,
    /// decoys included.
    pub fn password_work(&self) -> usize {
        self.passwords.work.load(Ordering::SeqCst)
    }

    /// The hash that is stored of the user's password, if any is.
    pub async fn password_hash(&self, user_id: Uuid) -> Option<PasswordHash> {
        let credential = self.ports.credentials.find(user_id).await.unwrap();
        credential.map(|credential| credential.password_hash().clone())
    }

    /// Stores `hash` in place of the one of the user's password, as if it
    /// had been there since they signed up.
    pub async fn put_password_hash(&self, user_id: Uuid, hash: &str) {
        let credentials = &self.ports.credentials;
        credentials.delete(user_id).await.unwrap();
        let credential = Credential::new(user_id, PasswordHash::from_phc(hash), self.now);
        assert!(credentials.insert(&credential).await.unwrap());
    }

    /// The harness's clock.
    pub fn now(&self) -> Timestamp {
        self.now
    }

    /// A user, whom the authorizer lets do anything.
    pub fn admin(&self) -> Actor {
        Actor::user(Uuid::now_v7())
    }

    /// The same service-account use cases and stores, with an authorizer
    /// that allows nothing.
    pub fn denying(&self) -> ServiceAccountUseCases {
        let ports = IdentityPorts {
            authorizer: Arc::new(FakeAuthorizer::deny_all()),
            ..self.ports.clone()
        };
        self.service_accounts_on(&ports, &self.limits)
    }

    /// The same service-account use cases and stores, `later` than the
    /// harness's clock.
    pub fn service_accounts_at(&self, later: TimeDelta) -> ServiceAccountUseCases {
        self.service_accounts_on(&self.ports_at(later), &self.limits)
    }

    /// Creates a service account, and returns its id.
    pub async fn service_account(&self, name: &str) -> Uuid {
        self.service_accounts
            .create_service_account
            .execute(&self.admin(), name, "")
            .await
            .unwrap()
            .id
    }

    /// Creates a client secret for the service account, working for 90 days.
    pub async fn secret(&self, service_account_id: Uuid) -> NewClientSecret {
        self.service_accounts
            .create_client_secret
            .execute(&self.admin(), service_account_id, None)
            .await
            .unwrap()
    }

    /// Creates a client secret for the service account, working for `days`.
    pub async fn secret_for_days(&self, service_account_id: Uuid, days: u32) -> NewClientSecret {
        self.service_accounts
            .create_client_secret
            .execute(&self.admin(), service_account_id, Some(days))
            .await
            .unwrap()
    }

    /// The same use cases and stores, with `revoked` as their list of
    /// revoked tokens.
    pub fn with_revoked_tokens(&self, revoked: Arc<dyn RevokedTokens>) -> IdentityUseCases {
        let ports = IdentityPorts {
            revoked_tokens: revoked,
            ..self.ports.clone()
        };
        self.use_cases_on(&ports, &self.limits)
    }

    /// The same use cases and stores, with a list of revoked tokens that
    /// cannot be reached.
    pub fn with_revocations_unreachable(&self) -> IdentityUseCases {
        self.with_revoked_tokens(Arc::new(UnreachableRevokedTokens))
    }

    /// The same use cases and stores, with a list of revoked tokens that
    /// refuses to write, as a Redis server whose ACL stopped allowing the
    /// list's script, and still reads.
    pub fn with_revocations_refused(&self) -> IdentityUseCases {
        self.with_revoked_tokens(self.refusing_writes())
    }

    /// What ends the sessions and the links of a user who has another
    /// address, on the same stores.
    pub fn sessions_and_links(&self) -> SessionsAndLinksService {
        self.sessions_and_links_on(self.ports.revoked_tokens.clone())
    }

    /// An operator's correction of the user's address to `to`, still to run.
    pub fn correction_of(
        &self,
        id: Uuid,
        to: &'static str,
    ) -> impl Future<Output = ()> + Send + use<> {
        let (users, ending) = (self.users.clone(), self.sessions_and_links());
        async move { correct(&users, &ending, id, to).await }
    }

    /// The same, with `revoked` as its list of revoked tokens.
    pub fn sessions_and_links_on(
        &self,
        revoked: Arc<dyn RevokedTokens>,
    ) -> SessionsAndLinksService {
        SessionsAndLinksService::new(
            self.ports.one_time_tokens.clone(),
            revoked,
            self.ports.jobs.clone(),
            self.ports.clock.clone(),
        )
    }

    /// A list of revoked tokens that refuses to write, as
    /// [`with_revocations_refused`](Self::with_revocations_refused)'s does,
    /// and notes each write it is asked for, so that a test can count the
    /// tries: give it to [`with_revoked_tokens`](Self::with_revoked_tokens).
    pub fn refusing_writes(&self) -> Arc<NotedRevocations> {
        Arc::new(NotedRevocations::new(Arc::new(RefusingWrites(
            self.ports.revoked_tokens.clone(),
        ))))
    }

    /// A first try, at the harness's time, of each job of `kind` queued so
    /// far, oldest first.
    pub fn queued(&self, kind: JobKind) -> Vec<Job> {
        self.jobs
            .enqueued()
            .iter()
            .filter(|job| job.kind() == kind)
            .map(|job| Job::new(Uuid::now_v7(), kind, job.payload(), 1, self.now))
            .collect()
    }

    /// Asks for a link to reset the password of `email`, as anyone may, and
    /// runs the job that sends it, as a worker does at once.
    pub async fn ask_for_a_reset(&self, email: &str) {
        self.accounts
            .request_password_reset
            .execute(&Actor::anonymous(), email)
            .await
            .unwrap();
        self.run_resets().await;
    }

    /// Runs each `identity:SendPasswordReset` job queued since this ran
    /// last, once.
    pub async fn run_resets(&self) {
        let handler = SendPasswordReset::new(&self.ports);
        let queued = self.queued(SEND_PASSWORD_RESET);
        let run = self.resets_run.swap(queued.len(), Ordering::SeqCst);
        for job in &queued[run..] {
            handler.handle(job).await.unwrap();
        }
    }

    /// What each `identity:ListRevokedTokens` job queued so far carries,
    /// oldest first.
    pub fn revocations_to_list(&self) -> Vec<RevocationToList> {
        self.queued(LIST_REVOKED_TOKENS)
            .iter()
            .map(|job| job.payload().unwrap())
            .collect()
    }

    /// Runs each `identity:ListRevokedTokens` job queued so far, once, at
    /// the harness's time, on its list of revoked tokens, as a worker does
    /// once the list answers.
    pub async fn run_listing_jobs(&self) {
        let handler =
            ListRevokedTokens::new(self.ports.revoked_tokens.clone(), self.ports.clock.clone());
        for job in self.queued(LIST_REVOKED_TOKENS) {
            handler.handle(&job).await.unwrap();
        }
    }

    /// The session of a token that the use cases signed.
    pub fn session_of(&self, access_token: &str) -> Uuid {
        self.ports
            .access_tokens
            .read(access_token)
            .expect("a token the use cases signed")
            .session
            .expect("a session's token")
            .as_uuid()
    }

    /// The session, as the one whose access token comes with a request.
    pub fn in_session(&self, session: &Session) -> Option<SessionId> {
        let id = self.session_of(&session.access_token);
        Some(SessionId::from_uuid(id))
    }

    /// The same use cases and stores, with a list of revoked tokens whose
    /// server has just restarted: it has yet to begin.
    pub fn with_revocations_restarted(&self) -> IdentityUseCases {
        let clock = Arc::new(MovingClock::at(self.now));
        let ports = IdentityPorts {
            revoked_tokens: Arc::new(RestartedRevocations::new(clock.clone())),
            clock,
            ..self.ports.clone()
        };
        self.use_cases_on(&ports, &self.limits)
    }

    /// An access token with these claims, signed as the use cases sign.
    pub fn sign(&self, claims: &AccessClaims) -> String {
        self.ports.access_tokens.sign(claims).unwrap()
    }

    /// Whether the access token gets an actor.
    pub async fn works(&self, access_token: &str) -> bool {
        self.use_cases
            .authenticate
            .execute(access_token)
            .await
            .is_ok()
    }

    /// The ports the use cases run on.
    pub fn ports(&self) -> IdentityPorts {
        self.ports.clone()
    }

    /// The same use cases and stores, `later` than the harness's clock.
    pub fn at(&self, later: TimeDelta) -> IdentityUseCases {
        self.use_cases_on(&self.ports_at(later), &self.limits)
    }

    /// The same account flows and stores, `later` than the harness's clock.
    pub fn accounts_at(&self, later: TimeDelta) -> AccountUseCases {
        AccountUseCases::new(
            &self.ports_at(later),
            SessionSettings::default(),
            &self.limits,
        )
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
            .execute(
                &Actor::anonymous(),
                SignUpInput {
                    email: email.to_owned(),
                    name: "Ada Lovelace".to_owned(),
                    password: PASSWORD.to_owned(),
                },
            )
            .await
            .unwrap()
    }

    pub async fn sign_in(&self, email: &str, typed: &str) -> Result<Session, AppError> {
        self.accounts
            .sign_in
            .execute(
                &Actor::anonymous(),
                SignInInput {
                    email: email.to_owned(),
                    password: typed.to_owned(),
                },
            )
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
        required_claim: Ok(()),
    }
}

/// The use cases on in-memory adapters and a fixed clock, with an identity
/// provider keeping the accounts.
pub struct ProviderHarness {
    pub use_cases: IdentityUseCases,
    pub tokens: Arc<FakeExternalTokens>,
    pub identities: Arc<InMemoryExternalIdentityRepository>,
    pub users: Arc<Accounts>,
    pub now: Timestamp,
}

impl ProviderHarness {
    /// With the default settings: only an address the provider says it has
    /// confirmed is used.
    pub fn new() -> Self {
        Self::with_settings(ProviderSettings::default())
    }

    pub fn with_settings(settings: ProviderSettings) -> Self {
        let now = SystemClock.now();
        let tokens = Arc::new(FakeExternalTokens::default());
        let identities = Arc::new(InMemoryExternalIdentityRepository::default());
        let users = Arc::new(Accounts::default());
        let use_cases = IdentityUseCases::with_provider(
            &ProviderPorts {
                tokens: tokens.clone(),
                identities: identities.clone(),
                accounts: users.clone(),
                clock: Arc::new(FixedClock(now)),
            },
            settings,
        );
        Self {
            use_cases,
            tokens,
            identities,
            users,
            now,
        }
    }

    /// The ports of its use cases.
    pub fn ports(&self) -> ProviderPorts {
        ProviderPorts {
            tokens: self.tokens.clone(),
            identities: self.identities.clone(),
            accounts: self.users.clone(),
            clock: Arc::new(FixedClock(self.now)),
        }
    }

    /// The use cases on the same tokens, links and clock, with the default
    /// settings, finding their users in `accounts`.
    pub fn on(&self, accounts: Arc<dyn UserAccounts>) -> IdentityUseCases {
        IdentityUseCases::with_provider(
            &ProviderPorts {
                accounts,
                ..self.ports()
            },
            ProviderSettings::default(),
        )
    }

    pub async fn authenticate(&self, token: &str) -> Result<Actor, AppError> {
        let caller = self.use_cases.authenticate.execute(token).await?;
        assert_eq!(caller.session, None, "its sessions are the provider's");
        Ok(caller.actor)
    }
}
