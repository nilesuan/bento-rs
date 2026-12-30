//! In-memory stores, for tests and for running the server without a
//! database. Each behaves like its Postgres twin in `postgres.rs`.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError},
};

use async_trait::async_trait;
use identity_domain::{
    Credential, CredentialRepository, ExternalIdentity, ExternalIdentityRepository, IdentityError,
    OneTimeToken, OneTimeTokenRepository, OtherSessions, PasswordChange, PasswordHash,
    RefreshToken, RefreshTokenRepository, SessionId, TokenHash, TokenPurpose,
};
use kernel::{AppError, Timestamp};
use uuid::Uuid;

/// A map behind a mutex, shared by clones.
type Shared<K, V> = Arc<Mutex<HashMap<K, V>>>;

fn lock<K, V>(map: &Shared<K, V>) -> std::sync::MutexGuard<'_, HashMap<K, V>> {
    map.lock().unwrap_or_else(PoisonError::into_inner)
}

/// [`CredentialRepository`] kept in memory.
#[derive(Debug, Clone, Default)]
pub struct InMemoryCredentialRepository {
    credentials: Shared<Uuid, Credential>,
}

#[async_trait]
impl CredentialRepository for InMemoryCredentialRepository {
    async fn find(&self, user_id: Uuid) -> Result<Option<Credential>, AppError> {
        Ok(lock(&self.credentials).get(&user_id).cloned())
    }

    async fn verify_email(&self, user_id: Uuid, at: Timestamp) -> Result<(), AppError> {
        lock(&self.credentials)
            .get_mut(&user_id)
            .ok_or(IdentityError::InvalidLink)?
            .verify_email(at);
        Ok(())
    }

    async fn insert(&self, credential: &Credential) -> Result<bool, AppError> {
        let mut credentials = lock(&self.credentials);
        if credentials.contains_key(&credential.user_id()) {
            return Ok(false);
        }
        credentials.insert(credential.user_id(), credential.clone());
        Ok(true)
    }

    async fn replace_password_hash(
        &self,
        user_id: Uuid,
        current: &PasswordHash,
        new: PasswordHash,
        at: Timestamp,
    ) -> Result<bool, AppError> {
        match lock(&self.credentials).get_mut(&user_id) {
            Some(credential) if credential.password_hash() == current => {
                credential.change_password(new, at);
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    async fn delete(&self, user_id: Uuid) -> Result<(), AppError> {
        lock(&self.credentials).remove(&user_id);
        Ok(())
    }
}

/// [`RefreshTokenRepository`] kept in memory.
#[derive(Debug, Clone, Default)]
pub struct InMemoryRefreshTokenRepository {
    tokens: Shared<TokenHash, RefreshToken>,
}

impl InMemoryRefreshTokenRepository {
    /// Its tokens, for a store that writes to them with its own.
    pub(crate) fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<TokenHash, RefreshToken>> {
        lock(&self.tokens)
    }
}

/// Revokes every token of the session in `tokens`. Returns whether that
/// ended it: whether it had a token to revoke.
pub(crate) fn end_session(
    tokens: &mut HashMap<TokenHash, RefreshToken>,
    session_id: SessionId,
    at: Timestamp,
) -> bool {
    let mut ended = false;
    for token in tokens.values_mut() {
        if token.session_id() == session_id && token.revoked_at().is_none() {
            token.revoke(at);
            ended = true;
        }
    }
    ended
}

#[async_trait]
impl RefreshTokenRepository for InMemoryRefreshTokenRepository {
    async fn insert(&self, token: &RefreshToken) -> Result<(), AppError> {
        insert_refresh_token(&mut lock(&self.tokens), token)
    }

    async fn find(&self, hash: &TokenHash) -> Result<Option<RefreshToken>, AppError> {
        Ok(lock(&self.tokens).get(hash).cloned())
    }

    async fn mark_used(&self, hash: &TokenHash, at: Timestamp) -> Result<bool, AppError> {
        Ok(lock(&self.tokens)
            .get_mut(hash)
            .is_some_and(|token| token.mark_used(at)))
    }

    async fn revoke_session(&self, session_id: SessionId, at: Timestamp) -> Result<bool, AppError> {
        Ok(end_session(&mut lock(&self.tokens), session_id, at))
    }

    async fn revoke_others(
        &self,
        user_id: Uuid,
        keep: SessionId,
        at: Timestamp,
        issued_since: Timestamp,
    ) -> Result<Option<OtherSessions>, AppError> {
        let mut tokens = lock(&self.tokens);
        let mut of_user: Vec<_> = tokens
            .values_mut()
            .filter(|token| token.user_id() == user_id)
            .collect();
        let mut kept = of_user.iter().filter(|token| token.session_id() == keep);
        // A session's tokens are revoked together, so any one tells.
        if kept.next().is_none_or(|token| token.revoked_at().is_some()) {
            return Ok(None);
        }
        let mut others = OtherSessions::default();
        for token in &mut of_user {
            let session = token.session_id();
            if session == keep {
                continue;
            }
            let sessions = if token.revoked_at().is_none() {
                &mut others.ended
            } else {
                &mut others.ended_before
            };
            if token.issued_at() >= issued_since && !sessions.contains(&session) {
                sessions.push(session);
            }
            token.revoke(at);
        }
        Ok(Some(others))
    }

    async fn delete_all(&self, user_id: Uuid) -> Result<(), AppError> {
        lock(&self.tokens).retain(|_, token| token.user_id() != user_id);
        Ok(())
    }

    async fn delete_expired(&self, before: Timestamp, limit: u32) -> Result<u64, AppError> {
        let mut tokens = lock(&self.tokens);
        let expired = first_expired(
            tokens
                .values()
                .map(|token| (token.expires_at(), *token.hash())),
            before,
            limit,
        );
        for hash in &expired {
            tokens.remove(hash);
        }
        Ok(expired.len() as u64)
    }
}

/// Stores a refresh token in `tokens`. Refuses the token of a session that
/// has ended.
pub(crate) fn insert_refresh_token(
    tokens: &mut HashMap<TokenHash, RefreshToken>,
    token: &RefreshToken,
) -> Result<(), AppError> {
    if tokens
        .values()
        .any(|stored| stored.session_id() == token.session_id() && stored.revoked_at().is_some())
    {
        return Err(IdentityError::InvalidRefreshToken.into());
    }
    if tokens.contains_key(token.hash()) {
        return Err(AppError::internal("duplicate refresh token hash"));
    }
    tokens.insert(*token.hash(), token.clone());
    Ok(())
}

/// Revokes every token of every session of the user in `tokens`, and
/// returns the sessions that issued a token at or after `issued_since`,
/// revoked before or not: what [`OneTimeTokenRepository::complete_reset`],
/// [`OneTimeTokenRepository::change_password`] and
/// [`OneTimeTokenRepository::delete_all_and_end_sessions`] return.
fn revoke_every_session(
    tokens: &mut HashMap<TokenHash, RefreshToken>,
    user_id: Uuid,
    at: Timestamp,
    issued_since: Timestamp,
) -> Vec<SessionId> {
    let mut sessions = Vec::new();
    for token in tokens
        .values_mut()
        .filter(|token| token.user_id() == user_id)
    {
        token.revoke(at);
        if token.issued_at() >= issued_since && !sessions.contains(&token.session_id()) {
            sessions.push(token.session_id());
        }
    }
    sessions
}

/// The keys of up to `limit` of `entries`, each an expiry and a key, that
/// expired before `before`, those that expired first first.
pub(crate) fn first_expired<K>(
    entries: impl Iterator<Item = (Timestamp, K)>,
    before: Timestamp,
    limit: u32,
) -> Vec<K> {
    let mut expired: Vec<_> = entries
        .filter(|(expires_at, _)| *expires_at < before)
        .collect();
    expired.sort_by_key(|(expires_at, _)| *expires_at);
    expired
        .into_iter()
        .take(limit as usize)
        .map(|(_, key)| key)
        .collect()
}

/// [`OneTimeTokenRepository`] kept in memory.
#[derive(Debug, Clone, Default)]
pub struct InMemoryOneTimeTokenRepository {
    tokens: Shared<TokenHash, OneTimeToken>,
    credentials: InMemoryCredentialRepository,
    refresh: InMemoryRefreshTokenRepository,
}

impl InMemoryOneTimeTokenRepository {
    pub fn new(
        credentials: InMemoryCredentialRepository,
        refresh: InMemoryRefreshTokenRepository,
    ) -> Self {
        Self {
            credentials,
            refresh,
            ..Self::default()
        }
    }
}

#[async_trait]
impl OneTimeTokenRepository for InMemoryOneTimeTokenRepository {
    async fn insert(&self, token: &OneTimeToken) -> Result<(), AppError> {
        let mut tokens = lock(&self.tokens);
        if tokens.contains_key(token.hash()) {
            return Err(AppError::internal("duplicate one-time token hash"));
        }
        tokens.insert(*token.hash(), token.clone());
        Ok(())
    }

    async fn find(&self, hash: &TokenHash) -> Result<Option<OneTimeToken>, AppError> {
        Ok(lock(&self.tokens).get(hash).cloned())
    }

    async fn mark_used(&self, hash: &TokenHash, at: Timestamp) -> Result<bool, AppError> {
        Ok(lock(&self.tokens)
            .get_mut(hash)
            .is_some_and(|token| token.mark_used(at)))
    }

    async fn claim_for_reset(
        &self,
        hash: &TokenHash,
        at: Timestamp,
    ) -> Result<Option<Uuid>, AppError> {
        let mut links = lock(&self.tokens);
        let Some(link) = links.get_mut(hash) else {
            return Ok(None);
        };
        if !link.is_usable_for(TokenPurpose::ResetPassword, at) {
            return Ok(None);
        }
        let user_id = link.user_id();
        // Spend the link before returning, so the costly hash that follows
        // cannot be started twice for one link.
        link.mark_used(at);
        Ok(Some(user_id))
    }

    async fn complete_reset(
        &self,
        hash: &TokenHash,
        user_id: Uuid,
        password: PasswordHash,
        at: Timestamp,
        issued_since: Timestamp,
    ) -> Result<Option<Vec<SessionId>>, AppError> {
        // Every map stays locked from the check of the link to the end, as
        // the user's lock is held in Postgres: an erasure deletes the links
        // either before the check, and nothing is written, or after the
        // writes, and then the password written.
        let mut links = lock(&self.tokens);
        let mut credentials = lock(&self.credentials.credentials);
        let mut refresh = lock(&self.refresh.tokens);
        let kept = links.get(hash).is_some_and(|link| {
            link.user_id() == user_id && link.purpose() == TokenPurpose::ResetPassword
        });
        if !kept {
            return Ok(None);
        }
        use std::collections::hash_map::Entry;
        let credential = match credentials.entry(user_id) {
            Entry::Occupied(entry) => {
                let credential = entry.into_mut();
                credential.change_password(password, at);
                credential
            }
            Entry::Vacant(entry) => entry.insert(Credential::new(user_id, password, at)),
        };
        credential.verify_email(at);
        // The user's other reset links go, claimed by a reset still in
        // flight or not: that reset then finds no link and writes nothing,
        // so the first reset to complete is the one that sets the password.
        links.retain(|key, link| {
            key == hash
                || link.user_id() != user_id
                || link.purpose() != TokenPurpose::ResetPassword
        });
        Ok(Some(revoke_every_session(
            &mut refresh,
            user_id,
            at,
            issued_since,
        )))
    }

    async fn change_password(
        &self,
        asking: SessionId,
        current: &PasswordHash,
        new: PasswordHash,
        first: &RefreshToken,
        issued_since: Timestamp,
    ) -> Result<PasswordChange, AppError> {
        let (user_id, at) = (first.user_id(), first.issued_at());
        // Every map stays locked to the end, in the order that a reset
        // locks them, as the user's lock is held in Postgres.
        let mut links = lock(&self.tokens);
        let mut credentials = lock(&self.credentials.credentials);
        let mut refresh = lock(&self.refresh.tokens);
        let Some(credential) = credentials
            .get_mut(&user_id)
            .filter(|credential| credential.password_hash() == current)
        else {
            return Ok(PasswordChange::OtherHash);
        };
        let mut of_it = refresh
            .values()
            .filter(|token| token.user_id() == user_id && token.session_id() == asking);
        // A session's tokens are revoked together, so any one tells.
        if of_it
            .next()
            .is_none_or(|token| token.revoked_at().is_some())
        {
            return Ok(PasswordChange::SignedOut);
        }
        // On a copy, so that a first token that cannot be stored leaves
        // everything as it was, as a transaction does.
        let mut after = refresh.clone();
        let ended = revoke_every_session(&mut after, user_id, at, issued_since);
        // After the others end, so that it is neither revoked nor returned.
        insert_refresh_token(&mut after, first)?;
        credential.change_password(new, at);
        // Claimed by a reset still in flight or not: that reset then finds
        // no link, and writes nothing.
        links.retain(|_, link| {
            link.user_id() != user_id || link.purpose() != TokenPurpose::ResetPassword
        });
        *refresh = after;
        Ok(PasswordChange::Done { ended })
    }

    async fn delete_all_and_end_sessions(
        &self,
        user_id: Uuid,
        at: Timestamp,
        issued_since: Timestamp,
    ) -> Result<Vec<SessionId>, AppError> {
        // Both maps stay locked to the end, in the order that a reset locks
        // them, as the user's lock is held in Postgres.
        let mut links = lock(&self.tokens);
        let mut refresh = lock(&self.refresh.tokens);
        links.retain(|_, link| link.user_id() != user_id);
        Ok(revoke_every_session(
            &mut refresh,
            user_id,
            at,
            issued_since,
        ))
    }

    async fn invalidate_all(
        &self,
        user_id: Uuid,
        purpose: TokenPurpose,
        at: Timestamp,
    ) -> Result<(), AppError> {
        lock(&self.tokens)
            .values_mut()
            .filter(|token| token.user_id() == user_id && token.purpose() == purpose)
            .for_each(|token| {
                token.mark_used(at);
            });
        Ok(())
    }

    async fn delete_all(&self, user_id: Uuid) -> Result<(), AppError> {
        lock(&self.tokens).retain(|_, token| token.user_id() != user_id);
        Ok(())
    }

    async fn delete_expired(&self, before: Timestamp, limit: u32) -> Result<u64, AppError> {
        let mut tokens = lock(&self.tokens);
        let expired = first_expired(
            tokens
                .values()
                .map(|token| (token.expires_at(), *token.hash())),
            before,
            limit,
        );
        for hash in &expired {
            tokens.remove(hash);
        }
        Ok(expired.len() as u64)
    }
}

/// [`ExternalIdentityRepository`] kept in memory.
#[derive(Debug, Clone, Default)]
pub struct InMemoryExternalIdentityRepository {
    links: Shared<ExternalIdentity, Uuid>,
}

#[async_trait]
impl ExternalIdentityRepository for InMemoryExternalIdentityRepository {
    async fn find(&self, identity: &ExternalIdentity) -> Result<Option<Uuid>, AppError> {
        Ok(lock(&self.links).get(identity).copied())
    }

    async fn link(
        &self,
        identity: &ExternalIdentity,
        user_id: Uuid,
        _at: Timestamp,
    ) -> Result<Uuid, AppError> {
        Ok(*lock(&self.links).entry(identity.clone()).or_insert(user_id))
    }

    async fn unlink_all(&self, user_id: Uuid) -> Result<(), AppError> {
        lock(&self.links).retain(|_, linked| *linked != user_id);
        Ok(())
    }
}
