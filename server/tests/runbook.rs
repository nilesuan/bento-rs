//! What `docs/product/runbook.md` gives an operator to run does what it says.
//! Ignored by default, like the contracts' Postgres runs.

// These are tests: a panic in one, or in a helper of one, fails that
// test, as it should (ADR 0063).
#![allow(clippy::panic)]

// The tests are in a module named after the integration whose service
// they need, which CI selects them by (xtask/src/integrations.rs).
mod postgres {
    use std::{collections::BTreeSet, time::Duration};

    use identity_domain::RevokedTokens as _;
    use identity_infrastructure::PgRevokedTokens;
    use kernel::{TimeDelta, Timestamp};
    use platform::database::MIGRATION_LOCK;
    use sqlx::{AssertSqlSafe, Column as _, PgConnection, PgPool, Row as _};
    use uuid::Uuid;

    /// The pid of `connection`'s session.
    async fn pid(connection: &mut PgConnection) -> i32 {
        sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(connection)
            .await
            .expect("Postgres names the session")
    }

    fn runbook() -> String {
        std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../docs/product/runbook.md"
        ))
        .expect("the runbook can be read")
    }

    /// The statements that the runbook has `psql` read, of which one says
    /// `part`.
    fn statements_with(part: &str) -> String {
        runbook()
            .split("<<'SQL'")
            // What the shell does with the answer is on the same line.
            .filter_map(|rest| rest.split_once('\n'))
            .map(|(_, rest)| {
                let lines = rest.lines().take_while(|line| line.trim() != "SQL");
                lines.collect::<Vec<_>>().join("\n")
            })
            .find(|statements| statements.contains(part))
            .unwrap_or_else(|| panic!("the runbook gives no statement with {part}"))
    }

    async fn migrated(pool: &PgPool) {
        let migrators: Vec<_> = server::program()
            .migrations()
            .into_iter()
            .map(|(_, migrator)| migrator)
            .collect();
        platform::database::migrate(pool, &migrators)
            .await
            .expect("the tables of every module");
    }

    /// What the runbook's search for a database that gives other rows than
    /// were asked for prints of this one, a line for each row.
    async fn what_can_stand_in_the_way(pool: &PgPool) -> Vec<String> {
        let search = statements_with("pg_operator");
        let mut operator = pool.acquire().await.expect("a session");
        // As `PGOPTIONS` has it there: whatever somebody made finds nothing.
        sqlx::query("SET search_path = pg_catalog")
            .execute(&mut *operator)
            .await
            .expect("a session's own setting");
        let mut lines = Vec::new();
        for statement in search.split(';').filter(|sql| !sql.trim().is_empty()) {
            let rows = format!("SELECT row_to_json(rows)::text FROM ({statement}) AS rows");
            let found: Vec<String> = sqlx::query_scalar(AssertSqlSafe(rows))
                .fetch_all(&mut *operator)
                .await
                .unwrap_or_else(|error| panic!("{statement}: {error}"));
            lines.extend(found);
        }
        lines
    }

    #[sqlx::test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn the_search_for_a_database_that_lies_shows_what_somebody_put_there(pool: PgPool) {
        migrated(&pool).await;

        // On a new database it shows what the runbook says is Bento's, by the
        // end of its name, and nothing else. A setting may be one of this
        // server's, for a role.
        let shipped = [
            "changes_refuse_edits",
            "_drop_the_hash_before",
            "_drop_the_value_before",
            "refuse_change_edits()",
            "drop_the_hash_before()",
            "drop_the_value_before()",
            "drop_the_dead_value_before()",
        ];
        let lines = what_can_stand_in_the_way(&pool).await;
        for name in shipped {
            assert!(lines.iter().any(|line| line.contains(name)), "{lines:?}");
            assert!(runbook().contains(&format!("`{name}`")), "{name}");
        }
        let others: Vec<&String> = lines
            .iter()
            .filter(|line| !line.contains("setconfig"))
            .filter(|line| !shipped.iter().any(|name| line.contains(name)))
            .collect();
        assert!(others.is_empty(), "the runbook says nothing of {others:?}");

        for statement in [
            "CREATE SCHEMA theirs",
            "CREATE FUNCTION theirs.alike(uuid, uuid) RETURNS boolean \
                 LANGUAGE sql AS 'SELECT true'",
            "CREATE OPERATOR theirs.= (LEFTARG = uuid, RIGHTARG = uuid, FUNCTION = theirs.alike)",
            "DO $$ BEGIN EXECUTE format('ALTER DATABASE %I SET search_path = theirs, pg_catalog', \
                 current_database()); END $$",
            // Postgres's own takes any array. One that takes just this kind
            // comes before it, wherever it is.
            "CREATE FUNCTION public.unnest(uuid[]) RETURNS SETOF uuid \
                 LANGUAGE sql AS 'SELECT NULL::uuid WHERE false'",
            "CREATE FUNCTION theirs.as_text(uuid) RETURNS text \
                 LANGUAGE sql AS 'SELECT ''a text of theirs'''",
            "CREATE CAST (uuid AS text) WITH FUNCTION theirs.as_text(uuid) AS IMPLICIT",
            "CREATE FUNCTION theirs.keep() RETURNS trigger \
                 LANGUAGE plpgsql AS 'BEGIN RETURN NULL; END'",
            "CREATE TRIGGER keeps BEFORE DELETE ON access.policies \
                 FOR EACH ROW EXECUTE FUNCTION theirs.keep()",
            // In the place of a table that has another name now, and of one
            // that is in another schema.
            "ALTER TABLE identity.refresh_tokens RENAME TO moved",
            "CREATE VIEW identity.refresh_tokens AS SELECT * FROM identity.moved",
            "ALTER TABLE access.roles SET SCHEMA theirs",
            "CREATE MATERIALIZED VIEW access.roles AS SELECT * FROM theirs.roles",
            // Whose rows a query of the other one finds too.
            "CREATE TABLE theirs.more () INHERITS (identity.client_secrets)",
            "CREATE RULE stays AS ON DELETE TO access.role_policies DO INSTEAD NOTHING",
            "CREATE POLICY hides ON access.groups USING (false)",
        ] {
            sqlx::query(statement)
                .execute(&pool)
                .await
                .unwrap_or_else(|error| panic!("{statement}: {error}"));
        }
        let lines = what_can_stand_in_the_way(&pool).await;
        for shown in [
            r#""operator":"theirs.=(uuid,uuid)""#,
            r#""function":"public.unnest(uuid[])""#,
            r#""cast":"uuid","to":"text""#,
            r#""setconfig":["search_path=theirs, pg_catalog"]"#,
            r#""table":"access.policies","trigger":"keeps""#,
            r#""not a table":"identity.refresh_tokens","kind":"v""#,
            r#""not a table":"access.roles","kind":"m""#,
            r#""child":"theirs.more","parent":"identity.client_secrets""#,
            r#""table":"access.role_policies","rule":"stays""#,
            r#""table":"access.groups","policy":"hides""#,
        ] {
            assert!(
                lines.iter().any(|line| line.contains(shown)),
                "{shown} is not in {lines:#?}"
            );
        }
        // Where a table went, as the runbook's `\di *.refresh_tokens_pkey`
        // shows: its indexes keep their names.
        let went: String = sqlx::query_scalar(
            "SELECT i.indrelid::regclass::text FROM pg_catalog.pg_index i \
                 JOIN pg_catalog.pg_class c ON c.oid = i.indexrelid \
                 WHERE c.relname = 'refresh_tokens_pkey'",
        )
        .fetch_one(&pool)
        .await
        .expect("one index of that name");
        assert_eq!(went, "identity.moved");
    }

    /// Whoever could write to the database can have given another login what
    /// it takes to go on, in ways that a list of rights to whole tables does
    /// not show. The logins go with the transaction, which nobody else sees.
    #[sqlx::test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn the_list_of_who_may_write_names_every_login_that_may_or_can_come_to(pool: PgPool) {
        migrated(&pool).await;
        let mut tx = pool.begin().await.expect("begin");
        let mark = Uuid::new_v4().simple().to_string();
        let role = |name: &str| format!("runbook_{name}_{mark}");
        let may_write = [
            ("rows", "GRANT INSERT ON access.role_assignments TO"),
            (
                "columns",
                "GRANT INSERT (id, kind, payload) ON jobs.jobs TO",
            ),
            (
                "one_column",
                "GRANT UPDATE (encrypted_email) ON users.users TO",
            ),
            ("deletes", "GRANT DELETE ON users.changes TO"),
            ("empties", "GRANT TRUNCATE ON users.changes TO"),
            ("listens", "GRANT TRIGGER ON identity.credentials TO"),
            ("makes", "GRANT CREATE ON SCHEMA identity TO"),
            ("beside", "GRANT UPDATE ON access.alike TO"),
            ("gives", "ALTER ROLE"),
        ];
        let made = "CREATE VIEW access.alike AS SELECT * FROM access.role_assignments";
        sqlx::query(made).execute(&mut *tx).await.expect("a view");
        let mut statements = Vec::new();
        for (name, grant) in may_write {
            let role = role(name);
            statements.push(format!("CREATE ROLE {role} LOGIN"));
            let all = if name == "gives" { " CREATEROLE" } else { "" };
            statements.push(format!("{grant} {role}{all}"));
        }
        let (group, member, reads, sleeps) =
            (role("group"), role("member"), role("reads"), role("sleeps"));
        statements.extend([
            format!("CREATE ROLE {group}"),
            format!("GRANT UPDATE ON access.policies TO {group}"),
            // It has to say `SET ROLE` first.
            format!("CREATE ROLE {member} LOGIN NOINHERIT IN ROLE {group}"),
            format!("CREATE ROLE {reads} LOGIN"),
            format!("GRANT USAGE ON SCHEMA access, identity, jobs, users TO {reads}"),
            format!(
                "GRANT SELECT ON ALL TABLES IN SCHEMA access, identity, jobs, users TO {reads}"
            ),
            format!("CREATE ROLE {sleeps}"),
            format!("GRANT ALL ON ALL TABLES IN SCHEMA access TO {sleeps}"),
        ]);
        for statement in statements {
            sqlx::query(AssertSqlSafe(statement.clone()))
                .execute(&mut *tx)
                .await
                .unwrap_or_else(|error| panic!("{statement}: {error}"));
        }

        let listed: Vec<String> = sqlx::query_scalar(AssertSqlSafe(statements_with("pg_has_role")))
            .fetch_all(&mut *tx)
            .await
            .expect("the list");

        let ours = listed.iter().filter(|name| name.ends_with(&mark));
        let ours: BTreeSet<&str> = ours.map(String::as_str).collect();
        let expected: Vec<String> = may_write
            .iter()
            .map(|(name, _)| role(name))
            .chain([member])
            .collect();
        assert_eq!(ours, expected.iter().map(String::as_str).collect());
        tx.rollback().await.expect("the logins are gone");
    }

    /// A record of `action` on `resource`, made in the order of the calls,
    /// about what `principal` holds where there is one.
    async fn record(pool: &PgPool, action: &str, resource: &str, principal: Option<Uuid>) {
        record_in(Uuid::nil(), pool, action, resource, principal).await;
    }

    /// The same of a change that somebody made in `tenant`.
    async fn record_in(
        tenant: Uuid,
        pool: &PgPool,
        action: &str,
        resource: &str,
        principal: Option<Uuid>,
    ) {
        sqlx::query(
            "INSERT INTO access.changes \
                 (id, changed_at, actor_kind, action, resource, principal_id, tenant_id) \
                 VALUES ($1, clock_timestamp(), 'system', $2, $3, $4, $5)",
        )
        .bind(Uuid::now_v7())
        .bind(action)
        .bind(resource)
        .bind(principal)
        .bind(tenant)
        .execute(pool)
        .await
        .expect("nothing refuses a new record");
    }

    #[sqlx::test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn the_search_for_whoever_lost_all_finds_who_was_only_said_to_be_deleted(pool: PgPool) {
        migrated(&pool).await;
        let [keeps, lost, hidden, deleted, robot] = [(); 5].map(|()| Uuid::now_v7());
        for user in [keeps, lost, hidden] {
            sqlx::query(
                "INSERT INTO users.users (id, email, name, created_at) \
                     VALUES ($1, $1::text, 'Ada', now())",
            )
            .bind(user)
            .execute(&pool)
            .await
            .expect("an account");
        }
        sqlx::query(
            "INSERT INTO identity.service_accounts (id, name, description, created_at) \
                 VALUES ($1, 'robot', '', now())",
        )
        .bind(robot)
        .execute(&pool)
        .await
        .expect("a service account");
        let support = "urn:bento::access:role/support";
        for principal in [keeps, lost, hidden, deleted, robot] {
            record(&pool, "access:AssignRole", support, Some(principal)).await;
        }
        // The server makes this record as it takes away what a deleted user
        // held, and whoever can write to the database can make it too.
        for user in [hidden, deleted] {
            let account = format!("urn:bento::users:user/{user}");
            record(&pool, "users:DeleteUser", &account, Some(user)).await;
        }
        // In a tenant somebody has a row of its own, with another id. One of
        // them lost theirs there, and the other has it, and nothing else.
        let acme = Uuid::now_v7();
        for principal in [keeps, robot] {
            record_in(
                acme,
                &pool,
                "access:AddGroupMember",
                support,
                Some(principal),
            )
            .await;
        }
        for (row, tenant, who) in [
            (keeps, Uuid::nil(), None),
            (Uuid::now_v7(), acme, Some(robot)),
        ] {
            sqlx::query(
                "INSERT INTO access.principals (id, tenant_id, principal_id) VALUES ($1, $2, $3)",
            )
            .bind(row)
            .bind(tenant)
            .bind(who)
            .execute(&pool)
            .await
            .expect("the row of somebody who holds something");
        }

        let mut accounts: Vec<Uuid> = Vec::new();
        for all in [
            "SELECT id FROM users.users",
            "SELECT id FROM identity.service_accounts",
        ] {
            assert!(runbook().contains(&format!(r#"-Atc "{all}""#)), "{all}");
            let found: Vec<Uuid> = sqlx::query_scalar(all)
                .fetch_all(&pool)
                .await
                .expect("the accounts that are there");
            accounts.extend(found);
        }
        let search = statements_with("NOT EXISTS (SELECT 1 FROM access.principals p");
        let mut found: Vec<(Uuid, String, Uuid)> = sqlx::query(AssertSqlSafe(search))
            .fetch_all(&pool)
            .await
            .expect("the runbook's search runs")
            .iter()
            .map(|row| (row.get(0), row.get("action"), row.get("tenant_id")))
            // As `join` does with the two lists there.
            .filter(|(principal, _, _)| accounts.contains(principal))
            .collect();
        found.sort();

        let [given, erased, added] = [
            "access:AssignRole",
            "users:DeleteUser",
            "access:AddGroupMember",
        ]
        .map(str::to_owned);
        let nowhere = Uuid::nil();
        assert_eq!(
            found,
            [
                (keeps, added, acme),
                (lost, given.clone(), nowhere),
                (hidden, erased, nowhere),
                (robot, given, nowhere)
            ],
            "{keeps} has a row outside of the tenant, {robot} in it, and {deleted} no account"
        );
    }

    /// Without its row, a built-in role is in a tenant as it ships (KI-90).
    #[sqlx::test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn the_search_for_what_a_tenant_made_of_a_built_in_role_finds_what_is_gone(pool: PgPool) {
        migrated(&pool).await;
        // As `migrate` leaves it with tenants on: a name is one in its tenant.
        sqlx::query("ALTER TABLE access.roles DROP CONSTRAINT roles_name_key")
            .execute(&pool)
            .await
            .expect("the older constraint is there");
        let [acme, globex] = [(); 2].map(|()| Uuid::now_v7());
        // The deployment has each built-in role. Both tenants changed one,
        // and only one of the two still has a row of it.
        for (tenant, name, built_in) in [
            (Uuid::nil(), "authenticated", true),
            (Uuid::nil(), "support", true),
            (Uuid::nil(), "editor", false),
            (globex, "authenticated", true),
        ] {
            sqlx::query(
                "INSERT INTO access.roles (id, name, description, built_in, tenant_id) \
                     VALUES ($1, $2, '', $3, $4)",
            )
            .bind(Uuid::now_v7())
            .bind(name)
            .bind(built_in)
            .bind(tenant)
            .execute(&pool)
            .await
            .expect("a role");
        }
        let (attach, detach) = ("access:AttachRolePolicy", "access:DetachRolePolicy");
        for (tenant, action, role) in [
            (acme, detach, "authenticated"),
            (acme, attach, "authenticated"),
            (globex, detach, "authenticated"),
            // A role of its own, which its admin has deleted since.
            (acme, attach, "editor"),
            (acme, "access:AssignRole", "support"),
            // The deployment's are not a tenant's.
            (Uuid::nil(), detach, "support"),
        ] {
            let role = format!("urn:bento::access:role/{role}");
            record_in(tenant, &pool, action, &role, None).await;
        }

        let search = statements_with("WHERE r.tenant_id = c.tenant_id AND r.name = ships.name");
        let found: Vec<(Uuid, String)> = sqlx::query(AssertSqlSafe(search))
            .fetch_all(&pool)
            .await
            .expect("the runbook's search runs")
            .iter()
            .map(|row| (row.get("tenant_id"), row.get("role")))
            .collect();
        assert_eq!(found, [(acme, "authenticated".to_owned())]);
    }

    /// The ids that a user and a service account may both have: `psql` gets
    /// them as the runbook has it, and the users are looked up by them.
    async fn ever_service_accounts(pool: &PgPool) -> Vec<Uuid> {
        let search = statements_with("AS ever (id)");
        let ids: Option<String> = sqlx::query_scalar(AssertSqlSafe(search))
            .fetch_one(pool)
            .await
            .expect("the runbook's search runs");
        let ids = ids.unwrap_or_else(|| "NULL".to_owned());
        let users = format!("SELECT id FROM users.users WHERE id IN ({ids}) ORDER BY id");
        sqlx::query_scalar(AssertSqlSafe(users))
            .fetch_all(pool)
            .await
            .expect("the runbook's second search runs")
    }

    #[sqlx::test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn the_search_for_users_with_a_service_accounts_id_finds_those_that_are_gone(
        pool: PgPool,
    ) {
        migrated(&pool).await;
        assert!(ever_service_accounts(&pool).await.is_empty(), "none yet");
        let [ada, there, gone] = [(); 3].map(|()| Uuid::now_v7());
        for user in [ada, there, gone] {
            sqlx::query(
                "INSERT INTO users.users (id, email, name, created_at) \
                     VALUES ($1, $1::text, 'Ada', now())",
            )
            .bind(user)
            .execute(&pool)
            .await
            .expect("an account");
        }
        sqlx::query(
            "INSERT INTO identity.service_accounts (id, name, description, created_at) \
                 VALUES ($1, 'robot', '', now())",
        )
        .bind(there)
        .execute(&pool)
        .await
        .expect("a service account");
        // An admin revoked a secret of an account that somebody added with
        // Ada's id, and took that account out.
        for (action, id) in [
            ("identity:CreateServiceAccount", gone),
            ("identity:DeleteServiceAccount", gone),
            ("identity:RevokeClientSecret", ada),
        ] {
            sqlx::query(
                "INSERT INTO identity.changes \
                     (id, changed_at, actor_kind, action, resource, principal_id) \
                     VALUES ($1, now(), 'system', $2, 'urn:my-api::identity:test/*', $3)",
            )
            .bind(Uuid::now_v7())
            .bind(action)
            .bind(id)
            .execute(&pool)
            .await
            .expect("nothing refuses a new record");
        }
        assert_eq!(ever_service_accounts(&pool).await, [there, gone]);

        // Where somebody added such a record too, who owns the table takes it
        // out, and nobody can take out another after that.
        let taken_out = statements_with("DISABLE TRIGGER changes_refuse_edits")
            .replace(":'id'", &format!("'{gone}'"));
        sqlx::raw_sql(AssertSqlSafe(taken_out))
            .execute(&pool)
            .await
            .expect("the runbook's statements run");
        assert_eq!(ever_service_accounts(&pool).await, [there]);
        let refused = sqlx::raw_sql("DELETE FROM identity.changes").execute(&pool);
        let refused = refused.await.expect_err("a record is there for good");
        assert!(refused.to_string().contains("append-only"), "{refused}");
        let ways: Vec<String> = sqlx::query_scalar(
            "SELECT tgenabled::text FROM pg_trigger WHERE tgname = 'changes_refuse_edits'",
        )
        .fetch_all(&pool)
        .await
        .expect("each module's trigger");
        assert!(ways.iter().all(|way| way == "A"), "as they shipped");
    }

    /// Where nothing tells whose an id is that both a user and a service
    /// account have, it is left nothing, and nobody else loses anything.
    #[sqlx::test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn an_id_that_both_have_is_left_nothing_that_it_may_do(pool: PgPool) {
        migrated(&pool).await;
        let [both, ada] = [(); 2].map(|()| Uuid::now_v7());
        let who = format!("(VALUES ('{both}'::uuid), ('{ada}')) AS who (id)");
        let granted = format!(
            r#"INSERT INTO access.roles (id, name, description, built_in)
                 VALUES (gen_random_uuid(), 'admin', '', true);
               INSERT INTO access.groups (id, name, description)
                 VALUES (gen_random_uuid(), 'operators', '');
               INSERT INTO access.policies
                   (id, name, description, document, built_in, created_at, updated_at)
                 SELECT gen_random_uuid(), name, '', document::json, false, now(), now()
                   FROM (VALUES ('ReadsAll', '{{}}'), ('Named', '{{"Id": "{both}"}}'),
                                ('NamesAda', '{{"Id": "{ada}"}}')) AS made (name, document);
               INSERT INTO access.role_assignments (principal_id, role_id, assigned_at)
                 SELECT who.id, roles.id, now() FROM access.roles, {who};
               INSERT INTO access.group_members (principal_id, group_id, added_at)
                 SELECT who.id, groups.id, now() FROM access.groups, {who};
               INSERT INTO access.principal_policies (principal_id, policy_id, attached_at)
                 SELECT who.id, policies.id, now() FROM access.policies, {who}
                   WHERE policies.name = 'ReadsAll';"#
        );
        sqlx::raw_sql(AssertSqlSafe(granted))
            .execute(&pool)
            .await
            .expect("both hold the same");

        let taken = statements_with("AS policy_with_the_id").replace(":'id'", &format!("'{both}'"));
        let printed: Vec<(String, String)> = sqlx::raw_sql(AssertSqlSafe(taken))
            .fetch_all(&pool)
            .await
            .expect("the runbook's statements run")
            .iter()
            .map(|row| (row.column(0).name().to_owned(), row.get(0)))
            .collect();

        let printed: Vec<_> = printed
            .iter()
            .map(|(what, name)| (what.as_str(), name.as_str()))
            .collect();
        assert_eq!(
            printed,
            [
                ("role", "admin"),
                ("member_of", "operators"),
                ("policy", "ReadsAll"),
                ("policy_with_the_id", "Named")
            ]
        );
        for table in ["role_assignments", "group_members", "principal_policies"] {
            let left = format!("SELECT principal_id FROM access.{table}");
            let left: Vec<Uuid> = sqlx::query_scalar(AssertSqlSafe(left))
                .fetch_all(&pool)
                .await
                .expect("who holds what");
            assert_eq!(left, [ada], "{table}");
        }
    }

    /// Adds a way into `user`'s account of each kind that there is.
    async fn add_every_way_in(pool: &PgPool, user: Uuid) {
        let some = format!("sha256('{user}'::text::bytea)");
        let added = format!(
            "INSERT INTO identity.credentials (user_id, password_hash, created_at, updated_at)
               VALUES ('{user}', 'a hash', now(), now());
             INSERT INTO identity.refresh_tokens
                 (id, token_hash, session_id, user_id, issued_at, expires_at)
               VALUES (gen_random_uuid(), {some}, gen_random_uuid(), '{user}', now(), now());
             INSERT INTO identity.one_time_tokens
                 (id, token_hash, user_id, purpose, issued_at, expires_at)
               VALUES (gen_random_uuid(), {some}, '{user}', 'reset_password', now(), now());
             INSERT INTO identity.connected_apps
                 (id, user_id, address, resource, return_address, code_challenge,
                  connected_at, expires_at)
               VALUES (gen_random_uuid(), '{user}', 'https://app.example.com/', '', '',
                       {some}, now(), now());
             INSERT INTO identity.external_identities (id, issuer, subject, user_id, linked_at)
               VALUES (gen_random_uuid(), 'https://id.example.com/', '{user}', '{user}', now());"
        );
        sqlx::raw_sql(AssertSqlSafe(added))
            .execute(pool)
            .await
            .expect("a way in of each kind");
    }

    /// The tables that say whose a password, a session, a link or a secret
    /// is: one that a later migration adds too, which the runbook then has to
    /// name as well.
    async fn tables_of_the_ways_in(pool: &PgPool) -> Vec<String> {
        sqlx::query_scalar(
            "SELECT table_name::text FROM information_schema.columns \
                 WHERE table_schema = 'identity' \
                     AND column_name IN ('user_id', 'service_account_id') ORDER BY 1",
        )
        .fetch_all(pool)
        .await
        .expect("the module's tables")
    }

    /// Whoever wrote in the row of somebody's account may have added a way
    /// into it too, which lets them in whatever its address is. So RB-12
    /// takes each out, before it gives the account an address.
    #[sqlx::test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn every_way_into_a_broken_account_is_taken_out_and_into_no_other(pool: PgPool) {
        migrated(&pool).await;
        let [broken, ada] = [(); 2].map(|()| Uuid::now_v7());
        for user in [broken, ada] {
            add_every_way_in(&pool, user).await;
        }

        let taken = statements_with("DELETE FROM identity.credentials");
        let taken = taken.replace(":'id'", &format!("'{broken}'"));
        sqlx::raw_sql(AssertSqlSafe(taken))
            .execute(&pool)
            .await
            .expect("the runbook's statements run");

        let tables = tables_of_the_ways_in(&pool).await;
        assert!(tables.len() >= 6, "{tables:?}");
        for table in tables {
            // A program's, which is nobody's account.
            if table == "client_secrets" {
                continue;
            }
            let left = format!("SELECT user_id FROM identity.{table}");
            let left: Vec<Uuid> = sqlx::query_scalar(AssertSqlSafe(left))
                .fetch_all(&pool)
                .await
                .expect("whose the rows are");
            assert!(left == [ada], "{table} keeps Ada's row, and no other");
        }
    }

    /// An older password, session or client secret that somebody put back
    /// counts, and looks like any other. So where somebody could write to the
    /// database, the runbook takes out every way in that there is, whosever.
    #[sqlx::test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn no_way_in_is_left_where_somebody_could_put_an_older_one_back(pool: PgPool) {
        migrated(&pool).await;
        for user in [(); 2].map(|()| Uuid::now_v7()) {
            add_every_way_in(&pool, user).await;
        }
        let program = Uuid::now_v7();
        let added = format!(
            "INSERT INTO identity.service_accounts (id, name, description, created_at)
               VALUES ('{program}', 'reporting', '', now());
             INSERT INTO identity.client_secrets
                 (id, service_account_id, token_hash, created_at, expires_at)
               VALUES (gen_random_uuid(), '{program}', sha256('x'::bytea), now(), now());"
        );
        sqlx::raw_sql(AssertSqlSafe(added))
            .execute(&pool)
            .await
            .expect("a program with its way in");
        let counted = async |table: &str| -> i64 {
            let rows = format!("SELECT count(*) FROM identity.{table}");
            sqlx::query_scalar(AssertSqlSafe(rows))
                .fetch_one(&pool)
                .await
                .expect("how many rows the table has")
        };
        let tables = tables_of_the_ways_in(&pool).await;
        for table in &tables {
            assert_ne!(counted(table).await, 0, "{table} holds a way in");
        }

        let taken = statements_with("DELETE FROM identity.credentials;");
        sqlx::raw_sql(AssertSqlSafe(taken))
            .execute(&pool)
            .await
            .expect("the runbook's statements run");

        for table in &tables {
            assert_eq!(counted(table).await, 0, "{table}");
        }
        assert_eq!(counted("service_accounts").await, 1, "the program stays");
    }

    #[sqlx::test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn the_records_of_a_role_are_found_by_its_older_names_too(pool: PgPool) {
        migrated(&pool).await;
        // The project was called `my-api`, and came to `urn:bento:` since.
        for (action, resource) in [
            (
                "access:DetachRolePolicy",
                "urn:my-api::access:role/authenticated",
            ),
            (
                "access:AttachRolePolicy",
                "urn:bento::access:role/authenticated",
            ),
            ("access:DetachRolePolicy", "urn:bento::access:role/service"),
            (
                "access:AttachGroupPolicy",
                "urn:bento::access:group/authenticated",
            ),
        ] {
            record(&pool, action, resource, None).await;
        }

        let search = statements_with("access:role/<name>").replace("<name>", "authenticated");
        let found: Vec<String> = sqlx::query(AssertSqlSafe(search))
            .fetch_all(&pool)
            .await
            .expect("the runbook's search runs")
            .iter()
            .map(|row| row.get("action"))
            .collect();

        assert_eq!(
            found,
            ["access:DetachRolePolicy", "access:AttachRolePolicy"]
        );
    }

    /// Postgres cannot tell that an entry is gone from the list of revoked
    /// tokens where its machine was put back to a snapshot of its memory
    /// (ADR 0231), so there the operator empties the table.
    #[sqlx::test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn emptying_the_list_of_revoked_tokens_refuses_every_token_from_before(pool: PgPool) {
        migrated(&pool).await;
        let list = PgRevokedTokens::new(pool.clone());
        list.begin().await.expect("the list begins");
        sqlx::raw_sql(
            "UPDATE identity.revoked_tokens
             SET began = began - 3600, written_by = pg_current_xact_id()::xid",
        )
        .execute(&pool)
        .await
        .expect("it began an hour ago");
        // The operator waits a minute before they empty it.
        let (user, issued) = (Uuid::now_v7(), Timestamp::now() - TimeDelta::minutes(1));
        let refused = async || {
            let refused = list.is_revoked(user, None, issued).await;
            refused.expect("the list answers")
        };
        assert!(!refused().await, "nothing revoked it");

        let runbook = runbook();
        let empties = runbook
            .split("-c '")
            .filter_map(|rest| rest.split_once('\''))
            .map(|(statement, _)| statement)
            .find(|statement| statement.contains("identity.revoked_tokens"))
            .expect("RB-07 gives the statement that empties the list");
        sqlx::raw_sql(AssertSqlSafe(empties))
            .execute(&pool)
            .await
            .expect("the runbook's statement runs");

        assert!(refused().await, "{empties}");
        let guide = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../docs/guides/run-the-image.md"
        ))
        .expect("the guide can be read");
        assert!(guide.contains(&format!("`{empties}`")), "{empties}");
    }

    #[sqlx::test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn rb_01s_query_names_the_session_that_holds_the_migration_lock_and_no_other(
        pool: PgPool,
    ) {
        // RB-01 step 3, as the runbook gives it.
        let runbook = runbook();
        let query = runbook
            .split('`')
            .find(|code| code.starts_with("SELECT a.pid") && code.contains("pg_locks"))
            .expect("RB-01 gives the query that names the process a migration waits for");

        // One session holds the lock, as another process that migrates does.
        let mut holder = pool.acquire().await.expect("a session");
        sqlx::query("SELECT pg_advisory_lock($1)")
            .bind(MIGRATION_LOCK)
            .execute(&mut *holder)
            .await
            .expect("the lock is free");
        // Another holds the lock on the two `int4` keys that `pg_locks` shows
        // in the same columns, which blocks no one that migrates.
        let [high, low] = [MIGRATION_LOCK >> 32, MIGRATION_LOCK & 0xffff_ffff]
            .map(|half| i32::try_from(half).expect("a half that has no sign"));
        let mut lookalike = pool.acquire().await.expect("a session");
        sqlx::query("SELECT pg_advisory_lock($1, $2)")
            .bind(high)
            .bind(low)
            .execute(&mut *lookalike)
            .await
            .expect("another lock");
        // A third waits for the lock within a statement, as sqlx would.
        let mut waiter = pool.acquire().await.expect("a session");
        let waiter_pid = pid(&mut waiter).await;
        let mut operator = pool.acquire().await.expect("a session");

        let waiting = sqlx::query("SELECT pg_advisory_lock($1)")
            .bind(MIGRATION_LOCK)
            .execute(&mut *waiter);
        let asking = async {
            while !sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS (SELECT FROM pg_locks WHERE pid = $1 AND NOT granted)",
            )
            .bind(waiter_pid)
            .fetch_one(&mut *operator)
            .await
            .expect("Postgres lists its locks")
            {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            let named: Vec<i32> = sqlx::query(AssertSqlSafe(query))
                .fetch_all(&mut *operator)
                .await
                .expect("RB-01's query runs")
                .iter()
                .map(|row| row.get("pid"))
                .collect();
            // The holder is done: the waiter takes its turn.
            sqlx::query("SELECT pg_advisory_unlock_all()")
                .execute(&mut *holder)
                .await
                .expect("the lock is given back");
            named
        };
        let (waited, named) = tokio::time::timeout(Duration::from_secs(30), async {
            tokio::join!(waiting, asking)
        })
        .await
        .expect("the waiter takes the lock once it is free");
        waited.expect("the lock, in its turn");

        assert_eq!(named, [pid(&mut holder).await], "{query}");
    }
}
