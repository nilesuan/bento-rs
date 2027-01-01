//! The contracts of the identity stores, each run against both of its
//! adapters: the in-memory one, and the Postgres one against a real
//! database (ignored by default; see
//! `modules/users/infrastructure/tests/contract.rs`).

use std::time::Duration;

use identity_domain::{
    AppAddress, AppName, ChangeLog, ClientSecret, ClientSecretRepository, CodeChallenge,
    ConnectedApp, ConnectedAppRepository, Connection, Credential, CredentialRepository, Exchange,
    ExternalIdentity, ExternalIdentityRepository, OneTimeToken, OneTimeTokenRepository,
    PasswordChange, PasswordHash, RefreshToken, RefreshTokenRepository, RefreshTokenState,
    ReturnAddress, Revocation, SecretToken, ServiceAccount, ServiceAccountRepository, SessionId,
    StoredConnectedApp, TokenPurpose,
    authorization::{CREATE_SERVICE_ACCOUNT, DELETE_SERVICE_ACCOUNT},
};
use identity_infrastructure::{
    ENCRYPTED, InMemoryConnectedAppRepository, InMemoryCredentialRepository,
    InMemoryExternalIdentityRepository, InMemoryOneTimeTokenRepository,
    InMemoryRefreshTokenRepository, InMemoryServiceAccountStore, PgConnectedAppRepository,
    PgCredentialRepository, PgExternalIdentityRepository, PgOneTimeTokenRepository,
    PgRefreshTokenRepository, PgServiceAccountStore, SIGNED,
};
use kernel::{
    Action, Actor, AppError, Change, ChangeFilter, Clock, CursorKey as _, PageRequest, SystemClock,
    TimeAndId, TimeDelta, Timestamp,
};
use platform::{
    config::EncryptionMode::{self, Both, Off, On},
    crypto::{ModuleKeys, Protected},
    database::Database,
    testing::{module_keys, with_read_only_reader},
};
use sqlx::{PgPool, postgres::PgPoolOptions};
use uuid::Uuid;

/// What each Postgres store takes: `pool`'s database, and the module's keys
/// there with `APP_ENCRYPTION` set to `mode`.
async fn postgres(pool: PgPool, mode: EncryptionMode) -> (Database, ModuleKeys) {
    let protected = Protected {
        encrypted: ENCRYPTED,
        signed: SIGNED,
    };
    let keys = module_keys(&pool, "identity", protected, mode).await;
    (with_read_only_reader(pool), keys)
}

/// `pool`'s database, with a reader where nobody answers: neither the list of
/// revoked tokens nor the counts of attempts may go by a replica, which may
/// be behind.
fn by_the_writer_alone(pool: PgPool) -> Database {
    let nowhere = PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(100))
        .connect_lazy("postgres://localhost:1/nowhere");
    Database::new(pool, nowhere.expect("a database's URL"))
}

async fn credentials(pool: PgPool, mode: EncryptionMode) -> PgCredentialRepository {
    let (db, keys) = postgres(pool, mode).await;
    PgCredentialRepository::new(db, keys)
}

async fn refresh_tokens(pool: PgPool, mode: EncryptionMode) -> PgRefreshTokenRepository {
    let (db, keys) = postgres(pool, mode).await;
    PgRefreshTokenRepository::new(db, keys)
}

async fn one_time_tokens(pool: PgPool, mode: EncryptionMode) -> PgOneTimeTokenRepository {
    let (db, keys) = postgres(pool, mode).await;
    PgOneTimeTokenRepository::new(db, keys)
}

async fn external_identities(pool: PgPool, mode: EncryptionMode) -> PgExternalIdentityRepository {
    let (db, keys) = postgres(pool, mode).await;
    PgExternalIdentityRepository::new(db, keys)
}

async fn service_accounts(pool: PgPool, mode: EncryptionMode) -> PgServiceAccountStore {
    let (db, keys) = postgres(pool, mode).await;
    PgServiceAccountStore::new(db, keys)
}

async fn connected_apps(pool: PgPool, mode: EncryptionMode) -> PgConnectedAppRepository {
    let (db, keys) = postgres(pool, mode).await;
    PgConnectedAppRepository::new(db, keys)
}

async fn credentials_round_trip(store: &dyn CredentialRepository) {
    let now = SystemClock.now();
    let user_id = Uuid::now_v7();
    let mut credential = Credential::new(user_id, PasswordHash::from_phc("$argon2id$one"), now);
    assert!(store.insert(&credential).await.expect("insert"));

    let mut late = credential.clone();
    late.change_password(PasswordHash::from_phc("$argon2id$two"), now);
    assert!(
        !store.insert(&late).await.expect("insert again"),
        "a second insert must not replace the stored credential"
    );
    store
        .verify_email(user_id, now)
        .await
        .expect("verify current password");
    credential.verify_email(now);

    assert_eq!(store.find(user_id).await.expect("find"), Some(credential));
    assert_eq!(store.find(Uuid::now_v7()).await.expect("find"), None);
}

async fn a_password_hash_is_replaced_only_while_it_is_the_one_named(
    store: &dyn CredentialRepository,
) {
    let now = SystemClock.now();
    let later = now + TimeDelta::hours(1);
    let phc = |phc: &str| PasswordHash::from_phc(phc);
    let (ada, bob) = (Uuid::now_v7(), Uuid::now_v7());
    for user_id in [ada, bob] {
        let credential = Credential::new(user_id, phc("$argon2id$one"), now);
        assert!(store.insert(&credential).await.expect("insert"));
    }
    let mut expected = store.find(ada).await.expect("find").expect("stored");
    store.verify_email(ada, now).await.expect("verify");
    expected.verify_email(now);

    let replaced = store
        .replace_password_hash(ada, &phc("$argon2id$one"), phc("$argon2id$two"), later)
        .await
        .expect("replace");
    assert!(replaced);
    expected.change_password(phc("$argon2id$two"), later);
    assert_eq!(
        store.find(ada).await.expect("find").as_ref(),
        Some(&expected),
        "the hash and the time it changed, and nothing else"
    );

    let replaced = store
        .replace_password_hash(ada, &phc("$argon2id$one"), phc("$argon2id$three"), now)
        .await
        .expect("replace a hash that has changed");
    assert!(!replaced, "whoever read the first hash comes too late");
    assert_eq!(store.find(ada).await.expect("find"), Some(expected));
    let bobs = store.find(bob).await.expect("find").expect("stored");
    assert_eq!(bobs.password_hash().as_str(), "$argon2id$one");

    store.delete(ada).await.expect("delete");
    let replaced = store
        .replace_password_hash(ada, &phc("$argon2id$two"), phc("$argon2id$three"), later)
        .await
        .expect("replace a hash that is gone");
    assert!(!replaced);
    assert_eq!(
        store.find(ada).await.expect("find"),
        None,
        "a deleted password does not come back"
    );
}

async fn refresh_tokens_rotate_and_revoke(store: &dyn RefreshTokenRepository) {
    let now = SystemClock.now();
    let user_id = Uuid::now_v7();
    let session = SessionId::new();
    let issue = |session| {
        RefreshToken::issue(
            SecretToken::generate().hash(),
            session,
            user_id,
            now,
            TimeDelta::days(30),
        )
    };
    let first = issue(session);
    let second = issue(session);
    let other_session = issue(SessionId::new());
    for token in [&first, &second, &other_session] {
        store.insert(token).await.expect("insert");
    }
    assert!(store.insert(&first).await.is_err(), "hashes are unique");

    assert_eq!(
        store.find(first.hash()).await.expect("find"),
        Some(first.clone())
    );
    assert!(store.mark_used(first.hash(), now).await.expect("mark used"));
    assert!(
        !store
            .mark_used(first.hash(), now)
            .await
            .expect("mark used again")
    );
    let used = store
        .find(first.hash())
        .await
        .expect("find")
        .expect("stored");
    assert_eq!(used.state(now), RefreshTokenState::Used);

    let end = async |session| store.revoke_session(session, now).await.expect("revoke");
    assert!(end(session).await, "this call ended it");
    assert!(!end(session).await, "it had ended");
    assert!(!end(SessionId::new()).await, "a session that is not known");
    assert!(store.insert(&issue(session)).await.is_err());
    let revoked = store
        .find(second.hash())
        .await
        .expect("find")
        .expect("stored");
    assert_eq!(revoked.state(now), RefreshTokenState::Revoked);
    assert!(
        !store
            .mark_used(second.hash(), now)
            .await
            .expect("mark revoked")
    );
    let untouched = store
        .find(other_session.hash())
        .await
        .expect("find")
        .expect("stored");
    assert_eq!(untouched.state(now), RefreshTokenState::Active);
}

/// Where `token` stands in `store`.
async fn state(
    store: &dyn RefreshTokenRepository,
    token: &RefreshToken,
    now: Timestamp,
) -> RefreshTokenState {
    let stored = store.find(token.hash()).await.expect("find");
    stored.expect("stored").state(now)
}

/// The sessions in an order of their own, for a store that promises none.
fn by_id(mut sessions: Vec<SessionId>) -> Vec<SessionId> {
    sessions.sort_by_key(|session| session.as_uuid());
    sessions
}

/// Whether the change was made.
fn is_done(change: &PasswordChange) -> bool {
    matches!(change, PasswordChange::Done { .. })
}

/// The sessions that a change of a password, which was made, says ended.
fn ended_by(change: PasswordChange) -> Vec<SessionId> {
    let ended = match change {
        PasswordChange::Done { ended } => Some(ended),
        PasswordChange::OtherHash | PasswordChange::SignedOut => None,
    };
    ended.expect("the change was made")
}

async fn signing_out_elsewhere_ends_every_session_but_one(store: &dyn RefreshTokenRepository) {
    let now = SystemClock.now();
    // The time before which every access token has expired.
    let since = now - TimeDelta::minutes(61);
    let ada = Uuid::now_v7();
    let [here, there, idle, ended] = [(); 4].map(|()| SessionId::new());
    let used_here = refresh_token(ada, here, now);
    let live_here = refresh_token(ada, here, now);
    let used_there = refresh_token(ada, there, now);
    let live_there = refresh_token(ada, there, now);
    let idle_since = refresh_token(ada, idle, since - TimeDelta::seconds(1));
    let ended_lately = refresh_token(ada, ended, since);
    let someone_elses = refresh_token(Uuid::now_v7(), SessionId::new(), now);
    for token in [
        &used_here,
        &live_here,
        &used_there,
        &live_there,
        &idle_since,
        &ended_lately,
        &someone_elses,
    ] {
        store.insert(token).await.expect("insert");
    }
    for used in [&used_here, &used_there] {
        assert!(store.mark_used(used.hash(), now).await.expect("mark used"));
    }
    store.revoke_session(ended, now).await.expect("end one");

    let others = store
        .revoke_others(ada, here, now, since)
        .await
        .expect("revoke the others")
        .expect("this one goes on");

    // The idle one ends too, but its access tokens have expired.
    assert_eq!(others.ended, [there]);
    assert_eq!(others.ended_before, [ended]);
    for token in [&used_there, &live_there, &idle_since, &ended_lately] {
        assert_eq!(state(store, token, now).await, RefreshTokenState::Revoked);
    }
    assert_eq!(state(store, &used_here, now).await, RefreshTokenState::Used);
    for token in [&live_here, &someone_elses] {
        assert_eq!(state(store, token, now).await, RefreshTokenState::Active);
    }
    let next = |session| refresh_token(ada, session, now);
    assert!(store.insert(&next(there)).await.is_err(), "it has ended");
    store.insert(&next(here)).await.expect("this one goes on");

    let again = store
        .revoke_others(ada, here, now, since)
        .await
        .expect("revoke the others again")
        .expect("this one goes on");
    assert_eq!(again.ended, []);
    assert_eq!(by_id(again.ended_before), by_id(vec![there, ended]));
}

async fn signing_out_elsewhere_needs_a_session_of_the_user_that_goes_on(
    store: &dyn RefreshTokenRepository,
) {
    let now = SystemClock.now();
    let ada = Uuid::now_v7();
    let goes_on = refresh_token(ada, SessionId::new(), now);
    let ended = refresh_token(ada, SessionId::new(), now);
    let someone_elses = refresh_token(Uuid::now_v7(), SessionId::new(), now);
    for token in [&goes_on, &ended, &someone_elses] {
        store.insert(token).await.expect("insert");
    }
    let end = store.revoke_session(ended.session_id(), now);
    end.await.expect("end one");

    for (user, keep, case) in [
        (ada, ended.session_id(), "one that has ended"),
        (ada, SessionId::new(), "one that is not known"),
        (ada, someone_elses.session_id(), "someone else's"),
        (Uuid::now_v7(), goes_on.session_id(), "a stranger's call"),
    ] {
        let others = store.revoke_others(user, keep, now, now).await;
        assert_eq!(others.expect("revoke the others"), None, "{case}");
    }

    for token in [&goes_on, &someone_elses] {
        assert_eq!(state(store, token, now).await, RefreshTokenState::Active);
    }
}

async fn of_the_calls_that_use_a_refresh_token_at_once_one_does(
    store: &dyn RefreshTokenRepository,
) {
    let now = SystemClock.now();
    for _ in 0..20 {
        let token = refresh_token(Uuid::now_v7(), SessionId::new(), now);
        store.insert(&token).await.expect("insert");

        let mark = || store.mark_used(token.hash(), now);
        let (first, second, third) = tokio::join!(mark(), mark(), mark());

        let used = [first, second, third].map(|used| used.expect("mark used"));
        assert_eq!(used.iter().filter(|used| **used).count(), 1);
    }
}

async fn of_the_calls_that_end_a_session_at_once_one_says_that_it_did(
    store: &dyn RefreshTokenRepository,
) {
    let now = SystemClock.now();
    for _ in 0..20 {
        let session = SessionId::new();
        let user = Uuid::now_v7();
        for _ in 0..2 {
            let token = refresh_token(user, session, now);
            store.insert(&token).await.expect("insert");
        }

        let end = || store.revoke_session(session, now);
        let (first, second, third) = tokio::join!(end(), end(), end());

        let ended = [first, second, third].map(|ended| ended.expect("end it"));
        assert_eq!(ended.iter().filter(|ended| **ended).count(), 1);
    }
}

async fn of_two_sessions_that_sign_out_elsewhere_at_once_one_goes_on(
    store: &dyn RefreshTokenRepository,
) {
    let now = SystemClock.now();
    for _ in 0..20 {
        let user = Uuid::now_v7();
        let one = refresh_token(user, SessionId::new(), now);
        let other = refresh_token(user, SessionId::new(), now);
        for token in [&one, &other] {
            store.insert(token).await.expect("insert");
        }

        let (first, second) = tokio::join!(
            store.revoke_others(user, one.session_id(), now, now),
            store.revoke_others(user, other.session_id(), now, now),
        );

        let mut going_on = 0;
        for (token, others) in [(&one, first), (&other, second)] {
            let stays = others.expect("revoke the others").is_some();
            let active = state(store, token, now).await == RefreshTokenState::Active;
            assert_eq!(active, stays, "the one whose call ended the other");
            going_on += usize::from(active);
        }
        assert_eq!(going_on, 1);
    }
}

async fn expired_refresh_tokens_are_deleted_a_batch_at_a_time(store: &dyn RefreshTokenRepository) {
    let now = SystemClock.now();
    let user_id = Uuid::now_v7();
    let session = SessionId::new();
    // Each lives 30 days from when it was issued, `days_ago`.
    let issued = |days_ago| {
        RefreshToken::issue(
            SecretToken::generate().hash(),
            session,
            user_id,
            now - TimeDelta::days(days_ago),
            TimeDelta::days(30),
        )
    };
    let (oldest, older, lately, live) = (issued(40), issued(35), issued(31), issued(0));
    for token in [&lately, &oldest, &live, &older] {
        store.insert(token).await.expect("insert");
    }
    let before = now - TimeDelta::days(2);

    assert_eq!(store.delete_expired(before, 1).await.expect("delete"), 1);
    assert_eq!(
        store.find(oldest.hash()).await.expect("find"),
        None,
        "the first to expire goes first"
    );
    assert!(store.find(older.hash()).await.expect("find").is_some());
    assert_eq!(store.delete_expired(before, 10).await.expect("delete"), 1);
    assert_eq!(store.delete_expired(before, 10).await.expect("delete"), 0);
    for kept in [&lately, &live] {
        assert_eq!(
            store.find(kept.hash()).await.expect("find"),
            Some(kept.clone())
        );
    }

    // A revoked session stays revoked while any of its tokens is kept.
    store
        .revoke_session(session, now)
        .await
        .expect("revoke the session");
    assert_eq!(store.delete_expired(now, 10).await.expect("delete"), 1);
    assert!(store.find(live.hash()).await.expect("find").is_some());
    assert!(
        store.insert(&issued(0)).await.is_err(),
        "the session is still revoked"
    );
}

async fn one_time_tokens_work_once(store: &dyn OneTimeTokenRepository) {
    let now = SystemClock.now();
    let user_id = Uuid::now_v7();
    let issue =
        |purpose| OneTimeToken::issue(SecretToken::generate().hash(), user_id, purpose, now);
    let verify = issue(TokenPurpose::VerifyEmail);
    let reset = issue(TokenPurpose::ResetPassword);
    let older_reset = issue(TokenPurpose::ResetPassword);
    for token in [&verify, &reset, &older_reset] {
        store.insert(token).await.expect("insert");
    }

    assert_eq!(
        store.find(verify.hash()).await.expect("find"),
        Some(verify.clone())
    );
    assert!(store.mark_used(reset.hash(), now).await.expect("mark used"));
    assert!(
        !store
            .mark_used(reset.hash(), now)
            .await
            .expect("mark used again")
    );

    store
        .invalidate_all(user_id, TokenPurpose::ResetPassword, now)
        .await
        .expect("invalidate");
    let older = store
        .find(older_reset.hash())
        .await
        .expect("find")
        .expect("stored");
    assert!(!older.is_usable_for(TokenPurpose::ResetPassword, now));
    let other_purpose = store
        .find(verify.hash())
        .await
        .expect("find")
        .expect("stored");
    assert!(other_purpose.is_usable_for(TokenPurpose::VerifyEmail, now));
}

async fn of_the_calls_that_use_a_link_at_once_one_does(store: &dyn OneTimeTokenRepository) {
    let now = SystemClock.now();
    for _ in 0..20 {
        let user = Uuid::now_v7();
        let verify = link(user, TokenPurpose::VerifyEmail, now);
        let reset = link(user, TokenPurpose::ResetPassword, now);
        for link in [&verify, &reset] {
            store.insert(link).await.expect("insert");
        }

        let mark = || store.mark_used(verify.hash(), now);
        let marked = tokio::join!(mark(), mark(), mark());
        let claim = || store.claim_for_reset(reset.hash(), now);
        let claimed = tokio::join!(claim(), claim(), claim());

        let marked = <[_; 3]>::from(marked).map(|used| used.expect("mark used"));
        assert_eq!(marked.iter().filter(|used| **used).count(), 1);
        let claimed = <[_; 3]>::from(claimed).map(|user| user.expect("claim"));
        assert_eq!(claimed.into_iter().flatten().collect::<Vec<_>>(), [user]);
    }
}

async fn claiming_a_reset_link_spends_it(store: &dyn OneTimeTokenRepository) {
    let now = SystemClock.now();
    let user_id = Uuid::now_v7();
    let issue =
        |purpose| OneTimeToken::issue(SecretToken::generate().hash(), user_id, purpose, now);
    let reset = issue(TokenPurpose::ResetPassword);
    let verify = issue(TokenPurpose::VerifyEmail);
    let expired = issue(TokenPurpose::ResetPassword);
    for token in [&reset, &verify, &expired] {
        store.insert(token).await.expect("insert");
    }

    // The first claim spends a usable reset link and returns its user.
    assert_eq!(
        store
            .claim_for_reset(reset.hash(), now)
            .await
            .expect("claim"),
        Some(user_id)
    );
    // A spent link cannot be claimed again, so one link starts one hash.
    assert_eq!(
        store
            .claim_for_reset(reset.hash(), now)
            .await
            .expect("claim again"),
        None
    );

    // A link of another purpose, an expired link, and an unknown link are
    // not reset links to claim, and none is spent.
    assert_eq!(
        store
            .claim_for_reset(verify.hash(), now)
            .await
            .expect("verify link"),
        None
    );
    assert_eq!(
        store
            .claim_for_reset(expired.hash(), expired.expires_at())
            .await
            .expect("expired link"),
        None
    );
    let unknown = SecretToken::generate().hash();
    assert_eq!(
        store
            .claim_for_reset(&unknown, now)
            .await
            .expect("unknown link"),
        None
    );
}

async fn completing_a_reset_spends_the_users_reset_links(store: &dyn OneTimeTokenRepository) {
    let now = SystemClock.now();
    let user_id = Uuid::now_v7();
    let issue =
        |purpose| OneTimeToken::issue(SecretToken::generate().hash(), user_id, purpose, now);
    let claimed = issue(TokenPurpose::ResetPassword);
    let in_flight = issue(TokenPurpose::ResetPassword);
    let unused = issue(TokenPurpose::ResetPassword);
    let verify = issue(TokenPurpose::VerifyEmail);
    let someone_elses = OneTimeToken::issue(
        SecretToken::generate().hash(),
        Uuid::now_v7(),
        TokenPurpose::ResetPassword,
        now,
    );
    for token in [&claimed, &in_flight, &unused, &verify, &someone_elses] {
        store.insert(token).await.expect("insert");
    }

    for link in [&claimed, &in_flight] {
        assert_eq!(
            store
                .claim_for_reset(link.hash(), now)
                .await
                .expect("claim"),
            Some(user_id)
        );
    }
    let sessions = store
        .complete_reset(
            claimed.hash(),
            user_id,
            PasswordHash::from_phc("$argon2id$done"),
            now,
            now,
        )
        .await
        .expect("complete")
        .expect("the claimed link is kept");
    assert_eq!(sessions, [], "she has no session");

    // Completing a reset spends the user's reset links: the claimed one
    // stays, spent, and every other is deleted, claimed by a reset still in
    // flight or not, so that none starts another hash, and none completes
    // another reset.
    assert!(
        !store
            .find(claimed.hash())
            .await
            .expect("find")
            .expect("stored")
            .is_usable_for(TokenPurpose::ResetPassword, now)
    );
    for link in [&in_flight, &unused] {
        assert!(
            store.find(link.hash()).await.expect("find").is_none(),
            "her other reset links are deleted"
        );
    }
    for (link, purpose) in [
        (&verify, TokenPurpose::VerifyEmail),
        (&someone_elses, TokenPurpose::ResetPassword),
    ] {
        assert!(
            store
                .find(link.hash())
                .await
                .expect("find")
                .expect("stored")
                .is_usable_for(purpose, now),
            "her link of another purpose, and another user's, stay"
        );
    }
}

async fn expired_one_time_tokens_are_deleted_a_batch_at_a_time(store: &dyn OneTimeTokenRepository) {
    let now = SystemClock.now();
    let user_id = Uuid::now_v7();
    // A reset link lives an hour, an address's 48 hours.
    let issued = |purpose, hours_ago| {
        OneTimeToken::issue(
            SecretToken::generate().hash(),
            user_id,
            purpose,
            now - TimeDelta::hours(hours_ago),
        )
    };
    let oldest = issued(TokenPurpose::ResetPassword, 30);
    let older = issued(TokenPurpose::VerifyEmail, 72);
    let lately = issued(TokenPurpose::ResetPassword, 2);
    let live = issued(TokenPurpose::VerifyEmail, 0);
    for token in [&lately, &older, &live, &oldest] {
        store.insert(token).await.expect("insert");
    }
    assert!(
        store
            .mark_used(older.hash(), now - TimeDelta::hours(71))
            .await
            .expect("use")
    );
    let before = now - TimeDelta::minutes(90);

    assert_eq!(store.delete_expired(before, 1).await.expect("delete"), 1);
    assert_eq!(
        store.find(oldest.hash()).await.expect("find"),
        None,
        "the first to expire goes first"
    );
    assert!(store.find(older.hash()).await.expect("find").is_some());
    assert_eq!(
        store.delete_expired(before, 10).await.expect("delete"),
        1,
        "used or not"
    );
    assert_eq!(store.delete_expired(before, 10).await.expect("delete"), 0);
    for kept in [&lately, &live] {
        assert_eq!(
            store.find(kept.hash()).await.expect("find"),
            Some(kept.clone())
        );
    }
}

/// The stores that a password reset, a change of password and a corrected
/// address read and change: the links, whose `complete_reset`,
/// `change_password` and `delete_all_and_end_sessions` write the others too,
/// each in one transaction, and the passwords and the sessions, to see what it
/// wrote. Each adapter keeps the three in one store.
struct PasswordStores {
    links: Box<dyn OneTimeTokenRepository>,
    credentials: Box<dyn CredentialRepository>,
    sessions: Box<dyn RefreshTokenRepository>,
}

impl PasswordStores {
    fn in_memory() -> Self {
        let credentials = InMemoryCredentialRepository::default();
        let sessions = InMemoryRefreshTokenRepository::default();
        Self {
            links: Box::new(InMemoryOneTimeTokenRepository::new(
                credentials.clone(),
                sessions.clone(),
            )),
            credentials: Box::new(credentials),
            sessions: Box::new(sessions),
        }
    }

    async fn postgres(pool: PgPool, mode: EncryptionMode) -> Self {
        Self {
            links: Box::new(one_time_tokens(pool.clone(), mode).await),
            credentials: Box::new(credentials(pool.clone(), mode).await),
            sessions: Box::new(refresh_tokens(pool, mode).await),
        }
    }

    /// A reset link of `user_id`'s, issued at `now` and claimed.
    async fn claimed_link(&self, user_id: Uuid, now: Timestamp) -> OneTimeToken {
        let link = OneTimeToken::issue(
            SecretToken::generate().hash(),
            user_id,
            TokenPurpose::ResetPassword,
            now,
        );
        self.links.insert(&link).await.expect("insert");
        assert_eq!(
            self.links
                .claim_for_reset(link.hash(), now)
                .await
                .expect("claim"),
            Some(user_id)
        );
        link
    }

    async fn state(&self, token: &RefreshToken, now: Timestamp) -> RefreshTokenState {
        state(&*self.sessions, token, now).await
    }

    /// Whether the link is kept, used or not.
    async fn keeps(&self, link: &OneTimeToken) -> bool {
        self.links.find(link.hash()).await.expect("find").is_some()
    }

    /// A user with a password, whose hash is `$argon2id$old`, a session that
    /// began at `now`, and a reset link that nobody has followed.
    async fn user(&self, now: Timestamp) -> User {
        let credential = Credential::new(Uuid::now_v7(), PasswordHash::from_phc(OLD), now);
        assert!(self.credentials.insert(&credential).await.expect("insert"));
        let session = refresh_token(credential.user_id(), SessionId::new(), now);
        self.sessions.insert(&session).await.expect("insert");
        let link = link(credential.user_id(), TokenPurpose::ResetPassword, now);
        self.links.insert(&link).await.expect("insert");
        User {
            credential,
            session,
            link,
        }
    }

    /// Whether everything of the user's is as [`user`](Self::user) made it.
    async fn left_alone(&self, user: &User, now: Timestamp) -> bool {
        let id = user.credential.user_id();
        self.credentials.find(id).await.expect("find").as_ref() == Some(&user.credential)
            && self.state(&user.session, now).await == RefreshTokenState::Active
            && self
                .links
                .find(user.link.hash())
                .await
                .expect("find")
                .as_ref()
                == Some(&user.link)
    }
}

/// What a user has as [`PasswordStores::user`] makes them.
struct User {
    credential: Credential,
    session: RefreshToken,
    link: OneTimeToken,
}

const OLD: &str = "$argon2id$old";
const NEW: &str = "$argon2id$new";

/// The token of an email link to `user_id`, issued at `issued_at`.
fn link(user_id: Uuid, purpose: TokenPurpose, issued_at: Timestamp) -> OneTimeToken {
    OneTimeToken::issue(SecretToken::generate().hash(), user_id, purpose, issued_at)
}

/// A refresh token of `user_id`'s, in `session`, issued at `issued_at`.
fn refresh_token(user_id: Uuid, session: SessionId, issued_at: Timestamp) -> RefreshToken {
    RefreshToken::issue(
        SecretToken::generate().hash(),
        session,
        user_id,
        issued_at,
        TimeDelta::days(30),
    )
}

async fn a_reset_writes_nothing_once_its_link_is_deleted(stores: &PasswordStores) {
    let now = SystemClock.now();
    let user_id = Uuid::now_v7();
    let password = Credential::new(user_id, PasswordHash::from_phc("$argon2id$old"), now);
    assert!(stores.credentials.insert(&password).await.expect("insert"));
    let session = refresh_token(user_id, SessionId::new(), now);
    stores.sessions.insert(&session).await.expect("insert");
    let claimed = stores.claimed_link(user_id, now).await;

    // While the new password is hashed, her links are deleted, as her
    // erasure deletes them; then a link is saved, which a reset that wrote
    // would spend.
    stores
        .links
        .delete_all(user_id)
        .await
        .expect("delete her links");
    let saved_since = OneTimeToken::issue(
        SecretToken::generate().hash(),
        user_id,
        TokenPurpose::ResetPassword,
        now,
    );
    stores.links.insert(&saved_since).await.expect("insert");

    assert_eq!(
        stores
            .links
            .complete_reset(
                claimed.hash(),
                user_id,
                PasswordHash::from_phc("$argon2id$new"),
                now,
                now,
            )
            .await
            .expect("complete"),
        None,
        "its link is gone"
    );
    assert_eq!(
        stores.credentials.find(user_id).await.expect("find"),
        Some(password),
        "her password stays as it was"
    );
    assert!(
        stores
            .links
            .find(saved_since.hash())
            .await
            .expect("find")
            .expect("stored")
            .is_usable_for(TokenPurpose::ResetPassword, now),
        "no link is spent"
    );
    assert_eq!(
        stores.state(&session, now).await,
        RefreshTokenState::Active,
        "no session ends"
    );
}

async fn a_reset_completes_only_with_a_reset_link_of_its_users(stores: &PasswordStores) {
    let now = SystemClock.now();
    let (ada, bob) = (Uuid::now_v7(), Uuid::now_v7());
    let verify = OneTimeToken::issue(
        SecretToken::generate().hash(),
        ada,
        TokenPurpose::VerifyEmail,
        now,
    );
    stores.links.insert(&verify).await.expect("insert");
    let bobs = stores.claimed_link(bob, now).await;
    let unknown = OneTimeToken::issue(
        SecretToken::generate().hash(),
        ada,
        TokenPurpose::ResetPassword,
        now,
    );

    for (link, what) in [
        (&verify, "a link of another purpose"),
        (&bobs, "another user's reset link"),
        (&unknown, "a link never saved"),
    ] {
        assert_eq!(
            stores
                .links
                .complete_reset(
                    link.hash(),
                    ada,
                    PasswordHash::from_phc("$argon2id$new"),
                    now,
                    now,
                )
                .await
                .expect("complete"),
            None,
            "{what}"
        );
    }
    assert_eq!(stores.credentials.find(ada).await.expect("find"), None);
    assert!(
        stores
            .links
            .find(verify.hash())
            .await
            .expect("find")
            .expect("stored")
            .is_usable_for(TokenPurpose::VerifyEmail, now)
    );
}

async fn a_completed_reset_returns_the_sessions_whose_access_tokens_may_still_work(
    stores: &PasswordStores,
) {
    let now = SystemClock.now();
    // The time before which every access token has expired.
    let since = now - TimeDelta::minutes(61);
    let user_id = Uuid::now_v7();
    let (current, ended, older) = (SessionId::new(), SessionId::new(), SessionId::new());
    let tokens = [
        refresh_token(user_id, current, now),
        refresh_token(user_id, current, now),
        refresh_token(user_id, ended, since),
        refresh_token(user_id, older, since - TimeDelta::seconds(1)),
    ];
    for token in &tokens {
        stores.sessions.insert(token).await.expect("insert");
    }
    stores
        .sessions
        .revoke_session(ended, now)
        .await
        .expect("end a session");
    let someone_elses = refresh_token(Uuid::now_v7(), SessionId::new(), now);
    stores
        .sessions
        .insert(&someone_elses)
        .await
        .expect("insert");
    let link = stores.claimed_link(user_id, now).await;

    let listed = stores
        .links
        .complete_reset(
            link.hash(),
            user_id,
            PasswordHash::from_phc("$argon2id$new"),
            now,
            since,
        )
        .await
        .expect("complete")
        .expect("the link is kept");

    // Each session that issued a token at or after `since` once, ended
    // before or not.
    assert_eq!(by_id(listed), by_id(vec![current, ended]));
    for token in &tokens {
        assert_eq!(
            stores.state(token, now).await,
            RefreshTokenState::Revoked,
            "each of her sessions ends"
        );
    }
    assert_eq!(
        stores.state(&someone_elses, now).await,
        RefreshTokenState::Active,
        "and no one else's"
    );
    let password = stores
        .credentials
        .find(user_id)
        .await
        .expect("find")
        .expect("her new password");
    assert_eq!(password.password_hash().as_str(), "$argon2id$new");
    assert!(password.is_email_verified(), "the link proved her address");
}

async fn of_two_resets_in_flight_the_first_to_complete_writes_alone(stores: &PasswordStores) {
    let now = SystemClock.now();
    for first_claimed_completes_first in [true, false] {
        let user_id = Uuid::now_v7();
        // Two links of hers, each claimed by a reset that is hashing.
        let first = stores.claimed_link(user_id, now).await;
        let second = stores.claimed_link(user_id, now).await;
        let (completes, follows) = if first_claimed_completes_first {
            (&first, &second)
        } else {
            (&second, &first)
        };
        stores
            .links
            .complete_reset(
                completes.hash(),
                user_id,
                PasswordHash::from_phc("$argon2id$one"),
                now,
                now,
            )
            .await
            .expect("complete")
            .expect("its link is kept");
        // Since: a session that her new password began, and a link she
        // asked for.
        let session = refresh_token(user_id, SessionId::new(), now);
        stores.sessions.insert(&session).await.expect("insert");
        let asked_since = OneTimeToken::issue(
            SecretToken::generate().hash(),
            user_id,
            TokenPurpose::ResetPassword,
            now,
        );
        stores.links.insert(&asked_since).await.expect("insert");

        assert_eq!(
            stores
                .links
                .complete_reset(
                    follows.hash(),
                    user_id,
                    PasswordHash::from_phc("$argon2id$two"),
                    now,
                    now,
                )
                .await
                .expect("complete"),
            None,
            "the other completes nothing (the first claimed completes first: \
             {first_claimed_completes_first})"
        );
        assert_eq!(
            stores
                .credentials
                .find(user_id)
                .await
                .expect("find")
                .expect("her password")
                .password_hash()
                .as_str(),
            "$argon2id$one",
            "the first to complete sets her password"
        );
        assert_eq!(
            stores.state(&session, now).await,
            RefreshTokenState::Active,
            "no session ends"
        );
        assert!(
            stores
                .links
                .find(asked_since.hash())
                .await
                .expect("find")
                .expect("stored")
                .is_usable_for(TokenPurpose::ResetPassword, now),
            "no link is spent"
        );
    }
}

async fn a_change_sets_the_password_and_leaves_no_session_but_the_new_one(stores: &PasswordStores) {
    let began = SystemClock.now();
    let now = began + TimeDelta::minutes(5);
    // The time before which every access token has expired.
    let since = now - TimeDelta::minutes(61);
    let ada = stores.user(began).await;
    let id = ada.credential.user_id();
    let (ended, older) = (SessionId::new(), SessionId::new());
    let tokens = [
        refresh_token(id, ada.session.session_id(), now),
        refresh_token(id, ended, since),
        refresh_token(id, older, since - TimeDelta::seconds(1)),
    ];
    for token in &tokens {
        stores.sessions.insert(token).await.expect("insert");
    }
    let sessions = &stores.sessions;
    sessions.revoke_session(ended, now).await.expect("end it");
    let claimed = stores.claimed_link(id, now).await;
    let verify = link(id, TokenPurpose::VerifyEmail, now);
    stores.links.insert(&verify).await.expect("insert");
    let bob = stores.user(began).await;
    let first = refresh_token(id, SessionId::new(), now);

    let asking = ada.session.session_id();
    let (current, new) = (PasswordHash::from_phc(OLD), PasswordHash::from_phc(NEW));
    let changed = stores
        .links
        .change_password(asking, &current, new.clone(), &first, since)
        .await
        .expect("change");

    // Each session that issued a token at or after `since` once, ended
    // before or not, and not the new one.
    let listed = by_id(ended_by(changed));
    assert_eq!(listed, by_id(vec![asking, ended]));
    for token in tokens.iter().chain([&ada.session]) {
        let state = stores.state(token, now).await;
        assert_eq!(state, RefreshTokenState::Revoked, "each session ends");
    }
    let state = stores.state(&first, now).await;
    assert_eq!(state, RefreshTokenState::Active, "the new one goes on");
    let mut changed = ada.credential.clone();
    changed.change_password(new, now);
    assert_eq!(
        stores.credentials.find(id).await.expect("find"),
        Some(changed),
        "the password alone: a change proves no address"
    );
    assert!(!stores.keeps(&ada.link).await, "a reset link");
    assert!(!stores.keeps(&claimed).await, "one that a reset claimed");
    assert!(stores.keeps(&verify).await, "a link to confirm an address");
    assert!(stores.left_alone(&bob, now).await, "someone else");
}

async fn a_change_writes_nothing_over_a_hash_that_it_did_not_check(stores: &PasswordStores) {
    let now = SystemClock.now();
    let ada = stores.user(now).await;
    let asking = ada.session.session_id();
    let nobody = Uuid::now_v7();
    let checked = PasswordHash::from_phc("$argon2id$checked");

    for id in [ada.credential.user_id(), nobody] {
        let first = refresh_token(id, SessionId::new(), now);
        let new = PasswordHash::from_phc(NEW);
        let links = &stores.links;
        let changed = links.change_password(asking, &checked, new, &first, now);
        assert_eq!(changed.await.expect("change"), PasswordChange::OtherHash);
        let stored = stores.sessions.find(first.hash()).await.expect("find");
        assert_eq!(stored, None, "no session begins");
    }

    assert!(stores.left_alone(&ada, now).await);
    let credential = stores.credentials.find(nobody).await.expect("find");
    assert_eq!(credential, None, "none is made where there was none");
}

/// Whoever asks for a change has the access token of a session. Once that one
/// has ended, it does not go on as a new one, whichever others go on.
async fn a_change_whose_session_has_ended_writes_nothing(stores: &PasswordStores) {
    let now = SystemClock.now();
    let ada = stores.user(now).await;
    let id = ada.credential.user_id();
    let bob = stores.user(now).await;
    let ended = refresh_token(id, SessionId::new(), now);
    stores.sessions.insert(&ended).await.expect("insert");
    let revoked = stores.sessions.revoke_session(ended.session_id(), now);
    assert!(revoked.await.expect("end it"));
    let first = refresh_token(id, SessionId::new(), now);
    let (current, new) = (PasswordHash::from_phc(OLD), PasswordHash::from_phc(NEW));
    let change = async |asking| {
        let links = &stores.links;
        let changed = links.change_password(asking, &current, new.clone(), &first, now);
        changed.await.expect("change")
    };

    for (asking, whose) in [
        (ended.session_id(), "one that has ended"),
        (bob.session.session_id(), "someone else's"),
        (SessionId::new(), "one that is not kept"),
    ] {
        assert_eq!(change(asking).await, PasswordChange::SignedOut, "{whose}");
        assert!(stores.left_alone(&ada, now).await, "{whose}");
    }
    let stored = stores.sessions.find(first.hash()).await.expect("find");
    assert_eq!(stored, None, "no session begins");
    assert!(stores.left_alone(&bob, now).await);

    let asking = ada.session.session_id();
    assert!(is_done(&change(asking).await), "in hers that goes on");
}

async fn a_change_whose_session_cannot_begin_writes_nothing(stores: &PasswordStores) {
    let now = SystemClock.now();
    let ada = stores.user(now).await;
    let id = ada.credential.user_id();
    let bob = stores.user(now).await;
    let of_a_session_it_ends = refresh_token(id, ada.session.session_id(), now);
    let stored_already = RefreshToken::issue(
        *bob.session.hash(),
        SessionId::new(),
        id,
        now,
        TimeDelta::days(30),
    );

    for first in [of_a_session_it_ends, stored_already] {
        let asking = ada.session.session_id();
        let (current, new) = (PasswordHash::from_phc(OLD), PasswordHash::from_phc(NEW));
        let links = &stores.links;
        let changed = links.change_password(asking, &current, new, &first, now);
        assert!(changed.await.is_err());
        assert!(stores.left_alone(&ada, now).await);
    }
    assert!(stores.left_alone(&bob, now).await);
}

async fn of_a_change_and_a_reset_in_flight_the_first_to_complete_writes_alone(
    stores: &PasswordStores,
) {
    let now = SystemClock.now();
    let (current, new) = (PasswordHash::from_phc(OLD), PasswordHash::from_phc(NEW));
    let from_reset = PasswordHash::from_phc("$argon2id$reset");
    for change_completes_first in [true, false] {
        let user = stores.user(now).await;
        let (id, asking) = (user.credential.user_id(), user.session.session_id());
        // Claimed by a reset, which hashes, as the change does.
        let claimed = stores.claimed_link(id, now).await;
        let first = refresh_token(id, SessionId::new(), now);
        let change = async || {
            let links = &stores.links;
            let change = links.change_password(asking, &current, new.clone(), &first, now);
            is_done(&change.await.expect("change"))
        };
        let reset = async || {
            let (links, hash) = (&stores.links, from_reset.clone());
            let reset = links.complete_reset(claimed.hash(), id, hash, now, now);
            reset.await.expect("complete").is_some()
        };

        let (changed, was_reset) = if change_completes_first {
            (change().await, reset().await)
        } else {
            let was_reset = reset().await;
            (change().await, was_reset)
        };

        assert_eq!(
            (changed, was_reset),
            (change_completes_first, !change_completes_first)
        );
        let stored = stores.credentials.find(id).await.expect("find");
        assert_eq!(
            stored.expect("a password").password_hash(),
            if changed { &new } else { &from_reset }
        );
        let session = stores.sessions.find(first.hash()).await.expect("find");
        assert_eq!(
            session.is_some_and(|session| session.revoked_at().is_none()),
            changed,
            "the change's session goes on only with its password"
        );
    }
}

/// Whoever reads the address that a user had may hold any of these.
async fn a_corrected_address_ends_every_session_and_link_and_leaves_the_password(
    stores: &PasswordStores,
) {
    let began = SystemClock.now();
    let now = began + TimeDelta::minutes(5);
    // The time before which every access token has expired.
    let since = now - TimeDelta::minutes(61);
    let ada = stores.user(began).await;
    let id = ada.credential.user_id();
    let (ended, older) = (SessionId::new(), SessionId::new());
    let tokens = [
        refresh_token(id, ada.session.session_id(), now),
        refresh_token(id, ended, since),
        refresh_token(id, older, since - TimeDelta::seconds(1)),
    ];
    for token in &tokens {
        stores.sessions.insert(token).await.expect("insert");
    }
    let sessions = &stores.sessions;
    sessions.revoke_session(ended, now).await.expect("end it");
    let claimed = stores.claimed_link(id, now).await;
    let verify = link(id, TokenPurpose::VerifyEmail, now);
    stores.links.insert(&verify).await.expect("insert");
    let bob = stores.user(began).await;

    let end = |at| stores.links.delete_all_and_end_sessions(id, at, since);
    let listed = end(now).await.expect("end them");

    // Each session that issued a token at or after `since` once, ended
    // before or not.
    let lately = by_id(vec![ada.session.session_id(), ended]);
    assert_eq!(by_id(listed), lately);
    for token in tokens.iter().chain([&ada.session]) {
        let state = stores.state(token, now).await;
        assert_eq!(state, RefreshTokenState::Revoked, "each session ends");
    }
    for link in [&ada.link, &claimed, &verify] {
        assert!(!stores.keeps(link).await, "each link is gone");
    }
    assert_eq!(
        stores.credentials.find(id).await.expect("find"),
        Some(ada.credential),
        "the password stays, and whether the address is confirmed"
    );
    assert!(stores.left_alone(&bob, now).await, "someone else");

    // Whoever signs in afterwards has a session as before, until it is done
    // again, which returns the sessions that ended before, too.
    let later = refresh_token(id, SessionId::new(), now);
    stores.sessions.insert(&later).await.expect("insert");
    let state = stores.state(&later, now).await;
    assert_eq!(state, RefreshTokenState::Active);
    let again = end(now + TimeDelta::seconds(1)).await.expect("end them");
    let lately = by_id([lately, vec![later.session_id()]].concat());
    assert_eq!(by_id(again), lately);
    let state = stores.state(&later, now).await;
    assert_eq!(state, RefreshTokenState::Revoked);
}

/// The link was claimed, and the new password is being hashed, as the address
/// is corrected: whoever reads the old one sets no password with it.
async fn a_reset_in_flight_writes_nothing_once_the_address_is_corrected(stores: &PasswordStores) {
    let now = SystemClock.now();
    let ada = stores.user(now).await;
    let id = ada.credential.user_id();
    let claimed = stores.claimed_link(id, now).await;

    let links = &stores.links;
    let ended = links.delete_all_and_end_sessions(id, now, now).await;
    ended.expect("end them");

    let new = PasswordHash::from_phc(NEW);
    let reset = links.complete_reset(claimed.hash(), id, new, now, now);
    assert_eq!(reset.await.expect("complete"), None, "its link is gone");
    let stored = stores.credentials.find(id).await.expect("find");
    assert_eq!(stored, Some(ada.credential));
}

async fn of_the_changes_made_at_once_one_writes(stores: &PasswordStores) {
    let now = SystemClock.now();
    let user = stores.user(now).await;
    let (id, asking) = (user.credential.user_id(), user.session.session_id());
    let current = PasswordHash::from_phc(OLD);
    let change = async |new: &str| {
        let (new, first) = (
            PasswordHash::from_phc(new),
            refresh_token(id, SessionId::new(), now),
        );
        let links = &stores.links;
        let change = links.change_password(asking, &current, new, &first, now);
        let changed = is_done(&change.await.expect("change"));
        let session = stores.sessions.find(first.hash()).await.expect("find");
        assert_eq!(session.is_some(), changed);
        changed
    };

    let (one, two) = ("$argon2id$one", "$argon2id$two");
    let changed = tokio::join!(change(one), change(two));

    assert!(changed.0 ^ changed.1, "one of them: {changed:?}");
    let stored = stores.credentials.find(id).await.expect("find");
    assert_eq!(
        stored.expect("a password").password_hash().as_str(),
        if changed.0 { one } else { two }
    );
}

/// The stores that a connected app is kept in: the apps, whose store writes
/// their tokens and the record of their changes in one transaction, and
/// those two, to see what it wrote.
struct AppStores {
    apps: Box<dyn ConnectedAppRepository>,
    tokens: Box<dyn RefreshTokenRepository>,
    changes: Box<dyn ChangeLog>,
}

impl AppStores {
    fn in_memory() -> Self {
        let tokens = InMemoryRefreshTokenRepository::default();
        let changes = InMemoryServiceAccountStore::default();
        Self {
            apps: Box::new(InMemoryConnectedAppRepository::new(
                tokens.clone(),
                changes.clone(),
            )),
            tokens: Box::new(tokens),
            changes: Box::new(changes),
        }
    }

    async fn postgres(pool: PgPool, mode: EncryptionMode) -> Self {
        Self {
            apps: Box::new(connected_apps(pool.clone(), mode).await),
            tokens: Box::new(refresh_tokens(pool.clone(), mode).await),
            changes: Box::new(service_accounts(pool, mode).await),
        }
    }

    /// Connects an app to the account of `user_id` at `now`, and returns it
    /// with its code.
    async fn connected(&self, user_id: Uuid, now: Timestamp) -> (ConnectedApp, RefreshToken) {
        let (app, code) = connection(user_id, now);
        self.apps
            .insert(&app, &code, &change())
            .await
            .expect("insert");
        (app, code)
    }

    async fn state(&self, token: &RefreshToken, now: Timestamp) -> RefreshTokenState {
        state(&*self.tokens, token, now).await
    }

    async fn exchange(&self, used: &RefreshToken, next: &RefreshToken) -> Exchange {
        let exchange = self.apps.exchange(used.hash(), next);
        exchange.await.expect("exchange")
    }

    /// The ids of the user's apps that go on at `now`.
    async fn listed(&self, user_id: Uuid, now: Timestamp) -> Vec<SessionId> {
        let page = PageRequest::first(100).expect("a page");
        let listed = self.apps.list(user_id, now, page).await.expect("list");
        listed.items().iter().map(ConnectedApp::id).collect()
    }

    /// The ids of every change [`recorded`], the newest first.
    async fn recorded(&self) -> Vec<Uuid> {
        let changes = recorded(&*self.changes, &ChangeFilter::default()).await;
        changes.iter().map(|change| change.id).collect()
    }
}

/// An app connected to the account of `user_id` at `now`, and its code, yet
/// to be stored.
fn connection(user_id: Uuid, now: Timestamp) -> (ConnectedApp, RefreshToken) {
    let asked = Connection {
        address: AppAddress::parse("https://claude.ai/oauth/client").expect("an address"),
        name: AppName::parse("Claude"),
        resource: "https://api.example.com/mcp".to_owned(),
        return_address: ReturnAddress::parse("https://claude.ai/callback").expect("an address"),
        challenge: CodeChallenge::from_slice(&[7; 32]).expect("32 bytes"),
    };
    let (app, _, code) = ConnectedApp::connect(user_id, asked, now);
    (app, code)
}

async fn an_app_its_code_and_the_record_are_saved_together(stores: &AppStores) {
    let now = SystemClock.now();
    let ada = Uuid::now_v7();
    let (app, code) = connection(ada, now);
    let connected = change();

    let insert = stores.apps.insert(&app, &code, &connected);
    insert.await.expect("insert");

    assert_eq!(
        stores.apps.find(app.id()).await.expect("find"),
        Some(app.clone())
    );
    assert_eq!(
        stores.apps.find(SessionId::new()).await.expect("find"),
        None
    );
    assert_eq!(stores.state(&code, now).await, RefreshTokenState::Active);
    assert_eq!(stores.listed(ada, now).await, [app.id()]);
    assert_eq!(stores.recorded().await, [connected.id]);

    // One without a name; and three that cannot be saved whole: a record,
    // a code and an app that are there already.
    let (mut other, mut others_code) = connection(ada, now + TimeDelta::seconds(1));
    let unnamed = StoredConnectedApp {
        id: other.id(),
        user_id: ada,
        address: "https://vscode.dev/oauth/client-metadata.json".to_owned(),
        name: None,
        resource: other.resource().to_owned(),
        return_address: "http://127.0.0.1:33418/".to_owned(),
        challenge: *other.challenge(),
        connected_at: other.connected_at(),
        last_used_at: Some(other.connected_at()),
        expires_at: other.expires_at(),
    };
    other = ConnectedApp::restore(unnamed);
    let refused = stores.apps.insert(&other, &others_code, &connected).await;
    assert!(refused.is_err(), "its record is another's");
    let refused = stores.apps.insert(&other, &code, &change()).await;
    assert!(refused.is_err(), "its code is another's");
    let refused = stores.apps.insert(&app, &others_code, &change()).await;
    assert!(refused.is_err(), "it is connected already");
    assert_eq!(stores.apps.find(other.id()).await.expect("find"), None);
    let kept = stores.tokens.find(others_code.hash()).await.expect("find");
    assert_eq!(kept, None);
    assert_eq!(stores.recorded().await, [connected.id], "nothing is left");

    let recorded = change();
    let insert = stores.apps.insert(&other, &others_code, &recorded);
    insert.await.expect("insert it alone");
    assert_eq!(
        stores.apps.find(other.id()).await.expect("find"),
        Some(other.clone())
    );
    assert_eq!(stores.recorded().await.len(), 2);
    others_code = refresh_token(ada, other.id(), now);
    assert_eq!(
        stores.exchange(&code, &others_code).await,
        Exchange::Ended,
        "one app's code starts no session of another's"
    );
    assert_eq!(stores.state(&code, now).await, RefreshTokenState::Active);
}

async fn an_apps_token_is_exchanged_once(stores: &AppStores) {
    let now = SystemClock.now();
    let ada = Uuid::now_v7();
    let (mut app, code) = stores.connected(ada, now).await;
    let first = refresh_token(ada, app.id(), now + TimeDelta::seconds(5));
    let second = refresh_token(ada, app.id(), now + TimeDelta::minutes(14));
    let someone_elses = refresh_token(Uuid::now_v7(), app.id(), now);

    assert_eq!(
        stores.exchange(&code, &someone_elses).await,
        Exchange::Ended,
        "the app was let into one account"
    );
    assert_eq!(stores.exchange(&code, &first).await, Exchange::Done);
    assert_eq!(stores.state(&code, now).await, RefreshTokenState::Used);
    assert_eq!(stores.state(&first, now).await, RefreshTokenState::Active);
    app.renew(&first);
    assert_eq!(
        stores.apps.find(app.id()).await.expect("find"),
        Some(app.clone()),
        "it was used then, and goes on until its new token expires"
    );
    let after_the_codes_minute = now + TimeDelta::minutes(5);
    assert_eq!(
        stores.listed(ada, after_the_codes_minute).await,
        [app.id()],
        "its code has expired, and its session goes on"
    );

    for again in [&code, &code] {
        assert_eq!(stores.exchange(again, &second).await, Exchange::UsedBefore);
    }
    assert_eq!(
        stores.apps.find(app.id()).await.expect("find"),
        Some(app.clone())
    );
    let stored = stores.tokens.find(second.hash()).await.expect("find");
    assert_eq!(stored, None, "nothing changed");

    let unknown = refresh_token(ada, app.id(), now);
    assert_eq!(stores.exchange(&unknown, &second).await, Exchange::Ended);
    assert_eq!(stores.exchange(&first, &second).await, Exchange::Done);
    app.renew(&second);
    assert_eq!(
        stores.apps.find(app.id()).await.expect("find"),
        Some(app.clone())
    );
}

async fn of_the_calls_that_bring_one_token_at_once_one_gets_the_next(stores: &AppStores) {
    let now = SystemClock.now();
    for _ in 0..20 {
        let ada = Uuid::now_v7();
        let (app, code) = stores.connected(ada, now).await;
        let next = [(); 3].map(|()| refresh_token(ada, app.id(), now));

        let [a, b, c] = &next;
        let (first, second, third) = tokio::join!(
            stores.exchange(&code, a),
            stores.exchange(&code, b),
            stores.exchange(&code, c),
        );

        let answers = [first, second, third];
        let of = |kind| answers.iter().filter(|answer| **answer == kind).count();
        assert_eq!(of(Exchange::Done), 1, "{answers:?}");
        assert_eq!(of(Exchange::UsedBefore), 2, "{answers:?}");
        for (token, answer) in next.iter().zip(answers) {
            let stored = stores.tokens.find(token.hash()).await.expect("find");
            assert_eq!(stored.is_some(), answer == Exchange::Done);
        }
    }
}

async fn a_connection_that_ended_gets_no_token_and_is_not_listed(stores: &AppStores) {
    let now = SystemClock.now();
    let ada = Uuid::now_v7();
    let (other, _) = stores.connected(ada, now - TimeDelta::seconds(1)).await;
    let elsewhere = refresh_token(ada, SessionId::new(), now);
    stores.tokens.insert(&elsewhere).await.expect("insert");
    let connected = stores.recorded().await.len();

    let (app, code) = stores.connected(ada, now).await;
    let first = refresh_token(ada, app.id(), now);
    assert_eq!(stores.exchange(&code, &first).await, Exchange::Done);
    let disconnected = change_at(now + TimeDelta::seconds(1));
    let end = async |change: &Change| stores.apps.end(app.id(), change).await.expect("end");
    assert!(end(&disconnected).await, "this call ended it");
    assert!(!end(&change()).await, "it had ended");
    let unknown = stores.apps.end(SessionId::new(), &change()).await;
    assert!(!unknown.expect("end one that is not known"));

    let recorded = stores.recorded().await;
    assert_eq!(recorded.len(), connected + 2, "each once: {recorded:?}");
    assert!(recorded.contains(&disconnected.id));
    for token in [&code, &first] {
        assert_eq!(stores.state(token, now).await, RefreshTokenState::Revoked);
        let next = refresh_token(ada, app.id(), now);
        assert_eq!(stores.exchange(token, &next).await, Exchange::Ended);
    }
    assert_eq!(stores.listed(ada, now).await, [other.id()]);
    assert!(
        stores.apps.find(app.id()).await.expect("find").is_some(),
        "it is kept until it is swept"
    );
    assert_eq!(
        stores.state(&elsewhere, now).await,
        RefreshTokenState::Active,
        "it ends no other session"
    );

    // What fails to be recorded does not end.
    let taken = stores.apps.end(other.id(), &disconnected).await;
    assert!(taken.is_err(), "its record is another's");
    assert_eq!(stores.listed(ada, now).await, [other.id()]);
}

/// Whatever ends a user's sessions, or deletes them, ends their apps, though
/// it knows of no app.
async fn whatever_ends_a_session_ends_the_connection(stores: &AppStores) {
    let now = SystemClock.now();
    for case in ["one session", "every other", "deleted", "expired"] {
        let ada = Uuid::now_v7();
        let here = refresh_token(ada, SessionId::new(), now);
        stores.tokens.insert(&here).await.expect("insert");
        let (app, code) = stores.connected(ada, now).await;
        assert_eq!(stores.listed(ada, now).await, [app.id()]);

        let mut then = now;
        match case {
            "one session" => {
                let end = stores.tokens.revoke_session(app.id(), now);
                assert!(end.await.expect("end it"));
            }
            "every other" => {
                let keep = here.session_id();
                let others = stores.tokens.revoke_others(ada, keep, now, now).await;
                let others = others.expect("revoke the others").expect("it goes on");
                assert_eq!(others.ended, [app.id()]);
            }
            "deleted" => stores.tokens.delete_all(ada).await.expect("delete"),
            _ => then = app.expires_at(),
        }

        assert_eq!(stores.listed(ada, then).await, [], "{case}");
        if case != "expired" {
            let next = refresh_token(ada, app.id(), now);
            assert_eq!(
                stores.exchange(&code, &next).await,
                Exchange::Ended,
                "{case}"
            );
            let ended = stores.apps.end(app.id(), &change()).await;
            assert!(!ended.expect("end it"), "{case}: it had ended");
        }
    }
}

async fn a_users_apps_are_listed_a_page_at_a_time_the_latest_first(stores: &AppStores) {
    let now = SystemClock.now();
    let ada = Uuid::now_v7();
    let connected = async |seconds| {
        let at = now + TimeDelta::seconds(seconds);
        stores.connected(ada, at).await.0.id()
    };
    let (oldest, newest, middle) = (connected(0).await, connected(2).await, connected(1).await);
    stores.connected(Uuid::now_v7(), now).await;

    let first = PageRequest::first(2).expect("a page");
    let first = stores.apps.list(ada, now, first).await.expect("list");
    let of = |page: &kernel::Page<ConnectedApp>| -> Vec<SessionId> {
        page.items().iter().map(ConnectedApp::id).collect()
    };
    assert_eq!(of(&first), [newest, middle]);
    let next = PageRequest::after(first.next_cursor().expect("more").clone(), 2).expect("a page");
    let next = stores.apps.list(ada, now, next).await.expect("list");
    assert_eq!(of(&next), [oldest]);
    assert!(next.next_cursor().is_none());
    let back = PageRequest::before(next.previous_cursor().expect("less").clone(), 2);
    let back = back.expect("a page");
    let back = stores.apps.list(ada, now, back).await.expect("list");
    assert_eq!(of(&back), [newest, middle]);
}

async fn deleting_a_users_apps_leaves_the_others(stores: &AppStores) {
    let now = SystemClock.now();
    let (ada, bob) = (Uuid::now_v7(), Uuid::now_v7());
    let (adas, code) = stores.connected(ada, now).await;
    let (bobs, _) = stores.connected(bob, now).await;

    for _ in 0..2 {
        stores.apps.delete_all(ada).await.expect("delete");
    }

    assert_eq!(stores.apps.find(adas.id()).await.expect("find"), None);
    assert_eq!(stores.listed(bob, now).await, [bobs.id()]);
    // Its tokens are for another to delete, and buy nothing meanwhile.
    let next = refresh_token(ada, adas.id(), now);
    assert_eq!(stores.exchange(&code, &next).await, Exchange::Ended);
    assert_eq!(stores.state(&code, now).await, RefreshTokenState::Active);
    let stored = stores.tokens.find(next.hash()).await.expect("find");
    assert_eq!(stored, None);
}

async fn expired_apps_are_deleted_a_batch_at_a_time(stores: &AppStores) {
    let now = SystemClock.now();
    let ada = Uuid::now_v7();
    let connected = async |days_ago| {
        let at = now - TimeDelta::days(days_ago);
        stores.connected(ada, at).await.0.id()
    };
    let (lately, oldest) = (connected(31).await, connected(40).await);
    let (live, older) = (connected(0).await, connected(35).await);
    let before = now - TimeDelta::days(32);
    let delete = async |limit| {
        let deleted = stores.apps.delete_expired(before, limit).await;
        deleted.expect("delete")
    };
    let is_kept = async |id| stores.apps.find(id).await.expect("find").is_some();

    assert_eq!(delete(1).await, 1);
    assert!(!is_kept(oldest).await, "the first to expire goes first");
    assert!(is_kept(older).await);
    assert_eq!(delete(10).await, 1);
    assert_eq!(delete(10).await, 0);
    assert!(is_kept(lately).await && is_kept(live).await);
}

async fn identities_are_linked_once(store: &dyn ExternalIdentityRepository) {
    let now = SystemClock.now();
    let identity = |issuer: &str, subject: &str| ExternalIdentity {
        issuer: issuer.to_owned(),
        subject: subject.to_owned(),
    };
    let ada = identity("https://issuer.example", "ada");
    let (first, second) = (Uuid::now_v7(), Uuid::now_v7());
    assert_eq!(store.find(&ada).await.expect("find"), None);

    assert_eq!(store.link(&ada, first, now).await.expect("link"), first);
    assert_eq!(
        store.link(&ada, second, now).await.expect("link again"),
        first,
        "a link stays as it was made"
    );

    assert_eq!(store.find(&ada).await.expect("find"), Some(first));
    for other in [
        identity("https://issuer.example", "bob"),
        identity("https://other.example", "ada"),
        identity("https://issuer.example", "ADA"),
    ] {
        assert_eq!(store.find(&other).await.expect("find"), None, "{other:?}");
    }
}

async fn deleting_a_credential_leaves_the_others(store: &dyn CredentialRepository) {
    let now = SystemClock.now();
    let (ada, bob) = (Uuid::now_v7(), Uuid::now_v7());
    for user_id in [ada, bob] {
        let credential = Credential::new(user_id, PasswordHash::from_phc("$argon2id$one"), now);
        assert!(store.insert(&credential).await.expect("insert"));
    }

    store.delete(ada).await.expect("delete");
    store
        .delete(ada)
        .await
        .expect("deleting twice changes nothing");
    store.delete(Uuid::now_v7()).await.expect("deleting none");

    assert_eq!(store.find(ada).await.expect("find"), None);
    assert!(store.find(bob).await.expect("find").is_some());
    let again = Credential::new(ada, PasswordHash::from_phc("$argon2id$two"), now);
    assert!(
        store.insert(&again).await.expect("insert again"),
        "nothing of the deleted one is left to keep a new one out"
    );
}

async fn deleting_a_users_refresh_tokens_ends_every_session(store: &dyn RefreshTokenRepository) {
    let now = SystemClock.now();
    let (ada, bob) = (Uuid::now_v7(), Uuid::now_v7());
    let issue = |user_id, session| {
        RefreshToken::issue(
            SecretToken::generate().hash(),
            session,
            user_id,
            now,
            TimeDelta::days(30),
        )
    };
    let session = SessionId::new();
    let used = issue(ada, session);
    let current = issue(ada, session);
    let other_session = issue(ada, SessionId::new());
    let bobs = issue(bob, SessionId::new());
    for token in [&used, &current, &other_session, &bobs] {
        store.insert(token).await.expect("insert");
    }
    assert!(store.mark_used(used.hash(), now).await.expect("mark used"));

    store.delete_all(ada).await.expect("delete all");
    store
        .delete_all(ada)
        .await
        .expect("deleting twice changes nothing");

    for token in [&used, &current, &other_session] {
        assert_eq!(store.find(token.hash()).await.expect("find"), None);
    }
    assert_eq!(store.find(bobs.hash()).await.expect("find"), Some(bobs));
}

async fn deleting_a_users_one_time_tokens_leaves_the_others(store: &dyn OneTimeTokenRepository) {
    let now = SystemClock.now();
    let (ada, bob) = (Uuid::now_v7(), Uuid::now_v7());
    let issue = |user_id, purpose| {
        OneTimeToken::issue(SecretToken::generate().hash(), user_id, purpose, now)
    };
    let verify = issue(ada, TokenPurpose::VerifyEmail);
    let reset = issue(ada, TokenPurpose::ResetPassword);
    let bobs = issue(bob, TokenPurpose::VerifyEmail);
    for token in [&verify, &reset, &bobs] {
        store.insert(token).await.expect("insert");
    }
    assert!(store.mark_used(reset.hash(), now).await.expect("mark used"));

    store.delete_all(ada).await.expect("delete all");
    store
        .delete_all(ada)
        .await
        .expect("deleting twice changes nothing");

    assert_eq!(store.find(verify.hash()).await.expect("find"), None);
    assert_eq!(
        store.find(reset.hash()).await.expect("find"),
        None,
        "used or not"
    );
    assert_eq!(store.find(bobs.hash()).await.expect("find"), Some(bobs));
}

async fn unlinking_an_account_frees_its_identities(store: &dyn ExternalIdentityRepository) {
    let now = SystemClock.now();
    let identity = |issuer: &str, subject: &str| ExternalIdentity {
        issuer: issuer.to_owned(),
        subject: subject.to_owned(),
    };
    let ada = identity("https://issuer.example", "ada");
    let ada_elsewhere = identity("https://other.example", "ada-1");
    let bob = identity("https://issuer.example", "bob");
    let (adas_account, bobs_account) = (Uuid::now_v7(), Uuid::now_v7());
    store.link(&ada, adas_account, now).await.expect("link");
    store
        .link(&ada_elsewhere, adas_account, now)
        .await
        .expect("link");
    store.link(&bob, bobs_account, now).await.expect("link");

    store.unlink_all(adas_account).await.expect("unlink");
    store
        .unlink_all(adas_account)
        .await
        .expect("unlinking twice changes nothing");

    assert_eq!(store.find(&ada).await.expect("find"), None);
    assert_eq!(store.find(&ada_elsewhere).await.expect("find"), None);
    assert_eq!(store.find(&bob).await.expect("find"), Some(bobs_account));
    let fresh = Uuid::now_v7();
    assert_eq!(
        store.link(&ada, fresh, now).await.expect("link again"),
        fresh,
        "the identity can be linked to a new account"
    );
}

/// The three ports of the service-account store, which both adapters
/// implement on one store.
trait ServiceAccountStore: ServiceAccountRepository + ClientSecretRepository + ChangeLog {}
impl<T: ServiceAccountRepository + ClientSecretRepository + ChangeLog> ServiceAccountStore for T {}

/// The record of a change that a check makes, as the system, at `time`.
fn change_at(time: Timestamp) -> Change {
    Change::new(
        &Actor::system(),
        Action::new("identity:Test"),
        "urn:bento::identity:test/*",
        time,
    )
}

/// The record of a change that a check makes now.
fn change() -> Change {
    change_at(SystemClock.now())
}

/// Every change that `filter` lists, the newest first, but for that of the
/// module's key, which a store that signs its rows has made as it started
/// (ADR 0181).
async fn recorded(store: &(impl ChangeLog + ?Sized), filter: &ChangeFilter) -> Vec<Change> {
    let page = PageRequest::first(100).expect("a page");
    let changes = store.list(filter, page).await.expect("the changes");
    let mut changes = changes.into_items();
    changes.retain(|change| change.action != "identity:MakeKey");
    changes
}

async fn service_accounts_are_kept_listed_and_deleted(store: &dyn ServiceAccountStore) {
    let now = SystemClock.now();
    let account = |name: &str, seconds| {
        ServiceAccount::create(
            name,
            "Runs the nightly export.",
            now + TimeDelta::seconds(seconds),
        )
        .expect("a valid account")
    };
    let (oldest, middle, newest) = (
        account("etl", 0),
        account("billing-worker", 1),
        account("crm_sync", 2),
    );
    let about = |action: Action, id: Uuid| Change {
        action: action.name().to_owned(),
        principal: Some(id),
        ..change()
    };
    for created in [&oldest, &middle, &newest] {
        let made = about(CREATE_SERVICE_ACCOUNT, created.id());
        ServiceAccountRepository::insert(store, created, &made)
            .await
            .expect("insert");
    }
    let taken = ServiceAccountRepository::insert(store, &account("etl", 3), &change()).await;
    assert_eq!(
        taken.expect_err("the name is taken").code(),
        "identity.service_account_name_taken"
    );

    assert_eq!(
        store.find(middle.id()).await.expect("find"),
        Some(middle.clone())
    );
    assert_eq!(store.find(Uuid::now_v7()).await.expect("find"), None);
    let somebody = Uuid::now_v7();
    let asked = [middle.id(), somebody, oldest.id(), middle.id()];
    let mut known = store.among(&asked).await.expect("among");
    known.sort();
    let mut both = [oldest.id(), middle.id()];
    both.sort();
    assert_eq!(known, both, "each once");

    let first = ServiceAccountRepository::list(store, PageRequest::first(2).expect("a valid page"))
        .await
        .expect("list");
    assert_eq!(
        first.items(),
        [newest.clone(), middle.clone()],
        "newest first"
    );
    let next = PageRequest::after(first.next_cursor().expect("more").clone(), 2);
    let rest = ServiceAccountRepository::list(store, next.expect("a valid page"))
        .await
        .expect("list");
    assert_eq!(rest.items(), [oldest]);
    assert!(!rest.has_next());

    let is_there = async |id| store.is_there(id).await.expect("whether it is there");
    assert!(is_there(middle.id()).await);
    assert!(!is_there(Uuid::now_v7()).await);
    // One that is there may not check out: with `off`, nothing shows it.
    let checks_out = async |id| store.checks_out(id).await.expect("whether it checks out");
    assert!(!checks_out(Uuid::now_v7()).await);
    let ever = async || {
        let mut ever = store.ever_among(&asked).await.expect("ever among");
        ever.sort();
        ever
    };
    assert_eq!(ever().await, both, "each once");
    // The record names an id that no account had, which makes it none.
    let deleted = about(DELETE_SERVICE_ACCOUNT, somebody);
    assert!(store.delete(middle.id(), &deleted).await.expect("delete"));
    assert!(
        !store
            .delete(middle.id(), &change())
            .await
            .expect("delete again")
    );
    assert_eq!(store.find(middle.id()).await.expect("find"), None);
    assert!(!is_there(middle.id()).await && !checks_out(middle.id()).await);
    assert_eq!(ever().await, both, "one is gone, and was made once");
}

/// A client can make up a cursor, with a time that Postgres refuses: one
/// from before 4714 BC. No service account is older than it.
async fn a_cursor_from_before_4714_bc_is_older_than_every_service_account(
    store: &dyn ServiceAccountStore,
) {
    let now = SystemClock.now();
    let account = |name: &str, seconds| {
        ServiceAccount::create(name, "", now + TimeDelta::seconds(seconds))
            .expect("a valid account")
    };
    let (oldest, middle, newest) = (
        account("etl", 0),
        account("billing-worker", 1),
        account("crm_sync", 2),
    );
    for created in [&oldest, &middle, &newest] {
        ServiceAccountRepository::insert(store, created, &change())
            .await
            .expect("insert");
    }
    let cursor = TimeAndId::new(Timestamp::MIN, Uuid::nil()).to_cursor();
    let page = |request: Result<PageRequest, AppError>| async {
        ServiceAccountRepository::list(store, request.expect("a valid page"))
            .await
            .expect("list")
    };

    let after = page(PageRequest::after(cursor.clone(), 2)).await;
    assert!(after.items().is_empty() && !after.has_next());

    let before = page(PageRequest::before(cursor, 2)).await;
    assert_eq!(before.items(), [middle, oldest], "the oldest");
    assert!(before.has_previous(), "a newer one comes before them");
}

async fn client_secrets_work_until_revoked_two_at_a_time(store: &dyn ServiceAccountStore) {
    let now = SystemClock.now();
    let account = ServiceAccount::create("billing-worker", "", now).expect("a valid account");
    let other = ServiceAccount::create("crm-sync", "", now).expect("a valid account");
    for created in [&account, &other] {
        ServiceAccountRepository::insert(store, created, &change())
            .await
            .expect("insert the account");
    }
    let issue = |days, at| {
        ClientSecret::issue(account.id(), days, at)
            .expect("a valid secret")
            .0
    };
    let add = |secret| async move {
        ClientSecretRepository::insert(store, &secret, &change_at(now)).await
    };

    // An expired secret neither works nor counts.
    let expired = issue(Some(1), now - TimeDelta::days(2));
    add(expired.clone()).await.expect("insert the expired one");
    let first = issue(None, now);
    let second = issue(None, now + TimeDelta::seconds(1));
    let third = issue(None, now + TimeDelta::seconds(2));
    add(first.clone()).await.expect("insert the first");
    add(second.clone()).await.expect("insert the second");
    let refused = add(third.clone()).await.expect_err("two work already");
    assert_eq!(refused.code(), "identity.too_many_client_secrets");

    let working = store.list_working(account.id(), now).await.expect("list");
    assert_eq!(working, [second.clone(), first.clone()], "newest first");
    assert_eq!(
        store.find_by_hash(first.hash()).await.expect("find"),
        Some(first.clone())
    );
    let unknown = SecretToken::generate().hash();
    assert_eq!(store.find_by_hash(&unknown).await.expect("find"), None);

    // Only the account's own secrets are revoked, and the first revocation
    // stands.
    let revoke = |owner, secret, at| async move {
        store
            .revoke(owner, secret, &change_at(at))
            .await
            .expect("revoke")
    };
    assert_eq!(
        revoke(other.id(), first.id(), now).await,
        Revocation::Unknown,
        "another's"
    );
    assert_eq!(
        revoke(account.id(), Uuid::now_v7(), now).await,
        Revocation::Unknown
    );
    assert_eq!(
        revoke(account.id(), first.id(), now).await,
        Revocation::Revoked
    );
    let later = now + TimeDelta::hours(1);
    assert_eq!(
        revoke(account.id(), first.id(), later).await,
        Revocation::AlreadyRevoked
    );
    let revoked = store.find_by_hash(first.hash()).await.expect("find");
    assert_eq!(revoked.expect("kept").revoked_at(), Some(now));
    let working = store.list_working(account.id(), now).await.expect("list");
    assert_eq!(working, std::slice::from_ref(&second));
    add(third.clone()).await.expect("room for one more");

    let used_at = now + TimeDelta::minutes(5);
    store
        .record_use(second.id(), used_at)
        .await
        .expect("record use");
    let used = store.find_by_hash(second.hash()).await.expect("find");
    assert_eq!(used.expect("kept").last_used_at(), Some(used_at));
    // An exchange that started earlier and records later keeps the latest.
    store
        .record_use(second.id(), used_at - TimeDelta::seconds(1))
        .await
        .expect("record an older use");
    let used = store.find_by_hash(second.hash()).await.expect("find");
    assert_eq!(used.expect("kept").last_used_at(), Some(used_at));

    let orphan = ClientSecret::issue(Uuid::now_v7(), None, now)
        .expect("a valid secret")
        .0;
    let refused = ClientSecretRepository::insert(store, &orphan, &change_at(now)).await;
    assert_eq!(
        refused.expect_err("no such account").code(),
        "identity.unknown_service_account"
    );

    store
        .delete(account.id(), &change())
        .await
        .expect("delete the account");
    assert_eq!(
        store.find_by_hash(second.hash()).await.expect("find"),
        None,
        "its secrets go with it"
    );
}

/// A write and its record are saved together (ADR 0041): one that changes
/// something records its change as given; one that changes nothing, or
/// fails, records nothing; and one whose record cannot be saved does not
/// happen. The records are listed the newest first, narrowed and paged.
async fn a_write_and_its_record_are_saved_together(store: &dyn ServiceAccountStore) {
    let now = SystemClock.now();
    let admin = Uuid::now_v7();
    let account = ServiceAccount::create("etl", "", now).expect("a valid account");
    let id = account.id();
    let (secret, _) = ClientSecret::issue(id, None, now).expect("a valid secret");
    let resource = format!("urn:bento::identity:service-account/{id}");
    let secret_urn = format!("urn:bento::identity:client-secret/{}", secret.id());
    let made = |action: &'static str, seconds| {
        Change::new(
            &Actor::user(admin),
            Action::new(action),
            resource.as_str(),
            now + TimeDelta::seconds(seconds),
        )
        .principal(id)
    };
    let created = made("identity:CreateServiceAccount", 0);
    let issued = made("identity:CreateClientSecret", 1).related(secret_urn.as_str());
    let revoked = made("identity:RevokeClientSecret", 2).related(secret_urn.as_str());
    let deleted = made("identity:DeleteServiceAccount", 3);

    ServiceAccountRepository::insert(store, &account, &created)
        .await
        .expect("insert");
    let taken = ServiceAccount::create("etl", "", now).expect("a valid account");
    ServiceAccountRepository::insert(store, &taken, &change())
        .await
        .expect_err("the name is taken");
    let reused = ServiceAccount::create("crm", "", now).expect("a valid account");
    let failed = ServiceAccountRepository::insert(store, &reused, &created)
        .await
        .expect_err("a record whose id is taken");
    ClientSecretRepository::insert(store, &secret, &issued)
        .await
        .expect("insert the secret");
    let unknown = store
        .revoke(id, Uuid::now_v7(), &change())
        .await
        .expect("revoke none");
    let revocation = store
        .revoke(id, secret.id(), &revoked)
        .await
        .expect("revoke");
    let again = store
        .revoke(id, secret.id(), &change())
        .await
        .expect("revoke again");
    assert!(store.delete(id, &deleted).await.expect("delete"));
    assert!(
        !store
            .delete(id, &change())
            .await
            .expect("deleting a missing account changes nothing")
    );

    assert_eq!(failed.code(), "internal");
    assert_eq!(
        ServiceAccountRepository::find(store, reused.id())
            .await
            .expect("find"),
        None,
        "the write whose record failed was undone"
    );
    assert_eq!(
        (unknown, revocation, again),
        (
            Revocation::Unknown,
            Revocation::Revoked,
            Revocation::AlreadyRevoked
        )
    );
    let everything = recorded(store, &ChangeFilter::default()).await;
    assert_eq!(
        everything,
        [
            deleted.clone(),
            revoked.clone(),
            issued.clone(),
            created.clone()
        ],
        "each record as given, the newest first, and nothing else"
    );
    let about_the_secret = ChangeFilter {
        resource: Some(secret_urn),
        ..ChangeFilter::default()
    };
    assert_eq!(
        recorded(store, &about_the_secret).await,
        [revoked.clone(), issued.clone()]
    );
    let by_someone_else = ChangeFilter {
        actor: Some(Uuid::now_v7()),
        principal: Some(id),
        resource: None,
    };
    assert!(recorded(store, &by_someone_else).await.is_empty());
    let about_the_account = ChangeFilter {
        principal: Some(id),
        ..ChangeFilter::default()
    };
    let first = ChangeLog::list(
        store,
        &about_the_account,
        PageRequest::first(3).expect("a page"),
    )
    .await
    .expect("a page");
    let rest = ChangeLog::list(
        store,
        &about_the_account,
        PageRequest::after(first.next_cursor().expect("more").clone(), 3).expect("a page"),
    )
    .await
    .expect("a page");
    let back = ChangeLog::list(
        store,
        &about_the_account,
        PageRequest::before(rest.previous_cursor().expect("before").clone(), 3).expect("a page"),
    )
    .await
    .expect("a page");
    assert_eq!(first.items(), [deleted, revoked, issued]);
    assert_eq!(rest.items(), [created]);
    assert_eq!(back, first, "the same page, cursors included");
}

async fn client_secrets_that_stopped_working_are_deleted_a_batch_at_a_time(
    store: &dyn ServiceAccountStore,
) {
    let now = SystemClock.now();
    let days_ago = |days| now - TimeDelta::days(days);
    let account = ServiceAccount::create("billing-worker", "", days_ago(100)).expect("valid");
    ServiceAccountRepository::insert(store, &account, &change())
        .await
        .expect("insert the account");
    let account_id = account.id();
    // Each is added when it is issued, as it would have been.
    let add = |days, issued_at| async move {
        let secret = ClientSecret::issue(account_id, Some(days), issued_at)
            .expect("a valid secret")
            .0;
        ClientSecretRepository::insert(store, &secret, &change_at(issued_at))
            .await
            .expect("insert the secret");
        secret
    };
    let expired = add(1, days_ago(11)).await;
    let revoked = add(365, days_ago(60)).await;
    assert_eq!(
        store
            .revoke(account.id(), revoked.id(), &change_at(days_ago(5)))
            .await
            .expect("revoke"),
        Revocation::Revoked
    );
    let lately = add(1, days_ago(2)).await;
    let working = add(90, now).await;
    let before = days_ago(3);
    let records = recorded(store, &ChangeFilter::default()).await;

    assert_eq!(store.delete_stopped(before, 1).await.expect("delete"), 1);
    assert_eq!(
        store.find_by_hash(expired.hash()).await.expect("find"),
        None,
        "the first to stop goes first"
    );
    assert!(
        store
            .find_by_hash(revoked.hash())
            .await
            .expect("find")
            .is_some()
    );
    assert_eq!(
        store.delete_stopped(before, 10).await.expect("delete"),
        1,
        "revoked before, though it had not expired"
    );
    assert_eq!(store.delete_stopped(before, 10).await.expect("delete"), 0);
    for kept in [&lately, &working] {
        assert!(
            store
                .find_by_hash(kept.hash())
                .await
                .expect("find")
                .is_some()
        );
    }
    assert!(
        store.find(account.id()).await.expect("find").is_some(),
        "the account stays"
    );
    assert_eq!(
        recorded(store, &ChangeFilter::default()).await,
        records,
        "the sweep records nothing, and the records of what it deleted stay"
    );
}

mod credentials {
    use super::*;

    kernel::contract_tests! {
        checks: [
            credentials_round_trip,
            a_password_hash_is_replaced_only_while_it_is_the_one_named,
            deleting_a_credential_leaves_the_others,
        ];

        #[tokio::test]
        in_memory() => InMemoryCredentialRepository::default();

        #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        postgres(pool: PgPool) => credentials(pool, On).await;
    }
}

mod refresh_tokens {
    use super::*;

    kernel::contract_tests! {
        checks: [
            refresh_tokens_rotate_and_revoke,
            of_the_calls_that_use_a_refresh_token_at_once_one_does,
            signing_out_elsewhere_ends_every_session_but_one,
            signing_out_elsewhere_needs_a_session_of_the_user_that_goes_on,
            of_the_calls_that_end_a_session_at_once_one_says_that_it_did,
            of_two_sessions_that_sign_out_elsewhere_at_once_one_goes_on,
            deleting_a_users_refresh_tokens_ends_every_session,
            expired_refresh_tokens_are_deleted_a_batch_at_a_time,
        ];

        #[tokio::test]
        in_memory() => InMemoryRefreshTokenRepository::default();

        #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        postgres(pool: PgPool) => refresh_tokens(pool, On).await;
    }
}

mod one_time_tokens {
    use super::*;

    kernel::contract_tests! {
        checks: [
            one_time_tokens_work_once,
            of_the_calls_that_use_a_link_at_once_one_does,
            claiming_a_reset_link_spends_it,
            completing_a_reset_spends_the_users_reset_links,
            deleting_a_users_one_time_tokens_leaves_the_others,
            expired_one_time_tokens_are_deleted_a_batch_at_a_time,
        ];

        #[tokio::test]
        in_memory() => InMemoryOneTimeTokenRepository::default();

        #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        postgres(pool: PgPool) => one_time_tokens(pool, On).await;
    }
}

mod resets {
    use super::*;

    kernel::contract_tests! {
        checks: [
            a_reset_writes_nothing_once_its_link_is_deleted,
            a_reset_completes_only_with_a_reset_link_of_its_users,
            a_completed_reset_returns_the_sessions_whose_access_tokens_may_still_work,
            of_two_resets_in_flight_the_first_to_complete_writes_alone,
        ];

        #[tokio::test]
        in_memory() => PasswordStores::in_memory();

        #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        postgres(pool: PgPool) => PasswordStores::postgres(pool, On).await;
    }
}

mod password_changes {
    use super::*;

    kernel::contract_tests! {
        checks: [
            a_change_sets_the_password_and_leaves_no_session_but_the_new_one,
            a_change_writes_nothing_over_a_hash_that_it_did_not_check,
            a_change_whose_session_has_ended_writes_nothing,
            a_change_whose_session_cannot_begin_writes_nothing,
            of_a_change_and_a_reset_in_flight_the_first_to_complete_writes_alone,
            of_the_changes_made_at_once_one_writes,
        ];

        #[tokio::test]
        in_memory() => PasswordStores::in_memory();

        #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        postgres(pool: PgPool) => PasswordStores::postgres(pool, On).await;
    }
}

mod corrected_addresses {
    use super::*;

    kernel::contract_tests! {
        checks: [
            a_corrected_address_ends_every_session_and_link_and_leaves_the_password,
            a_reset_in_flight_writes_nothing_once_the_address_is_corrected,
        ];

        #[tokio::test]
        in_memory() => PasswordStores::in_memory();

        #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        postgres(pool: PgPool) => PasswordStores::postgres(pool, On).await;
    }
}

mod connected_apps {
    use super::*;

    kernel::contract_tests! {
        checks: [
            an_app_its_code_and_the_record_are_saved_together,
            an_apps_token_is_exchanged_once,
            of_the_calls_that_bring_one_token_at_once_one_gets_the_next,
            a_connection_that_ended_gets_no_token_and_is_not_listed,
            whatever_ends_a_session_ends_the_connection,
            a_users_apps_are_listed_a_page_at_a_time_the_latest_first,
            deleting_a_users_apps_leaves_the_others,
            expired_apps_are_deleted_a_batch_at_a_time,
        ];

        #[tokio::test]
        in_memory() => AppStores::in_memory();

        #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        postgres(pool: PgPool) => AppStores::postgres(pool, On).await;
    }
}

mod external_identities {
    use super::*;

    kernel::contract_tests! {
        checks: [identities_are_linked_once, unlinking_an_account_frees_its_identities];

        #[tokio::test]
        in_memory() => InMemoryExternalIdentityRepository::default();

        #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        postgres(pool: PgPool) => external_identities(pool, On).await;
    }
}

mod service_accounts {
    use super::*;

    kernel::contract_tests! {
        checks: [
            service_accounts_are_kept_listed_and_deleted,
            a_cursor_from_before_4714_bc_is_older_than_every_service_account,
            a_write_and_its_record_are_saved_together,
            client_secrets_work_until_revoked_two_at_a_time,
            client_secrets_that_stopped_working_are_deleted_a_batch_at_a_time,
        ];

        #[tokio::test]
        in_memory() => InMemoryServiceAccountStore::default();

        #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        postgres(pool: PgPool) => service_accounts(pool, On).await;
    }
}

/// The checks that write what is signed or encrypted, with `APP_ENCRYPTION`
/// set to `both`: whatever is there counts.
mod both {
    use super::*;

    mod credentials {
        use super::*;

        kernel::contract_tests! {
            checks: [
                credentials_round_trip,
                a_password_hash_is_replaced_only_while_it_is_the_one_named,
            ];

            #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
            #[ignore = "needs DATABASE_URL; run with --include-ignored"]
            postgres(pool: PgPool) => credentials(pool, Both).await;
        }
    }

    mod refresh_tokens {
        use super::*;

        kernel::contract_tests! {
            checks: [
                refresh_tokens_rotate_and_revoke,
            of_the_calls_that_use_a_refresh_token_at_once_one_does,
                signing_out_elsewhere_ends_every_session_but_one,
                signing_out_elsewhere_needs_a_session_of_the_user_that_goes_on,
                of_the_calls_that_end_a_session_at_once_one_says_that_it_did,
                of_two_sessions_that_sign_out_elsewhere_at_once_one_goes_on,
            ];

            #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
            #[ignore = "needs DATABASE_URL; run with --include-ignored"]
            postgres(pool: PgPool) => refresh_tokens(pool, Both).await;
        }
    }

    mod one_time_tokens {
        use super::*;

        kernel::contract_tests! {
            checks: [
                one_time_tokens_work_once,
            of_the_calls_that_use_a_link_at_once_one_does,
                claiming_a_reset_link_spends_it,
                completing_a_reset_spends_the_users_reset_links,
            ];

            #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
            #[ignore = "needs DATABASE_URL; run with --include-ignored"]
            postgres(pool: PgPool) => one_time_tokens(pool, Both).await;
        }
    }

    mod resets {
        use super::*;

        kernel::contract_tests! {
            checks: [
                a_reset_writes_nothing_once_its_link_is_deleted,
                a_reset_completes_only_with_a_reset_link_of_its_users,
                a_completed_reset_returns_the_sessions_whose_access_tokens_may_still_work,
                of_two_resets_in_flight_the_first_to_complete_writes_alone,
            ];

            #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
            #[ignore = "needs DATABASE_URL; run with --include-ignored"]
            postgres(pool: PgPool) => PasswordStores::postgres(pool, Both).await;
        }
    }

    mod password_changes {
        use super::*;

        kernel::contract_tests! {
            checks: [
                a_change_sets_the_password_and_leaves_no_session_but_the_new_one,
                a_change_writes_nothing_over_a_hash_that_it_did_not_check,
                a_change_whose_session_has_ended_writes_nothing,
                a_change_whose_session_cannot_begin_writes_nothing,
                of_a_change_and_a_reset_in_flight_the_first_to_complete_writes_alone,
                of_the_changes_made_at_once_one_writes,
            ];

            #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
            #[ignore = "needs DATABASE_URL; run with --include-ignored"]
            postgres(pool: PgPool) => PasswordStores::postgres(pool, Both).await;
        }
    }

    mod corrected_addresses {
        use super::*;

        kernel::contract_tests! {
            checks: [
                a_corrected_address_ends_every_session_and_link_and_leaves_the_password,
                a_reset_in_flight_writes_nothing_once_the_address_is_corrected,
            ];

            #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
            #[ignore = "needs DATABASE_URL; run with --include-ignored"]
            postgres(pool: PgPool) => PasswordStores::postgres(pool, Both).await;
        }
    }

    mod connected_apps {
        use super::*;

        kernel::contract_tests! {
            checks: [
                an_app_its_code_and_the_record_are_saved_together,
                an_apps_token_is_exchanged_once,
                of_the_calls_that_bring_one_token_at_once_one_gets_the_next,
                a_connection_that_ended_gets_no_token_and_is_not_listed,
                whatever_ends_a_session_ends_the_connection,
                a_users_apps_are_listed_a_page_at_a_time_the_latest_first,
            ];

            #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
            #[ignore = "needs DATABASE_URL; run with --include-ignored"]
            postgres(pool: PgPool) => AppStores::postgres(pool, Both).await;
        }
    }

    mod external_identities {
        use super::*;

        kernel::contract_tests! {
            checks: [
                identities_are_linked_once,
            ];

            #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
            #[ignore = "needs DATABASE_URL; run with --include-ignored"]
            postgres(pool: PgPool) => external_identities(pool, Both).await;
        }
    }

    mod service_accounts {
        use super::*;

        kernel::contract_tests! {
            checks: [
                service_accounts_are_kept_listed_and_deleted,
                a_write_and_its_record_are_saved_together,
                client_secrets_work_until_revoked_two_at_a_time,
            ];

            #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
            #[ignore = "needs DATABASE_URL; run with --include-ignored"]
            postgres(pool: PgPool) => service_accounts(pool, Both).await;
        }
    }
}

/// As [`both`], with `APP_ENCRYPTION` set to `off`: nothing is signed or
/// encrypted.
mod off {
    use super::*;

    mod credentials {
        use super::*;

        kernel::contract_tests! {
            checks: [
                credentials_round_trip,
                a_password_hash_is_replaced_only_while_it_is_the_one_named,
            ];

            #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
            #[ignore = "needs DATABASE_URL; run with --include-ignored"]
            postgres(pool: PgPool) => credentials(pool, Off).await;
        }
    }

    mod refresh_tokens {
        use super::*;

        kernel::contract_tests! {
            checks: [
                refresh_tokens_rotate_and_revoke,
            of_the_calls_that_use_a_refresh_token_at_once_one_does,
                signing_out_elsewhere_ends_every_session_but_one,
                signing_out_elsewhere_needs_a_session_of_the_user_that_goes_on,
                of_the_calls_that_end_a_session_at_once_one_says_that_it_did,
                of_two_sessions_that_sign_out_elsewhere_at_once_one_goes_on,
            ];

            #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
            #[ignore = "needs DATABASE_URL; run with --include-ignored"]
            postgres(pool: PgPool) => refresh_tokens(pool, Off).await;
        }
    }

    mod one_time_tokens {
        use super::*;

        kernel::contract_tests! {
            checks: [
                one_time_tokens_work_once,
            of_the_calls_that_use_a_link_at_once_one_does,
                claiming_a_reset_link_spends_it,
                completing_a_reset_spends_the_users_reset_links,
            ];

            #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
            #[ignore = "needs DATABASE_URL; run with --include-ignored"]
            postgres(pool: PgPool) => one_time_tokens(pool, Off).await;
        }
    }

    mod resets {
        use super::*;

        kernel::contract_tests! {
            checks: [
                a_reset_writes_nothing_once_its_link_is_deleted,
                a_reset_completes_only_with_a_reset_link_of_its_users,
                a_completed_reset_returns_the_sessions_whose_access_tokens_may_still_work,
                of_two_resets_in_flight_the_first_to_complete_writes_alone,
            ];

            #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
            #[ignore = "needs DATABASE_URL; run with --include-ignored"]
            postgres(pool: PgPool) => PasswordStores::postgres(pool, Off).await;
        }
    }

    mod password_changes {
        use super::*;

        kernel::contract_tests! {
            checks: [
                a_change_sets_the_password_and_leaves_no_session_but_the_new_one,
                a_change_writes_nothing_over_a_hash_that_it_did_not_check,
                a_change_whose_session_has_ended_writes_nothing,
                a_change_whose_session_cannot_begin_writes_nothing,
                of_a_change_and_a_reset_in_flight_the_first_to_complete_writes_alone,
                of_the_changes_made_at_once_one_writes,
            ];

            #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
            #[ignore = "needs DATABASE_URL; run with --include-ignored"]
            postgres(pool: PgPool) => PasswordStores::postgres(pool, Off).await;
        }
    }

    mod corrected_addresses {
        use super::*;

        kernel::contract_tests! {
            checks: [
                a_corrected_address_ends_every_session_and_link_and_leaves_the_password,
                a_reset_in_flight_writes_nothing_once_the_address_is_corrected,
            ];

            #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
            #[ignore = "needs DATABASE_URL; run with --include-ignored"]
            postgres(pool: PgPool) => PasswordStores::postgres(pool, Off).await;
        }
    }

    mod connected_apps {
        use super::*;

        kernel::contract_tests! {
            checks: [
                an_app_its_code_and_the_record_are_saved_together,
                an_apps_token_is_exchanged_once,
                of_the_calls_that_bring_one_token_at_once_one_gets_the_next,
                a_connection_that_ended_gets_no_token_and_is_not_listed,
                whatever_ends_a_session_ends_the_connection,
                a_users_apps_are_listed_a_page_at_a_time_the_latest_first,
            ];

            #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
            #[ignore = "needs DATABASE_URL; run with --include-ignored"]
            postgres(pool: PgPool) => AppStores::postgres(pool, Off).await;
        }
    }

    mod external_identities {
        use super::*;

        kernel::contract_tests! {
            checks: [
                identities_are_linked_once,
            ];

            #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
            #[ignore = "needs DATABASE_URL; run with --include-ignored"]
            postgres(pool: PgPool) => external_identities(pool, Off).await;
        }
    }

    mod service_accounts {
        use super::*;

        kernel::contract_tests! {
            checks: [
                service_accounts_are_kept_listed_and_deleted,
                a_write_and_its_record_are_saved_together,
                client_secrets_work_until_revoked_two_at_a_time,
            ];

            #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
            #[ignore = "needs DATABASE_URL; run with --include-ignored"]
            postgres(pool: PgPool) => service_accounts(pool, Off).await;
        }
    }
}

mod revoked_tokens {
    use std::time::Duration;

    use identity_domain::{RevokedTokens, SessionId};
    use identity_infrastructure::{InMemoryRevokedTokens, PgRevokedTokens, RedisRevokedTokens};
    use kernel::{TimeDelta, Timestamp};
    use platform::cache::{RedisCache, patient_redis_connection};
    use sqlx::PgPool;
    use uuid::Uuid;

    // Each check gets a list that begins as it starts.
    kernel::contract_tests! {
        checks: [
            a_revoked_session_is_refused_and_no_other,
            a_revoked_principal_is_refused_in_every_session_and_in_none,
            entries_last_their_time_to_live_and_no_longer,
            an_entry_listed_again_keeps_the_later_end,
            several_sessions_or_none_can_be_revoked_at_once,
            a_token_issued_before_the_list_began_is_refused,
            a_client_that_refreshes_at_once_is_refused_once,
            a_token_issued_once_the_list_has_begun_works_at_once,
            the_sweep_deletes_nothing_that_still_counts,
        ];

        #[tokio::test]
        in_memory() => InMemoryRevokedTokens::starting_at(Timestamp::now());

        #[tokio::test]
        #[ignore = "needs Valkey or Redis on localhost:6379 (docker compose up -d); run with --include-ignored"]
        redis() => redis();

        #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        postgres(pool: PgPool) => PgRevokedTokens::new(crate::by_the_writer_alone(pool));
    }

    /// The Valkey of `docker-compose.yml`, on the writer alone, as
    /// `framework` gives it, with keys of the check's own: a server that has
    /// no list yet, as one that lost its data.
    fn redis() -> RedisRevokedTokens {
        let connection = patient_redis_connection("redis://localhost:6379").expect("a valid URL");
        RedisRevokedTokens::with_prefix(
            RedisCache::new(
                "the Valkey of docker-compose.yml",
                connection.clone(),
                connection,
            ),
            format!("test:revoked:{}", Uuid::now_v7()),
        )
    }

    /// Entries are kept a minute at most, so a shared server forgets them.
    const MINUTE: TimeDelta = TimeDelta::minutes(1);

    /// Whether a token issued after the list began is refused.
    async fn revoked(
        list: &dyn RevokedTokens,
        principal: Uuid,
        session: Option<SessionId>,
    ) -> bool {
        let issued_at = Timestamp::now() + TimeDelta::hours(1);
        list.is_revoked(principal, session, issued_at)
            .await
            .expect("ask")
    }

    async fn a_token_issued_before_the_list_began_is_refused(list: &dyn RevokedTokens) {
        let (user, session) = (Uuid::now_v7(), SessionId::new());
        let before = Timestamp::now() - MINUTE;

        for _ in 0..2 {
            assert!(
                list.is_revoked(user, Some(session), before)
                    .await
                    .expect("ask"),
                "it may have been revoked before"
            );
            assert!(
                !revoked(list, user, Some(session)).await,
                "the list began once"
            );
        }
    }

    /// A client takes a second 401, with the token it has just been given,
    /// for the end of its session: that token must work, though the list
    /// began in the second before it was issued, and `iat` has no more than
    /// the second.
    async fn a_client_that_refreshes_at_once_is_refused_once(list: &dyn RevokedTokens) {
        let (user, session) = (Uuid::now_v7(), SessionId::new());
        let before = Timestamp::now() - MINUTE;
        let old = list.is_revoked(user, Some(session), before).await;

        let refreshed = Timestamp::now();
        let new = list.is_revoked(user, Some(session), refreshed).await;

        assert!(old.expect("ask"));
        assert!(!new.expect("ask"), "its new token is refused too");
    }

    /// Each flow that issues a token has the list begin first: the token
    /// must work, though the list may have begun in the second before it was
    /// issued, and nobody asked about another token since.
    async fn a_token_issued_once_the_list_has_begun_works_at_once(list: &dyn RevokedTokens) {
        let (user, session) = (Uuid::now_v7(), SessionId::new());
        list.begin().await.expect("begin");
        let issued_at = Timestamp::now();

        let refused = list.is_revoked(user, Some(session), issued_at).await;
        let before = list.is_revoked(user, Some(session), issued_at - MINUTE);

        assert!(!refused.expect("ask"), "refused, though it was just issued");
        assert!(before.await.expect("ask"), "it may have been revoked");
    }

    async fn a_revoked_session_is_refused_and_no_other(list: &dyn RevokedTokens) {
        let (user, session, other) = (Uuid::now_v7(), SessionId::new(), SessionId::new());
        assert!(!revoked(list, user, Some(session)).await);

        list.revoke_sessions(&[session], MINUTE)
            .await
            .expect("revoke");

        assert!(revoked(list, user, Some(session)).await);
        assert!(!revoked(list, user, Some(other)).await);
        assert!(!revoked(list, user, None).await);
    }

    async fn a_revoked_principal_is_refused_in_every_session_and_in_none(list: &dyn RevokedTokens) {
        let (principal, other) = (Uuid::now_v7(), Uuid::now_v7());

        list.revoke_principal(principal, MINUTE)
            .await
            .expect("revoke");

        assert!(revoked(list, principal, Some(SessionId::new())).await);
        assert!(revoked(list, principal, None).await);
        assert!(!revoked(list, other, Some(SessionId::new())).await);
        assert!(!revoked(list, other, None).await);
    }

    async fn entries_last_their_time_to_live_and_no_longer(list: &dyn RevokedTokens) {
        let (principal, session) = (Uuid::now_v7(), SessionId::new());
        let ttl = TimeDelta::milliseconds(300);
        list.revoke_sessions(&[session], ttl).await.expect("revoke");
        list.revoke_principal(principal, ttl).await.expect("revoke");
        assert!(revoked(list, Uuid::now_v7(), Some(session)).await);
        assert!(revoked(list, principal, None).await);

        tokio::time::sleep(Duration::from_millis(600)).await;

        assert!(!revoked(list, Uuid::now_v7(), Some(session)).await);
        assert!(!revoked(list, principal, None).await);
    }

    /// Instances whose request timeouts differ list a deleted user for
    /// different times: the last to write must not cut the other short.
    async fn an_entry_listed_again_keeps_the_later_end(list: &dyn RevokedTokens) {
        let (shortened, lengthened) = (Uuid::now_v7(), Uuid::now_v7());
        let (session, other) = (SessionId::new(), SessionId::new());
        let short = TimeDelta::milliseconds(300);

        // Long, then short: the long one stays.
        list.revoke_principal(shortened, MINUTE)
            .await
            .expect("revoke");
        list.revoke_principal(shortened, short)
            .await
            .expect("revoke again");
        list.revoke_sessions(&[session], MINUTE)
            .await
            .expect("revoke");
        list.revoke_sessions(&[session], short)
            .await
            .expect("revoke again");
        // Short, then long: the long one wins.
        list.revoke_principal(lengthened, short)
            .await
            .expect("revoke");
        list.revoke_principal(lengthened, MINUTE)
            .await
            .expect("revoke again");
        list.revoke_sessions(&[other], short).await.expect("revoke");
        list.revoke_sessions(&[other], MINUTE)
            .await
            .expect("revoke again");

        tokio::time::sleep(Duration::from_millis(600)).await;

        assert!(
            revoked(list, shortened, None).await,
            "a shorter revocation cut a longer one short"
        );
        assert!(
            revoked(list, Uuid::now_v7(), Some(session)).await,
            "a shorter revocation cut a session's longer one short"
        );
        assert!(revoked(list, lengthened, None).await);
        assert!(revoked(list, Uuid::now_v7(), Some(other)).await);
    }

    async fn several_sessions_or_none_can_be_revoked_at_once(list: &dyn RevokedTokens) {
        list.revoke_sessions(&[], MINUTE)
            .await
            .expect("revoke none");
        let (one, other) = (SessionId::new(), SessionId::new());
        let sessions = [one, other, one];

        list.revoke_sessions(&sessions, MINUTE)
            .await
            .expect("revoke two, one of them named twice");

        for session in sessions {
            assert!(revoked(list, Uuid::now_v7(), Some(session)).await);
        }
    }

    /// Some lists forget what is past by themselves, and have nothing to
    /// delete: none may delete an entry that still refuses a token, nor what
    /// says that the list has begun.
    async fn the_sweep_deletes_nothing_that_still_counts(list: &dyn RevokedTokens) {
        let (user, session, past) = (Uuid::now_v7(), SessionId::new(), SessionId::new());
        list.begin().await.expect("begin");
        let issued_at = Timestamp::now();
        list.revoke_sessions(&[session], MINUTE)
            .await
            .expect("revoke");
        list.revoke_sessions(&[past], TimeDelta::milliseconds(1))
            .await
            .expect("revoke");
        tokio::time::sleep(Duration::from_millis(50)).await;

        let deleted = list.delete_expired(100).await.expect("sweep");
        let again = list.delete_expired(100).await.expect("sweep again");

        assert!(deleted <= 1, "deleted {deleted}");
        assert_eq!(again, 0);
        assert!(revoked(list, user, Some(session)).await);
        let refused = list.is_revoked(user, Some(past), issued_at).await;
        assert!(!refused.expect("ask"), "the list has begun again");
    }
}

mod attempts {
    use std::{num::NonZeroU32, time::Duration};

    use identity_domain::{
        Attempt, AttemptFlow, AttemptKey, AttemptKeys, AttemptLimit, AttemptLimiter, Limit,
    };
    use identity_infrastructure::{
        InMemoryAttemptLimiter, PgAttemptLimiter, RedisAttemptLimiter, RememberingAttemptLimiter,
    };
    use kernel::TimeDelta;
    use platform::cache::{RedisCache, patient_redis_connection};
    use sqlx::PgPool;
    use uuid::Uuid;

    kernel::contract_tests! {
        checks: [
            allows_the_most_attempts_then_refuses_until_the_window_ends,
            a_window_ends_and_its_count_starts_again,
            a_window_lasts_from_its_first_attempt,
            a_refused_attempt_counts_against_no_key,
            keys_count_apart,
            the_wait_is_the_longest_of_the_full_keys,
            attempts_made_together_are_never_allowed_past_a_limit,
            an_attempt_with_no_limit_is_allowed,
            the_sweep_deletes_no_count_of_a_window_still_open,
        ];

        #[tokio::test]
        in_memory() => InMemoryAttemptLimiter::default();

        #[tokio::test]
        in_memory_with_a_most() => InMemoryAttemptLimiter::holding_at_most(1_000);

        #[tokio::test]
        remembering() => RememberingAttemptLimiter::new(InMemoryAttemptLimiter::default(), 1_000);

        #[tokio::test]
        #[ignore = "needs Valkey or Redis on localhost:6379 (docker compose up -d); run with --include-ignored"]
        redis() => redis(&prefix());

        #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        postgres(pool: PgPool) => PgAttemptLimiter::new(crate::by_the_writer_alone(pool), 1_000);
    }

    /// What the keys of one check's own start with.
    fn prefix() -> String {
        format!("test:attempts:{}", Uuid::now_v7())
    }

    /// The Valkey of `docker-compose.yml`, on the writer alone, as
    /// `framework` gives it, with keys that start with `prefix`.
    fn redis(prefix: &str) -> RedisAttemptLimiter {
        let connection = patient_redis_connection("redis://localhost:6379").expect("a valid URL");
        RedisAttemptLimiter::with_prefix(
            RedisCache::new(
                "the Valkey of docker-compose.yml",
                connection.clone(),
                connection,
            ),
            prefix,
        )
    }

    /// A key no other check counts by.
    fn key() -> AttemptKey {
        AttemptKeys::derived_from(Uuid::now_v7().as_bytes())
            .principal(AttemptFlow::SignIn, Uuid::now_v7())
    }

    /// `key` may make `max` attempts in a window that lasts `window`. Windows
    /// last a few minutes at most, so a shared server forgets them.
    fn limit(key: AttemptKey, max: u32, window: TimeDelta) -> AttemptLimit {
        AttemptLimit {
            key,
            limit: Limit {
                max: NonZeroU32::new(max).expect("not zero"),
                window,
            },
        }
    }

    const MINUTE: TimeDelta = TimeDelta::minutes(1);

    async fn attempt(limiter: &dyn AttemptLimiter, limits: &[AttemptLimit]) -> Attempt {
        limiter
            .attempt(AttemptFlow::SignIn, limits)
            .await
            .expect("count")
    }

    /// How long the attempt must wait, if it was refused.
    async fn refused(limiter: &dyn AttemptLimiter, limits: &[AttemptLimit]) -> Option<TimeDelta> {
        match attempt(limiter, limits).await {
            Attempt::Allowed => None,
            Attempt::Refused { retry_after } => Some(retry_after),
        }
    }

    async fn allows_the_most_attempts_then_refuses_until_the_window_ends(
        limiter: &dyn AttemptLimiter,
    ) {
        let three = limit(key(), 3, MINUTE);

        for _ in 0..3 {
            assert_eq!(attempt(limiter, &[three]).await, Attempt::Allowed);
        }
        for _ in 0..2 {
            let wait = refused(limiter, &[three])
                .await
                .expect("the fourth is refused");
            assert!(wait > TimeDelta::zero() && wait <= MINUTE, "{wait}");
        }
    }

    async fn a_window_ends_and_its_count_starts_again(limiter: &dyn AttemptLimiter) {
        let once = limit(key(), 1, TimeDelta::milliseconds(300));
        assert_eq!(attempt(limiter, &[once]).await, Attempt::Allowed);
        assert!(refused(limiter, &[once]).await.is_some());

        tokio::time::sleep(Duration::from_millis(600)).await;

        assert_eq!(attempt(limiter, &[once]).await, Attempt::Allowed);
        assert!(refused(limiter, &[once]).await.is_some());
    }

    async fn a_window_lasts_from_its_first_attempt(limiter: &dyn AttemptLimiter) {
        let twice = limit(key(), 2, TimeDelta::milliseconds(1_500));
        assert_eq!(attempt(limiter, &[twice]).await, Attempt::Allowed);
        tokio::time::sleep(Duration::from_millis(900)).await;
        assert_eq!(attempt(limiter, &[twice]).await, Attempt::Allowed);
        tokio::time::sleep(Duration::from_millis(900)).await;

        for _ in 0..2 {
            assert_eq!(attempt(limiter, &[twice]).await, Attempt::Allowed);
        }

        assert!(refused(limiter, &[twice]).await.is_some());
    }

    async fn a_refused_attempt_counts_against_no_key(limiter: &dyn AttemptLimiter) {
        let (once, twice) = (limit(key(), 1, MINUTE), limit(key(), 2, MINUTE));
        assert_eq!(attempt(limiter, &[once, twice]).await, Attempt::Allowed);

        for _ in 0..3 {
            assert!(refused(limiter, &[once, twice]).await.is_some());
        }

        assert_eq!(
            attempt(limiter, &[twice]).await,
            Attempt::Allowed,
            "the refusals did not count against the key that had room"
        );
        assert!(refused(limiter, &[twice]).await.is_some());
    }

    async fn keys_count_apart(limiter: &dyn AttemptLimiter) {
        let (full, other) = (limit(key(), 1, MINUTE), limit(key(), 1, MINUTE));
        assert_eq!(attempt(limiter, &[full]).await, Attempt::Allowed);
        assert!(refused(limiter, &[full]).await.is_some());

        assert_eq!(attempt(limiter, &[other]).await, Attempt::Allowed);
    }

    async fn the_wait_is_the_longest_of_the_full_keys(limiter: &dyn AttemptLimiter) {
        let short = limit(key(), 1, MINUTE);
        let long = limit(key(), 1, MINUTE * 3);
        let roomy = limit(key(), 5, MINUTE * 10);
        assert_eq!(attempt(limiter, &[short]).await, Attempt::Allowed);
        assert_eq!(attempt(limiter, &[long]).await, Attempt::Allowed);

        let wait = refused(limiter, &[short, long, roomy])
            .await
            .expect("refused");

        assert!(wait > MINUTE * 2 && wait <= MINUTE * 3, "{wait}");
    }

    async fn attempts_made_together_are_never_allowed_past_a_limit(limiter: &dyn AttemptLimiter) {
        let three = [limit(key(), 3, MINUTE), limit(key(), 5, MINUTE)];
        let one = || attempt(limiter, &three);

        let outcomes = tokio::join!(one(), one(), one(), one(), one(), one(), one(), one());

        let outcomes = [
            outcomes.0, outcomes.1, outcomes.2, outcomes.3, outcomes.4, outcomes.5, outcomes.6,
            outcomes.7,
        ];
        let allowed = outcomes
            .iter()
            .filter(|outcome| **outcome == Attempt::Allowed)
            .count();
        assert_eq!(allowed, 3);
        assert!(refused(limiter, &three[1..]).await.is_none(), "5 - 3 left");
    }

    async fn an_attempt_with_no_limit_is_allowed(limiter: &dyn AttemptLimiter) {
        for _ in 0..3 {
            assert_eq!(attempt(limiter, &[]).await, Attempt::Allowed);
        }
    }

    /// Some stores forget a count by themselves, and have none to delete.
    async fn the_sweep_deletes_no_count_of_a_window_still_open(limiter: &dyn AttemptLimiter) {
        let once = limit(key(), 1, MINUTE);
        let brief = limit(key(), 1, TimeDelta::milliseconds(1));
        assert_eq!(attempt(limiter, &[once]).await, Attempt::Allowed);
        assert_eq!(attempt(limiter, &[brief]).await, Attempt::Allowed);
        tokio::time::sleep(Duration::from_millis(50)).await;

        let deleted = limiter.delete_ended(100).await.expect("sweep");
        let again = limiter.delete_ended(100).await.expect("sweep again");

        assert!(deleted <= 1, "deleted {deleted}");
        assert_eq!(again, 0);
        assert!(refused(limiter, &[once]).await.is_some());
        assert_eq!(attempt(limiter, &[brief]).await, Attempt::Allowed);
    }

    /// Two instances of the server, each with a limiter of its own on one
    /// store: a clone of the one in memory, as the tasks of one process
    /// share it, or another client of the same Redis or Postgres, as
    /// instances share it. The server's limits on requests count so
    /// (ADR 0084), and those on attempts.
    mod shared {
        use super::*;

        kernel::contract_tests! {
            checks: [two_instances_share_one_count];

            #[tokio::test]
            in_memory() => {
                let limiter = InMemoryAttemptLimiter::default();
                (limiter.clone(), limiter)
            };

            #[tokio::test]
            #[ignore = "needs Valkey or Redis on localhost:6379 (docker compose up -d); run with --include-ignored"]
            redis() => {
                let prefix = prefix();
                let instance = || RememberingAttemptLimiter::new(redis(&prefix), 1_000);
                (instance(), instance())
            };

            #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
            #[ignore = "needs DATABASE_URL; run with --include-ignored"]
            postgres(pool: PgPool) => {
                let instance = || PgAttemptLimiter::new(pool.clone(), 1_000);
                (instance(), instance())
            };
        }

        async fn two_instances_share_one_count<L: AttemptLimiter>((one, other): &(L, L)) {
            let keys = AttemptKeys::derived_from(Uuid::now_v7().as_bytes());
            let address = "203.0.113.7".parse().expect("an address");
            let three = [limit(keys.requests_from("default", address), 3, MINUTE)];

            assert_eq!(request(one, &three).await, Attempt::Allowed);
            assert_eq!(request(other, &three).await, Attempt::Allowed);
            assert_eq!(request(one, &three).await, Attempt::Allowed);

            assert!(
                matches!(
                    request(other, &three).await,
                    Attempt::Refused { retry_after } if retry_after <= MINUTE
                ),
                "the fourth request is refused, wherever it is counted"
            );
            assert!(matches!(
                request(one, &three).await,
                Attempt::Refused { .. }
            ));
        }

        async fn request(limiter: &dyn AttemptLimiter, limits: &[AttemptLimit]) -> Attempt {
            limiter
                .attempt(AttemptFlow::Request, limits)
                .await
                .expect("count")
        }
    }
}

// The tests are in a module named after the integration whose service
// they need, which CI selects them by (xtask/src/integrations.rs).
//
// Many change rows with SQL, as another request would, or an instance of the
// release before. So `APP_ENCRYPTION` is `both` here, with which such changes
// count.
mod postgres {
    use std::time::Duration;

    use super::*;

    /// Takes the user's lock in `tx`, by the key that the adapters' own
    /// `lock_user` takes it by, until `tx` ends.
    async fn lock_user(tx: &mut sqlx::PgTransaction<'_>, user_id: Uuid) {
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1::uuid::text, 0))")
            .bind(user_id)
            .execute(&mut **tx)
            .await
            .expect("take the user's lock");
    }

    /// Returns once a session of the test's database waits for an advisory
    /// lock, which only the user's lock is here.
    async fn a_session_waits_for_the_users_lock(pool: &PgPool) {
        a_session_waits(
            pool,
            "SELECT EXISTS (SELECT 1 FROM pg_locks WHERE locktype = 'advisory' \
             AND NOT granted AND database = \
             (SELECT oid FROM pg_database WHERE datname = current_database()))",
        )
        .await;
    }

    /// Returns once `waits` says that a session of the test's database waits
    /// for a lock.
    async fn a_session_waits(pool: &PgPool, waits: &'static str) {
        let mut waiting = false;
        for _ in 0..1_000 {
            waiting = sqlx::query_scalar(waits)
                .fetch_one(pool)
                .await
                .expect("read the locks");
            if waiting {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(waiting, "nothing waited for the lock within 10 seconds");
    }

    /// Changes the password of `user`, from [`OLD`] to [`NEW`], as they ask
    /// for it in their session, in a task of its own.
    fn change_on(
        pool: &PgPool,
        user: &User,
        now: Timestamp,
    ) -> tokio::task::JoinHandle<Result<PasswordChange, AppError>> {
        let asking = user.session.session_id();
        let first = refresh_token(user.credential.user_id(), SessionId::new(), now);
        let links = one_time_tokens(pool.clone(), Both);
        tokio::spawn(async move {
            let links = links.await;
            let (current, new) = (PasswordHash::from_phc(OLD), PasswordHash::from_phc(NEW));
            let changed = links.change_password(asking, &current, new, &first, now);
            changed.await
        })
    }

    /// Stores a token in `holder`, which holds the user's lock, as a sign-in
    /// does: a copy of `token`, but for what names it and its session, which
    /// it returns.
    async fn sign_in_as(token: &RefreshToken, holder: &mut sqlx::PgTransaction<'_>) -> SessionId {
        let session: Uuid = sqlx::query_scalar(
            "INSERT INTO identity.refresh_tokens \
                 (id, token_hash, session_id, user_id, issued_at, expires_at) \
             SELECT gen_random_uuid(), sha256(token_hash), gen_random_uuid(), user_id, \
                 issued_at, expires_at \
             FROM identity.refresh_tokens WHERE token_hash = $1 \
             RETURNING session_id",
        )
        .bind(token.hash().as_bytes().as_slice())
        .fetch_one(&mut **holder)
        .await
        .expect("sign in");
        SessionId::from_uuid(session)
    }

    /// `complete_reset` reads the link only once it holds the user's lock,
    /// which an erasure's `CredentialRepository::delete` takes once the
    /// erasure has deleted the links: links deleted while it waits for the
    /// lock are gone when it reads them, and it writes nothing.
    #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_reset_reads_its_link_once_it_holds_the_users_lock(pool: PgPool) {
        let stores = PasswordStores::postgres(pool.clone(), Both).await;
        let now = SystemClock.now();
        let user = Uuid::now_v7();
        let session = refresh_token(user, SessionId::new(), now);
        stores.sessions.insert(&session).await.expect("insert");
        let link = stores.claimed_link(user, now).await;
        let mut holder = pool.begin().await.expect("begin");
        lock_user(&mut holder, user).await;

        let reset = {
            let links = one_time_tokens(pool.clone(), Both).await;
            let hash = *link.hash();
            tokio::spawn(async move {
                links
                    .complete_reset(
                        &hash,
                        user,
                        PasswordHash::from_phc("$argon2id$new"),
                        now,
                        now,
                    )
                    .await
            })
        };
        // While it waits for the lock, her links are deleted, as her
        // erasure deletes them; then the lock is released.
        a_session_waits_for_the_users_lock(&pool).await;
        stores
            .links
            .delete_all(user)
            .await
            .expect("delete her links");
        holder.commit().await.expect("release the lock");

        assert_eq!(
            reset.await.expect("the reset ran").expect("complete"),
            None,
            "its link is gone"
        );
        assert_eq!(
            stores.credentials.find(user).await.expect("find"),
            None,
            "no password is written"
        );
        assert_eq!(
            stores.state(&session, now).await,
            RefreshTokenState::Active,
            "no session ends"
        );
    }

    /// `revoke_session` reads the session's tokens only once it holds its
    /// user's lock, which whatever stores one takes: a token that is stored
    /// while it waits, as by a refresh under way, is revoked too.
    #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn ending_a_session_reads_its_tokens_once_it_holds_the_users_lock(pool: PgPool) {
        let store = refresh_tokens(pool.clone(), Both).await;
        let now = SystemClock.now();
        let (user, session) = (Uuid::now_v7(), SessionId::new());
        let token = refresh_token(user, session, now);
        store.insert(&token).await.expect("insert");
        let mut holder = pool.begin().await.expect("begin");
        lock_user(&mut holder, user).await;

        let ending = {
            let store = store.clone();
            tokio::spawn(async move { store.revoke_session(session, now).await })
        };
        a_session_waits_for_the_users_lock(&pool).await;
        let next = refresh_token(user, session, now);
        sqlx::query(
            "INSERT INTO identity.refresh_tokens \
                 (id, token_hash, session_id, user_id, issued_at, expires_at) \
             SELECT gen_random_uuid(), $2, session_id, user_id, issued_at, expires_at \
             FROM identity.refresh_tokens WHERE token_hash = $1",
        )
        .bind(token.hash().as_bytes().as_slice())
        .bind(next.hash().as_bytes().as_slice())
        .execute(&mut *holder)
        .await
        .expect("store the next token");
        holder.commit().await.expect("release the lock");

        assert!(ending.await.expect("it ran").expect("end the session"));
        for token in [&token, &next] {
            assert_eq!(state(&store, token, now).await, RefreshTokenState::Revoked);
        }
    }

    /// `revoke_others` reads the user's sessions only once it holds their
    /// lock, which whatever ends one, or stores a token of one, takes: a
    /// sign-in's that is stored while it waits ends too, and it ends none if
    /// the one it was to keep has ended by then.
    #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn signing_out_elsewhere_reads_the_sessions_once_it_holds_the_users_lock(pool: PgPool) {
        let store = refresh_tokens(pool.clone(), Both).await;
        let now = SystemClock.now();
        for ended_meanwhile in [false, true] {
            let user = Uuid::now_v7();
            let here = refresh_token(user, SessionId::new(), now);
            let there = refresh_token(user, SessionId::new(), now);
            for token in [&here, &there] {
                store.insert(token).await.expect("insert");
            }
            let mut holder = pool.begin().await.expect("begin");
            lock_user(&mut holder, user).await;

            let signing_out = {
                let (store, keep) = (store.clone(), here.session_id());
                tokio::spawn(async move { store.revoke_others(user, keep, now, now).await })
            };
            a_session_waits_for_the_users_lock(&pool).await;
            let signed_in = sign_in_as(&there, &mut holder).await;
            if ended_meanwhile {
                sqlx::query(
                    "UPDATE identity.refresh_tokens SET revoked_at = issued_at \
                     WHERE session_id = $1",
                )
                .bind(here.session_id().as_uuid())
                .execute(&mut *holder)
                .await
                .expect("end the session to keep");
            }
            holder.commit().await.expect("release the lock");

            let others = signing_out.await.expect("it ran").expect("revoke the rest");
            let ended = others.map(|others| by_id(others.ended));
            let expected = by_id(vec![there.session_id(), signed_in]);
            let active = state(&store, &there, now).await == RefreshTokenState::Active;
            if ended_meanwhile {
                assert_eq!(ended, None);
                assert!(active, "it ended nothing");
            } else {
                assert_eq!(ended, Some(expected));
                assert!(!active);
            }
        }
    }

    /// The change of a password waits while an operator's correction of the
    /// user's address ends their sessions, the one that asked included, and
    /// then changes nothing.
    #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_change_that_waits_while_the_sessions_end_changes_nothing(pool: PgPool) {
        let stores = PasswordStores::postgres(pool.clone(), Both).await;
        let now = SystemClock.now();
        let user = stores.user(now).await;
        let id = user.credential.user_id();
        let mut holder = pool.begin().await.expect("begin");
        lock_user(&mut holder, id).await;

        let change = change_on(&pool, &user, now);
        a_session_waits_for_the_users_lock(&pool).await;
        sqlx::query("UPDATE identity.refresh_tokens SET revoked_at = issued_at WHERE user_id = $1")
            .bind(id)
            .execute(&mut *holder)
            .await
            .expect("end the sessions");
        let since = sign_in_as(&user.session, &mut holder).await;
        holder.commit().await.expect("release the lock");

        let changed = change.await.expect("the change ran").expect("change");
        assert_eq!(changed, PasswordChange::SignedOut);
        let credential = stores.credentials.find(id).await.expect("find");
        assert_eq!(credential, Some(user.credential));
        let going: Vec<Uuid> = sqlx::query_scalar(
            "SELECT session_id FROM identity.refresh_tokens \
             WHERE user_id = $1 AND revoked_at IS NULL",
        )
        .bind(id)
        .fetch_all(&pool)
        .await
        .expect("read the sessions");
        assert_eq!(going, [since.as_uuid()], "whoever signed in since stays so");
    }

    /// `change_password` ends the user's sessions only once it holds their
    /// lock, which a sign-in takes to store its token: one that stores it
    /// just before has signed in with the password that the change replaces,
    /// and its session ends with the others.
    #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_change_reads_the_sessions_once_it_holds_the_users_lock(pool: PgPool) {
        let stores = PasswordStores::postgres(pool.clone(), Both).await;
        let now = SystemClock.now();
        let user = stores.user(now).await;
        let id = user.credential.user_id();
        let mut holder = pool.begin().await.expect("begin");
        lock_user(&mut holder, id).await;

        let change = change_on(&pool, &user, now);
        a_session_waits_for_the_users_lock(&pool).await;
        let signed_in = sign_in_as(&user.session, &mut holder).await;
        holder.commit().await.expect("release the lock");

        let changed = change.await.expect("the change ran").expect("change");
        assert_eq!(
            by_id(ended_by(changed)),
            by_id(vec![user.session.session_id(), signed_in])
        );
        let revoked: bool = sqlx::query_scalar(
            "SELECT bool_and(revoked_at IS NOT NULL) FROM identity.refresh_tokens \
             WHERE session_id = $1",
        )
        .bind(signed_in.as_uuid())
        .fetch_one(&pool)
        .await
        .expect("read the session");
        assert!(revoked, "the session of the sign-in ends");
    }

    /// `delete_all_and_end_sessions` reads what there is only once it holds
    /// the user's lock: a session that a sign-in stores just before ends with
    /// the others.
    #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_corrected_address_ends_the_sessions_that_are_there_once_it_holds_the_users_lock(
        pool: PgPool,
    ) {
        let stores = PasswordStores::postgres(pool.clone(), Both).await;
        let now = SystemClock.now();
        let user = stores.user(now).await;
        let id = user.credential.user_id();
        let mut holder = pool.begin().await.expect("begin");
        lock_user(&mut holder, id).await;

        let ending = {
            let links = one_time_tokens(pool.clone(), Both).await;
            tokio::spawn(async move { links.delete_all_and_end_sessions(id, now, now).await })
        };
        a_session_waits_for_the_users_lock(&pool).await;
        assert!(stores.left_alone(&user, now).await, "nothing yet");
        let signed_in = sign_in_as(&user.session, &mut holder).await;
        holder.commit().await.expect("release the lock");

        let ended = ending.await.expect("it ran").expect("end them");
        assert_eq!(
            by_id(ended),
            by_id(vec![user.session.session_id(), signed_in])
        );
        let going: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM identity.refresh_tokens \
             WHERE user_id = $1 AND revoked_at IS NULL",
        )
        .bind(id)
        .fetch_one(&pool)
        .await
        .expect("count the sessions");
        assert_eq!(going, 0);
        assert!(!stores.keeps(&user.link).await);
    }

    /// A sign-in that hashes the same password again holds the credential
    /// but not the user's lock. A change waits for it to end, and writes
    /// nothing over the hash that it leaves, which the change did not check.
    #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_change_compares_the_hash_that_a_sign_in_leaves(pool: PgPool) {
        let stores = PasswordStores::postgres(pool.clone(), Both).await;
        let now = SystemClock.now();
        for commits in [true, false] {
            let user = stores.user(now).await;
            let id = user.credential.user_id();
            let mut holder = pool.begin().await.expect("begin");
            sqlx::query("UPDATE identity.credentials SET password_hash = $2 WHERE user_id = $1")
                .bind(id)
                .bind("$argon2id$again")
                .execute(&mut *holder)
                .await
                .expect("hash it again");

            let change = change_on(&pool, &user, now);
            a_session_waits(
                &pool,
                "SELECT EXISTS (SELECT 1 FROM pg_stat_activity \
                 WHERE datname = current_database() AND wait_event_type = 'Lock')",
            )
            .await;
            if commits {
                holder.commit().await.expect("commit");
            } else {
                holder.rollback().await.expect("roll back");
            }

            let changed = change.await.expect("the change ran").expect("change");
            assert_eq!(is_done(&changed), !commits);
            let stored = stores.credentials.find(id).await.expect("find");
            assert_eq!(
                stored.expect("a password").password_hash().as_str(),
                if commits { "$argon2id$again" } else { NEW }
            );
        }
    }

    /// `CredentialRepository::delete` waits for the user's lock, which a
    /// reset holds from before its check of the link until it commits, so
    /// that a password it writes just before is deleted too.
    #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn deleting_a_password_waits_for_the_users_lock(pool: PgPool) {
        let credentials = credentials(pool.clone(), Both).await;
        let now = SystemClock.now();
        let user = Uuid::now_v7();
        let mut holder = pool.begin().await.expect("begin");
        lock_user(&mut holder, user).await;

        let delete = {
            let credentials = credentials.clone();
            tokio::spawn(async move { credentials.delete(user).await })
        };
        // While it waits for the lock, a password is written, as a reset
        // that holds the lock writes one; then the lock is released.
        a_session_waits_for_the_users_lock(&pool).await;
        let password = Credential::new(user, PasswordHash::from_phc("$argon2id$new"), now);
        assert!(credentials.insert(&password).await.expect("insert"));
        holder.commit().await.expect("release the lock");

        delete.await.expect("the delete ran").expect("delete");
        assert_eq!(
            credentials.find(user).await.expect("find"),
            None,
            "the password written while it waited is deleted"
        );
    }

    /// `exchange` reads an app and its token only once it holds the user's
    /// lock, which whatever ends their sessions, or deletes their apps, takes:
    /// an app that is deleted, or whose session is ended, while it waits gets
    /// no token.
    #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn an_app_gets_a_token_only_once_it_holds_the_users_lock(pool: PgPool) {
        let stores = AppStores::postgres(pool.clone(), Both).await;
        let now = SystemClock.now();
        for meanwhile in [
            "DELETE FROM identity.connected_apps WHERE user_id = $1",
            "DELETE FROM identity.refresh_tokens WHERE user_id = $1",
            "UPDATE identity.refresh_tokens SET revoked_at = issued_at WHERE user_id = $1",
        ] {
            let user = Uuid::now_v7();
            let (app, code) = stores.connected(user, now).await;
            let next = refresh_token(user, app.id(), now);
            let mut holder = pool.begin().await.expect("begin");
            lock_user(&mut holder, user).await;

            let exchange = {
                let apps = connected_apps(pool.clone(), Both).await;
                let (code, next) = (*code.hash(), next.clone());
                tokio::spawn(async move { apps.exchange(&code, &next).await })
            };
            a_session_waits_for_the_users_lock(&pool).await;
            sqlx::query(meanwhile)
                .bind(user)
                .execute(&mut *holder)
                .await
                .expect(meanwhile);
            holder.commit().await.expect("release the lock");

            let exchange = exchange.await.expect("it ran").expect("exchange");
            assert_eq!(exchange, Exchange::Ended, "{meanwhile}");
            let stored = stores.tokens.find(next.hash()).await.expect("find");
            assert_eq!(stored, None, "{meanwhile}");
            let code = stores.tokens.find(code.hash()).await.expect("find");
            assert!(
                code.is_none_or(|code| code.used_at().is_none()),
                "{meanwhile}"
            );
        }
    }

    /// `ConnectedAppRepository::delete_all` waits for the user's lock, which
    /// `insert` holds until it commits, so that an app saved just before the
    /// erasure of its user is deleted too.
    #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn deleting_a_users_apps_waits_for_the_users_lock(pool: PgPool) {
        let stores = AppStores::postgres(pool.clone(), Both).await;
        let now = SystemClock.now();
        let (user, other) = (Uuid::now_v7(), Uuid::now_v7());
        let (app, _) = stores.connected(other, now).await;
        let mut holder = pool.begin().await.expect("begin");
        lock_user(&mut holder, user).await;

        let delete = {
            let apps = connected_apps(pool.clone(), Both).await;
            tokio::spawn(async move { apps.delete_all(user).await })
        };
        // While it waits for the lock, an app is saved, as `insert` saves one
        // while it holds the lock.
        a_session_waits_for_the_users_lock(&pool).await;
        sqlx::query("UPDATE identity.connected_apps SET user_id = $2 WHERE id = $1")
            .bind(app.id().as_uuid())
            .bind(user)
            .execute(&mut *holder)
            .await
            .expect("save an app");
        holder.commit().await.expect("release the lock");

        delete.await.expect("the delete ran").expect("delete");
        assert_eq!(stores.apps.find(app.id()).await.expect("find"), None);
    }

    /// A sign-in hashes a password again while another transaction has
    /// changed the credential and has yet to end. The sign-in's answer waits
    /// for this, so it waits for no one; and it undoes nothing that the
    /// other one leaves.
    #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn replacing_a_hash_waits_for_no_change_of_the_credential_and_undoes_none(pool: PgPool) {
        const RESET: &str =
            "UPDATE identity.credentials SET password_hash = '$argon2id$reset' WHERE user_id = $1";
        const VERIFICATION: &str =
            "UPDATE identity.credentials SET email_verified_at = created_at WHERE user_id = $1";
        const ERASURE: &str = "DELETE FROM identity.credentials WHERE user_id = $1";
        let (old, new) = ("$argon2id$old", "$argon2id$new");
        let credentials = credentials(pool.clone(), Both).await;
        let now = SystemClock.now();

        for (change, commits, left) in [
            (RESET, true, Some("$argon2id$reset")),
            (RESET, false, Some(new)),
            (VERIFICATION, true, Some(new)),
            (ERASURE, true, None),
        ] {
            let case = format!("{change}, committed: {commits}");
            let user = Uuid::now_v7();
            let credential = Credential::new(user, PasswordHash::from_phc(old), now);
            assert!(credentials.insert(&credential).await.expect("insert"));
            let replace = async || {
                let (old, new) = (PasswordHash::from_phc(old), PasswordHash::from_phc(new));
                let replaced = credentials.replace_password_hash(user, &old, new, now);
                tokio::time::timeout(Duration::from_secs(5), replaced)
                    .await
                    .expect("it waits for no one")
                    .expect("replace")
            };
            let mut holder = pool.begin().await.expect("begin");
            sqlx::query(change)
                .bind(user)
                .execute(&mut *holder)
                .await
                .expect("change the credential");

            assert!(!replace().await, "{case}: under way");
            assert_eq!(
                credentials.find(user).await.expect("find"),
                Some(credential),
                "{case}: nothing is changed yet"
            );
            if commits {
                holder.commit().await.expect("commit");
            } else {
                holder.rollback().await.expect("roll back");
            }

            assert_eq!(replace().await, left == Some(new), "{case}");
            let stored = credentials.find(user).await.expect("find");
            assert_eq!(
                stored
                    .as_ref()
                    .map(|stored| stored.password_hash().as_str()),
                left,
                "{case}"
            );
            assert_eq!(
                stored.is_some_and(|stored| stored.is_email_verified()),
                change == VERIFICATION,
                "{case}"
            );
        }
    }

    /// The user of a sign-in that hashes a password again has their session
    /// by then. A database that has no connection free, or that holds the
    /// change up, must not keep them from it; nor may the change keep its
    /// connection from everyone else.
    #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn replacing_a_hash_gives_up_on_a_database_that_keeps_it_waiting(pool: PgPool) {
        let (old, new) = ("$argon2id$old", "$argon2id$new");
        let one_connection = PgPoolOptions::new()
            .max_connections(1)
            .connect_with(pool.connect_options().as_ref().clone())
            .await
            .expect("connect");
        let credentials = credentials(one_connection.clone(), On).await;
        let now = SystemClock.now();
        let user = Uuid::now_v7();
        let credential = Credential::new(user, PasswordHash::from_phc(old), now);
        assert!(credentials.insert(&credential).await.expect("insert"));
        let replace = async || {
            let (old, new) = (PasswordHash::from_phc(old), PasswordHash::from_phc(new));
            let replaced = credentials.replace_password_hash(user, &old, new, now);
            tokio::time::timeout(Duration::from_secs(5), replaced)
                .await
                .expect("it gives up by itself")
        };

        let taken = one_connection.acquire().await.expect("the one connection");
        assert!(replace().await.is_err(), "no connection was free");
        drop(taken);

        // As while an index is built on it: the table can be read.
        let mut holder = pool.begin().await.expect("begin");
        sqlx::query("LOCK TABLE identity.credentials IN SHARE MODE")
            .execute(&mut *holder)
            .await
            .expect("lock the table");
        assert!(replace().await.is_err(), "the table was locked");
        let found = tokio::time::timeout(Duration::from_secs(5), credentials.find(user))
            .await
            .expect("the one connection is free again, before the lock is")
            .expect("find");
        assert_eq!(found, Some(credential), "nothing is changed");
        holder.rollback().await.expect("roll back");

        assert!(
            replace().await.expect("replace"),
            "nothing holds it up any more"
        );
        one_connection.close().await;
    }

    #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_claimed_reset_link_is_spent_even_if_the_write_fails(pool: PgPool) {
        // The readable hash is written too, which the fixture below refuses.
        let links = one_time_tokens(pool.clone(), Both).await;
        let credentials = credentials(pool.clone(), Both).await;
        let now = SystemClock.now();
        let user = Uuid::now_v7();
        let link = OneTimeToken::issue(
            SecretToken::generate().hash(),
            user,
            TokenPurpose::ResetPassword,
            now,
        );
        links.insert(&link).await.expect("insert reset link");

        // Claiming spends the link, before any password is hashed.
        assert_eq!(
            links
                .claim_for_reset(link.hash(), now)
                .await
                .expect("claim"),
            Some(user)
        );
        assert_eq!(
            links
                .claim_for_reset(link.hash(), now)
                .await
                .expect("claim again"),
            None,
            "the link is spent, so a dropped or retried request starts no second hash"
        );

        // A write that fails after the claim rolls back with no credential,
        // but the link stays spent: a reset that fails needs a fresh link.
        sqlx::query("ALTER TABLE identity.credentials ADD CHECK (password_hash <> 'rejected')")
            .execute(&pool)
            .await
            .expect("install failure fixture");
        assert!(
            links
                .complete_reset(
                    link.hash(),
                    user,
                    PasswordHash::from_phc("rejected"),
                    now,
                    now
                )
                .await
                .is_err()
        );
        assert_eq!(
            credentials.find(user).await.expect("read credential"),
            None,
            "the failed write left no credential"
        );
        assert!(
            links
                .find(link.hash())
                .await
                .expect("read link")
                .expect("link exists")
                .used_at()
                .is_some(),
            "the link is still spent after the failed write"
        );

        // A fresh claim and a write that succeeds complete a reset, with the
        // email verified.
        let fresh = OneTimeToken::issue(
            SecretToken::generate().hash(),
            user,
            TokenPurpose::ResetPassword,
            now,
        );
        links.insert(&fresh).await.expect("insert fresh link");
        assert_eq!(
            links
                .claim_for_reset(fresh.hash(), now)
                .await
                .expect("claim"),
            Some(user)
        );
        links
            .complete_reset(
                fresh.hash(),
                user,
                PasswordHash::from_phc("accepted"),
                now,
                now,
            )
            .await
            .expect("apply reset")
            .expect("the claimed link is kept");
        assert!(
            credentials
                .find(user)
                .await
                .expect("read credential")
                .expect("credential exists")
                .is_email_verified()
        );
    }
}

/// A cache server that does not answer may run the list's script, and what
/// reads the list, once it does: each check says so, and refuses nothing.
#[tokio::test]
async fn the_revocation_scripts_check_tells_no_answer_from_a_refusal() {
    // Nothing listens on port 1.
    let connection = platform::cache::redis_connection("redis://127.0.0.1:1").expect("a valid URL");
    let list = identity_infrastructure::RedisRevokedTokens::new(platform::cache::RedisCache::new(
        "IDENTITY_CACHE_URL",
        connection.clone(),
        connection,
    ));

    for answer in [list.check().await, list.check_reads().await] {
        assert!(
            matches!(answer, Err(platform::cache::Unchecked::NoAnswer { .. })),
            "{answer:?}"
        );
    }
}

/// The same for the script that counts attempts.
#[tokio::test]
async fn the_attempt_scripts_check_tells_no_answer_from_a_refusal() {
    // Nothing listens on port 1.
    let connection = platform::cache::redis_connection("redis://127.0.0.1:1").expect("a valid URL");
    let limits = identity_infrastructure::RedisAttemptLimiter::new(
        platform::cache::RedisCache::new("IDENTITY_CACHE_URL", connection.clone(), connection),
    );

    let answer = limits.check().await;

    assert!(
        matches!(answer, Err(platform::cache::Unchecked::NoAnswer { .. })),
        "{answer:?}"
    );
}

/// A list whose URL names a proxy, which may move a connection from a server
/// that is gone to the one that took over between two commands: here a
/// server of this process that answers each command as it is told.
mod behind_a_proxy {
    use std::{
        collections::HashMap,
        io::{BufRead, BufReader, Read, Write},
        net::{Ipv4Addr, TcpListener, TcpStream},
        num::NonZeroU32,
        sync::{
            Arc, Barrier,
            atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering},
        },
        time::{Duration, Instant},
    };

    use identity_domain::{
        Attempt, AttemptFlow, AttemptKeys, AttemptLimit, AttemptLimiter as _, Limit, RevokedTokens,
        SessionId, jobs::SESSIONS_PER_LISTING,
    };
    use identity_infrastructure::{
        RedisAttemptLimiter, RedisRevokedTokens, RememberingAttemptLimiter,
    };
    use kernel::{TimeDelta, Timestamp, testing::TracedErrors};
    use platform::cache::{
        RedisCache, RedisConnection, patient_redis_connection, redis_connection,
    };
    use uuid::Uuid;

    /// The run of the server that is gone, on which the list began.
    const GONE: &str = "aaaaaaaaaaaaaaaaaaaabbbbbbbbbbbbbbbbbbbb";

    /// The run of the one that took over.
    const NEW: &str = "ccccccccccccccccccccdddddddddddddddddddd";

    /// A server that answers each command as `answer` says, by its name in
    /// capitals and how many of that name came before, and that has as long
    /// for it as a [`patient_redis_connection`] gives it.
    fn server(answer: impl Fn(&str, usize) -> String + Send + 'static) -> RedisCache {
        cache(patient_redis_connection(&url_of_a_server(answer)).expect("a valid URL"))
    }

    fn cache(connection: RedisConnection) -> RedisCache {
        RedisCache::new("IDENTITY_CACHE_URL", connection.clone(), connection)
    }

    /// The URL of such a server, which takes one connection.
    fn url_of_a_server(answer: impl Fn(&str, usize) -> String + Send + 'static) -> String {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("a free port");
        let address = listener.local_addr().expect("a bound address");
        std::thread::spawn(move || {
            let (client, _) = listener.accept().expect("the list connects");
            let mut replies = client.try_clone().expect("a second handle");
            let mut commands = BufReader::new(client);
            let mut sent: HashMap<String, usize> = HashMap::new();
            while let Some(name) = next_command(&mut commands) {
                let nth = sent.entry(name.clone()).or_default();
                let reply = answer(&name, *nth);
                *nth += 1;
                if replies.write_all(reply.as_bytes()).is_err() {
                    return;
                }
            }
        });
        format!("redis://{address}")
    }

    /// A list on such a server.
    fn list(answer: impl Fn(&str, usize) -> String + Send + 'static) -> RedisRevokedTokens {
        RedisRevokedTokens::new(server(answer))
    }

    /// The name of the next command on `client`, in capitals; `None` once it
    /// has gone. A command is a line that counts its arguments, then a line
    /// with the length of each, and the argument, which may have lines of its
    /// own, as a script does.
    fn next_command(client: &mut BufReader<TcpStream>) -> Option<String> {
        let mut name = None;
        for _ in 0..number_after('*', client)? {
            let mut argument = vec![0; number_after('$', client)? + "\r\n".len()];
            client.read_exact(&mut argument).ok()?;
            name.get_or_insert(argument);
        }
        let name = String::from_utf8(name?).ok()?;
        Some(name.trim_end().to_ascii_uppercase())
    }

    /// The number after `mark` on the next line of `client`.
    fn number_after(mark: char, client: &mut BufReader<TcpStream>) -> Option<usize> {
        let mut line = String::new();
        client.read_line(&mut line).ok()?;
        line.strip_prefix(mark)?.trim_end().parse().ok()
    }

    /// `text`, as a bulk string.
    fn bulk(text: &str) -> String {
        format!("${}\r\n{text}\r\n", text.len())
    }

    /// What a list that began in the second `began` on `run_id` answers a
    /// token's `MGET` with: its session is `listed`, or not.
    fn values(began: &str, run_id: &str, listed: bool) -> String {
        let session = if listed {
            bulk("1")
        } else {
            "$-1\r\n".to_owned()
        };
        format!("*4\r\n{}{}$-1\r\n{session}", bulk(began), bulk(run_id))
    }

    /// What the server that took over answers `INFO` with.
    fn info() -> String {
        info_of(NEW)
    }

    /// What a primary of the run `run_id` answers `INFO` with.
    fn info_of(run_id: &str) -> String {
        bulk(&format!("role:master\r\nrun_id:{run_id}\r\n"))
    }

    /// Whether `list` refuses a token issued long after any list of these
    /// began.
    async fn refuses(list: &RedisRevokedTokens) -> Result<bool, kernel::AppError> {
        refuses_one_of(list, Timestamp::now() + TimeDelta::hours(1)).await
    }

    /// Whether `list` refuses a token issued at `issued_at`.
    async fn refuses_one_of(
        list: &RedisRevokedTokens,
        issued_at: Timestamp,
    ) -> Result<bool, kernel::AppError> {
        list.is_revoked(Uuid::now_v7(), Some(SessionId::new()), issued_at)
            .await
    }

    /// A list whose server takes a second and a half for each command that
    /// reads or writes it: as long as one may take behind a crowd, where it
    /// waits for its place in the line before it is sent.
    fn behind_a_crowd(answer: impl Fn(&str) -> String + Send + 'static) -> RedisRevokedTokens {
        list(move |name, _| {
            if matches!(name, "MGET" | "EVAL") {
                std::thread::sleep(Duration::from_millis(1_500));
            }
            answer(name)
        })
    }

    /// Behind a crowd, each session waits its turn, for longer than the
    /// server takes to list it. A flow counts on ten of them taking 5
    /// seconds at most (ADR 0093): it queues a job for those left before its
    /// request times out.
    #[tokio::test]
    async fn sessions_are_listed_behind_a_crowd_in_the_time_that_a_flow_counts_on() {
        let list = behind_a_crowd(|_| "+OK\r\n".to_owned());
        let sessions: Vec<_> = (0..SESSIONS_PER_LISTING)
            .map(|_| SessionId::new())
            .collect();

        let started = Instant::now();
        let listed = list.revoke_sessions(&sessions, TimeDelta::minutes(1)).await;
        let took = started.elapsed();

        let error = format!("{:?}", listed.expect_err("it takes longer than a flow has"));
        assert!(error.contains("10 sessions within 5s"), "{error}");
        assert!(took < Duration::from_secs(10), "it took {took:?}");
    }

    /// A sign-in issues its token whatever the list says, so it does not
    /// wait for it behind a crowd as long as a request whose token is
    /// checked does: here, for four commands, one after the other.
    #[tokio::test]
    async fn a_sign_in_waits_two_seconds_at_most_for_a_list_behind_a_crowd() {
        let list = behind_a_crowd(|name| match name {
            "MGET" => values("1", GONE, false),
            "INFO" => info(),
            "EVAL" => ":1\r\n".to_owned(),
            _ => "+OK\r\n".to_owned(),
        });

        let started = Instant::now();
        let begun = list.begin().await;
        let took = started.elapsed();

        let error = format!("{:?}", begun.expect_err("it takes longer than that"));
        assert!(error.contains("within 2s"), "{error}");
        assert!(took < Duration::from_secs(5), "it took {took:?}");
    }

    /// A caller past its limit that hangs up before each answer is
    /// remembered all the same: the server that counts is not asked about it
    /// for as long as it goes on.
    #[tokio::test]
    async fn a_refused_caller_is_remembered_though_it_leaves_before_the_answer() {
        /// The server answers the count once the test has come to this too.
        static LEFT: Barrier = Barrier::new(2);
        let counts = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&counts);
        let server = server(move |name, _| {
            if name != "EVAL" {
                return "+OK\r\n".to_owned();
            }
            if counted.fetch_add(1, Ordering::SeqCst) == 0 {
                LEFT.wait();
            }
            ":60000\r\n".to_owned()
        });
        let limiter =
            RememberingAttemptLimiter::new(RedisAttemptLimiter::new(server.clone()), 1_000);
        let limits = [AttemptLimit {
            key: AttemptKeys::random().requests_by("default", Uuid::now_v7()),
            limit: Limit {
                max: NonZeroU32::MIN,
                window: TimeDelta::minutes(1),
            },
        }];
        let request = || limiter.attempt(AttemptFlow::Request, &limits);
        let under_way = async {
            while counts.load(Ordering::SeqCst) == 0 {
                tokio::task::yield_now().await;
            }
        };

        tokio::select! {
            biased;
            () = under_way => {}
            answer = request() => panic!("before the server's answer: {answer:?}"),
        }
        LEFT.wait();
        // On the same connection, so answered after it.
        let after = server.command::<()>(::redis::cmd("PING")).await;
        let again = request().await;

        assert!(after.is_ok(), "{after:?}");
        assert!(matches!(again, Ok(Attempt::Refused { .. })), "{again:?}");
        assert_eq!(counts.load(Ordering::SeqCst), 1, "it is counted no more");
    }

    /// The caller whose token has this instance begin the list, on a server
    /// that refuses to write it, hangs up before that is known. The instance
    /// keeps where it began it, and says so in the log, all the same: the
    /// next token finds a list that has begun, and works.
    #[tokio::test]
    async fn a_list_begins_here_though_the_caller_whose_token_asks_leaves() {
        /// The server refuses once the test has come to this too.
        static LEFT: Barrier = Barrier::new(2);
        let asked = Arc::new(AtomicBool::new(false));
        let asks = Arc::clone(&asked);
        let list = list(move |name, nth| match (name, nth) {
            ("MGET", _) => values("1", GONE, false),
            ("INFO", _) => info(),
            ("EVAL", nth) => {
                if nth == 0 {
                    asks.store(true, Ordering::SeqCst);
                    LEFT.wait();
                }
                "-NOREPLICAS Not enough good replicas to write.\r\n".to_owned()
            }
            _ => "+OK\r\n".to_owned(),
        });
        let under_way = async {
            while !asked.load(Ordering::SeqCst) {
                tokio::task::yield_now().await;
            }
        };

        tokio::select! {
            biased;
            () = under_way => {}
            answer = refuses(&list) => panic!("before the server's answer: {answer:?}"),
        }
        LEFT.wait();
        // The second in which the list began here is over by then.
        tokio::time::sleep(Duration::from_millis(1_100)).await;
        let refused = refuses_one_of(&list, Timestamp::now()).await;

        assert!(!refused.expect("ask"), "refused, as if it began only now");
    }

    /// The first command goes to the server that is gone, and the rest to
    /// the one that took over, where another instance has begun the list,
    /// and listed the token since: the first does not have it.
    #[tokio::test]
    async fn a_token_that_only_the_server_which_took_over_lists_is_refused() {
        let list = list(|name, nth| match (name, nth) {
            ("MGET", 0) => values("1", GONE, false),
            ("MGET", _) => values("5", NEW, true),
            ("INFO", _) => info(),
            ("EVAL", _) => ":0\r\n".to_owned(),
            _ => "+OK\r\n".to_owned(),
        });

        let refused = refuses(&list).await;

        assert!(refused.expect("ask"), "a revoked token is let in");
    }

    /// The same on a server that refuses to begin the list, where the
    /// instance counts it from a second of its own: what is listed there may
    /// have been written before it refused.
    #[tokio::test]
    async fn a_token_that_only_a_server_which_writes_no_more_lists_is_refused() {
        let list = list(|name, nth| match (name, nth) {
            // The first check has the instance begin the list; the second
            // starts on the server that is gone.
            ("MGET", 0..=2) => values("1", GONE, false),
            ("MGET", _) => values("1", GONE, true),
            ("INFO", _) => info(),
            ("EVAL", _) => "-NOREPLICAS Not enough good replicas to write.\r\n".to_owned(),
            _ => "+OK\r\n".to_owned(),
        });

        let unlisted = refuses(&list).await;
        let listed = refuses(&list).await;

        assert!(!unlisted.expect("ask"), "refused, though never revoked");
        assert!(listed.expect("ask"), "a revoked token is let in");
    }

    /// The clock of the instance that began the list is ten minutes ahead of
    /// this one's: every token issued here meanwhile is refused, so the list
    /// says that it cannot promise otherwise, and logs why, once.
    #[tokio::test]
    async fn a_list_that_began_far_ahead_of_this_clock_fails_and_says_so_once() {
        let errors = TracedErrors::start();
        let began = (Timestamp::now() + TimeDelta::minutes(10)).timestamp();
        let list = list(move |name, _| match name {
            "MGET" => format!("*2\r\n{}{}", bulk(&began.to_string()), bulk(NEW)),
            "INFO" => info(),
            _ => "+OK\r\n".to_owned(),
        });

        let first = list.begin().await;
        let second = list.begin().await;

        assert!(first.is_err() && second.is_err(), "it promised too much");
        let [event] = &errors.events()[..] else {
            panic!("logged once: {:?}", errors.events());
        };
        assert!(event.message.contains("clock"), "{event:?}");
    }

    /// Nothing that such a proxy answers says that the list has begun on the
    /// server that answers: no token is let in.
    #[tokio::test]
    async fn a_list_that_is_never_read_where_it_begins_fails() {
        let list = list(|name, _| match name {
            "MGET" => values("1", GONE, false),
            "INFO" => info(),
            "EVAL" => ":1\r\n".to_owned(),
            _ => "+OK\r\n".to_owned(),
        });

        let answer = refuses(&list).await;

        assert!(answer.is_err(), "a token is let in");
    }

    /// A server that has taken over, on which the list has yet to begin.
    fn taken_over() -> RedisCache {
        server(|name, nth| match (name, nth) {
            ("MGET", 0) => values("1", GONE, false),
            ("MGET", _) => values("5", NEW, false),
            ("INFO", _) => info(),
            ("EVAL", _) => ":1\r\n".to_owned(),
            _ => "+OK\r\n".to_owned(),
        })
    }

    /// A server that has taken over, and refuses to write that the list
    /// begins, as while it has too few replicas.
    fn refusing_to_write() -> RedisCache {
        server(|name, _| match name {
            "MGET" => values("1", GONE, false),
            "INFO" => info(),
            "EVAL" => "-NOREPLICAS Not enough good replicas to write.\r\n".to_owned(),
            _ => "+OK\r\n".to_owned(),
        })
    }

    /// A server that takes each command, and never answers: each fails once
    /// a server's time is up, as it does in production.
    fn silent() -> RedisCache {
        let url = url_of_a_server(|_, _| String::new());
        cache(redis_connection(&url).expect("a valid URL"))
    }

    /// After a failover, the connection that sign-ins use may still lead to
    /// the server that was the primary, where the list goes on, while the one
    /// that checks tokens has moved to the new one, which refuses to write.
    /// What a sign-in finds there must not have the list begin once more for
    /// the tokens that are checked here: each would be refused, however often
    /// its client refreshed.
    #[tokio::test]
    async fn a_sign_in_on_the_server_that_is_gone_refuses_no_token_on_the_new_one() {
        let gone = server(|name, _| match name {
            "MGET" => values("1", GONE, false),
            "INFO" => info_of(GONE),
            _ => "+OK\r\n".to_owned(),
        });
        let list = RedisRevokedTokens::new(refusing_to_write()).with_begin_apart(gone);
        // Here the instance counts the list from this second, which is over
        // once it has refused the token.
        let before = refuses_one_of(&list, Timestamp::now()).await;

        let begun = list.begin().await;
        let since = refuses_one_of(&list, Timestamp::now()).await;

        assert!(before.expect("ask"), "a token from before is let in");
        assert!(begun.is_ok(), "{begun:?}");
        assert!(!since.expect("ask"), "refused, though never revoked");
    }

    /// The other way around: a sign-in already leads to the new server, while
    /// tokens are still checked on the one that was the primary, and signed
    /// out there. The list that then begins on the new one must refuse them,
    /// so it does not begin there for a sign-in.
    #[tokio::test]
    async fn a_token_signed_out_on_the_server_that_is_gone_is_refused_on_the_new_one() {
        /// The new server, where the list has not begun while `began` is 0.
        fn new(began: Arc<AtomicI64>) -> impl Fn(&str) -> String + Send + 'static {
            move |name| match (name, began.load(Ordering::SeqCst)) {
                ("MGET", 0) => values("1", GONE, false),
                ("MGET", began) => values(&began.to_string(), NEW, false),
                ("INFO", _) => info(),
                ("EVAL", _) => {
                    began.store(Timestamp::now().timestamp(), Ordering::SeqCst);
                    ":1\r\n".to_owned()
                }
                _ => "+OK\r\n".to_owned(),
            }
        }
        let began = Arc::new(AtomicI64::new(0));
        let on_the_new_one = new(Arc::clone(&began));
        let sign_ins = server(move |name, _| on_the_new_one(name));
        let on_the_new_one = new(began);
        let moved = Arc::new(AtomicBool::new(false));
        let has_moved = Arc::clone(&moved);
        let checks = server(move |name, _| match name {
            _ if has_moved.load(Ordering::SeqCst) => on_the_new_one(name),
            "MGET" => values("1", GONE, false),
            "INFO" => info_of(GONE),
            // It lists the token that is signed out.
            "EVAL" => ":1\r\n".to_owned(),
            _ => "+OK\r\n".to_owned(),
        });
        let list = RedisRevokedTokens::new(checks).with_begin_apart(sign_ins);

        list.begin().await.expect("a sign-in");
        let (session, issued_at) = (SessionId::new(), Timestamp::now());
        list.revoke_sessions(&[session], TimeDelta::minutes(15))
            .await
            .expect("signed out");
        moved.store(true, Ordering::SeqCst);
        let refused = list
            .is_revoked(Uuid::now_v7(), Some(session), issued_at)
            .await;

        assert!(refused.expect("ask"), "a revoked token is let in");
    }

    /// Where the server refuses to write that the list begins, a sign-in
    /// waits for what the instance keeps for the checks: its token works at
    /// once.
    #[tokio::test]
    async fn a_token_works_at_once_where_the_server_refuses_to_begin_the_list() {
        let list = RedisRevokedTokens::new(refusing_to_write());
        let list = list.with_begin_apart(refusing_to_write());

        let begun = list.begin().await;
        let refused = refuses_one_of(&list, Timestamp::now()).await;

        assert!(begun.is_ok(), "{begun:?}");
        assert!(!refused.expect("ask"), "refused, though never revoked");
    }

    /// Anyone can try to sign in, as often as they like, and each try has
    /// the list begin first. A flood of tries that gets no answer pauses only
    /// the connection that they use: a token is still checked, and the list
    /// begins for it where it must.
    #[tokio::test]
    async fn a_token_is_checked_while_the_connection_that_sign_ins_use_gets_no_answer() {
        let list = RedisRevokedTokens::new(taken_over()).with_begin_apart(silent());

        let begun = list.begin().await;
        let refused = refuses(&list).await;

        assert!(begun.is_err(), "it asked over the connection of the checks");
        assert!(!refused.expect("ask"), "refused, though never revoked");
    }

    /// Nor does a try that gets one hold up the check of a token: once the
    /// list has begun, it asks nothing over that connection.
    #[tokio::test]
    async fn a_sign_in_asks_only_the_connection_apart_once_the_list_has_begun() {
        let begun = server(|name, _| match name {
            "MGET" => values("1", NEW, false),
            "INFO" => info(),
            _ => "+OK\r\n".to_owned(),
        });
        let list = RedisRevokedTokens::new(silent()).with_begin_apart(begun);

        let begun = list.begin().await;

        assert!(begun.is_ok(), "{begun:?}");
    }
}

// The tests are in a module named after the integration whose service
// they need, which CI selects them by (xtask/src/integrations.rs).
mod redis {
    use identity_domain::{RevokedTokens, SessionId};
    use identity_infrastructure::{RedisAttemptLimiter, RedisRevokedTokens};
    use kernel::{TimeDelta, Timestamp};
    use platform::cache::{RedisCache, Unchecked, patient_redis_connection};
    use uuid::Uuid;

    /// The Valkey of `docker-compose.yml`, on the writer alone, as its
    /// default user, who may run every command.
    fn admin() -> RedisCache {
        server("redis://localhost:6379")
    }

    fn server(url: &str) -> RedisCache {
        let connection = patient_redis_connection(url).expect("a valid URL");
        RedisCache::new("IDENTITY_CACHE_URL", connection.clone(), connection)
    }

    /// Adds a user of that Valkey, with the password `secret`, whom
    /// `rules` limit, as an ACL may, and returns its name.
    async fn limited_user(rules: &[&str]) -> String {
        let name = format!("check-{}", Uuid::now_v7());
        set_user(&name, &[&["on", ">secret"], rules].concat()).await;
        name
    }

    /// Changes what a user may do, on the connections it has too.
    async fn set_user(name: &str, rules: &[&str]) {
        let mut command = ::redis::cmd("ACL");
        command.arg("SETUSER").arg(name).arg(rules);
        let () = admin().command(command).await.expect("set the user");
    }

    async fn remove_user(name: &str) {
        let mut command = ::redis::cmd("ACL");
        command.arg("DELUSER").arg(name);
        let _: i64 = admin().command(command).await.expect("remove the user");
    }

    #[tokio::test]
    #[ignore = "needs Valkey or Redis on localhost:6379 (docker compose up -d); run with --include-ignored"]
    async fn the_revocation_scripts_check_passes_where_the_server_runs_it() {
        let list =
            RedisRevokedTokens::with_prefix(admin(), format!("test:revoked:{}", Uuid::now_v7()));

        list.check().await.expect("the script runs");
    }

    /// An ACL that refuses scripts, or the list's keys while it gives the
    /// limits on attempts theirs: the check finds either out, as a refusal.
    #[tokio::test]
    #[ignore = "needs Valkey or Redis on localhost:6379 (docker compose up -d); run with --include-ignored"]
    async fn the_revocation_scripts_check_finds_out_a_server_that_refuses_it() {
        let prefix = format!("test:revoked:{}", Uuid::now_v7());
        let without_scripts = limited_user(&["~*", "+@all", "-@scripting"]).await;
        let other_keys = limited_user(&["~test:attempts:*", "+@all"]).await;
        let mut answers = Vec::new();
        for user in [&without_scripts, &other_keys] {
            let server = server(&format!("redis://{user}:secret@localhost:6379"));
            let list = RedisRevokedTokens::with_prefix(server, prefix.clone());
            answers.push((user.clone(), list.check().await));
        }
        remove_user(&without_scripts).await;
        remove_user(&other_keys).await;

        for (user, answer) in answers {
            match answer {
                Err(Unchecked::Refused { cache, error }) => {
                    assert_eq!(&*cache, "IDENTITY_CACHE_URL");
                    assert!(!error.contains("secret"), "{error}");
                }
                other => panic!("{user}: {other:?}"),
            }
        }
    }

    /// An ACL that lets the script write some kinds of the list's keys but
    /// not the other: the check runs it on a key of each kind that the list
    /// writes, a session's and a principal's, so it finds out either, and
    /// passes where the ACL allows those two kinds and nothing else.
    #[tokio::test]
    #[ignore = "needs Valkey or Redis on localhost:6379 (docker compose up -d); run with --include-ignored"]
    async fn the_revocation_scripts_check_runs_it_on_each_kind_of_key_that_the_list_writes() {
        let prefix = format!("test:revoked:{}", Uuid::now_v7());
        // `[^p]*`: every key of the list but principals'; `[^s]*`, but
        // sessions'.
        let but_principals = limited_user(&[&format!("~{prefix}:[^p]*"), "+@all"]).await;
        let but_sessions = limited_user(&[&format!("~{prefix}:[^s]*"), "+@all"]).await;
        let the_lists_keys = limited_user(&[
            &format!("~{prefix}:session:*"),
            &format!("~{prefix}:principal:*"),
            "+@all",
        ])
        .await;
        let mut answers = Vec::new();
        for user in [&but_principals, &but_sessions, &the_lists_keys] {
            let server = server(&format!("redis://{user}:secret@localhost:6379"));
            let list = RedisRevokedTokens::with_prefix(server, prefix.clone());
            answers.push(list.check().await);
        }
        for user in [&but_principals, &but_sessions, &the_lists_keys] {
            remove_user(user).await;
        }

        let [principals, sessions, both] = &answers[..] else {
            panic!("three answers: {answers:?}");
        };
        assert!(
            matches!(principals, Err(Unchecked::Refused { .. })),
            "a server that refuses principals' keys passed: {principals:?}"
        );
        assert!(
            matches!(sessions, Err(Unchecked::Refused { .. })),
            "a server that refuses sessions' keys passed: {sessions:?}"
        );
        assert_eq!(both, &Ok(()), "the list's own keys are enough");
    }

    /// The `run_id` of a server that is gone: no server draws it.
    const ANOTHER_RUN: &str = "0000000000000000000000000000000000000000";

    /// The `run_id` of the Valkey of `docker-compose.yml`.
    async fn this_run() -> String {
        let (_, run_id) = admin()
            .command_with_run_id::<String>(::redis::cmd("PING"))
            .await
            .expect("it answers, and names its run");
        run_id
    }

    /// When a token was issued that a list which began an hour ago, as
    /// those of the tests below did, does not refuse for its age.
    fn half_an_hour_ago() -> Timestamp {
        Timestamp::now() - TimeDelta::minutes(30)
    }

    /// When a token is issued that no list of the tests below refuses for
    /// its age, even one that begins again.
    fn later() -> Timestamp {
        Timestamp::now() + TimeDelta::hours(2)
    }

    /// A list with keys of its own, as a server has it that has loaded a
    /// snapshot: the snapshot says when the list began, and on which run of
    /// the server, and has the entry of one session. The entry of another,
    /// which was signed out after the snapshot, is lost.
    struct Restored {
        list: RedisRevokedTokens,
        prefix: String,
        began: i64,
        user: Uuid,
        listed: SessionId,
        lost: SessionId,
    }

    impl Restored {
        /// One that began at `began` on `run_id`, or on no run, as one that
        /// an earlier release kept.
        async fn new(began: Timestamp, run_id: Option<&str>) -> Self {
            let prefix = format!("test:revoked:{}", Uuid::now_v7());
            let began = began.timestamp();
            let mut snapshot = ::redis::cmd("MSET");
            snapshot.arg(format!("{prefix}:began")).arg(began);
            if let Some(run_id) = run_id {
                snapshot.arg(format!("{prefix}:run_id")).arg(run_id);
            }
            let () = admin().command(snapshot).await.expect("load it");
            let list = RedisRevokedTokens::with_prefix(admin(), prefix.clone());
            let listed = SessionId::new();
            list.revoke_sessions(&[listed], TimeDelta::minutes(1))
                .await
                .expect("list a session");
            Self {
                list,
                prefix,
                began,
                user: Uuid::now_v7(),
                listed,
                lost: SessionId::new(),
            }
        }

        /// One that began an hour ago.
        async fn an_hour_old(run_id: Option<&str>) -> Self {
            Self::new(Timestamp::now() - TimeDelta::hours(1), run_id).await
        }

        /// Whether it refuses a token of `session`.
        async fn refuses(
            &self,
            session: SessionId,
            issued_at: Timestamp,
        ) -> Result<bool, kernel::AppError> {
            self.list
                .is_revoked(self.user, Some(session), issued_at)
                .await
        }

        /// The second it began, and on which run of the server.
        async fn start(&self) -> (Option<i64>, Option<String>) {
            let mut command = ::redis::cmd("MGET");
            command
                .arg(format!("{}:began", self.prefix))
                .arg(format!("{}:run_id", self.prefix));
            admin().command(command).await.expect("ask")
        }

        /// Deletes when it began, and on which run: its entries expire
        /// within the minute.
        async fn forget_its_start(&self) {
            let mut command = ::redis::cmd("DEL");
            command
                .arg(format!("{}:began", self.prefix))
                .arg(format!("{}:run_id", self.prefix));
            let _: i64 = admin().command(command).await.expect("clean up");
        }
    }

    /// GHSA-5jj8-683x-9c37: a server that restarts loads its last snapshot,
    /// which says when the list began, but lacks what was listed since. Its
    /// `run_id` is another, so the list begins again: it refuses the token
    /// that it lost, as every other from before, and keeps the entries that
    /// it has. So does a list that an earlier release kept, which names no
    /// run, and may have lost entries before the upgrade.
    #[tokio::test]
    #[ignore = "needs Valkey or Redis on localhost:6379 (docker compose up -d); run with --include-ignored"]
    async fn a_list_that_began_on_another_run_of_the_server_begins_again() {
        let this_run = this_run().await;
        for run_id in [Some(ANOTHER_RUN), None] {
            let restored = Restored::an_hour_old(run_id).await;
            let from = Timestamp::now().timestamp();

            let lost = restored.refuses(restored.lost, half_an_hour_ago()).await;
            let start = restored.start().await;
            let to = Timestamp::now().timestamp();
            let new = restored.refuses(restored.lost, later()).await;
            let listed = restored.refuses(restored.listed, later()).await;
            let start_after = restored.start().await;
            restored.forget_its_start().await;

            assert!(
                lost.expect("ask"),
                "{run_id:?}: a token whose entry was lost works again"
            );
            assert!(
                start.0.is_some_and(|began| (from..=to).contains(&began)),
                "{run_id:?}: it began at {start:?}, not from {from} to {to}"
            );
            assert_eq!(start.1.as_deref(), Some(&*this_run), "{run_id:?}");
            assert!(!new.expect("ask"), "{run_id:?}: a new token is refused");
            assert!(
                listed.expect("ask"),
                "{run_id:?}: an entry that it had is lost"
            );
            assert_eq!(start_after, start, "{run_id:?}: it began twice");
        }
    }

    /// While its server runs, a list has all that it was sent, and refuses
    /// no token for its age, nor does an instance that starts begin it
    /// again.
    #[tokio::test]
    #[ignore = "needs Valkey or Redis on localhost:6379 (docker compose up -d); run with --include-ignored"]
    async fn a_list_that_began_on_this_run_of_the_server_goes_on() {
        let this_run = this_run().await;
        let restored = Restored::an_hour_old(Some(&this_run)).await;

        let checked = restored.list.check_reads().await;
        let unlisted = restored.refuses(restored.lost, half_an_hour_ago()).await;
        let listed = restored.refuses(restored.listed, half_an_hour_ago()).await;
        let start = restored.start().await;
        restored.forget_its_start().await;

        assert_eq!(checked, Ok(()));
        assert!(!unlisted.expect("ask"), "refused, though never revoked");
        assert!(listed.expect("ask"));
        assert_eq!(start, (Some(restored.began), Some(this_run)));
    }

    /// What the runbook (RB-07) has an operator do who fears that entries
    /// were lost while the server ran.
    #[tokio::test]
    #[ignore = "needs Valkey or Redis on localhost:6379 (docker compose up -d); run with --include-ignored"]
    async fn a_list_whose_start_was_deleted_begins_again() {
        let this_run = this_run().await;
        let restored = Restored::an_hour_old(Some(&this_run)).await;
        let mut command = ::redis::cmd("DEL");
        command.arg(format!("{}:began", restored.prefix));
        let deleted: i64 = admin().command(command).await.expect("delete it");

        let lost = restored.refuses(restored.lost, half_an_hour_ago()).await;
        let new = restored.refuses(restored.lost, later()).await;
        let (began, run_id) = restored.start().await;
        restored.forget_its_start().await;

        assert_eq!(deleted, 1);
        assert!(lost.expect("ask"));
        assert!(!new.expect("ask"));
        assert!(began.is_some_and(|began| began > restored.began));
        assert_eq!(run_id, Some(this_run));
    }

    /// An instance whose clock is behind may be the one that begins the
    /// list again, on its server or for itself: it must not let in a token
    /// that the list refused.
    #[tokio::test]
    #[ignore = "needs Valkey or Redis on localhost:6379 (docker compose up -d); run with --include-ignored"]
    async fn a_list_that_begins_again_never_begins_earlier() {
        let in_an_hour = Timestamp::now() + TimeDelta::hours(1);
        let before = in_an_hour - TimeDelta::minutes(30);
        for writes in ["+set", "-set"] {
            let restored = Restored::new(in_an_hour, Some(ANOTHER_RUN)).await;
            let user = limited_user(&["~*", "+@all", writes]).await;
            let server = server(&format!("redis://{user}:secret@localhost:6379"));
            let list = RedisRevokedTokens::with_prefix(server, restored.prefix.clone());
            let (owner, session) = (restored.user, Some(restored.lost));

            let refused = list.is_revoked(owner, session, before).await;
            let new = list.is_revoked(owner, session, later()).await;
            let (began, _) = restored.start().await;
            remove_user(&user).await;
            restored.forget_its_start().await;

            assert!(refused.expect("ask"), "{writes}: it was refused before");
            assert!(!new.expect("ask"), "{writes}");
            assert_eq!(began, Some(in_an_hour.timestamp()), "{writes}");
        }
    }

    /// A list whose server refuses to write, as one that has just taken over
    /// does while it has too few replicas, or no memory left: here an ACL
    /// makes it. It begins again on another run, but nothing can say so
    /// there.
    async fn on_a_server_that_refuses_to_write() -> (Restored, RedisRevokedTokens, String) {
        let restored = Restored::an_hour_old(Some(ANOTHER_RUN)).await;
        let user = limited_user(&["~*", "+@all", "-set"]).await;
        let server = server(&format!("redis://{user}:secret@localhost:6379"));
        let list = RedisRevokedTokens::with_prefix(server, restored.prefix.clone());
        (restored, list, user)
    }

    /// The tokens issued since keep working, though every token of before is
    /// refused, the one whose entry was lost among them, and an entry that
    /// the server has still counts. Once the server writes, the list begins
    /// there in the second that this instance counted it from, so nobody
    /// refreshes again.
    #[tokio::test]
    #[ignore = "needs Valkey or Redis on localhost:6379 (docker compose up -d); run with --include-ignored"]
    async fn a_list_that_its_server_refuses_to_begin_begins_in_the_instance() {
        let (restored, list, user) = on_a_server_that_refuses_to_write().await;
        let ask = async |session, issued_at| {
            list.is_revoked(restored.user, Some(session), issued_at)
                .await
        };

        let lost = ask(restored.lost, half_an_hour_ago()).await;
        let refreshed = Timestamp::now();
        let new = ask(restored.lost, refreshed).await;
        let listed = ask(restored.listed, refreshed).await;
        tokio::time::sleep(std::time::Duration::from_millis(1_100)).await;
        let new_later = ask(restored.lost, refreshed).await;
        let unwritten = restored.start().await;
        set_user(&user, &["+set"]).await;
        let new_once_written = ask(restored.lost, refreshed).await;
        let (began, run_id) = restored.start().await;
        remove_user(&user).await;
        restored.forget_its_start().await;

        assert!(
            lost.expect("ask"),
            "a token whose entry was lost works again"
        );
        assert!(!new.expect("ask"), "a new token is refused");
        assert!(listed.expect("ask"), "an entry that it has is passed over");
        assert!(
            !new_later.expect("ask"),
            "the list began again at the next check"
        );
        assert_eq!(unwritten, (Some(restored.began), Some(ANOTHER_RUN.into())));
        assert!(!new_once_written.expect("ask"), "it refreshes again");
        assert_eq!(run_id, Some(this_run().await));
        assert!(
            began.is_some_and(|began| restored.began < began && began < refreshed.timestamp()),
            "it began at {began:?}"
        );
    }

    /// Before each token is issued: the list begins again where its server
    /// is another run, and in the instance where that refuses to write, so
    /// that the token works at once, and none of before does.
    #[tokio::test]
    #[ignore = "needs Valkey or Redis on localhost:6379 (docker compose up -d); run with --include-ignored"]
    async fn a_list_of_another_run_begins_again_before_a_token_is_issued() {
        for writes in ["+set", "-set"] {
            let (restored, list, user) = on_a_server_that_refuses_to_write().await;
            set_user(&user, &[writes]).await;
            let ask = async |issued_at| {
                list.is_revoked(restored.user, Some(restored.lost), issued_at)
                    .await
            };

            let begun = list.begin().await;
            let issued_at = Timestamp::now();
            let (began, _) = restored.start().await;
            let new = ask(issued_at).await;
            let lost = ask(half_an_hour_ago()).await;
            remove_user(&user).await;
            restored.forget_its_start().await;

            begun.expect(writes);
            assert!(!new.expect("ask"), "{writes}: refused, though just issued");
            assert!(lost.expect("ask"), "{writes}: a token of before works");
            assert_eq!(began == Some(restored.began), writes == "-set", "{writes}");
        }
    }

    /// A server that says of no start, since it is new, was flushed, or an
    /// operator deleted `began` (RB-07), says the same whenever that is so
    /// again. An instance that counted the list from its own start there
    /// would let in what was revoked before the last of them. So while such
    /// a server refuses to write, no token is let in.
    #[tokio::test]
    #[ignore = "needs Valkey or Redis on localhost:6379 (docker compose up -d); run with --include-ignored"]
    async fn a_list_without_a_start_begins_in_no_instance() {
        for keys in [&[":began", ":run_id"][..], &[":began"]] {
            let (restored, list, user) = on_a_server_that_refuses_to_write().await;
            let mut command = ::redis::cmd("DEL");
            for key in keys {
                command.arg(format!("{}{key}", restored.prefix));
            }
            let _: i64 = admin().command(command).await.expect("delete them");
            let ask = async |issued_at| {
                list.is_revoked(restored.user, Some(restored.lost), issued_at)
                    .await
            };

            let begun = list.begin().await;
            let refused = [ask(half_an_hour_ago()).await, ask(later()).await];
            set_user(&user, &["+set"]).await;
            let begun_once_written = list.begin().await;
            let old = ask(half_an_hour_ago()).await;
            let new = ask(Timestamp::now()).await;
            remove_user(&user).await;
            restored.forget_its_start().await;

            assert!(begun.is_err(), "{keys:?}: it began");
            for answer in refused {
                assert!(answer.is_err(), "{keys:?}: {answer:?}");
            }
            begun_once_written.expect("the server writes");
            assert!(old.expect("ask"), "{keys:?}");
            assert!(!new.expect("ask"), "{keys:?}");
        }
    }

    /// Once the list has begun on its server, through this instance or
    /// another, an instance no longer counts it from the second that it
    /// kept: when the server is made to load the data it took over with
    /// again, and so says what it did then, the list begins anew.
    #[tokio::test]
    #[ignore = "needs Valkey or Redis on localhost:6379 (docker compose up -d); run with --include-ignored"]
    async fn a_list_that_began_on_its_server_forgets_where_the_instance_began_it() {
        for through_another_instance in [false, true] {
            let (restored, list, user) = on_a_server_that_refuses_to_write().await;
            let ask = async |issued_at| {
                list.is_revoked(restored.user, Some(restored.lost), issued_at)
                    .await
                    .expect("ask")
            };
            let alone = ask(half_an_hour_ago()).await;
            let refreshed = Timestamp::now();
            if through_another_instance {
                let other = restored.refuses(restored.lost, half_an_hour_ago()).await;
                assert!(other.expect("ask"));
            } else {
                set_user(&user, &["+set"]).await;
            }
            // Reads a list that has begun, or begins it.
            let begun = ask(later()).await;

            let mut loaded = ::redis::cmd("MSET");
            loaded
                .arg(format!("{}:began", restored.prefix))
                .arg(restored.began)
                .arg(format!("{}:run_id", restored.prefix))
                .arg(ANOTHER_RUN);
            let () = admin().command(loaded).await.expect("load it again");
            let lost = ask(refreshed).await;
            remove_user(&user).await;
            restored.forget_its_start().await;

            assert!(alone && !begun);
            assert!(
                lost,
                "through another instance: {through_another_instance}: a token issued before \
                 the server lost its data still works"
            );
        }
    }

    /// A server that refused to write may become the replica of another, on
    /// which the list begins, and then take over again, all in the same run:
    /// it may lack what was listed there last. An instance that began the
    /// list for itself on it, before all that, must not count it from then:
    /// a token that was issued on the other and signed out there would work
    /// again, whether the server writes by now or still refuses to.
    #[tokio::test]
    #[ignore = "needs Valkey or Redis on localhost:6379 (docker compose up -d); run with --include-ignored"]
    async fn a_list_that_began_elsewhere_since_is_not_counted_from_before() {
        for writes in ["+set", "-set"] {
            let (restored, list, user) = on_a_server_that_refuses_to_write().await;
            let ask = async |issued_at| {
                list.is_revoked(restored.user, Some(restored.lost), issued_at)
                    .await
                    .expect("ask")
            };
            let alone = ask(half_an_hour_ago()).await;
            let kept = !ask(Timestamp::now()).await;

            // What it copied from the other, on which the list began in the
            // second after.
            let mut copied = ::redis::cmd("MSET");
            copied
                .arg(format!("{}:began", restored.prefix))
                .arg(Timestamp::now().timestamp())
                .arg(format!("{}:run_id", restored.prefix))
                .arg("1".repeat(20) + &"2".repeat(20));
            let () = admin().command(copied).await.expect("copy it");
            tokio::time::sleep(std::time::Duration::from_millis(1_100)).await;
            let issued_there = Timestamp::now();
            set_user(&user, &[writes]).await;
            let lost = ask(issued_there).await;
            remove_user(&user).await;
            restored.forget_its_start().await;

            assert!(alone && kept, "{writes}");
            assert!(
                lost,
                "{writes}: a token issued on the other server, whose entry was lost, works again"
            );
        }
    }

    /// `serve` and `work` make this check as they start: a list that began
    /// on another run begins again there, rather than at the next token.
    #[tokio::test]
    #[ignore = "needs Valkey or Redis on localhost:6379 (docker compose up -d); run with --include-ignored"]
    async fn the_revocation_reads_check_begins_a_list_of_another_run_again() {
        let restored = Restored::an_hour_old(Some(ANOTHER_RUN)).await;

        let checked = restored.list.check_reads().await;
        let (began, run_id) = restored.start().await;
        restored.forget_its_start().await;

        assert_eq!(checked, Ok(()));
        assert!(began.is_some_and(|began| began > restored.began));
        assert_eq!(run_id, Some(this_run().await));
    }

    /// An ACL that refuses one of the commands that read the list or begin
    /// it, or one kind of its keys: the check finds each out, as a refusal,
    /// even while the list need not begin, and changes nothing. A token
    /// whose own check needs what is refused fails, and is not let in.
    #[tokio::test]
    #[ignore = "needs Valkey or Redis on localhost:6379 (docker compose up -d); run with --include-ignored"]
    async fn the_revocation_reads_check_finds_out_a_server_that_refuses_one() {
        let restored = Restored::an_hour_old(Some(&this_run().await)).await;
        let start = restored.start().await;
        // Every key of the list but those whose kind starts with a letter.
        let keys_but = |letter: char| format!("~{}:[^{letter}]*", restored.prefix);
        let (but_began, but_run_id) = (keys_but('b'), keys_but('r'));
        let (but_principals, but_sessions) = (keys_but('p'), keys_but('s'));
        // Each ACL, and whether it refuses what a token's check needs while
        // the list need not begin.
        let acls: [(&[&str], bool); 9] = [
            (&["~*", "+@all", "-info"], true),
            (&["~*", "+@all", "-mget"], true),
            (&["~*", "+@all", "-@scripting"], false),
            (&["~*", "+@all", "-get"], false),
            (&["~*", "+@all", "-set"], false),
            (&[&but_began, "+@all"], true),
            (&[&but_run_id, "+@all"], true),
            (&[&but_principals, "+@all"], true),
            (&[&but_sessions, "+@all"], true),
        ];
        let mut answers = Vec::new();
        for (rules, needed) in acls {
            let user = limited_user(rules).await;
            let server = server(&format!("redis://{user}:secret@localhost:6379"));
            let list = RedisRevokedTokens::with_prefix(server, restored.prefix.clone());
            let checked = list.check_reads().await;
            let token = list
                .is_revoked(restored.user, Some(restored.lost), later())
                .await;
            remove_user(&user).await;
            answers.push((rules, checked, needed, token));
        }
        let start_after = restored.start().await;
        restored.forget_its_start().await;

        for (rules, checked, needed, token) in answers {
            match checked {
                Err(Unchecked::Refused { cache, error }) => {
                    assert_eq!(&*cache, "IDENTITY_CACHE_URL");
                    assert!(!error.contains("secret"), "{error}");
                }
                other => panic!("{rules:?}: {other:?}"),
            }
            assert_eq!(token.is_err(), needed, "{rules:?}: {token:?}");
        }
        assert_eq!(start_after, start, "a refused check changed the list");
    }

    /// What docs/guides/run-the-image.md says to allow the list is enough
    /// for it to begin, list, read and pass both checks.
    #[tokio::test]
    #[ignore = "needs Valkey or Redis on localhost:6379 (docker compose up -d); run with --include-ignored"]
    async fn the_list_needs_no_more_than_the_guide_says_to_allow() {
        let restored = Restored::an_hour_old(Some(ANOTHER_RUN)).await;
        let user = limited_user(&[
            &format!("~{}:*", restored.prefix),
            "+info",
            "+eval",
            "+mget",
            "+get",
            "+set",
            "+pttl",
        ])
        .await;
        let server = server(&format!("redis://{user}:secret@localhost:6379"));
        let list = RedisRevokedTokens::with_prefix(server, restored.prefix.clone());
        let (owner, session) = (restored.user, restored.lost);

        let begun = list
            .is_revoked(owner, Some(session), half_an_hour_ago())
            .await;
        let written = list
            .revoke_sessions(&[session], TimeDelta::minutes(1))
            .await;
        let read = list.is_revoked(owner, Some(session), later()).await;
        let checks = [list.check().await, list.check_reads().await];
        remove_user(&user).await;
        restored.forget_its_start().await;

        assert!(begun.expect("the list begins again"));
        written.expect("list a session");
        assert!(read.expect("read the list"));
        assert_eq!(checks, [Ok(()), Ok(())]);
    }

    /// The keys under `prefix`, with how long each has left, in
    /// milliseconds: -1 for none.
    async fn keys_under(prefix: &str) -> Vec<(String, i64)> {
        let mut command = ::redis::cmd("KEYS");
        command.arg(format!("{prefix}:*"));
        let keys: Vec<String> = admin().command(command).await.expect("list the keys");
        let mut left = Vec::new();
        for key in keys {
            let mut pttl = ::redis::cmd("PTTL");
            pttl.arg(&key);
            let millis: i64 = admin().command(pttl).await.expect("ask");
            left.push((key, millis));
        }
        left
    }

    /// The check counts once, by a key of the counts' kind, a prefix and 64
    /// hex digits, which lasts a second at most.
    #[tokio::test]
    #[ignore = "needs Valkey or Redis on localhost:6379 (docker compose up -d); run with --include-ignored"]
    async fn the_attempt_scripts_check_passes_where_the_server_runs_it_and_counts_for_a_second() {
        let prefix = format!("test:attempts:{}", Uuid::now_v7());
        let limits = RedisAttemptLimiter::with_prefix(admin(), prefix.clone());

        limits.check().await.expect("the script runs");

        let keys = keys_under(&prefix).await;
        let [(key, left)] = &keys[..] else {
            panic!("one count: {keys:?}");
        };
        let hex = key.strip_prefix(&format!("{prefix}:")).unwrap_or_default();
        assert!(
            hex.len() == 64 && hex.chars().all(|c| c.is_ascii_hexdigit()),
            "{key}"
        );
        assert!((1..=1_000).contains(left), "{key} lasts {left} ms");
    }

    /// An ACL that refuses scripts, one of the commands that the script
    /// runs, or the counts' keys while it gives the list of revoked tokens
    /// its own: the check finds each out, as a refusal, and leaves no
    /// count behind, though a script that the server stops after its
    /// `INCR` keeps it.
    #[tokio::test]
    #[ignore = "needs Valkey or Redis on localhost:6379 (docker compose up -d); run with --include-ignored"]
    async fn the_attempt_scripts_check_finds_out_a_server_that_refuses_it() {
        let prefix = format!("test:attempts:{}", Uuid::now_v7());
        let mut users = vec![
            limited_user(&["~*", "+@all", "-@scripting"]).await,
            limited_user(&["~test:revoked:*", "+@all"]).await,
        ];
        for command in ["-get", "-incr", "-pttl", "-pexpire"] {
            users.push(limited_user(&["~*", "+@all", command]).await);
        }
        let mut answers = Vec::new();
        for user in &users {
            let server = server(&format!("redis://{user}:secret@localhost:6379"));
            let limits = RedisAttemptLimiter::with_prefix(server, prefix.clone());
            answers.push((user.clone(), limits.check().await));
        }
        for user in &users {
            remove_user(user).await;
        }

        for (user, answer) in answers {
            match answer {
                Err(Unchecked::Refused { cache, error }) => {
                    assert_eq!(&*cache, "IDENTITY_CACHE_URL");
                    assert!(!error.contains("secret"), "{error}");
                }
                other => panic!("{user}: {other:?}"),
            }
        }
        let left = keys_under(&prefix).await;
        assert!(left.is_empty(), "counts left behind: {left:?}");
    }

    /// Changes the rules of a user that [`limited_user`] added, as an
    /// admin who changes an ACL under running instances does.
    async fn change_user(name: &str, rules: &[&str]) -> Result<(), kernel::AppError> {
        let mut command = ::redis::cmd("ACL");
        command.arg("SETUSER").arg(name);
        for rule in rules {
            command.arg(*rule);
        }
        admin().command(command).await
    }

    /// The time to live of `key` in database 12, in milliseconds.
    async fn pttl(key: &str) -> Result<i64, kernel::AppError> {
        let mut command = ::redis::cmd("PTTL");
        command.arg(key);
        server("redis://localhost:6379/12").command(command).await
    }

    /// Deletes `keys` from database 12.
    async fn delete(keys: &[String]) {
        let mut command = ::redis::cmd("DEL");
        for key in keys {
            command.arg(key);
        }
        let _: i64 = server("redis://localhost:6379/12")
            .command(command)
            .await
            .expect("delete the keys");
    }

    /// A list that runs while its user's ACL stops allowing scripts: each
    /// write fails, as an error that says the server refused it, which the
    /// flows queue a job for, and fails alone (ADR 0096): the list reads at
    /// once after it, and the session that it could not list still works.
    /// Once the ACL allows scripts again, the same list writes again at
    /// once, for as long as it is asked, as the job's late listing does
    /// (ADR 0093). No step waits. In a database of its own, with a user of
    /// its own, whom it removes, with its keys, whatever happens.
    #[tokio::test]
    #[ignore = "needs Valkey or Redis on localhost:6379 (docker compose up -d); run with --include-ignored"]
    async fn a_running_list_whose_acl_stops_allowing_its_script_refuses_writes_reads_and_writes_again()
     {
        let prefix = format!("test:revoked:{}", Uuid::now_v7());
        let user = limited_user(&["~*", "&*", "+@all"]).await;
        let list = RedisRevokedTokens::with_prefix(
            server(&format!("redis://{user}:secret@localhost:6379/12")),
            prefix.clone(),
        );
        let (before, during) = (SessionId::new(), SessionId::new());
        let owner = Uuid::now_v7();
        // Tokens issued after the list began, which it refuses for their
        // age otherwise. The first check begins the list on the server's
        // run while the ACL allows its script, and, for such a token, waits
        // for no second to end (ADR 0099).
        let issued_at = Timestamp::now() + TimeDelta::seconds(2);
        let began = list.is_revoked(owner, None, issued_at).await;
        let refused = |session| list.is_revoked(owner, Some(session), issued_at);

        // Each step's answer, kept until the user is gone.
        let listed_before = list.revoke_sessions(&[before], TimeDelta::minutes(1)).await;
        let read_before = refused(before).await;
        let acl_changed = change_user(&user, &["-@scripting"]).await;
        let listed_during = list.revoke_sessions(&[during], TimeDelta::minutes(1)).await;
        let read_during = (refused(before).await, refused(during).await);
        // The same write again at once, as a client that tries again sends.
        let listed_again = list.revoke_sessions(&[during], TimeDelta::minutes(1)).await;
        let read_again = refused(before).await;
        let acl_restored = change_user(&user, &["+@scripting"]).await;
        let listed_late = list
            .revoke_sessions(&[during], TimeDelta::seconds(30))
            .await;
        let read_after = refused(during).await;
        let left = pttl(&format!("{prefix}:session:{}", during.as_uuid())).await;
        remove_user(&user).await;
        delete(&[
            format!("{prefix}:began"),
            format!("{prefix}:run_id"),
            format!("{prefix}:session:{}", before.as_uuid()),
            format!("{prefix}:session:{}", during.as_uuid()),
        ])
        .await;

        began.expect("the list began");
        listed_before.expect("listed while the ACL allows the script");
        assert_eq!(read_before.ok(), Some(true));
        acl_changed.expect("the ACL changed");
        assert_eq!(
            read_during.0.as_ref().ok(),
            Some(&true),
            "reads answer at once after a refused write: {read_during:?}"
        );
        assert_eq!(
            read_during.1.as_ref().ok(),
            Some(&false),
            "the session it could not list works: {read_during:?}"
        );
        for listed in [listed_during, listed_again] {
            let err = listed.expect_err("a write that the ACL refuses fails");
            assert_eq!(err.kind(), kernel::ErrorKind::Internal);
            let details = format!("{err:?}");
            // Sent, and refused: not skipped by a pause after the first.
            assert!(details.contains("refused the command"), "{details}");
            assert!(!details.contains("secret"), "{details}");
        }
        assert_eq!(
            read_again.as_ref().ok(),
            Some(&true),
            "reads answer after each refusal: {read_again:?}"
        );
        acl_restored.expect("the ACL changed back");
        listed_late.expect("the same list writes again at once");
        assert_eq!(read_after.ok(), Some(true));
        let left = left.expect("ask");
        assert!(
            (1..=30_000).contains(&left),
            "listed for what it was asked, no longer: {left} ms"
        );
    }

    /// A key on the list of revoked tokens that has no end, which only
    /// someone writing to the server by hand can make, keeps it: listing it
    /// for a while would let it lapse.
    #[tokio::test]
    #[ignore = "needs Valkey or Redis on localhost:6379 (docker compose up -d); run with --include-ignored"]
    async fn the_revoked_tokens_script_never_gives_an_end_to_an_entry_that_has_none() {
        let server = admin();
        let prefix = format!("test:revoked:{}", Uuid::now_v7());
        let list = RedisRevokedTokens::with_prefix(server.clone(), prefix.clone());
        let user = Uuid::now_v7();
        let key = format!("{prefix}:principal:{user}");
        // `::redis`, the crate: inside this module, `redis` is the module.
        let mut set = ::redis::cmd("SET");
        set.arg(&key).arg(1);
        let () = server.command(set).await.expect("list the user for good");

        let listed = list.revoke_principal(user, TimeDelta::minutes(1)).await;
        let mut pttl = ::redis::cmd("PTTL");
        pttl.arg(&key);
        let left: i64 = server.command(pttl).await.expect("ask");
        let mut del = ::redis::cmd("DEL");
        del.arg(&key);
        let _: i64 = server.command(del).await.expect("clean up");

        listed.expect("list the user for a minute");
        assert_eq!(
            left, -1,
            "listing the user for a minute gave the entry an end"
        );
    }
}
