//! The ports: what the identity module needs from outside, in its own
//! terms. `identity-infrastructure` implements each one.

use async_trait::async_trait;
use kernel::{AppError, Change, ChangeFilter, Page, PageRequest, TimeDelta, Timestamp};
use uuid::Uuid;

use crate::{
    AppAddress, AppDocument, ClientSecret, ConnectedApp, Credential, ExternalClaims,
    ExternalIdentity, KnownWords, NewPassword, OneTimeToken, OtherSessions, Password, PasswordHash,
    RefreshToken, SecretToken, ServiceAccount, SessionId, TokenHash, TokenPurpose,
};

/// Where credentials are kept (Postgres and in-memory).
#[async_trait]
pub trait CredentialRepository: Send + Sync {
    async fn find(&self, user_id: Uuid) -> Result<Option<Credential>, AppError>;

    /// Confirms the current credential without replacing its password.
    async fn verify_email(&self, user_id: Uuid, at: Timestamp) -> Result<(), AppError>;

    /// Stores the user's first credential. Returns `false`, and changes
    /// nothing, if the user has one already: a password reset may have set
    /// it while sign-up was still running, and it must not be replaced.
    async fn insert(&self, credential: &Credential) -> Result<bool, AppError>;

    /// Replaces the user's password hash with `new`, made from the same
    /// password, while it is still `current`, atomically. Returns whether
    /// this call did. `false`, and nothing changes, once the user has
    /// another hash, as after a reset or a change of the password, whose
    /// password must stay, or no credential: one that their account's
    /// deletion took must not come back. `false` too while something else
    /// is changing the credential, which this does not wait for, and an
    /// error once the store has taken about a second: a caller can do
    /// without.
    async fn replace_password_hash(
        &self,
        user_id: Uuid,
        current: &PasswordHash,
        new: PasswordHash,
        at: Timestamp,
    ) -> Result<bool, AppError>;

    /// Deletes the user's credential, if they have one: their account was
    /// deleted. It waits for a reset or a change of their password that is
    /// being completed ([`OneTimeTokenRepository::complete_reset`],
    /// [`OneTimeTokenRepository::change_password`]), so that a password
    /// that one sets just before is deleted too.
    async fn delete(&self, user_id: Uuid) -> Result<(), AppError>;
}

/// Where refresh tokens are kept (Postgres and in-memory).
#[async_trait]
pub trait RefreshTokenRepository: Send + Sync {
    async fn insert(&self, token: &RefreshToken) -> Result<(), AppError>;

    async fn find(&self, hash: &TokenHash) -> Result<Option<RefreshToken>, AppError>;

    /// Marks the token used if it is neither used nor revoked, atomically.
    /// Returns whether this call did; `false` means another request got
    /// there first.
    async fn mark_used(&self, hash: &TokenHash, at: Timestamp) -> Result<bool, AppError>;

    /// Revokes every token of the session. Returns whether this call ended
    /// it: `false` when it had ended before, or no token of it is kept. Of
    /// the calls that end one session at once, one gets `true`.
    async fn revoke_session(&self, session_id: SessionId, at: Timestamp) -> Result<bool, AppError>;

    /// Revokes every token of every session of the user but `keep`: signs
    /// them out everywhere else. Returns the other sessions that issued a
    /// token at or after `issued_since`, those that this call ended apart
    /// from those that had ended before: the ones whose access tokens may
    /// still work. Pass the time before which every access token has
    /// expired.
    ///
    /// `None`, having changed nothing, unless `keep` is a session of the
    /// user's that goes on, which it checks in the same transaction, while
    /// no other change to the user's sessions can come between. So when two
    /// sessions each end the others at once, the first to come ends the
    /// second, which then ends nothing: one of them always goes on.
    async fn revoke_others(
        &self,
        user_id: Uuid,
        keep: SessionId,
        at: Timestamp,
        issued_since: Timestamp,
    ) -> Result<Option<OtherSessions>, AppError>;

    /// Deletes every token of every session of the user, whose account was
    /// deleted. It waits for a token of the user that is being stored, as
    /// `insert` waits for it, so that one stored just before is deleted too.
    async fn delete_all(&self, user_id: Uuid) -> Result<(), AppError>;

    /// Deletes up to `limit` tokens that expired before `before`, those
    /// that expired first first, and returns how many it deleted. A token
    /// that is gone is unknown: if it comes back, it is refused, but no
    /// longer ends its session as a reuse. Callers that run at once delete
    /// different tokens, and none waits for a token another holds.
    async fn delete_expired(&self, before: Timestamp, limit: u32) -> Result<u64, AppError>;
}

/// Where the apps that people connected are kept (Postgres and in-memory).
///
/// An app's tokens are refresh tokens of the person's, its code the first
/// of them, and are kept where theirs are ([`RefreshTokenRepository`]). So
/// whatever ends or deletes sessions there ends the connection here: it
/// goes on for as long as a token of its session is kept that is neither
/// revoked nor expired. What writes to both does so in one transaction.
#[async_trait]
pub trait ConnectedAppRepository: Send + Sync {
    /// Saves the connection with `code`, the first token of its session,
    /// and records `change`, all or nothing.
    async fn insert(
        &self,
        app: &ConnectedApp,
        code: &RefreshToken,
        change: &Change,
    ) -> Result<(), AppError>;

    /// The connection, whether it goes on or has ended: one that ended is
    /// kept until [`delete_expired`](Self::delete_expired) deletes it.
    async fn find(&self, id: SessionId) -> Result<Option<ConnectedApp>, AppError>;

    /// Exchanges the token of `used` for `next`, the next of its session,
    /// as of `next.issued_at()`: marks the one used, stores the other, and
    /// has the connection go on until that one expires. All or nothing, and
    /// says which: of the calls that bring one token at once, one gets
    /// [`Exchange::Done`].
    async fn exchange(&self, used: &TokenHash, next: &RefreshToken) -> Result<Exchange, AppError>;

    /// The connections of the user that go on at `now`, a page at a time,
    /// the latest first. May lag a moment behind the writes.
    async fn list(
        &self,
        user_id: Uuid,
        now: Timestamp,
        page: PageRequest,
    ) -> Result<Page<ConnectedApp>, AppError>;

    /// Ends the connection at `change.at`, and records `change`, unless it
    /// has ended already. Returns whether this call did.
    async fn end(&self, id: SessionId, change: &Change) -> Result<bool, AppError>;

    /// Deletes every connection of the user, whose account was deleted, but
    /// not its tokens, which [`RefreshTokenRepository::delete_all`] does. It
    /// waits for a connection of theirs that is being saved, as `insert`
    /// waits for it, so that one saved just before is deleted too.
    async fn delete_all(&self, user_id: Uuid) -> Result<(), AppError>;

    /// Deletes up to `limit` connections that expired before `before`, those
    /// that expired first first, and returns how many it deleted. Callers
    /// that run at once delete different ones, and none waits for one that
    /// another holds.
    async fn delete_expired(&self, before: Timestamp, limit: u32) -> Result<u64, AppError>;
}

/// What became of a token that an app exchanged for the next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exchange {
    /// It was used up, and the next one was stored.
    Done,
    /// It had been used: another request came first. Nothing changed.
    UsedBefore,
    /// The connection has ended, or was deleted. Nothing changed.
    Ended,
}

/// Reads the documents in which apps say who they are (`HttpAppDocuments`,
/// over HTTPS).
///
/// Whoever writes an address decides what this server asks for, and of
/// whom. So an implementation asks only servers that anyone can reach, never
/// one inside a network of its own, follows no redirect, and gives up on a
/// document that is too long, or takes too long.
#[async_trait]
pub trait AppDocuments: Send + Sync {
    /// The document at `address`, as it is now, or was some minutes ago.
    /// Fails with `identity.unreadable_app` whenever there is none to be
    /// had, even when its server fails: that is the app's failure, not this
    /// server's.
    async fn read(&self, address: &AppAddress) -> Result<AppDocument, AppError>;
}

/// Where the tokens in email links are kept (Postgres and in-memory).
#[async_trait]
pub trait OneTimeTokenRepository: Send + Sync {
    async fn insert(&self, token: &OneTimeToken) -> Result<(), AppError>;

    async fn find(&self, hash: &TokenHash) -> Result<Option<OneTimeToken>, AppError>;

    /// Marks the token used if it is not yet, atomically. Returns whether
    /// this call did.
    async fn mark_used(&self, hash: &TokenHash, at: Timestamp) -> Result<bool, AppError>;

    /// Spends a usable reset link (unused, unexpired, purpose
    /// `ResetPassword`) by its hash, atomically, and returns its user.
    /// `None` when there is no such link.
    ///
    /// The link is spent even when the caller never goes on to set a
    /// password: a request that stops after this leaves the link used, so
    /// one link starts at most one password hash, across every instance. A
    /// reset that fails after this needs a fresh link.
    async fn claim_for_reset(
        &self,
        hash: &TokenHash,
        at: Timestamp,
    ) -> Result<Option<Uuid>, AppError>;

    /// Completes the reset of the link of `hash`, which
    /// [`claim_for_reset`](Self::claim_for_reset) spent for `user_id`, in
    /// one transaction, and only while that link is still kept: sets the
    /// verified credential, deletes the user's other reset links, claimed
    /// or not, and revokes every token of every session of theirs. Returns
    /// the sessions that issued a token at or after `issued_since`,
    /// whether this call revoked them or an earlier one did: those whose
    /// access tokens may still work, for the caller to list. Pass the time
    /// before which every access token has expired.
    ///
    /// `None`, having changed nothing, when no reset link of `hash` for
    /// `user_id` is kept any more: when another reset of the user, with
    /// another of their links, completed first, so that the first to
    /// complete sets the password; or when the user's erasure deleted
    /// their links while the password was hashed. An erasure deletes the
    /// links before the password, and [`CredentialRepository::delete`]
    /// waits for a reset that is being completed, from its check of the
    /// link to its end, so a reset that an erasure overlaps either writes
    /// nothing, or writes a password that the erasure then deletes.
    async fn complete_reset(
        &self,
        hash: &TokenHash,
        user_id: Uuid,
        password: PasswordHash,
        at: Timestamp,
        issued_since: Timestamp,
    ) -> Result<Option<Vec<SessionId>>, AppError>;

    /// Changes the password of a user who gave the one they have, in their
    /// session `asking`, and begins a new one, in one transaction, and only
    /// while `asking` goes on and `current`, the hash that their password
    /// matched, is still the one stored: sets `new`, deletes the user's reset
    /// links, claimed or not, revokes every token of every session of theirs,
    /// then stores `first`, the first refresh token of the new session, whose
    /// user and time of issue are the change's (ADR 0155). Returns the
    /// sessions that issued a token at or after `issued_since`, all but the
    /// new one, whether this call revoked them or an earlier one did, for the
    /// caller to list, as [`complete_reset`](Self::complete_reset) does.
    ///
    /// [`PasswordChange::OtherHash`], having changed nothing, when another
    /// hash is stored: after a reset or another change, whose password must
    /// stay, or after a sign-in that hashed the same password again
    /// ([`CredentialRepository::replace_password_hash`]), which only the
    /// password tells apart. So too without a credential: one that the
    /// user's erasure deleted must not come back.
    ///
    /// [`PasswordChange::SignedOut`], having changed nothing, when `asking` is
    /// no session of the user that goes on: one that has ended must not go on
    /// as a new one (ADR 0186).
    ///
    /// Changes and resets of one user take turns. So of a change and a reset
    /// at once, the first to complete sets the password, and the other
    /// writes nothing; and a reset that comes after a change finds its
    /// session, and ends it. It is here, beside `complete_reset`, since it
    /// writes the same three stores.
    async fn change_password(
        &self,
        asking: SessionId,
        current: &PasswordHash,
        new: PasswordHash,
        first: &RefreshToken,
        issued_since: Timestamp,
    ) -> Result<PasswordChange, AppError>;

    /// Deletes every token of the user, used or not, for any purpose, and
    /// revokes every token of every session of theirs, an app's included, in
    /// one transaction: they have another address, and whoever reads the old
    /// one may hold any of those (ADR 0186). Returns the sessions that issued
    /// a token at or after `issued_since`, whether this call revoked them or
    /// an earlier one did, for the caller to list, as
    /// [`complete_reset`](Self::complete_reset) does.
    ///
    /// The password stays, so a session that begins afterwards goes on. It
    /// takes turns with the resets and the changes of the user's password: a
    /// reset whose link was claimed finds it gone, and writes nothing.
    async fn delete_all_and_end_sessions(
        &self,
        user_id: Uuid,
        at: Timestamp,
        issued_since: Timestamp,
    ) -> Result<Vec<SessionId>, AppError>;

    /// Marks every unused token of the user for `purpose` used, so that
    /// older links stop working.
    async fn invalidate_all(
        &self,
        user_id: Uuid,
        purpose: TokenPurpose,
        at: Timestamp,
    ) -> Result<(), AppError>;

    /// Deletes every token of the user, used or not, for any purpose: their
    /// account was deleted.
    async fn delete_all(&self, user_id: Uuid) -> Result<(), AppError>;

    /// Deletes up to `limit` tokens that expired before `before`, used or
    /// not, those that expired first first, and returns how many it
    /// deleted. Callers that run at once delete different tokens, and none
    /// waits for a token another holds.
    async fn delete_expired(&self, before: Timestamp, limit: u32) -> Result<u64, AppError>;
}

/// What became of the change of a password.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PasswordChange {
    /// The password is the new one, and the new session goes on. Of the
    /// others, which have ended, these issued a token lately.
    Done { ended: Vec<SessionId> },
    /// Another hash is stored, or none. Nothing changed.
    OtherHash,
    /// The session that asked has ended, or is not the user's. Nothing
    /// changed.
    SignedOut,
}

/// Hashes and checks passwords: Argon2id, slow on purpose.
#[async_trait]
pub trait PasswordHasher: Send + Sync {
    /// The password to hash, if `new` is hard to guess for somebody who
    /// knows `known` ([`NewPassword::judge`]). That can take a processor
    /// some milliseconds, so an implementation that hashes on threads of
    /// their own does this there too, in turn with the hashes.
    async fn judge(&self, new: NewPassword, known: KnownWords) -> Result<Password, AppError> {
        Ok(new.judge(&known)?)
    }

    async fn hash(&self, password: &Password) -> Result<PasswordHash, AppError>;

    /// Whether `typed`, what somebody gave as the password, matches `hash`.
    /// Takes any string: passwords set under an older policy still work.
    async fn verify(&self, typed: &str, hash: &PasswordHash) -> Result<bool, AppError>;

    /// Whether `hash` was made with other settings than
    /// [`hash`](Self::hash) works with now, stronger or weaker: `false` for
    /// each hash that it makes. Signing in asks it of the hash that the
    /// password has just matched, the only time the password is at hand,
    /// and then stores one made with the settings of now.
    fn needs_rehash(&self, hash: &PasswordHash) -> bool;

    /// As [`hash`](Self::hash), but only if it can start at once. `None`,
    /// having done nothing, while it would have to wait for others: for a
    /// hash that can be made another time, and must keep nobody waiting.
    async fn try_hash(&self, password: &Password) -> Result<Option<PasswordHash>, AppError>;

    /// Does the work of a failed [`verify`](Self::verify) without a real
    /// hash. Signing in with an unknown email calls it, so that it takes as
    /// long as a wrong password and response times do not reveal which
    /// emails have accounts.
    async fn verify_decoy(&self, typed: &str) -> Result<(), AppError>;
}

/// Who an access token names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Subject {
    /// A user, who signed in.
    User(Uuid),
    /// A service account, which exchanged a client secret for the token.
    ServiceAccount(Uuid),
}

impl Subject {
    /// The user's or the service account's id.
    pub fn id(self) -> Uuid {
        match self {
            Self::User(id) | Self::ServiceAccount(id) => id,
        }
    }
}

/// What an access token says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessClaims {
    pub subject: Subject,
    /// What revoking stops the token by (`sid`): a user's session, or the
    /// client secret a service account bought the token with. `None` only
    /// in a token signed before tokens carried it, which a session's end
    /// cannot stop; it expires within the access tokens' lifetime.
    pub session: Option<SessionId>,
    /// The one thing that the token is for, by its address (`aud`): what
    /// whoever got it asked for as its OAuth `resource` (RFC 8707). `None`
    /// in a token for all that REST and GraphQL offer, and those take no
    /// other.
    pub resource: Option<String>,
    /// The app that the token was given to, to act for the user
    /// (`client_id`). `None` when it was given to the user, or to a service
    /// account. A token with an app always has a resource.
    pub app: Option<AppAddress>,
    pub issued_at: Timestamp,
    pub expires_at: Timestamp,
}

/// Signs and reads access tokens (JWT, HS256).
pub trait AccessTokens: Send + Sync {
    fn sign(&self, claims: &AccessClaims) -> Result<String, AppError>;

    /// The claims of a token this server signed, or `None` for any other
    /// string. Does not check expiry: use cases do, with their clock.
    fn read(&self, token: &str) -> Option<AccessClaims>;
}

/// The access tokens refused before they expire: those of a session that
/// ended, of a client secret that was revoked, and of a service account
/// that was deleted (ADR 0026), and of a user who was deleted (ADR 0074).
/// Each entry is kept for the time to live it is given: until every token
/// it stops has expired. An entry listed again keeps the later of its two
/// ends, never the earlier: instances whose `APP_REQUEST_TIMEOUT_SECS`
/// differ list a deleted user or service account for different times, and
/// the last to write must not cut short what another needed (ADRs 0074 and
/// 0144).
///
/// Unlike a cache, it must never forget an entry early, and must fail
/// rather than answer when it cannot tell: a forgotten entry lets a
/// revoked token back in. Every instance of the server must share it:
/// `RedisRevokedTokens` and `PgRevokedTokens` do; `InMemoryRevokedTokens` is
/// for tests, and for a server whose accounts an identity provider keeps,
/// where nothing asks it.
///
/// A list knows when it began, and refuses every token issued before then,
/// since it cannot tell which of them were revoked: a list in memory begins
/// when its process starts, and one in Redis or in Postgres when it finds
/// that its server is new, restarted, was replaced or lost its data, any of
/// which may have lost entries (ADRs 0099 and 0231). The client gets a 401,
/// and refreshes: once, since no token is issued before the list has begun
/// ([`begin`](Self::begin)).
#[async_trait]
pub trait RevokedTokens: Send + Sync {
    /// Has the list begin, where it has not, and waits for the second it
    /// began in to end: a token issued from then on is not refused for its
    /// age. Every flow that issues an access token calls it before it reads
    /// the time to issue it at. A list whose server has just restarted would
    /// otherwise begin at the first check of a token, and refuse the one
    /// that a client has just signed in or refreshed to get. Fails when the
    /// list cannot say that it has begun, or began too far ahead of this
    /// instance's clock to wait for: tokens issued meanwhile are refused.
    async fn begin(&self) -> Result<(), AppError>;

    /// Refuses the access tokens of each of `sessions` for `ttl`, or for
    /// longer where a session is listed already until later.
    async fn revoke_sessions(&self, sessions: &[SessionId], ttl: TimeDelta)
    -> Result<(), AppError>;

    /// Refuses every access token that names `principal` for `ttl`, or for
    /// longer when `principal` is listed already until later.
    async fn revoke_principal(&self, principal: Uuid, ttl: TimeDelta) -> Result<(), AppError>;

    /// Whether a token that names `principal`, of `session`, issued at
    /// `issued_at`, is refused: it is listed, or it was issued before the
    /// list began. `issued_at` has whole seconds, as `iat` does, so a token
    /// of the second the list began is refused too, and the answer waits
    /// for that second to end. Fails when the answer cannot be had, and the
    /// token must then be refused too.
    async fn is_revoked(
        &self,
        principal: Uuid,
        session: Option<SessionId>,
        issued_at: Timestamp,
    ) -> Result<bool, AppError>;

    /// Deletes up to `limit` entries whose time has passed, and returns how
    /// many it did, for the sweep of what is kept no longer (ADR 0039). A
    /// list whose entries go by themselves, as in Redis and in memory, has
    /// none to delete.
    async fn delete_expired(&self, limit: u32) -> Result<u64, AppError>;
}

/// Checks the tokens of an identity provider (`OidcTokens`, over OpenID
/// Connect).
#[async_trait]
pub trait ExternalTokens: Send + Sync {
    /// The claims of a token that the provider signed for this server, or
    /// `None` for any other string. Does not check expiry: use cases do,
    /// with their clock. Fails only when the token names a key that this
    /// server does not have, while it cannot tell whether the provider signs
    /// with it: when the provider's keys could not be fetched, as when it
    /// has rotated to a new key while it cannot be reached, or when none of
    /// those that it publishes for signatures can be read here. That is a
    /// fault of the provider, of its keys or of the way to it, whether the
    /// token is good or not.
    async fn verify(&self, token: &str) -> Result<Option<ExternalClaims>, AppError>;
}

/// Which account each user of an identity provider has here (Postgres and
/// in-memory).
#[async_trait]
pub trait ExternalIdentityRepository: Send + Sync {
    /// The account linked to `identity`, if any.
    async fn find(&self, identity: &ExternalIdentity) -> Result<Option<Uuid>, AppError>;

    /// Links `identity` to the account `user_id`, unless it is linked
    /// already, and returns the account it is linked to.
    async fn link(
        &self,
        identity: &ExternalIdentity,
        user_id: Uuid,
        at: Timestamp,
    ) -> Result<Uuid, AppError>;

    /// Unlinks every identity linked to the account `user_id`, which was
    /// deleted. The provider's user is then a stranger: their next call
    /// with a token makes a new account.
    async fn unlink_all(&self, user_id: Uuid) -> Result<(), AppError>;
}

/// Where service accounts are kept (Postgres and in-memory).
///
/// Every method that creates, deletes or revokes takes the [`Change`] that
/// records it, and saves it in the same transaction (ADR 0041): a write
/// never happens without its record, nor a record without its write. One
/// that finds nothing to do records nothing.
#[async_trait]
pub trait ServiceAccountRepository: Send + Sync {
    /// Saves a new service account. Fails with
    /// `identity.service_account_name_taken` if another one has its name.
    async fn insert(&self, account: &ServiceAccount, change: &Change) -> Result<(), AppError>;

    async fn find(&self, id: Uuid) -> Result<Option<ServiceAccount>, AppError>;

    /// Those of `ids` that service accounts have which [`find`](Self::find)
    /// finds, in any order. Fails if one of them cannot be read.
    async fn among(&self, ids: &[Uuid]) -> Result<Vec<Uuid>, AppError>;

    /// Those of `ids` that a service account ever had, in any order: where one
    /// [is there](Self::is_there), and where a record says that one was made,
    /// be it gone. Other records do not count: an admin who revokes the secret
    /// of an account that somebody added with a user's id leaves one, too.
    async fn ever_among(&self, ids: &[Uuid]) -> Result<Vec<Uuid>, AppError>;

    /// The service accounts, a page at a time, the most recently created
    /// first. May lag a moment behind the writes.
    async fn list(&self, page: PageRequest) -> Result<Page<ServiceAccount>, AppError>;

    /// Whether a service account has this id, also one that
    /// [`find`](Self::find) does not give, since somebody changed its row in
    /// the database (ADR 0182): [`delete`](Self::delete) takes that one away
    /// as well.
    async fn is_there(&self, id: Uuid) -> Result<bool, AppError>;

    /// Whether the service account with this id is as this module wrote it.
    /// While `APP_ENCRYPTION` is `both` or `off`, [`find`](Self::find) gives
    /// one that is not as well, such as one that somebody added in the
    /// database. `false` where there is none, and with `off`, where nothing
    /// shows it.
    async fn checks_out(&self, id: Uuid) -> Result<bool, AppError>;

    /// Deletes the service account and its client secrets. Returns whether
    /// it existed: only then is `change` recorded.
    async fn delete(&self, id: Uuid, change: &Change) -> Result<bool, AppError>;
}

/// Where client secrets are kept, by their hash (Postgres and in-memory).
/// Creating and revoking a secret record their [`Change`] as
/// [`ServiceAccountRepository`] does.
#[async_trait]
pub trait ClientSecretRepository: Send + Sync {
    /// Saves a new secret, unless its service account already has
    /// [`ClientSecret::MAX_WORKING`] secrets that work at `change.at`
    /// (`identity.too_many_client_secrets`), or does not exist
    /// (`identity.unknown_service_account`). Atomic: two calls that race
    /// never leave more secrets working than that.
    async fn insert(&self, secret: &ClientSecret, change: &Change) -> Result<(), AppError>;

    async fn find_by_hash(&self, hash: &TokenHash) -> Result<Option<ClientSecret>, AppError>;

    /// The secrets of the service account that work at `now`, the newest
    /// first: at most [`ClientSecret::MAX_WORKING`].
    async fn list_working(
        &self,
        service_account_id: Uuid,
        now: Timestamp,
    ) -> Result<Vec<ClientSecret>, AppError>;

    /// Revokes the service account's secret `secret_id` from `change.at`,
    /// unless it is revoked already, and says which it was.
    async fn revoke(
        &self,
        service_account_id: Uuid,
        secret_id: Uuid,
        change: &Change,
    ) -> Result<Revocation, AppError>;

    /// Records that the secret was exchanged for an access token at `at`,
    /// unless it records a later use already: overlapping exchanges may
    /// record out of order.
    async fn record_use(&self, secret_id: Uuid, at: Timestamp) -> Result<(), AppError>;

    /// Deletes up to `limit` secrets that stopped working before `before`,
    /// because they expired or were revoked then, and returns how many it
    /// deleted. Revoking one that is gone finds no secret. Callers that run
    /// at once delete different secrets, and none waits for a secret
    /// another holds.
    async fn delete_stopped(&self, before: Timestamp, limit: u32) -> Result<u64, AppError>;
}

/// What revoking a client secret did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Revocation {
    /// It was not revoked, and now is: the change was recorded.
    Revoked,
    /// It was revoked already: nothing changed, and nothing was recorded.
    AlreadyRevoked,
    /// The service account has no such secret.
    Unknown,
}

/// The records of the changes that the repositories saved (ADR 0041). Read
/// only: nothing changes or deletes a record.
#[async_trait]
pub trait ChangeLog: Send + Sync {
    /// The changes that `filter` lists, the newest first, a page at a time.
    /// May lag a moment behind the writes.
    async fn list(
        &self,
        filter: &ChangeFilter,
        page: PageRequest,
    ) -> Result<Page<Change>, AppError>;
}

/// What callers were given to do: roles, groups and policies. In the
/// server, they are the access module's, through a bridge.
#[async_trait]
pub trait PrincipalGrants: Send + Sync {
    /// Takes away everything the service account `id`, which is being
    /// deleted, was given, and records `change`, which names who deleted
    /// it, with the records of what was given, in the same transaction.
    /// Doing it twice changes nothing and records nothing.
    async fn forget(&self, id: Uuid, change: &Change) -> Result<(), AppError>;
}

/// A user, as the identity module sees one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    pub id: Uuid,
    pub email: String,
    pub name: String,
}

/// The users the identity module signs in. In the server, they are the
/// users module's, through a bridge.
#[async_trait]
pub trait UserAccounts: Send + Sync {
    /// Creates a user. Fails with the errors of whoever keeps the users,
    /// which callers see as they are: with the users module,
    /// `users.invalid_email`, `users.invalid_name` or `users.email_taken`.
    async fn register(&self, email: &str, name: &str) -> Result<Account, AppError>;

    /// Creates a user under `id`, or returns the one who has it already,
    /// unchanged: the call can be repeated, and two calls racing under one
    /// id get the same user. Otherwise it fails like [`register`](Self::register),
    /// or, with the users module, with 409 `users.erasure_pending` while the
    /// erasure of a deleted user who had the id goes on, and for the longest
    /// a request or a try of a job may run, and a minute, after it has ended
    /// (ADR 0094). Callers see it as it is: the same call succeeds once that
    /// has passed.
    async fn register_with_id(
        &self,
        id: Uuid,
        email: &str,
        name: &str,
    ) -> Result<Account, AppError>;

    /// `None` when no user has this id. A use case goes through `find_account`,
    /// which takes no other account than the one that was asked for (ADR 0182).
    async fn find(&self, id: Uuid) -> Result<Option<Account>, AppError>;

    /// Whether a user has this id, also one of whom nothing can be read,
    /// since somebody changed them in the database: [`find`](Self::find)
    /// fails for that one.
    async fn is_there(&self, id: Uuid) -> Result<bool, AppError>;

    /// `None` when no user has this email, in any letter case.
    async fn find_by_email(&self, email: &str) -> Result<Option<Account>, AppError>;
}

/// Sends the identity module's emails. `EmailIdentityMailer` writes them,
/// links included, and posts them to an [`EmailOutbox`].
#[async_trait]
pub trait IdentityMailer: Send + Sync {
    async fn send_email_verification(
        &self,
        to: &Account,
        token: &SecretToken,
    ) -> Result<(), AppError>;

    async fn send_password_reset(&self, to: &Account, token: &SecretToken) -> Result<(), AppError>;
}

/// An email, written and ready to deliver.
///
/// Its `Debug` output leaves out the body, which can hold a link with a
/// secret token.
#[derive(Clone, PartialEq, Eq)]
pub struct OutgoingEmail {
    /// The account it is about, whose erasure takes it: not another
    /// account's, made since with the same address (ADR 0042).
    pub account_id: Uuid,
    pub to: String,
    pub subject: String,
    pub body: String,
}

impl std::fmt::Debug for OutgoingEmail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OutgoingEmail")
            .field("to", &self.to)
            .field("subject", &self.subject)
            .field("body", &"<redacted>")
            .finish()
    }
}

/// Where the identity module's emails go to be delivered. In the server,
/// that is the notifications module's outbox, through a bridge.
#[async_trait]
pub trait EmailOutbox: Send + Sync {
    async fn send(&self, email: OutgoingEmail) -> Result<(), AppError>;
}
