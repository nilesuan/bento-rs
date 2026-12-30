//! What `keys check` finds, and that it changes nothing.

use super::*;

pub(super) async fn check(keys: &ModuleKeys) -> Checked {
    let mut checked = Checked::default();
    let done = keys.check_rows(&mut checked).await;
    done.expect("over every row");
    checked
}

/// Checks the rows as a command does: with keys that no start has looked at.
async fn check_with(pool: &PgPool, mode: EncryptionMode) -> Checked {
    let encryption = Encryption::for_tests().with_mode(mode);
    check(&unread(pool, &encryption)).await
}

fn unread(pool: &PgPool, encryption: &Encryption) -> ModuleKeys {
    let database = with_read_only_reader(pool.clone());
    ModuleKeys::unread("things", database, ALL, encryption)
}

/// Whose rows do not count, in their order, and why.
fn named(checked: &Checked) -> BTreeMap<Uuid, String> {
    let broken = checked.broken.iter();
    broken
        .map(|broken| {
            let why = broken.to_string();
            assert!(why.contains(&broken.row.to_string()), "{why}");
            assert!(why.contains(broken.table), "{why}");
            (broken.row, why)
        })
        .collect()
}

/// A login of its own with `grants`, and a pool for it. Take it away with
/// [`leaves`]: a role is every database's.
async fn login(pool: &PgPool, grants: &[&str]) -> (String, PgPool) {
    let login = format!("checks_{}", Uuid::new_v4().simple());
    run(pool, format!("CREATE ROLE {login}")).await;
    for grant in grants {
        run(pool, format!("GRANT {grant} TO {login}")).await;
    }
    let options = (*pool.connect_options()).clone();
    let theirs = PgPoolOptions::new()
        .max_connections(1)
        .connect_lazy_with(options.options([("role", login.as_str())]));
    (login, theirs)
}

async fn leaves(pool: &PgPool, (login, theirs): (String, PgPool)) {
    theirs.close().await;
    run(pool, format!("DROP OWNED BY {login}")).await;
    run(pool, format!("DROP ROLE {login}")).await;
}

/// Each way to change what a row says is noticed, and no other row is named.
/// A login that may only read is enough, with one connection.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn each_row_that_does_not_count_is_named_with_the_reason(pool: PgPool) {
    migrate(&pool).await;
    migrated(&pool, 1).await;
    let keys = instance(&pool, ON).await;
    let rows = OfEach::save(&pool, &keys).await;
    save_note(&pool, &keys, "", None).await;
    assert_eq!(
        check_with(&pool, ON).await,
        Checked {
            rows: OfEach::ROWS + 1,
            ..Checked::default()
        }
    );

    let note = async |text| save_note(&pool, &keys, text, Some(b"4711")).await;
    let (moved, retold, half, beside, over, nameless) = (
        note("moved").await,
        note("retold").await,
        note("half").await,
        note("beside").await,
        note("over").await,
        note("nameless").await,
    );
    forge(
        &pool,
        format!("UPDATE things.notes SET text = 'forged' WHERE id = '{beside}'"),
    )
    .await;
    let copied = save_phone(&pool, &keys, "+63").await;
    let renamed = save_team(&pool, &keys, "Blues", &[]).await;
    let joined = save_team(&pool, &keys, "Greens", &[]).await;
    let left = save_team(&pool, &keys, "Whites", &[rows.person]).await;
    let promoted = Uuid::now_v7();
    give_role(&pool, &keys, promoted, Uuid::from_u128(1)).await;
    let ids = std::array::from_fn(|_| Uuid::now_v7());
    let [readable, no_version, unsigned, listed, plain] = ids;
    for forged in [
        format!(
            "UPDATE things.notes SET encrypted_text = \
                 (SELECT encrypted_text FROM things.notes WHERE id = '{}') WHERE id = '{moved}'",
            rows.note
        ),
        format!("UPDATE things.notes SET reader = 'mallory' WHERE id = '{retold}'"),
        format!("UPDATE things.notes SET code = '\\x00' WHERE id = '{half}'"),
        format!("UPDATE things.notes SET text = 'forged' WHERE id = '{over}'"),
        format!("UPDATE things.notes SET key_version = NULL WHERE id = '{nameless}'"),
        format!(
            "UPDATE things.phones SET phone = \
                 (SELECT phone FROM things.phones WHERE user_id = '{}') WHERE user_id = '{copied}'",
            rows.phone
        ),
        format!("INSERT INTO things.notes (id, text) VALUES ('{readable}', 'forged')"),
        format!(
            "INSERT INTO things.notes (id, text, key_version) VALUES ('{no_version}', 'forged', 1)"
        ),
        format!("INSERT INTO things.phones VALUES ('{plain}', 'forged', 0)"),
        format!("UPDATE things.teams SET name = 'forged' WHERE id = '{renamed}'"),
        format!("INSERT INTO things.members VALUES ('{joined}', gen_random_uuid())"),
        format!("DELETE FROM things.members WHERE team_id = '{left}'"),
        format!("INSERT INTO things.teams (id, name) VALUES ('{unsigned}', 'forged')"),
        format!("INSERT INTO things.roles VALUES ('{promoted}', gen_random_uuid())"),
        format!("INSERT INTO things.roles VALUES ('{listed}', gen_random_uuid())"),
    ] {
        run(&pool, forged).await;
    }
    let before = everything(&pool).await;
    let theirs = login(
        &pool,
        &[
            "USAGE ON SCHEMA things",
            "SELECT ON ALL TABLES IN SCHEMA things",
        ],
    )
    .await;

    let reads = ModuleKeys::unread(
        "things",
        theirs.1.clone().into(),
        ALL,
        &Encryption::for_tests(),
    )
    .with_migrations(migrations(&[1]));
    let mut checked = Checked::default();
    let done = reads.check_rows(&mut checked).await;

    leaves(&pool, theirs).await;
    done.expect("it only reads");
    let found = named(&checked);
    let changed = "does not open with version 1 of the module's key: it was changed";
    let not_signed = "is not signed, which does not count while APP_ENCRYPTION is on";
    let not_as_signed = "is not what was signed with version 1 of the module's key";
    let expected = [
        (moved, changed),
        (retold, changed),
        (half, changed),
        (beside, "is not the text that the readable column holds"),
        (over, "is stored readable"),
        (nameless, "is encrypted, and its row names no version"),
        (copied, changed),
        (readable, "is stored readable"),
        (no_version, "is stored readable"),
        (plain, "is stored readable"),
        (renamed, not_as_signed),
        (joined, not_as_signed),
        (left, not_as_signed),
        (unsigned, not_signed),
        (promoted, not_as_signed),
        (
            listed,
            "has something in things.roles and no row in things.people",
        ),
    ];
    assert_eq!(found.len(), expected.len(), "{found:?}");
    for (id, why) in expected {
        let found = found.get(&id).unwrap_or_else(|| panic!("{why}"));
        assert!(found.contains(why), "{found}");
        // By chance, an id may have the code in it.
        let said = found.replace(&id.to_string(), "");
        assert!(
            !said.contains("forged") && !said.contains("4711"),
            "{found}"
        );
    }
    assert!(!checked.broken.iter().any(|broken| broken.counts_until_on));
    let good = OfEach::ROWS + 1;
    let broken = expected.len() as u64;
    assert_eq!((checked.rows, checked.unprotected), (good + broken, 0));
    assert_eq!(checked.do_not_count(), broken);
    assert_eq!(everything(&pool).await, before, "nothing changed");
}

/// What nothing has encrypted or signed counts there, and is only counted.
/// What was, and is not as it was, shows that something else changed it.
/// Whether it counts all the same is said too.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn while_both_or_off_what_is_from_before_is_counted_and_what_was_changed_is_named(
    pool: PgPool,
) {
    migrate(&pool).await;
    let person = Uuid::now_v7();
    for from_before in [
        "INSERT INTO things.notes (id, text) VALUES (gen_random_uuid(), 'old')".to_owned(),
        "INSERT INTO things.notes (id) VALUES (gen_random_uuid())".to_owned(),
        "INSERT INTO things.phones VALUES (gen_random_uuid(), 'old', 0)".to_owned(),
        "INSERT INTO things.teams (id, name) VALUES (gen_random_uuid(), 'Reds')".to_owned(),
        format!("INSERT INTO things.roles VALUES ('{person}', gen_random_uuid())"),
    ] {
        run(&pool, from_before).await;
    }
    // Before a first start has made a key.
    let before = Checked {
        rows: 5,
        unprotected: 4,
        ..Checked::default()
    };
    for mode in [BOTH, OFF] {
        assert_eq!(check_with(&pool, mode).await, before, "{mode:?}");
    }

    let both = instance(&pool, BOTH).await;
    let rows = OfEach::save(&pool, &both).await;
    let retyped = save_note(&pool, &both, "as it was", None).await;
    let (moved, copied, renamed) = (
        save_note(&pool, &both, "moved", None).await,
        save_phone(&pool, &both, "+63").await,
        save_team(&pool, &both, "Blues", &[]).await,
    );
    let planted = save_note(&pool, &both, "hers", None).await;
    let nameless = save_note(&pool, &both, "alone", None).await;
    for forged in [
        format!("text = 'mine' WHERE id = '{planted}'"),
        // As `on` writes it, and then its version was taken away.
        format!("text = '', key_version = 0 WHERE id = '{nameless}'"),
    ] {
        forge(&pool, format!("UPDATE things.notes SET {forged}")).await;
    }
    for changed in [
        // By an instance that knows of no encrypted column.
        format!("UPDATE things.notes SET text = 'as it is' WHERE id = '{retyped}'"),
        format!(
            "UPDATE things.notes SET encrypted_text = \
                 (SELECT encrypted_text FROM things.notes WHERE id = '{}') WHERE id = '{moved}'",
            rows.note
        ),
        format!("UPDATE things.teams SET name = 'forged' WHERE id = '{renamed}'"),
        format!(
            "UPDATE things.phones SET phone = \
                 (SELECT phone FROM things.phones WHERE user_id = '{}') WHERE user_id = '{copied}'",
            rows.phone
        ),
    ] {
        run(&pool, changed).await;
    }

    for mode in [BOTH, OFF] {
        let checked = check_with(&pool, mode).await;

        let found = checked.broken.iter();
        let found: BTreeMap<_, _> = found.map(|row| (row.row, row.counts_until_on)).collect();
        let expected = [
            // Where it is encrypted too, that has to open and to be the same,
            // but for `off`.
            (moved, mode == OFF),
            (planted, mode == OFF),
            (copied, false),
            (nameless, false),
            (renamed, true),
        ];
        assert_eq!(found, BTreeMap::from(expected), "{mode:?}");
        assert_eq!(checked.rows, 5 + OfEach::ROWS + 6, "{mode:?}");
        assert_eq!(checked.unprotected, 4 + 1, "the retyped one too");
    }
    // The next step, which signs and encrypts what is there. What `both` left
    // readable beside its encrypted value is no finding, but says so.
    for broken in [
        format!("DELETE FROM things.notes WHERE id IN ('{moved}', '{planted}', '{nameless}')"),
        format!("DELETE FROM things.phones WHERE user_id = '{copied}'"),
    ] {
        run(&pool, broken).await;
    }
    assert_eq!(rotate(&both).await.left_out(), 0);
    let checked = check_with(&pool, ON).await;
    assert_eq!(checked.do_not_count(), 0, "{:?}", checked.broken);
    assert_eq!(checked.unprotected, 3, "the old, the saved and the retyped");
    assert_eq!(rotate(&instance(&pool, ON).await).await.left_out(), 0);
    assert_eq!(check_with(&pool, ON).await.unprotected, 0);
}

/// No command starts because of such a row, and what the start says sends an
/// operator to the check: also where nothing in the row needs the version.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn a_row_whose_version_is_not_there_is_named_whatever_it_holds(pool: PgPool) {
    migrate(&pool).await;
    let [readable, empty] = std::array::from_fn(|_| Uuid::now_v7());
    for changed in [
        format!("(id, text, key_version) VALUES ('{readable}', 'as it was', 99)"),
        format!("(id, key_version) VALUES ('{empty}', 99)"),
    ] {
        run(&pool, format!("INSERT INTO things.notes {changed}")).await;
    }
    for mode in [ON, BOTH, OFF] {
        let encryption = Encryption::for_tests().with_mode(mode);
        let database = with_read_only_reader(pool.clone());
        let started = ModuleKeys::start("things", database, ALL, &encryption).await;
        let lost = matches!(started, Err(KeysError::LostKey { .. }));
        assert!(lost, "{mode:?}");

        let found = named(&check_with(&pool, mode).await);

        assert_eq!(found.len(), 2, "{mode:?}: {found:?}");
        for id in [readable, empty] {
            let why = found.get(&id).expect("each is named");
            let needs = "needs version 99 of the module's key, which is not in its data_keys";
            assert!(why.contains(needs), "{mode:?}: {why}");
        }
    }
}

/// Without the right root key, every row would look broken, and with the
/// tables of a newer release, any of them could.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn where_it_cannot_tell_it_names_nothing(pool: PgPool) {
    migrate(&pool).await;
    migrated(&pool, 1).await;
    let (old, new) = (a_root_key(), a_root_key());
    let before = with_root_keys(&pool, &encryption(ON, &old, &[])).await;
    OfEach::save(&pool, &before).await;
    let refused = async |keys: ModuleKeys| {
        let mut checked = Checked::default();
        let done = keys.check_rows(&mut checked).await;
        assert_eq!(checked, Checked::default());
        let error = done.expect_err("it cannot tell");
        let cause = error.source().and_then(|cause| cause.downcast_ref());
        let cause: &KeysError = cause.expect("why the keys cannot be used");
        cause.clone()
    };

    let lacks = KeysError::WrongRootKey {
        module: "things",
        version: 1,
    };
    for mode in [ON, BOTH, OFF] {
        let wrong = refused(unread(&pool, &encryption(mode, &new, &[]))).await;
        assert_eq!(wrong.to_string(), lacks.to_string(), "{mode:?}");
    }
    let none = Encryption::new(&EncryptionConfig {
        mode: OFF,
        key: None,
        previous_keys: Vec::new(),
    });
    let none = refused(unread(&pool, &none.expect("no key is needed for `off`"))).await;
    assert!(matches!(none, KeysError::NoRootKey { version: 1, .. }));
    let both = unread(&pool, &encryption(ON, &new, &[&old]));
    assert_eq!(check(&both).await.do_not_count(), 0);

    // Nothing on a version that was retired counts, whatever locks it: so an
    // operator can say so of one that somebody put back.
    let newer = with_root_keys(&pool, &encryption(ON, &new, &[&old])).await;
    newer.new_version().await.expect("a second version");
    let keep = "CREATE TABLE things.kept AS SELECT * FROM things.data_keys WHERE version = 1";
    run(&pool, keep).await;
    newer.relock().await.expect("locked with the new root key");
    let put_back = "UPDATE things.data_keys AS now SET locked_key = kept.locked_key \
                    FROM things.kept AS kept WHERE now.version = kept.version";
    run(&pool, put_back).await;
    let later = OfEach::save(&pool, &newer).await;
    let alone = || unread(&pool, &encryption(ON, &new, &[]));
    assert_eq!(refused(alone()).await.to_string(), lacks.to_string());
    let retired = "UPDATE things.data_keys SET retired_at = now() WHERE version = 1";
    run(&pool, retired).await;
    let checked = check(&alone()).await;
    assert_eq!(checked.do_not_count(), OfEach::ROWS, "{:?}", checked.broken);
    assert_eq!(checked.rows, 2 * OfEach::ROWS);
    assert!(
        !named(&checked).contains_key(&later.note),
        "it is on version 2"
    );

    migrated(&pool, 2).await;
    let older = both.with_migrations(migrations(&[1]));
    let newer = refused(older).await;
    assert!(matches!(newer, KeysError::NewerTables { .. }), "{newer}");
}

/// Between the look at a row and that at the versions, or just as somebody
/// puts it right.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn a_row_that_counts_at_the_second_look_is_not_named(pool: PgPool) {
    migrate(&pool).await;
    let keys = instance(&pool, ON).await;
    let team = save_team(&pool, &keys, "Reds", &[]).await;
    let other = save_team(&pool, &keys, "Blues", &[]).await;
    let table = Table::Signed(TEAMS);
    let rename = async |name: &str, id: Uuid| {
        let renamed = format!("UPDATE things.teams SET name = '{name}' WHERE id = '{id}'");
        run(&pool, renamed).await;
    };
    rename("forged", team).await;
    rename("forged", other).await;
    let first = keys.look_at(&table, &[team, other]).await.expect("read");
    assert_eq!(first.broken.len(), 2);

    rename("Reds", team).await;
    let second = keys.look_again(&table, &first.broken).await.expect("read");

    let rows: Vec<Uuid> = second.broken.iter().map(|broken| broken.row).collect();
    assert_eq!(rows, [other]);
}

/// Whoever may create an operator, and set where the login of a check looks
/// for one, would else have it look at a row that counts in place of the one
/// that does not.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn a_row_that_it_did_not_ask_for_is_no_answer(pool: PgPool) {
    migrate(&pool).await;
    let keys = instance(&pool, ON).await;
    let rows = OfEach::save(&pool, &keys).await;
    OfEach::save(&pool, &keys).await;
    for statement in [
        "CREATE SCHEMA theirs",
        "CREATE FUNCTION theirs.another(UUID, UUID) RETURNS BOOLEAN \
             LANGUAGE sql IMMUTABLE AS 'SELECT $1 OPERATOR(pg_catalog.<>) $2'",
        "CREATE OPERATOR theirs.= \
             (LEFTARG = UUID, RIGHTARG = UUID, FUNCTION = theirs.another)",
    ] {
        run(&pool, statement).await;
    }
    let options = (*pool.connect_options()).clone();
    let fooled = PgPoolOptions::new()
        .max_connections(1)
        .connect_lazy_with(options.options([("search_path", "theirs,pg_catalog")]));
    let checks = unread(&fooled, &Encryption::for_tests());
    let is_refused = |answer: Result<(), AppError>, table: &str| {
        let refused = answer.expect_err("a row that nobody asked for");
        let cause = refused.source().and_then(|cause| cause.downcast_ref());
        assert!(
            matches!(cause, Some(KeysError::AnotherRow { table: of }) if *of == table),
            "{table}: {refused:?}"
        );
    };

    let of_each = [rows.note, rows.phone, rows.team, rows.person];
    for ((table, name), row) in tables(&ALL).iter().zip(EVERY_TABLE).zip(of_each) {
        is_refused(checks.look_at(table, &[row]).await.map(|_| ()), name);
    }
    let mut tx = fooled.begin().await.expect("begin");
    let locked = checks.lock_broken(&mut tx, &TEAMS, rows.team).await;
    is_refused(locked.map(|_| ()), TEAMS.name);
    drop(tx);
    fooled.close().await;

    assert_eq!(check_with(&pool, ON).await.do_not_count(), 0);
}

/// Somebody changes the key twice, and each row with it, while others write.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn while_a_key_changes_no_row_is_named(pool: PgPool) {
    migrate(&pool).await;
    let keys = instance(&pool, ON).await;
    for _ in 0..20 {
        OfEach::save(&pool, &keys).await;
    }
    let done = AtomicBool::new(false);
    let changes = async {
        let operator = instance(&pool, ON).await;
        for _ in 0..2 {
            assert_eq!(rotate(&operator).await.left_out(), 0);
            OfEach::save(&pool, &keys).await;
        }
        done.store(true, Ordering::SeqCst);
    };
    let looks = async {
        let checks = unread(&pool, &Encryption::for_tests());
        let mut times = 0;
        while !done.load(Ordering::SeqCst) || times == 0 {
            let checked = check(&checks).await;
            assert_eq!(checked.do_not_count(), 0, "{:?}", checked.broken);
            times += 1;
        }
    };

    tokio::join!(changes, looks);

    assert_eq!(check_with(&pool, ON).await.rows, 22 * OfEach::ROWS);
}

/// Postgres may take too long for many rows with long lists, and not for a
/// few of them. Here it does for more than three in one transaction.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn what_is_too_slow_for_many_rows_at_once_is_looked_at_in_halves(pool: PgPool) {
    migrate(&pool).await;
    let keys = instance(&pool, ON).await;
    let mut teams = Vec::new();
    for _ in 0..20 {
        teams.push(save_team(&pool, &keys, "Reds", &[Uuid::now_v7()]).await);
    }
    let forged = [teams[4], teams[13]];
    for id in forged {
        let rename = format!("UPDATE things.teams SET name = 'forged' WHERE id = '{id}'");
        run(&pool, rename).await;
    }
    for statement in [
        "CREATE FUNCTION things.slowly(member UUID) RETURNS UUID LANGUAGE plpgsql STABLE AS $$ \
             DECLARE seen INTEGER := \
                 COALESCE(NULLIF(current_setting('things.seen', true), ''), '0')::integer + 1; \
             BEGIN \
                 IF seen > 3 THEN RAISE 'too long' USING ERRCODE = 'query_canceled'; END IF; \
                 PERFORM set_config('things.seen', seen::text, true); \
                 RETURN member; \
             END; $$",
        "ALTER TABLE things.members RENAME TO long_lists",
        "CREATE VIEW things.members AS \
             SELECT team_id, things.slowly(user_id) AS user_id FROM things.long_lists",
    ] {
        run(&pool, statement).await;
    }

    let checked = check_with(&pool, ON).await;

    let found: Vec<Uuid> = checked.broken.iter().map(|broken| broken.row).collect();
    assert_eq!((checked.rows, &found[..]), (20, &forged[..]));

    // One that is too slow by itself is named, for an operator to look at.
    let long = teams[7];
    let more = format!(
        "INSERT INTO things.long_lists \
             SELECT '{long}', gen_random_uuid() FROM generate_series(1, 3)"
    );
    run(&pool, more).await;
    let checks = unread(&pool, &Encryption::for_tests());
    let mut checked = Checked::default();
    let stopped = checks.check_rows(&mut checked).await;
    let stopped = stopped.expect_err("it cannot tell of each");
    let why = stopped.source().expect("why").to_string();
    assert!(
        why.contains(&format!("things.teams: the row {long}: ")),
        "{why}"
    );
    assert!(why.contains("(57014)"), "{why}");
}

/// More than a batch of each kind, and more than are named.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn of_very_many_a_thousand_are_named_and_the_rest_counted(pool: PgPool) {
    migrate(&pool).await;
    let keys = instance(&pool, ON).await;
    let rows = OfEach::save(&pool, &keys).await;
    for many in [
        "INSERT INTO things.notes (id, text) SELECT gen_random_uuid(), 'x' \
         FROM generate_series(1, 510)",
        "INSERT INTO things.teams (id, name) SELECT gen_random_uuid(), 'x' \
         FROM generate_series(1, 510)",
        // Each with two roles.
        "INSERT INTO things.roles SELECT person.id, gen_random_uuid() \
         FROM (SELECT gen_random_uuid() AS id FROM generate_series(1, 510)) AS person, \
              generate_series(1, 2)",
    ] {
        run(&pool, many).await;
    }

    let checked = check_with(&pool, ON).await;

    assert_eq!(checked.rows, 3 * 510 + OfEach::ROWS);
    assert_eq!(checked.broken.len(), NAMED);
    assert_eq!(checked.more_broken, 3 * 510 - NAMED as u64);
    let all: BTreeSet<Uuid> = checked.broken.iter().map(|broken| broken.row).collect();
    assert_eq!(all.len(), NAMED, "each is named once");
    for good in [rows.note, rows.team, rows.person] {
        assert!(!all.contains(&good));
    }
}
