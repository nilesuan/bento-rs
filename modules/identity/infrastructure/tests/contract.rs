//! The contracts of the identity stores, each run against both of its
//! adapters: the in-memory one, and the Postgres one against a real
//! database (ignored by default; see
//! `modules/users/infrastructure/tests/contract.rs`).

use chrono::TimeDelta;
use identity_domain::{
    Credential, CredentialRepository, ExternalIdentity, ExternalIdentityRepository, OneTimeToken,
    OneTimeTokenRepository, PasswordHash, RefreshToken, RefreshTokenRepository, RefreshTokenState,
    SecretToken, SessionId, TokenPurpose,
};
use identity_infrastructure::{
    InMemoryCredentialRepository, InMemoryExternalIdentityRepository,
    InMemoryOneTimeTokenRepository, InMemoryRefreshTokenRepository, PgCredentialRepository,
    PgExternalIdentityRepository, PgOneTimeTokenRepository, PgRefreshTokenRepository,
};
use kernel::{Clock, SystemClock};
use platform::testing::with_read_only_reader;
use sqlx::PgPool;
use uuid::Uuid;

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

    store
        .revoke_session(session, now)
        .await
        .expect("revoke session");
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

    store.revoke_all(user_id, now).await.expect("revoke all");
    let everywhere = store
        .find(other_session.hash())
        .await
        .expect("find")
        .expect("stored");
    assert_eq!(everywhere.state(now), RefreshTokenState::Revoked);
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

mod credentials {
    use super::*;

    kernel::contract_tests! {
        checks: [credentials_round_trip];

        #[tokio::test]
        in_memory() => InMemoryCredentialRepository::default();

        #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        postgres(pool: PgPool) => PgCredentialRepository::new(with_read_only_reader(pool));
    }
}

mod refresh_tokens {
    use super::*;

    kernel::contract_tests! {
        checks: [refresh_tokens_rotate_and_revoke];

        #[tokio::test]
        in_memory() => InMemoryRefreshTokenRepository::default();

        #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        postgres(pool: PgPool) => PgRefreshTokenRepository::new(with_read_only_reader(pool));
    }
}

mod one_time_tokens {
    use super::*;

    kernel::contract_tests! {
        checks: [one_time_tokens_work_once];

        #[tokio::test]
        in_memory() => InMemoryOneTimeTokenRepository::default();

        #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        postgres(pool: PgPool) => PgOneTimeTokenRepository::new(with_read_only_reader(pool));
    }
}

mod external_identities {
    use super::*;

    kernel::contract_tests! {
        checks: [identities_are_linked_once];

        #[tokio::test]
        in_memory() => InMemoryExternalIdentityRepository::default();

        #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        postgres(pool: PgPool) => PgExternalIdentityRepository::new(with_read_only_reader(pool));
    }
}

#[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn reset_link_survives_a_failed_credential_write(pool: PgPool) {
    let links = PgOneTimeTokenRepository::new(pool.clone());
    let credentials = PgCredentialRepository::new(pool.clone());
    let now = SystemClock.now();
    let user = Uuid::now_v7();
    let link = OneTimeToken::issue(
        SecretToken::generate().hash(),
        user,
        TokenPurpose::ResetPassword,
        now,
    );
    links.insert(&link).await.expect("insert reset link");
    sqlx::query("ALTER TABLE identity.credentials ADD CHECK (password_hash <> 'rejected')")
        .execute(&pool)
        .await
        .expect("install failure fixture");
    assert!(
        links
            .reset_password(user, link.hash(), PasswordHash::from_phc("rejected"), now)
            .await
            .is_err()
    );
    assert!(
        links
            .find(link.hash())
            .await
            .expect("read link after rollback")
            .expect("link still exists")
            .is_usable_for(TokenPurpose::ResetPassword, now)
    );
    links
        .reset_password(user, link.hash(), PasswordHash::from_phc("accepted"), now)
        .await
        .expect("retry reset");
    assert!(
        credentials
            .find(user)
            .await
            .expect("read credential")
            .expect("credential exists")
            .is_email_verified()
    );
    assert!(
        !links
            .find(link.hash())
            .await
            .expect("read consumed link")
            .expect("link exists")
            .is_usable_for(TokenPurpose::ResetPassword, now)
    );
}
