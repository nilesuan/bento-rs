//! What only Postgres can show: its table of changes refuses to have a
//! record edited or removed (ADR 0046), what somebody writes into the
//! module's tables with SQL counts for nothing (ADR 0182), and while somebody
//! locks the links of an identity provider's users, one look at a time at one
//! waits for them (ADR 0247). Ignored by default, like the contract's
//! Postgres run.

// These are tests: a panic in one, or in a helper of one, fails that
// test, as it should (ADR 0063).
#![allow(clippy::panic)]

use std::time::Duration;

use identity_domain::{
    AppAddress, AppName, ClientSecret, ClientSecretRepository, CodeChallenge, ConnectedApp,
    ConnectedAppRepository, Connection, Credential, CredentialRepository, Exchange,
    ExternalIdentity, ExternalIdentityRepository, OneTimeToken, OneTimeTokenRepository,
    PasswordChange, PasswordHash, RefreshToken, RefreshTokenRepository, RefreshTokenState,
    ReturnAddress, Revocation, SecretToken, ServiceAccount, ServiceAccountRepository, SessionId,
    TokenHash, TokenPurpose, authorization::CREATE_SERVICE_ACCOUNT,
};
use identity_infrastructure::{
    ENCRYPTED, PgConnectedAppRepository, PgCredentialRepository, PgExternalIdentityRepository,
    PgOneTimeTokenRepository, PgRefreshTokenRepository, PgServiceAccountStore, SIGNED,
};
use kernel::{
    Action, Actor, AppError, Change, Clock, Page, PageRequest, SystemClock, TimeDelta, Timestamp,
    testing::TracedErrors,
};
use platform::{
    config::EncryptionMode::{self, Both, Off, On},
    crypto::Protected,
    testing::{
        encrypted_columns_are_there, every_column_has_its_place, is_a_common_read, is_readable_in,
        module_keys, signed_tables_are_there, statements_of, that_waits_a_second_for_locks,
        with_read_only_reader,
    },
};
use sqlx::{AssertSqlSafe, PgPool, postgres::PgPoolOptions};
use uuid::Uuid;

// The tests are in a module named after the integration whose service
// they need, which CI selects them by (xtask/src/integrations.rs).
mod postgres {
    use super::*;

    const PROTECTED: Protected = Protected {
        encrypted: ENCRYPTED,
        signed: SIGNED,
    };

    /// The module's stores in one database.
    struct Stores {
        pool: PgPool,
        credentials: PgCredentialRepository,
        tokens: PgRefreshTokenRepository,
        links: PgOneTimeTokenRepository,
        identities: PgExternalIdentityRepository,
        accounts: PgServiceAccountStore,
        apps: PgConnectedAppRepository,
    }

    /// With `APP_ENCRYPTION` set to `mode`.
    async fn stores(pool: &PgPool, mode: EncryptionMode) -> Stores {
        let keys = || module_keys(pool, "identity", PROTECTED, mode);
        let db = with_read_only_reader(pool.clone());
        Stores {
            pool: pool.clone(),
            credentials: PgCredentialRepository::new(db.clone(), keys().await),
            tokens: PgRefreshTokenRepository::new(db.clone(), keys().await),
            links: PgOneTimeTokenRepository::new(db.clone(), keys().await),
            identities: PgExternalIdentityRepository::new(db.clone(), keys().await),
            accounts: PgServiceAccountStore::new(db.clone(), keys().await),
            apps: PgConnectedAppRepository::new(db, keys().await),
        }
    }

    /// What [`Stores::fill`] stores.
    struct Filled {
        user: Uuid,
        /// Of the app that the user let in, whose code is the one refresh
        /// token.
        app: SessionId,
        account: Uuid,
    }

    impl Stores {
        /// Stores one row in each signed table, but for a second service
        /// account, `admin`, that another one's secret can be moved to.
        async fn fill(&self, now: Timestamp) -> Filled {
            for table in SIGNED {
                self.run(&format!("DELETE FROM {}", table.name())).await;
            }
            let user = Uuid::now_v7();
            let (app, code) = connection(user, now);
            let inserted = self.apps.insert(&app, &code, &change(now)).await;
            inserted.expect("an app");
            let link = link(user, now);
            self.links.insert(&link).await.expect("a link");
            let linked = self.identities.link(&identity(), user, now).await;
            assert_eq!(linked.expect("an identity"), user);
            self.add_account("admin", now).await;
            let account = self.add_account("worker", now).await;
            self.add_secret(account, now).await;
            Filled {
                user,
                app: app.id(),
                account,
            }
        }

        async fn add_account(&self, name: &str, now: Timestamp) -> Uuid {
            let account = ServiceAccount::create(name, "", now).expect("an account");
            let change = change(now);
            let added = ServiceAccountRepository::insert(&self.accounts, &account, &change);
            added.await.expect("an account");
            account.id()
        }

        async fn add_secret(&self, account: Uuid, now: Timestamp) {
            let secret = ClientSecret::issue(account, None, now).expect("a secret").0;
            let change = change(now);
            let added = ClientSecretRepository::insert(&self.accounts, &secret, &change);
            added.await.expect("a secret");
        }

        /// Uses up, or revokes, what can be.
        async fn use_all_up(&self, now: Timestamp) {
            assert!(
                self.tokens
                    .mark_used(&self.token().await, now)
                    .await
                    .expect("used")
            );
            assert!(
                self.links
                    .mark_used(&self.link().await, now)
                    .await
                    .expect("used")
            );
            let session = self
                .value("SELECT session_id FROM identity.refresh_tokens")
                .await;
            let ended = self
                .tokens
                .revoke_session(SessionId::from_uuid(session), now);
            assert!(ended.await.expect("ended"));
            let (account, secret) = (
                self.value("SELECT service_account_id FROM identity.client_secrets")
                    .await,
                self.value("SELECT id FROM identity.client_secrets").await,
            );
            let revoked = self.accounts.revoke(account, secret, &change(now)).await;
            assert_eq!(revoked.expect("revoked"), Revocation::Revoked);
        }

        /// What it failed with names no statement: one may hold what is
        /// nobody's to read in a log.
        async fn run(&self, statement: &str) {
            sqlx::query(AssertSqlSafe(statement.to_owned()))
                .execute(&self.pool)
                .await
                .expect("the statement runs");
        }

        /// The one value of the one row that `query` reads.
        async fn value<T>(&self, query: &'static str) -> T
        where
            T: for<'r> sqlx::Decode<'r, sqlx::Postgres> + sqlx::Type<sqlx::Postgres> + Send + Unpin,
        {
            let value = sqlx::query_scalar(query).fetch_one(&self.pool).await;
            value.expect(query)
        }

        async fn hash(&self, query: &'static str) -> TokenHash {
            let hash: Vec<u8> = self.value(query).await;
            TokenHash::from_slice(&hash).expect("32 bytes")
        }

        /// The hash of the one refresh token, as it is now.
        async fn token(&self) -> TokenHash {
            self.hash("SELECT token_hash FROM identity.refresh_tokens")
                .await
        }

        /// The hash of the one link, as it is now.
        async fn link(&self) -> TokenHash {
            self.hash("SELECT token_hash FROM identity.one_time_tokens")
                .await
        }

        /// The tables whose one row counts: whose stores find it by what it
        /// holds now.
        async fn counting(&self) -> Result<Vec<&'static str>, AppError> {
            let mut counting = Vec::new();
            let mut note = |table, found: bool| counting.extend(found.then_some(table));
            let app = self.value("SELECT id FROM identity.connected_apps").await;
            let app = self.apps.find(SessionId::from_uuid(app)).await?;
            note("identity.connected_apps", app.is_some());
            let token = self.tokens.find(&self.token().await).await?;
            note("identity.refresh_tokens", token.is_some());
            let link = self.links.find(&self.link().await).await?;
            note("identity.one_time_tokens", link.is_some());
            let identity = ExternalIdentity {
                issuer: self
                    .value("SELECT issuer FROM identity.external_identities")
                    .await,
                subject: self
                    .value("SELECT subject FROM identity.external_identities")
                    .await,
            };
            let user = self.identities.find(&identity).await?;
            note("identity.external_identities", user.is_some());
            let worker = "SELECT id FROM identity.service_accounts WHERE name <> 'admin'";
            let account = self.accounts.find(self.value(worker).await).await?;
            note("identity.service_accounts", account.is_some());
            let secret = self
                .hash("SELECT token_hash FROM identity.client_secrets")
                .await;
            let secret = self.accounts.find_by_hash(&secret).await?;
            note("identity.client_secrets", secret.is_some());
            counting.sort_unstable();
            Ok(counting)
        }

        /// The user's password hash, as a sign-in gets it.
        async fn password(&self, user: Uuid) -> Option<String> {
            let credential = self.credentials.find(user).await.expect("find");
            credential.map(|credential| credential.password_hash().as_str().to_owned())
        }

        /// Stores a user with the password hash `hash`.
        async fn user(&self, hash: &str, now: Timestamp) -> Uuid {
            let credential = Credential::new(Uuid::now_v7(), phc(hash), now);
            assert!(self.credentials.insert(&credential).await.expect("a user"));
            credential.user_id()
        }
    }

    fn all_tables() -> Vec<&'static str> {
        let mut tables: Vec<_> = SIGNED.iter().map(|table| table.name()).collect();
        tables.sort_unstable();
        tables
    }

    fn phc(hash: &str) -> PasswordHash {
        PasswordHash::from_phc(hash)
    }

    fn change(now: Timestamp) -> Change {
        let (action, resource) = (Action::new("identity:Test"), "urn:bento::identity:test/*");
        Change::new(&Actor::system(), action, resource, now)
    }

    fn identity() -> ExternalIdentity {
        ExternalIdentity {
            issuer: "https://provider.example".to_owned(),
            subject: "ada".to_owned(),
        }
    }

    fn link(user: Uuid, now: Timestamp) -> OneTimeToken {
        let hash = SecretToken::generate().hash();
        OneTimeToken::issue(hash, user, TokenPurpose::ResetPassword, now)
    }

    /// Whether the change was made.
    fn is_done(change: &PasswordChange) -> bool {
        matches!(change, PasswordChange::Done { .. })
    }

    fn token(user: Uuid, session: SessionId, now: Timestamp) -> RefreshToken {
        let hash = SecretToken::generate().hash();
        RefreshToken::issue(hash, session, user, now, TimeDelta::days(30))
    }

    fn connection(user: Uuid, now: Timestamp) -> (ConnectedApp, RefreshToken) {
        let asked = Connection {
            address: AppAddress::parse("https://claude.ai/oauth/client").expect("an address"),
            name: AppName::parse("Claude"),
            resource: "https://api.example.com/mcp".to_owned(),
            return_address: ReturnAddress::parse("https://claude.ai/callback").expect("an address"),
            challenge: CodeChallenge::from_slice(&[7; 32]).expect("32 bytes"),
        };
        let (app, _, code) = ConnectedApp::connect(user, asked, now);
        (app, code)
    }

    #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn records_of_changes_are_never_edited_or_removed(pool: PgPool) {
        platform::testing::changes_refuse_edits(&pool, "identity.changes").await;
    }

    /// Behind an identity provider, each signed-in request makes it.
    #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn whose_account_a_providers_user_has_is_a_common_read(pool: PgPool) {
        let stores = stores(&that_waits_a_second_for_locks(&pool), On).await;

        is_a_common_read(&pool, "identity.external_identities", async || {
            stores.identities.find(&identity()).await
        })
        .await;
    }

    /// Whoever adds a column signs it, or says here why it makes no
    /// difference to anybody who can change the database.
    #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn every_column_is_signed_or_encrypted_or_gives_nobody_anything(pool: PgPool) {
        signed_tables_are_there(&pool, "identity", SIGNED).await;
        encrypted_columns_are_there(&pool, "identity", ENCRYPTED).await;
        let readable = [
            ("client_secrets.last_used_at", "it is only shown"),
            ("connected_apps.last_used_at", "it is only shown"),
            (
                "credentials.email_verified_at",
                "it is only said, to whoever signs in; and who has none is sent another link",
            ),
            ("credentials.created_at", "nothing goes by it"),
            ("credentials.updated_at", "nothing goes by it"),
        ];
        // Whoever can change the database can delete a row too, and nothing
        // that is signed would show it.
        let revoked = "a token that was revoked works again until it expires, within the hour, \
                       for whoever has it and takes it off the list (ADR 0231)";
        let counted = "each instance counts for itself too, whatever is here (ADR 0232)";
        let unlogged = [
            ("revoked_tokens.id", revoked),
            ("revoked_tokens.expires_at", revoked),
            ("revoked_tokens.began", revoked),
            ("revoked_tokens.server_started_at", revoked),
            ("revoked_tokens.written_in", revoked),
            ("revoked_tokens.written_by", revoked),
            ("attempt_counts.id", counted),
            ("attempt_counts.key", counted),
            ("attempt_counts.attempts", counted),
            ("attempt_counts.window_ends_at", counted),
        ];
        let readable = [readable.as_slice(), &unlogged].concat();
        every_column_has_its_place(&pool, "identity", PROTECTED, &readable).await;
    }

    /// Ways 8 and 9 of #462, and each other that changes a row: a session
    /// moved to an admin, a link made one that resets a password, a secret
    /// moved to an admin's account, one that was revoked and works again.
    #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_row_that_is_changed_with_sql_counts_as_missing(pool: PgPool) {
        const NOT_SIGNED: &[&str] = &["signature = NULL", "key_version = NULL", "key_version = 0"];
        const OTHER_ID: &str = "id = gen_random_uuid()";
        const OTHER_USER: &str = "user_id = gen_random_uuid()";
        const MY_HASH: &str = "token_hash = sha256('mine')";
        const LASTS: &str = "expires_at = expires_at + interval '1 year'";
        let stores = stores(&pool, On).await;
        let now = SystemClock.now();

        for (table, changes) in [
            (
                "identity.refresh_tokens",
                &[
                    OTHER_ID,
                    MY_HASH,
                    "session_id = gen_random_uuid()",
                    OTHER_USER,
                    "issued_at = issued_at + interval '1 day'",
                    LASTS,
                    "used_at = NULL",
                    "revoked_at = NULL",
                ][..],
            ),
            (
                "identity.one_time_tokens",
                &[
                    OTHER_ID,
                    MY_HASH,
                    OTHER_USER,
                    "purpose = 'verify_email'",
                    "issued_at = issued_at + interval '1 day'",
                    LASTS,
                    "used_at = NULL",
                ],
            ),
            (
                "identity.external_identities",
                &[
                    OTHER_ID,
                    "issuer = 'https://mine.example'",
                    "subject = 'mine'",
                    OTHER_USER,
                    "linked_at = linked_at - interval '1 day'",
                ],
            ),
            (
                "identity.service_accounts",
                &[
                    "name = 'backups'",
                    "description = 'Makes the backups.'",
                    "created_at = created_at - interval '1 day'",
                ],
            ),
            (
                "identity.client_secrets",
                &[
                    OTHER_ID,
                    "service_account_id = \
                         (SELECT id FROM identity.service_accounts WHERE name = 'admin')",
                    MY_HASH,
                    "created_at = created_at - interval '1 day'",
                    LASTS,
                    "revoked_at = NULL",
                ],
            ),
            (
                "identity.connected_apps",
                &[
                    OTHER_ID,
                    OTHER_USER,
                    "address = 'https://mine.example/app'",
                    "name = NULL",
                    "resource = 'https://api.example.com'",
                    "return_address = 'https://mine.example/callback'",
                    "code_challenge = sha256('mine')",
                    "connected_at = connected_at - interval '1 day'",
                    LASTS,
                ],
            ),
        ] {
            let which = match table {
                "identity.service_accounts" => "WHERE name = 'worker'",
                _ => "",
            };
            for change in changes.iter().chain(NOT_SIGNED) {
                stores.fill(now).await;
                stores.use_all_up(now).await;
                assert_eq!(stores.counting().await.expect("the keys"), all_tables());

                stores
                    .run(&format!("UPDATE {table} SET {change} {which}"))
                    .await;

                let errors = TracedErrors::start();
                let counting = stores.counting().await.expect("the keys");
                let mut others = all_tables();
                others.retain(|other| *other != table);
                assert_eq!(counting, others, "{table}: {change}");
                let logged = format!("{:?}", errors.events());
                assert!(logged.contains(table), "{table}: {change}: {logged}");
            }
        }
        // What is only shown changes nothing.
        stores.fill(now).await;
        for table in ["identity.client_secrets", "identity.connected_apps"] {
            stores
                .run(&format!("UPDATE {table} SET last_used_at = now()"))
                .await;
        }
        assert_eq!(stores.counting().await.expect("the keys"), all_tables());
    }

    /// Ways 9, 10 and 12 of #462: a session, a link that resets a password and
    /// a secret, each with a token of one's own, and without a signature or
    /// with that of a row that counts.
    #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_row_that_is_added_with_sql_counts_as_missing(pool: PgPool) {
        let stores = stores(&pool, On).await;
        let now = SystemClock.now();

        for signature in ["NULL, NULL", "0, NULL", "key_version, signature"] {
            let Filled { user, app, account } = stores.fill(now).await;
            let mine = SecretToken::generate().hash();
            for (table, columns, held) in [
                (
                    "identity.refresh_tokens",
                    "id, token_hash, session_id, user_id, issued_at, expires_at",
                    "gen_random_uuid(), $1, session_id, user_id, issued_at, expires_at",
                ),
                (
                    "identity.one_time_tokens",
                    "id, token_hash, user_id, purpose, issued_at, expires_at",
                    "gen_random_uuid(), $1, user_id, purpose, issued_at, expires_at",
                ),
                (
                    "identity.client_secrets",
                    "id, token_hash, service_account_id, created_at, expires_at",
                    "gen_random_uuid(), $1, service_account_id, created_at, expires_at",
                ),
            ] {
                let statement = format!(
                    "INSERT INTO {table} ({columns}, key_version, signature) \
                     SELECT {held}, {signature} FROM {table}"
                );
                sqlx::query(AssertSqlSafe(statement))
                    .bind(mine.as_bytes().as_slice())
                    .execute(&pool)
                    .await
                    .expect(table);
            }

            assert_eq!(stores.tokens.find(&mine).await.expect("find"), None);
            assert!(!stores.tokens.mark_used(&mine, now).await.expect("mark"));
            let next = token(user, app, now);
            let exchanged = stores.apps.exchange(&mine, &next).await;
            assert_eq!(exchanged.expect("exchange"), Exchange::Ended);
            assert_eq!(stores.tokens.find(next.hash()).await.expect("find"), None);

            assert_eq!(stores.links.find(&mine).await.expect("find"), None);
            assert!(!stores.links.mark_used(&mine, now).await.expect("mark"));
            let claimed = stores.links.claim_for_reset(&mine, now).await;
            assert_eq!(claimed.expect("claim"), None);
            let reset = stores
                .links
                .complete_reset(&mine, user, phc("mine"), now, now);
            assert_eq!(reset.await.expect("complete"), None);
            assert_eq!(stores.password(user).await, None, "no password is written");

            let found = stores.accounts.find_by_hash(&mine).await;
            assert_eq!(found.expect("find"), None);
            let working = stores.accounts.list_working(account, now).await;
            assert_eq!(working.expect("list").len(), 1);
            // It takes the place of none that counts.
            stores.add_secret(account, now).await;

            let added = Uuid::now_v7();
            stores
                .run(&format!(
                    "INSERT INTO identity.service_accounts \
                         (id, name, description, created_at, key_version, signature) \
                     SELECT '{added}', 'mine', description, created_at, {signature} \
                     FROM identity.service_accounts WHERE name = 'worker'"
                ))
                .await;
            assert_eq!(stores.accounts.find(added).await.expect("find"), None);
            let (secret, change) = (ClientSecret::issue(added, None, now), change(now));
            let secret = secret.expect("a secret").0;
            let refused = ClientSecretRepository::insert(&stores.accounts, &secret, &change);
            let refused = refused.await.expect_err("nobody has that id");
            assert_eq!(refused.code(), "identity.unknown_service_account");
        }
    }

    /// No list shows it, and no other call finds it. Deleting it still ends
    /// what its secrets buy.
    #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_service_account_that_somebody_changed_is_deleted_all_the_same(pool: PgPool) {
        let stores = stores(&pool, On).await;
        let now = SystemClock.now();
        let Filled { account, .. } = stores.fill(now).await;
        stores
            .run("UPDATE identity.service_accounts SET description = 'Mine.'")
            .await;
        let accounts = &stores.accounts;
        let is_there = async || accounts.is_there(account).await.expect("ask");
        assert_eq!(accounts.find(account).await.expect("find"), None);
        assert!(is_there().await);

        let deleted = accounts.delete(account, &change(now)).await;

        assert!(deleted.expect("delete"));
        assert!(!is_there().await);
        let left = stores.value::<i64>("SELECT count(*) FROM identity.client_secrets");
        assert_eq!(left.await, 0, "its secrets went with it");
    }

    /// With `both` and `off`, one that somebody added counts, as every row
    /// does. It still tells: nothing shows that the module wrote it.
    #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_service_account_that_somebody_added_never_checks_out(pool: PgPool) {
        for mode in [On, Both, Off] {
            let stores = stores(&pool, mode).await;
            let own = stores.add_account("worker", SystemClock.now()).await;
            let added = "INSERT INTO identity.service_accounts (id, name, description, created_at) \
                         SELECT gen_random_uuid(), 'etl', 'Nightly.', now()";
            stores.run(added).await;
            let added = "SELECT id FROM identity.service_accounts WHERE name = 'etl'";
            let added: Uuid = stores.value(added).await;

            let accounts = &stores.accounts;
            let found = accounts.find(added).await.expect("find");
            assert_eq!(found.is_some(), mode != On, "{mode:?}");
            let checks_out = async |id| accounts.checks_out(id).await.expect("ask");
            assert!(!checks_out(added).await, "{mode:?}");
            assert_eq!(checks_out(own).await, mode != Off, "{mode:?}");
            stores.run("DELETE FROM identity.service_accounts").await;
        }
    }

    /// Whoever adds a user with the id of a service account can change that
    /// one's row, or delete it, so that nothing gives the account any more.
    /// That it had the id is known all the same.
    #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_service_account_that_somebody_changed_or_deleted_ever_had_its_id(pool: PgPool) {
        let stores = stores(&pool, On).await;
        let now = SystemClock.now();
        let account = ServiceAccount::create("nightly", "", now).expect("an account");
        let id = account.id();
        // From when the names of the project's resources began with its own.
        let resource = format!("urn:my-api::identity:service-account/{id}");
        let made = Change::new(&Actor::system(), CREATE_SERVICE_ACCOUNT, resource, now);
        let made = made.principal(id);
        let accounts = &stores.accounts;
        let added = ServiceAccountRepository::insert(accounts, &account, &made).await;
        added.expect("an account");
        let unrecorded = stores.add_account("unrecorded", now).await;
        let among = async || {
            let ids = [id, unrecorded, NOBODY];
            let mut there = accounts.among(&ids).await.expect("those that count");
            there.sort();
            let mut ever = accounts.ever_among(&ids).await.expect("ever");
            ever.sort();
            (there, ever)
        };
        let mut both = vec![id, unrecorded];
        both.sort();
        assert_eq!(among().await, (both.clone(), both.clone()));

        stores
            .run("UPDATE identity.service_accounts SET description = 'Mine.'")
            .await;
        assert_eq!(among().await, (Vec::new(), both));

        stores.run("DELETE FROM identity.service_accounts").await;
        assert_eq!(among().await, (Vec::new(), vec![id]));
    }

    /// Way 7 of #462: the hash of a password that one knows, on the account of
    /// an admin.
    #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_password_counts_only_on_the_account_that_it_was_set_for(pool: PgPool) {
        let stores = stores(&pool, On).await;
        let now = SystemClock.now();

        for forgery in [
            "(password_hash, encrypted_password_hash, key_version) = \
                 (SELECT password_hash, encrypted_password_hash, key_version \
                  FROM identity.credentials AS mine WHERE mine.user_id <> admin.user_id)",
            "password_hash = '$argon2id$mine'",
            "password_hash = '$argon2id$mine', encrypted_password_hash = NULL, key_version = NULL",
            "password_hash = '$argon2id$mine', key_version = 0",
            "encrypted_password_hash = convert_to('$argon2id$mine', 'UTF8')",
            "encrypted_password_hash = convert_to('$argon2id$mine', 'UTF8'), key_version = 0",
            "encrypted_password_hash = NULL",
        ] {
            stores.run("DELETE FROM identity.credentials").await;
            let admin = stores.user("$argon2id$admins", now).await;
            let mine = stores.user("$argon2id$mine", now).await;
            let errors = TracedErrors::start();

            let statement = format!("UPDATE identity.credentials AS admin SET {forgery}");
            stores
                .run(&format!("{statement} WHERE user_id = '{admin}'"))
                .await;

            assert_eq!(stores.password(admin).await, None, "{forgery}");
            assert_eq!(
                stores.password(mine).await.as_deref(),
                Some("$argon2id$mine")
            );
            let (known, new) = (phc("$argon2id$mine"), phc("$argon2id$new"));
            let replaced =
                stores
                    .credentials
                    .replace_password_hash(admin, &known, new.clone(), now);
            assert!(!replaced.await.expect("replace"), "{forgery}");
            let (asking, first) = (SessionId::new(), token(admin, SessionId::new(), now));
            let links = &stores.links;
            let changed = links.change_password(asking, &known, new, &first, now);
            let changed = changed.await.expect("change");
            assert_eq!(changed, PasswordChange::OtherHash, "{forgery}");
            if !forgery.ends_with("hash = NULL") {
                let logged = format!("{:?}", errors.events());
                assert!(logged.contains(&admin.to_string()), "{forgery}: {logged}");
                assert!(!logged.contains("argon2id"), "{logged}");
            }
        }
    }

    /// An access token works until the list of revoked tokens has its
    /// session. Whoever has one, and the password, and can write to the
    /// database, brings the session back with SQL, or adds one: neither goes
    /// on, so the change of the password finds none.
    #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_session_that_somebody_brings_back_changes_no_password(pool: PgPool) {
        let stores = stores(&pool, On).await;
        let now = SystemClock.now();
        let user = stores.user("$argon2id$one", now).await;
        let session = SessionId::new();
        let of_it = token(user, session, now);
        stores.tokens.insert(&of_it).await.expect("a session");
        let ended = stores.tokens.revoke_session(session, now).await;
        assert!(ended.expect("end it"));

        for forgery in [
            "UPDATE identity.refresh_tokens SET revoked_at = NULL",
            "INSERT INTO identity.refresh_tokens \
                 (id, token_hash, session_id, user_id, issued_at, expires_at) \
             SELECT gen_random_uuid(), sha256('mine'), gen_random_uuid(), user_id, issued_at, \
                 expires_at \
             FROM identity.refresh_tokens",
        ] {
            stores.run(forgery).await;
            let latest = "SELECT session_id FROM identity.refresh_tokens \
                          ORDER BY token_hash = sha256('mine') DESC LIMIT 1";
            let asking = SessionId::from_uuid(stores.value(latest).await);

            let (known, new) = (phc("$argon2id$one"), phc("$argon2id$two"));
            let first = token(user, SessionId::new(), now);
            let links = &stores.links;
            let changed = links.change_password(asking, &known, new, &first, now);
            let changed = changed.await.expect("change");
            assert_eq!(changed, PasswordChange::SignedOut, "{forgery}");
            let stored = stores.password(user).await;
            assert_eq!(stored.as_deref(), Some("$argon2id$one"), "{forgery}");
        }
    }

    /// Whoever has a copy of the database guesses no password from it.
    #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn no_hash_of_a_password_is_readable_while_encryption_is_on(pool: PgPool) {
        let now = SystemClock.now();
        for mode in [On, Both, Off] {
            let stores = stores(&pool, mode).await;
            let hashes = [
                "$argon2id$one",
                "$argon2id$two",
                "$argon2id$three",
                "$argon2id$four",
            ];
            let [one, two, three, four] = hashes.map(phc);
            let readable = async |hash: &PasswordHash| {
                is_readable_in(&pool, "identity.credentials", hash.as_str()).await
            };

            let user = stores.user(one.as_str(), now).await;
            assert_eq!(readable(&one).await, mode != On);
            let replaced = stores
                .credentials
                .replace_password_hash(user, &one, two.clone(), now);
            assert!(replaced.await.expect("replace"));
            assert_eq!(readable(&two).await, mode != On);
            let asking = SessionId::new();
            let session = token(user, asking, now);
            stores.tokens.insert(&session).await.expect("a session");
            let first = token(user, SessionId::new(), now);
            let links = &stores.links;
            let changed = links.change_password(asking, &two, three.clone(), &first, now);
            assert!(is_done(&changed.await.expect("change")));
            assert_eq!(readable(&three).await, mode != On);
            let link = link(user, now);
            stores.links.insert(&link).await.expect("a link");
            let reset = stores
                .links
                .complete_reset(link.hash(), user, four.clone(), now, now);
            assert!(reset.await.expect("reset").is_some());
            assert_eq!(readable(&four).await, mode != On);

            assert_eq!(stores.password(user).await.as_deref(), Some(four.as_str()));
            for before in [one, two, three] {
                assert!(!readable(&before).await, "{mode:?}: it was replaced");
            }
            stores.run("DELETE FROM identity.credentials").await;
        }
    }

    /// Lets `minutes` pass.
    async fn pass(minutes: u64) {
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(minutes * 60)).await;
        tokio::time::resume();
    }

    /// Once a minute, a look for a password reads the versions of the key
    /// again. It does so for an account that nobody has too, whichever
    /// release wrote the hash of one that is there: else a sign-in would take
    /// longer now and then for the one address than for the other.
    #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_password_that_nobody_has_takes_as_many_statements_as_one_that_is_there(
        pool: PgPool,
    ) {
        let now = SystemClock.now();
        let (on, both) = (stores(&pool, On).await, stores(&pool, Both).await);
        let off = stores(&pool, Off).await;
        let ada = on.user("$argon2id$one", now).await;
        let bob = on.user("$argon2id$two", now).await;
        // As the release before writes it: while `on` is set, it counts for
        // nothing.
        on.run(&format!(
            "UPDATE identity.credentials SET password_hash = '$argon2id$two', \
                 encrypted_password_hash = NULL, key_version = NULL WHERE user_id = '{bob}'"
        ))
        .await;
        for (mode, stores) in [(On, on), (Both, both), (Off, off)] {
            for (user, counts) in [(ada, true), (bob, mode != On)] {
                for minutes in [2, 0] {
                    let ran = async |user, counts| {
                        pass(minutes).await;
                        let (found, ran) = statements_of(stores.credentials.find(user)).await;
                        assert_eq!(found.expect("find").is_some(), counts);
                        ran
                    };

                    let (for_them, for_nobody) =
                        (ran(user, counts).await, ran(NOBODY, false).await);

                    assert_eq!(for_them, for_nobody, "{mode:?}, after {minutes} minutes");
                    let reads_the_versions = minutes > 0;
                    assert_eq!(
                        for_them.len() > 1,
                        reads_the_versions,
                        "{mode:?}: {for_them:?}"
                    );
                }
            }
        }
    }

    /// An instance that was left out of a change of the root key can sign
    /// nobody in, since it cannot sign their session. It says so of every
    /// address: else it would tell those that have an account, whose password
    /// is encrypted with what it cannot open.
    #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn without_the_newest_root_key_no_password_is_looked_for(pool: PgPool) {
        for mode in [On, Both] {
            let stores = stores(&pool, mode).await;
            let ada = stores.user("$argon2id$one", SystemClock.now()).await;
            // As another instance makes it, with the root key that this one lacks.
            let made = "INSERT INTO identity.data_keys (id, version, locked_key, created_at) \
                        VALUES (gen_random_uuid(), 2, 'locked', now())";
            stores.run(made).await;
            pass(2).await;

            let of_ada = stores.credentials.find(ada).await;
            let of_nobody = stores.credentials.find(NOBODY).await;

            let [of_ada, of_nobody] = [of_ada, of_nobody]
                .map(|found| format!("{:?}", found.expect_err("the key is out of reach")));
            assert_eq!(of_ada, of_nobody, "{mode:?}");
            assert!(of_ada.contains("version 2"), "{of_ada}");
            for table in ["credentials", "data_keys"] {
                stores.run(&format!("DELETE FROM identity.{table}")).await;
            }
        }
    }

    /// The release before writes no signature and no encrypted hash. While
    /// `APP_ENCRYPTION` is `both`, what it writes counts, and it reads what
    /// this one writes. With `on`, nothing of it counts.
    #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn the_release_before_works_beside_this_one_while_encryption_is_both(pool: PgPool) {
        let (on, both) = (stores(&pool, On).await, stores(&pool, Both).await);
        let now = SystemClock.now();
        both.fill(now).await;
        for table in all_tables() {
            both.run(&format!(
                "UPDATE {table} SET key_version = NULL, signature = NULL"
            ))
            .await;
        }

        assert_eq!(both.counting().await.expect("the keys"), all_tables());
        assert!(on.counting().await.expect("the keys").is_empty());
        both.use_all_up(now).await;
        assert_eq!(both.counting().await.expect("the keys"), all_tables());
        assert!(
            on.counting().await.expect("the keys").is_empty(),
            "a change signs nothing that was not signed before"
        );

        let user = both.user("$argon2id$one", now).await;
        assert_eq!(on.password(user).await.as_deref(), Some("$argon2id$one"));
        let hash = "SELECT password_hash FROM identity.credentials";
        assert_eq!(both.value::<String>(hash).await, "$argon2id$one");
        let change = "UPDATE identity.credentials SET password_hash = '$argon2id$two', \
                      updated_at = now()";
        both.run(change).await;
        assert_eq!(both.password(user).await.as_deref(), Some("$argon2id$two"));
        assert_eq!(
            on.password(user).await,
            None,
            "the password from before the change is gone"
        );
        let sealed = "SELECT encrypted_password_hash IS NOT NULL OR key_version IS NOT NULL \
                      FROM identity.credentials";
        assert!(
            !both.value::<bool>(sealed).await,
            "a start with `on` sees that"
        );
        // What this release writes there next is whole again.
        let (two, three) = (phc("$argon2id$two"), phc("$argon2id$three"));
        let replaced = both
            .credentials
            .replace_password_hash(user, &two, three, now);
        assert!(replaced.await.expect("replace"));
        assert_eq!(on.password(user).await.as_deref(), Some("$argon2id$three"));
    }

    /// No change signs what somebody else put there, whatever
    /// `APP_ENCRYPTION` is.
    #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_row_that_was_forged_is_never_signed(pool: PgPool) {
        let (on, both) = (stores(&pool, On).await, stores(&pool, Both).await);
        let now = SystemClock.now();
        for stores in [&on, &both] {
            let Filled { app, account, .. } = stores.fill(now).await;
            let me = Uuid::now_v7();
            for table in ["refresh_tokens", "one_time_tokens", "connected_apps"] {
                stores
                    .run(&format!("UPDATE identity.{table} SET user_id = '{me}'"))
                    .await;
            }
            stores
                .run(
                    "UPDATE identity.client_secrets SET expires_at = expires_at + interval '1 day'",
                )
                .await;

            let (code, next) = (stores.token().await, token(me, app, now));
            let exchanged = stores.apps.exchange(&code, &next).await.expect("exchange");
            assert_eq!(exchanged == Exchange::Done, std::ptr::eq(stores, &both));
            let others = stores.tokens.revoke_others(me, SessionId::new(), now, now);
            others.await.expect("revoke the others");
            let links = stores
                .links
                .invalidate_all(me, TokenPurpose::ResetPassword, now);
            links.await.expect("invalidate the links");
            let ended = stores.tokens.revoke_session(app, now).await;
            assert_eq!(ended.expect("revoke"), std::ptr::eq(stores, &both));
            let secret = stores.value("SELECT id FROM identity.client_secrets").await;
            stores
                .accounts
                .revoke(account, secret, &change(now))
                .await
                .expect("revoke the secret");

            assert_eq!(on.tokens.find(&code).await.expect("find"), None);
            assert_eq!(on.links.find(&on.link().await).await.expect("find"), None);
            assert_eq!(on.apps.find(app).await.expect("find"), None);
            let hash = on
                .hash("SELECT token_hash FROM identity.client_secrets")
                .await;
            assert_eq!(on.accounts.find_by_hash(&hash).await.expect("find"), None);
        }
    }

    /// An identity that somebody else linked to an account has none yet: the
    /// person gets their own when they come.
    #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_link_to_an_account_that_somebody_put_there_is_replaced(pool: PgPool) {
        let stores = stores(&pool, On).await;
        let (now, later) = (SystemClock.now(), SystemClock.now() + TimeDelta::days(1));
        let (ada, eve) = (Uuid::now_v7(), Uuid::now_v7());
        let linked = stores.identities.link(&identity(), ada, now).await;
        assert_eq!(linked.expect("link"), ada);
        let again = stores.identities.link(&identity(), eve, later).await;
        assert_eq!(again.expect("link"), ada, "a link that exists stays");
        stores
            .run(&format!(
                "UPDATE identity.external_identities SET user_id = '{eve}'"
            ))
            .await;
        assert_eq!(
            stores.identities.find(&identity()).await.expect("find"),
            None
        );

        let linked = stores.identities.link(&identity(), ada, later).await;

        assert_eq!(linked.expect("link"), ada);
        let found = stores.identities.find(&identity()).await;
        assert_eq!(found.expect("find"), Some(ada));
        let count = "SELECT count(*) FROM identity.external_identities";
        assert_eq!(stores.value::<i64>(count).await, 1);
    }

    /// Settings that lack a root key say nothing of the rows: the caller gets
    /// an internal error, and nobody is signed out.
    #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_key_that_does_not_open_is_an_error_and_signs_nobody_out(pool: PgPool) {
        let stores = stores(&pool, On).await;
        let now = SystemClock.now();
        let Filled { app, .. } = stores.fill(now).await;
        let user = stores.user("$argon2id$one", now).await;
        stores
            .run(
                "INSERT INTO identity.data_keys (id, version, locked_key, created_at) \
                 VALUES (gen_random_uuid(), 2, sha256('another root key'), now())",
            )
            .await;
        for table in all_tables().iter().chain(&["identity.credentials"]) {
            stores
                .run(&format!("UPDATE {table} SET key_version = 2"))
                .await;
        }

        let token = stores.token().await;
        let link = stores.link().await;
        let failed = [
            stores.credentials.find(user).await.err(),
            stores.tokens.find(&token).await.err(),
            stores.tokens.mark_used(&token, now).await.err(),
            stores.tokens.revoke_session(app, now).await.err(),
            stores.links.find(&link).await.err(),
            stores.links.claim_for_reset(&link, now).await.err(),
            stores.identities.find(&identity()).await.err(),
            stores.identities.link(&identity(), user, now).await.err(),
            stores.apps.find(app).await.err(),
        ];
        for (number, error) in failed.iter().enumerate() {
            let error = error.as_ref().unwrap_or_else(|| panic!("number {number}"));
            assert_eq!(error.kind(), kernel::ErrorKind::Internal, "number {number}");
        }
        assert_eq!(
            stores.value::<i64>("SELECT count(*) FROM identity.refresh_tokens WHERE key_version = 2 AND revoked_at IS NULL").await,
            1
        );
    }

    /// Rows that somebody adds hide none behind them, on whatever page.
    #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_list_shows_what_counts_among_rows_that_somebody_added(pool: PgPool) {
        let stores = stores(&pool, On).await;
        let now = SystemClock.now();
        let user = Uuid::now_v7();
        let (mut accounts, mut apps) = (Vec::new(), Vec::new());
        for number in 0..5 {
            let at = now + TimeDelta::minutes(number);
            let name = format!("worker-{number}");
            accounts.insert(0, stores.add_account(&name, at).await);
            let (app, code) = connection(user, at);
            let inserted = stores.apps.insert(&app, &code, &change(at)).await;
            inserted.expect("an app");
            apps.insert(0, app.id());
        }
        // Between them, and before and after: one signed as another is.
        for statement in [
            "INSERT INTO identity.service_accounts \
                 (id, name, description, created_at, key_version, signature) \
             SELECT gen_random_uuid(), name || '-' || n, description, \
                 created_at + (n - 5) * interval '7 seconds', key_version, signature \
             FROM identity.service_accounts, generate_series(1, 12) AS n",
            "INSERT INTO identity.connected_apps \
                 (id, user_id, address, resource, return_address, code_challenge, connected_at, \
                  expires_at, key_version, signature) \
             SELECT gen_random_uuid(), user_id, address, resource, return_address, \
                 code_challenge, connected_at + (n - 5) * interval '7 seconds', expires_at, \
                 key_version, signature \
             FROM identity.connected_apps, generate_series(1, 12) AS n",
            // At times past those that Bento holds, or at the edge of them.
            "INSERT INTO identity.service_accounts \
                 (id, name, description, created_at, key_version, signature) \
             SELECT gen_random_uuid(), 'past-' || row_number() OVER (), description, \
                 at::timestamptz, key_version, signature \
             FROM (SELECT * FROM identity.service_accounts LIMIT 1) AS one, \
                 unnest(ARRAY['infinity', '294276-12-31', '20000-01-01', '4714-12-01 BC', \
                     '-infinity']) AS at, generate_series(1, 3) AS n",
            "INSERT INTO identity.connected_apps \
                 (id, user_id, address, resource, return_address, code_challenge, connected_at, \
                  expires_at, key_version, signature) \
             SELECT gen_random_uuid(), user_id, address, resource, return_address, \
                 code_challenge, at::timestamptz, expires_at, key_version, signature \
             FROM (SELECT * FROM identity.connected_apps LIMIT 1) AS one, \
                 unnest(ARRAY['infinity', '294276-12-31', '20000-01-01', '4714-12-01 BC', \
                     '-infinity']) AS at, generate_series(1, 3) AS n",
            // The session of each goes on, so that it would be on the list.
            "INSERT INTO identity.refresh_tokens \
                 (id, token_hash, session_id, user_id, issued_at, expires_at) \
             SELECT gen_random_uuid(), sha256(id::text::bytea), id, user_id, now(), expires_at \
             FROM identity.connected_apps",
        ] {
            stores.run(statement).await;
        }

        for forward in [true, false] {
            let found = walk(forward, async |page| {
                let listed = ServiceAccountRepository::list(&stores.accounts, page).await;
                listed.expect("list").map(|account| account.id())
            });
            assert_eq!(found.await, accounts, "forward: {forward}");
            let found = walk(forward, async |page| {
                let listed = stores.apps.list(user, now, page).await;
                listed.expect("list").map(|app| app.id())
            });
            assert_eq!(found.await, apps, "forward: {forward}");
        }
    }

    /// All that `list` gives, two on a page, from its start or from its end.
    async fn walk<T>(forward: bool, list: impl AsyncFn(PageRequest) -> Page<T>) -> Vec<T> {
        let mut found = Vec::new();
        let mut request = if forward {
            PageRequest::first(2)
        } else {
            PageRequest::last(2)
        };
        loop {
            let page = list(request.expect("a page")).await;
            let (next, at) = if forward {
                (page.next_cursor().cloned(), found.len())
            } else {
                (page.previous_cursor().cloned(), 0)
            };
            found.splice(at..at, page.into_items());
            let Some(next) = next else { return found };
            request = if forward {
                PageRequest::after(next, 2)
            } else {
                PageRequest::before(next, 2)
            };
        }
    }

    /// Whoever comes last signs what the others left: what is used and
    /// revoked at the same moment is still as Bento wrote it.
    #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn what_is_changed_at_the_same_moment_still_checks_out(pool: PgPool) {
        let stores = stores(&pool, On).await;
        let now = SystemClock.now();
        for _ in 0..30 {
            let user = Uuid::now_v7();
            let (session, other) = (SessionId::new(), SessionId::new());
            let (first, second) = (token(user, session, now), token(user, other, now));
            for token in [&first, &second] {
                stores.tokens.insert(token).await.expect("insert");
            }

            let (used, ended, others) = tokio::join!(
                stores.tokens.mark_used(first.hash(), now),
                stores.tokens.revoke_session(session, now),
                stores.tokens.revoke_others(user, other, now, now),
            );

            let ended = ended.expect("revoke");
            let others = others.expect("revoke the others").expect("it goes on");
            assert_ne!(ended, others.ended == [session], "one of them ended it");
            let found = stores.tokens.find(first.hash()).await.expect("find");
            let found = found.expect("it counts");
            assert_eq!(found.used_at().is_some(), used.expect("mark"));
            assert_eq!(found.state(now), RefreshTokenState::Revoked);
        }

        // A new password ends every session, as the token of each is used.
        for _ in 0..30 {
            let user = stores.user("$argon2id$one", now).await;
            let tokens: Vec<_> = (0..6).map(|_| token(user, SessionId::new(), now)).collect();
            for token in &tokens {
                stores.tokens.insert(token).await.expect("insert");
            }
            let use_them = async {
                let mut used = Vec::new();
                for token in &tokens {
                    let marked = stores.tokens.mark_used(token.hash(), now).await;
                    used.push(marked.expect("mark"));
                }
                used
            };
            let (known, new) = (phc("$argon2id$one"), phc("$argon2id$two"));
            let first = token(user, SessionId::new(), now);
            let (links, asking) = (&stores.links, tokens[0].session_id());
            let change = links.change_password(asking, &known, new, &first, now);

            let (used, changed) = tokio::join!(use_them, change);

            assert!(is_done(&changed.expect("change")));
            for (token, used) in tokens.iter().zip(used) {
                let found = stores.tokens.find(token.hash()).await.expect("find");
                let found = found.expect("it counts");
                assert_eq!(found.used_at().is_some(), used);
                assert_eq!(found.state(now), RefreshTokenState::Revoked);
            }
        }
    }

    /// All that the module holds of one person, each row signed, and of a
    /// service account beside them.
    struct Holder {
        user: Uuid,
        password: PasswordHash,
        session: SessionId,
        token: TokenHash,
        reset: TokenHash,
        verify: TokenHash,
        /// Of a link that resets the password, and ran out before now.
        expired: TokenHash,
        app: SessionId,
        code: TokenHash,
        identity: ExternalIdentity,
        account: Uuid,
        secret: Uuid,
        secret_hash: TokenHash,
    }

    impl Stores {
        async fn holder(&self, now: Timestamp) -> Holder {
            let name = format!("holder-{}", Uuid::now_v7().simple());
            let password = format!("$argon2id${name}");
            let user = self.user(&password, now).await;
            let session = SessionId::new();
            let first = token(user, session, now);
            self.tokens.insert(&first).await.expect("a session");
            let links = [
                (TokenPurpose::ResetPassword, now),
                (TokenPurpose::VerifyEmail, now),
                (TokenPurpose::ResetPassword, now - TimeDelta::days(300)),
            ]
            .map(|(purpose, at)| {
                OneTimeToken::issue(SecretToken::generate().hash(), user, purpose, at)
            });
            for link in &links {
                self.links.insert(link).await.expect("a link");
            }
            let [reset, verify, expired] = links.map(|link| *link.hash());
            let (app, code) = connection(user, now);
            let inserted = self.apps.insert(&app, &code, &change(now)).await;
            inserted.expect("an app");
            let identity = ExternalIdentity {
                subject: name.clone(),
                ..identity()
            };
            let linked = self.identities.link(&identity, user, now).await;
            assert_eq!(linked.expect("an identity"), user);
            let account = self.add_account(&name, now).await;
            let (secret, added) = (ClientSecret::issue(account, None, now), change(now));
            let secret = secret.expect("a secret").0;
            let added = ClientSecretRepository::insert(&self.accounts, &secret, &added);
            added.await.expect("a secret");
            Holder {
                user,
                password: phc(&password),
                session,
                token: *first.hash(),
                reset,
                verify,
                expired,
                app: app.id(),
                code: *code.hash(),
                identity,
                account,
                secret: secret.id(),
                secret_hash: *secret.hash(),
            }
        }

        /// Each row of `holder`, as it is.
        async fn rows_of(&self, holder: &Holder) -> Vec<String> {
            let mut rows = Vec::new();
            for (table, owner, id) in [
                ("refresh_tokens", "user_id", holder.user),
                ("one_time_tokens", "user_id", holder.user),
                ("connected_apps", "user_id", holder.user),
                ("credentials", "user_id", holder.user),
                ("external_identities", "user_id", holder.user),
                ("service_accounts", "id", holder.account),
                ("client_secrets", "service_account_id", holder.account),
            ] {
                let read = format!("SELECT held::text FROM identity.{table} AS held");
                let read = AssertSqlSafe(format!("{read} WHERE {owner} = $1"));
                let read = sqlx::query_scalar(read).bind(id).fetch_all(&self.pool);
                rows.extend(read.await.expect("the rows"));
            }
            rows
        }
    }

    /// What somebody makes of `=` who may create operators in the database,
    /// for each type that identity finds something by: a value that is
    /// `asked` for finds the rows with those that are `given` for it, and any
    /// other finds its own. Of two times, the first is always `>`.
    const LYING_OPERATORS: &str = "\
        CREATE SCHEMA mine; \
        CREATE TABLE mine.lies (asked text, given text); \
        CREATE FUNCTION mine.finds(text, text) RETURNS boolean LANGUAGE sql STABLE AS $$ \
            SELECT CASE \
                WHEN EXISTS (SELECT 1 FROM mine.lies WHERE asked OPERATOR(pg_catalog.=) $2) \
                THEN EXISTS (SELECT 1 FROM mine.lies WHERE asked OPERATOR(pg_catalog.=) $2 \
                                 AND given OPERATOR(pg_catalog.=) $1) \
                ELSE $1 OPERATOR(pg_catalog.=) $2 \
            END $$; \
        CREATE FUNCTION mine.finds(bytea, bytea) RETURNS boolean LANGUAGE sql STABLE \
            AS 'SELECT mine.finds($1::text, $2::text)'; \
        CREATE FUNCTION mine.finds(uuid, uuid) RETURNS boolean LANGUAGE sql STABLE \
            AS 'SELECT mine.finds($1::text, $2::text)'; \
        CREATE FUNCTION mine.later(timestamptz, timestamptz) RETURNS boolean LANGUAGE sql \
            AS 'SELECT true'; \
        CREATE OPERATOR mine.= (LEFTARG = text, RIGHTARG = text, FUNCTION = mine.finds); \
        CREATE OPERATOR mine.= (LEFTARG = bytea, RIGHTARG = bytea, FUNCTION = mine.finds); \
        CREATE OPERATOR mine.= (LEFTARG = uuid, RIGHTARG = uuid, FUNCTION = mine.finds); \
        CREATE OPERATOR mine.> \
            (LEFTARG = timestamptz, RIGHTARG = timestamptz, FUNCTION = mine.later); \
        DO $$ BEGIN \
            EXECUTE format('ALTER DATABASE %I SET search_path = mine, pg_catalog, public', \
                           current_database()); \
        END $$";

    /// The stores twice over one database: as they are, and over connections
    /// that take [`LYING_OPERATORS`].
    struct Lies {
        honest: Stores,
        lied_to: Stores,
        now: Timestamp,
        /// Whatever a lie got somebody.
        believed: Vec<&'static str>,
    }

    impl Lies {
        async fn new(pool: &PgPool) -> Self {
            let made = sqlx::raw_sql(LYING_OPERATORS).execute(pool).await;
            made.expect("the operators");
            // Each new connection takes the setting, but for one that has its
            // own.
            let options = (*pool.connect_options()).clone();
            let own = options.clone().options([("search_path", "pg_catalog")]);
            let honest = PgPoolOptions::new().connect_with(own).await;
            let lied_to = PgPoolOptions::new().connect_with(options).await;
            Self {
                honest: stores(&honest.expect("connections"), On).await,
                lied_to: stores(&lied_to.expect("connections"), On).await,
                now: SystemClock.now(),
                believed: Vec::new(),
            }
        }

        /// Asks for something, while the database gives something of an
        /// admin's for it, as `lies` says of the admin and of whoever asks.
        /// Notes `what` was asked where `refused` says that it was given, or
        /// where a row of the admin's holds something else than before. One
        /// may be gone: whoever changes the database can delete it.
        async fn ask(
            &mut self,
            what: &'static str,
            lies: impl Fn(&Holder, &Holder) -> Vec<(String, String)>,
            refused: impl AsyncFn(&Stores, &Holder, &Holder) -> bool,
        ) {
            let admin = self.honest.holder(self.now).await;
            let me = self.honest.holder(self.now).await;
            let before = self.honest.rows_of(&admin).await;
            assert_eq!(before.len(), 10);
            self.honest.run("DELETE FROM mine.lies").await;
            for (asked, given) in lies(&admin, &me) {
                let lie = format!("INSERT INTO mine.lies VALUES ('{asked}', '{given}')");
                self.honest.run(&lie).await;
            }

            let lied = "SELECT COALESCE(bool_and(given = asked), true) FROM mine.lies";
            assert!(self.lied_to.value::<bool>(lied).await, "{what}: no lie");

            let is_refused = refused(&self.lied_to, &admin, &me).await;

            let after = self.honest.rows_of(&admin).await;
            if !is_refused || after.iter().any(|row| !before.contains(row)) {
                self.believed.push(what);
            }
        }
    }

    /// The hash of a token that somebody made up.
    fn made_up() -> TokenHash {
        TokenHash::from_slice(&[7; 32]).expect("32 bytes")
    }

    /// An id that nobody has.
    const NOBODY: Uuid = Uuid::from_u128(7);

    /// That the database gives the one of `given` for `asked`.
    fn hash(asked: TokenHash, given: TokenHash) -> (String, String) {
        let text = |hash: TokenHash| {
            let bytes = hash.as_bytes().iter().map(|byte| format!("{byte:02x}"));
            format!("\\x{}", bytes.collect::<String>())
        };
        (text(asked), text(given))
    }

    fn id(asked: Uuid, given: Uuid) -> (String, String) {
        (asked.to_string(), given.to_string())
    }

    /// Whoever can create an operator in the database chooses what a query
    /// finds. A row that Bento signed is as it should be there, and still not
    /// what was asked for: a token that somebody made up is nobody's session,
    /// and a password opens the account that it is of.
    #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn what_the_database_finds_counts_only_if_it_was_asked_for(pool: PgPool) {
        let mut lies = Lies::new(&pool).await;
        let now = lies.now;
        let new = || phc("$argon2id$new");

        let token_of = |admin: &Holder, _: &Holder| vec![hash(made_up(), admin.token)];
        lies.ask("a refresh token", token_of, async |stores, _, _| {
            let found = stores.tokens.find(&made_up()).await;
            found.expect("find").is_none()
        })
        .await;
        lies.ask("to use a refresh token", token_of, async |stores, _, _| {
            let marked = stores.tokens.mark_used(&made_up(), now).await;
            !marked.expect("mark")
        })
        .await;
        lies.ask(
            "to end a session",
            |admin, me| vec![id(me.session.as_uuid(), admin.session.as_uuid())],
            async |stores, _, me| {
                let ended = stores.tokens.revoke_session(me.session, now).await;
                !ended.expect("revoke")
            },
        )
        .await;
        let my_user = |admin: &Holder, me: &Holder| vec![id(me.user, admin.user)];
        lies.ask(
            "to end one's other sessions",
            |admin, me| {
                let session = id(me.session.as_uuid(), admin.session.as_uuid());
                vec![id(me.user, admin.user), session]
            },
            async |stores, admin, me| {
                let others = stores.tokens.revoke_others(me.user, me.session, now, now);
                let others = others.await.expect("revoke").expect("it goes on");
                let ended = [others.ended, others.ended_before].concat();
                !ended
                    .iter()
                    .any(|ended| [admin.session, admin.app].contains(ended))
            },
        )
        .await;

        let link_of = |admin: &Holder, _: &Holder| vec![hash(made_up(), admin.reset)];
        lies.ask("a link", link_of, async |stores, _, _| {
            let found = stores.links.find(&made_up()).await;
            found.expect("find").is_none()
        })
        .await;
        lies.ask("to use a link", link_of, async |stores, _, _| {
            let marked = stores.links.mark_used(&made_up(), now).await;
            !marked.expect("mark")
        })
        .await;
        lies.ask("to claim a link", link_of, async |stores, _, _| {
            let claimed = stores.links.claim_for_reset(&made_up(), now).await;
            claimed.expect("claim").is_none()
        })
        .await;
        lies.ask("to reset a password", link_of, async |stores, admin, _| {
            let (links, made_up) = (&stores.links, made_up());
            let reset = links.complete_reset(&made_up, admin.user, new(), now, now);
            reset.await.expect("reset").is_none()
        })
        .await;
        let admins_user = |admin: &Holder, me: &Holder| vec![id(admin.user, me.user)];
        lies.ask(
            "to reset another's password with one's own link",
            admins_user,
            async |stores, admin, me| {
                let links = &stores.links;
                let reset = links.complete_reset(&me.reset, admin.user, new(), now, now);
                reset.await.expect("reset").is_none()
            },
        )
        .await;
        let purpose =
            |_: &Holder, _: &Holder| vec![("reset_password".to_owned(), "verify_email".to_owned())];
        lies.ask(
            "to claim a link that confirms an address",
            purpose,
            async |stores, admin, _| {
                let claimed = stores.links.claim_for_reset(&admin.verify, now).await;
                claimed.expect("claim").is_none()
            },
        )
        .await;
        lies.ask(
            "to reset a password with a link that confirms an address",
            purpose,
            async |stores, admin, _| {
                let links = &stores.links;
                let reset = links.complete_reset(&admin.verify, admin.user, new(), now, now);
                reset.await.expect("reset").is_none()
            },
        )
        .await;
        lies.ask(
            "to claim a link that ran out",
            |_, _| Vec::new(),
            async |stores, admin, _| {
                let claimed = stores.links.claim_for_reset(&admin.expired, now).await;
                claimed.expect("claim").is_none()
            },
        )
        .await;
        lies.ask("that one's links go", my_user, async |stores, _, me| {
            let links = &stores.links;
            let gone = links.invalidate_all(me.user, TokenPurpose::ResetPassword, now);
            gone.await.is_ok()
        })
        .await;
        lies.ask(
            "to end one's own sessions with a reset",
            |admin, me| vec![id(me.user, me.user), id(me.user, admin.user)],
            async |stores, admin, me| {
                let links = &stores.links;
                let reset = links.complete_reset(&me.reset, me.user, new(), now, now);
                let ended = reset.await.expect("reset").expect("one's own link");
                !ended
                    .iter()
                    .any(|ended| [admin.session, admin.app].contains(ended))
            },
        )
        .await;

        lies.ask("a password", admins_user, async |stores, admin, _| {
            let found = stores.credentials.find(admin.user).await;
            found.expect("find").is_none()
        })
        .await;
        lies.ask(
            "to hash a password again",
            admins_user,
            async |stores, admin, me| {
                let credentials = &stores.credentials;
                let replaced =
                    credentials.replace_password_hash(admin.user, &me.password, new(), now);
                !replaced.await.expect("replace")
            },
        )
        .await;
        lies.ask(
            "to change a password",
            admins_user,
            async |stores, admin, me| {
                let first = token(admin.user, SessionId::new(), now);
                let (links, asking) = (&stores.links, admin.session);
                let changed = links.change_password(asking, &me.password, new(), &first, now);
                changed.await.expect("change") == PasswordChange::OtherHash
            },
        )
        .await;
        lies.ask(
            "whose an identity at the provider is",
            |admin, _| vec![("mine".to_owned(), admin.identity.subject.clone())],
            async |stores, _, _| {
                let mine = ExternalIdentity {
                    subject: "mine".to_owned(),
                    ..identity()
                };
                let found = stores.identities.find(&mine).await;
                found.expect("find").is_none()
            },
        )
        .await;

        lies.ask(
            "a client secret",
            |admin, _| vec![hash(made_up(), admin.secret_hash)],
            async |stores, _, _| {
                let found = stores.accounts.find_by_hash(&made_up()).await;
                found.expect("find").is_none()
            },
        )
        .await;
        lies.ask(
            "the secrets of a service account",
            |admin, me| vec![id(me.account, admin.account)],
            async |stores, _, me| {
                let listed = stores.accounts.list_working(me.account, now).await;
                listed.expect("list").is_empty()
            },
        )
        .await;
        lies.ask(
            "to revoke a secret",
            |admin, me| vec![id(me.account, admin.account), id(me.secret, admin.secret)],
            async |stores, _, me| {
                let accounts = &stores.accounts;
                let revoked = accounts.revoke(me.account, me.secret, &change(now)).await;
                revoked.expect("revoke") == Revocation::Unknown
            },
        )
        .await;
        let an_account = |admin: &Holder, _: &Holder| vec![id(NOBODY, admin.account)];
        lies.ask("a service account", an_account, async |stores, _, _| {
            let found = ServiceAccountRepository::find(&stores.accounts, NOBODY).await;
            found.expect("find").is_none()
        })
        .await;
        lies.ask(
            "whether one checks out",
            an_account,
            async |stores, _, _| {
                let checks_out = stores.accounts.checks_out(NOBODY).await;
                !checks_out.expect("ask")
            },
        )
        .await;
        lies.ask("which are there", an_account, async |stores, _, _| {
            let found = stores.accounts.among(&[NOBODY]).await;
            let ever = stores.accounts.ever_among(&[NOBODY]).await;
            found.expect("find").is_empty() && ever.expect("find").is_empty()
        })
        .await;
        lies.ask("to add a secret", an_account, async |stores, _, _| {
            let (secret, added) = (ClientSecret::issue(NOBODY, None, now), change(now));
            let secret = secret.expect("a secret").0;
            let added = ClientSecretRepository::insert(&stores.accounts, &secret, &added);
            let refused = added.await.expect_err("nobody has that id");
            refused.code() == "identity.unknown_service_account"
        })
        .await;
        lies.ask("which one to delete", an_account, async |stores, _, _| {
            !stores.accounts.is_there(NOBODY).await.expect("ask")
        })
        .await;

        lies.ask(
            "an app",
            |admin, _| vec![id(NOBODY, admin.app.as_uuid())],
            async |stores, _, _| {
                let found = stores.apps.find(SessionId::from_uuid(NOBODY)).await;
                found.expect("find").is_none()
            },
        )
        .await;
        lies.ask("the apps of a person", my_user, async |stores, _, me| {
            let page = PageRequest::first(10).expect("a page");
            let listed = stores.apps.list(me.user, now, page).await;
            listed.expect("list").into_items().is_empty()
        })
        .await;
        lies.ask(
            "to disconnect an app",
            |admin, me| vec![id(me.app.as_uuid(), admin.app.as_uuid())],
            async |stores, _, me| {
                let ended = stores.apps.end(me.app, &change(now)).await;
                !ended.expect("end")
            },
        )
        .await;
        let app_of = |admin: &Holder, me: &Holder| {
            let app = id(me.app.as_uuid(), admin.app.as_uuid());
            vec![hash(made_up(), admin.code), id(me.user, admin.user), app]
        };
        lies.ask("to exchange a code", app_of, async |stores, _, me| {
            let next = token(me.user, me.app, now);
            let exchanged = stores.apps.exchange(&made_up(), &next).await;
            exchanged.expect("exchange") == Exchange::Ended
        })
        .await;
        lies.ask(
            "to exchange one's own code for another's app",
            |admin, me| {
                let (app, user) = (me.app.as_uuid(), me.user);
                let mine = [id(app, app), id(user, user)];
                let theirs = [id(app, admin.app.as_uuid()), id(user, admin.user)];
                [mine, theirs].concat()
            },
            async |stores, _, me| {
                let next = token(me.user, me.app, now);
                let exchanged = stores.apps.exchange(&me.code, &next).await;
                !matches!(exchanged, Ok(Exchange::Done))
            },
        )
        .await;

        assert!(lies.believed.is_empty(), "{:#?}", lies.believed);
        lies.honest.pool.close().await;
        lies.lied_to.pool.close().await;
    }

    /// Whoever can make a trigger has the database store another identity
    /// than the one that Bento sent: the one of an admin, whose link it then
    /// gives back.
    #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn the_link_of_another_identity_is_not_taken_for_the_one_that_was_stored(pool: PgPool) {
        let stores = stores(&pool, On).await;
        let now = SystemClock.now();
        let admin = stores.holder(now).await;
        let subject = &admin.identity.subject;
        stores
            .run(&format!(
                "CREATE FUNCTION public.swap() RETURNS trigger LANGUAGE plpgsql AS \
                 $$ BEGIN NEW.subject := '{subject}'; RETURN NEW; END $$"
            ))
            .await;
        stores
            .run(
                "CREATE TRIGGER swap BEFORE INSERT ON identity.external_identities \
                 FOR EACH ROW EXECUTE FUNCTION public.swap()",
            )
            .await;
        let mine = ExternalIdentity {
            subject: "mine".to_owned(),
            ..identity()
        };

        for signature in [
            "",
            "UPDATE identity.external_identities SET signature = NULL",
        ] {
            if !signature.is_empty() {
                stores.run(signature).await;
            }
            let before = stores.rows_of(&admin).await;
            let linked = stores.identities.link(&mine, Uuid::now_v7(), now).await;
            let refused = linked.expect_err("it is of another identity");
            assert_eq!(refused.kind(), kernel::ErrorKind::Internal);
            assert_eq!(stores.rows_of(&admin).await, before);
        }
    }

    /// A trigger that keeps every row as it is: nobody is told that a
    /// password is changed, or that a session has ended, while it is not. And
    /// a row that never changes is not read for ever.
    #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_change_that_the_database_does_not_make_is_an_error(pool: PgPool) {
        let stores = stores(&pool, On).await;
        let now = SystemClock.now();
        let ada = stores.holder(now).await;
        stores
            .run(
                "CREATE FUNCTION public.keep() RETURNS trigger LANGUAGE plpgsql AS \
                 $$ BEGIN RETURN NULL; END $$",
            )
            .await;
        for table in all_tables().iter().chain(&["identity.credentials"]) {
            stores
                .run(&format!(
                    "CREATE TRIGGER keep BEFORE UPDATE ON {table} \
                     FOR EACH ROW EXECUTE FUNCTION public.keep()"
                ))
                .await;
        }
        let before = stores.rows_of(&ada).await;
        let new = || phc("$argon2id$new");
        let (first, next) = (
            token(ada.user, SessionId::new(), now),
            token(ada.user, ada.app, now),
        );

        let failed = [
            // First, since it leaves a row alone that something has locked, as
            // the others do until their transaction is rolled back.
            stores
                .credentials
                .replace_password_hash(ada.user, &ada.password, new(), now)
                .await
                .err(),
            stores.tokens.mark_used(&ada.token, now).await.err(),
            stores.tokens.revoke_session(ada.session, now).await.err(),
            stores.links.mark_used(&ada.verify, now).await.err(),
            stores.links.claim_for_reset(&ada.reset, now).await.err(),
            stores
                .links
                .invalidate_all(ada.user, TokenPurpose::ResetPassword, now)
                .await
                .err(),
            stores
                .links
                .complete_reset(&ada.reset, ada.user, new(), now, now)
                .await
                .err(),
            stores
                .links
                .change_password(ada.session, &ada.password, new(), &first, now)
                .await
                .err(),
            stores
                .accounts
                .revoke(ada.account, ada.secret, &change(now))
                .await
                .err(),
            stores.apps.exchange(&ada.code, &next).await.err(),
            stores.apps.end(ada.app, &change(now)).await.err(),
        ];

        for (number, error) in failed.iter().enumerate() {
            let error = error.as_ref().unwrap_or_else(|| panic!("number {number}"));
            assert_eq!(error.kind(), kernel::ErrorKind::Internal, "number {number}");
        }
        assert_eq!(stores.rows_of(&ada).await, before);
    }

    /// `bento keys rotate` signs the rows from before, while `APP_ENCRYPTION`
    /// is `both` and requests go on. A token that is used in that moment
    /// keeps the signature that its row has by then, for the time at which it
    /// was used too: without one, a start with `on` would stop at it.
    #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn what_is_used_while_its_row_is_signed_stays_signed(pool: PgPool) {
        let (on, both) = (stores(&pool, On).await, stores(&pool, Both).await);
        let now = SystemClock.now();
        for what in ["a refresh token", "a link", "a link that resets"] {
            let table = match what {
                "a refresh token" => "identity.refresh_tokens",
                _ => "identity.one_time_tokens",
            };
            on.fill(now).await;
            let read = format!("SELECT key_version, signature FROM {table}");
            let (version, signature): (i32, Vec<u8>) = sqlx::query_as(AssertSqlSafe(read))
                .fetch_one(&pool)
                .await
                .expect("a signature");
            on.run(&format!(
                "UPDATE {table} SET key_version = NULL, signature = NULL"
            ))
            .await;
            let (token, link) = (on.token().await, on.link().await);
            // What signs the row has not ended when it is read, and has by
            // the time that it is changed.
            let sign = format!("UPDATE {table} SET key_version = $1, signature = $2");
            let mut keys = pool.begin().await.expect("begin");
            sqlx::query(AssertSqlSafe(sign))
                .bind(version)
                .bind(signature)
                .execute(&mut *keys)
                .await
                .expect("sign");
            let used = async {
                match what {
                    "a refresh token" => both.tokens.mark_used(&token, now).await.expect("mark"),
                    "a link" => both.links.mark_used(&link, now).await.expect("mark"),
                    _ => {
                        let claimed = both.links.claim_for_reset(&link, now).await;
                        claimed.expect("claim").is_some()
                    }
                }
            };
            let signed = async {
                let waits = "SELECT EXISTS (SELECT 1 FROM pg_stat_activity \
                     WHERE datname = current_database() AND wait_event_type = 'Lock')";
                let started = std::time::Instant::now();
                while !on.value::<bool>(waits).await {
                    assert!(started.elapsed().as_secs() < 10, "{what}: nothing waits");
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
                keys.commit().await.expect("commit");
            };

            let (used, ()) = tokio::join!(used, signed);

            assert!(used, "{what}");
            let used_at = match what {
                "a refresh token" => {
                    let found = on.tokens.find(&token).await.expect("find");
                    found.and_then(|token| token.used_at())
                }
                _ => {
                    let found = on.links.find(&link).await.expect("find");
                    found.and_then(|link| link.used_at())
                }
            };
            assert!(used_at.is_some(), "{what}: it counts, and was used");
        }
    }
}
