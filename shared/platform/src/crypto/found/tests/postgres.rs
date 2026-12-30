//! What must hold while the key changes is between two transactions.

use std::{
    io,
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use sqlx::{AssertSqlSafe, PgPool};
use tracing::subscriber::DefaultGuard;

use super::*;
use crate::{
    config::EncryptionConfig,
    crypto::{
        Checked, Encryption, Renewed,
        cipher::DataSecret,
        keys::tests::{CHANGES, DATA_KEYS},
    },
    testing::{
        encrypted_columns_are_there, every_column_has_its_place, is_readable_in, module_keys,
        the_trigger_for, unread_module_keys,
    },
};

/// The statements that make the tables of a module called things.
const TABLES: [&str; 12] = [
    "CREATE SCHEMA things",
    DATA_KEYS,
    CHANGES,
    "CREATE TABLE things.people (id UUID PRIMARY KEY, email TEXT UNIQUE, encrypted_email BYTEA, \
         email_fingerprint BYTEA UNIQUE, key_version INTEGER)",
    "CREATE INDEX people_key_version_idx ON things.people (key_version)",
    "CREATE INDEX people_readable_idx ON things.people (id) WHERE email IS NOT NULL",
    "CREATE TABLE things.letters (id UUID PRIMARY KEY, kind TEXT NOT NULL, \
         recipient TEXT NOT NULL, encrypted_recipient BYTEA, recipient_fingerprint BYTEA, \
         key_version INTEGER)",
    "CREATE INDEX letters_key_version_idx ON things.letters (key_version)",
    "CREATE INDEX letters_readable_idx ON things.letters (id) WHERE recipient <> ''",
    "CREATE INDEX letters_recipient_idx ON things.letters (lower(recipient))",
    "CREATE INDEX letters_fingerprint_idx ON things.letters (recipient_fingerprint)",
    // Whom nobody looks for.
    "INSERT INTO things.people (id, email) VALUES (gen_random_uuid(), NULL)",
];

async fn migrate(pool: &PgPool) {
    for statement in TABLES {
        run(pool, statement).await;
    }
    for table in ["things.people", "things.letters"] {
        for statement in the_trigger_for(table, LISTED) {
            run(pool, statement).await;
        }
    }
}

/// Runs `statement`, which changes `table`, as somebody does who is in the
/// way of its triggers.
async fn forge(pool: &PgPool, table: &str, statement: String) {
    run(pool, format!("ALTER TABLE {table} DISABLE TRIGGER USER")).await;
    run(pool, statement).await;
    run(pool, format!("ALTER TABLE {table} ENABLE TRIGGER USER")).await;
}

async fn run(pool: &PgPool, statement: impl Into<String>) -> u64 {
    let statement = statement.into();
    let done = sqlx::query(AssertSqlSafe(statement.clone()))
        .execute(pool)
        .await;
    done.unwrap_or_else(|error| panic!("{statement}: {error}"))
        .rows_affected()
}

/// An instance of its own.
async fn instance(pool: &PgPool, mode: EncryptionMode) -> ModuleKeys {
    module_keys(pool, "things", LISTED, mode).await
}

/// Signs somebody up with `email`, as an adapter does. `None` where somebody
/// has it already.
async fn sign_up(pool: &PgPool, keys: &ModuleKeys, email: &str) -> Option<Uuid> {
    sign_up_slowly(pool, keys, email, Duration::ZERO).await
}

/// As [`sign_up`], which does something else for a while before it writes.
async fn sign_up_slowly(
    pool: &PgPool,
    keys: &ModuleKeys,
    email: &str,
    pause: Duration,
) -> Option<Uuid> {
    let id = Uuid::now_v7();
    let mut tx = pool.begin().await.expect("begin");
    let claimed = keys.claim(&mut tx, &EMAIL, id, email).await;
    let claimed = claimed.expect("an answer")?;
    if !pause.is_zero() {
        tokio::time::sleep(pause).await;
    }
    match save_person(&mut tx, &claimed, id, email).await {
        Ok(()) => {
            tx.commit().await.expect("commit");
            Some(id)
        }
        Err(error) => {
            let error = error.as_database_error().expect("an answer");
            assert!(error.is_unique_violation(), "{error}");
            None
        }
    }
}

/// Writes a person's row, new or not, with the address that was claimed.
async fn save_person(
    conn: &mut PgConnection,
    claimed: &Claimed,
    id: Uuid,
    email: &str,
) -> sqlx::Result<()> {
    let row = claimed.row();
    let email = row.seal_in_place(&EMAIL, email).expect("sealed");
    sqlx::query(
        "INSERT INTO things.people \
             (id, email, encrypted_email, email_fingerprint, key_version) \
         VALUES ($1, $2, $3, $4, $5) \
         ON CONFLICT (id) DO UPDATE SET email = EXCLUDED.email, \
             encrypted_email = EXCLUDED.encrypted_email, \
             email_fingerprint = EXCLUDED.email_fingerprint, key_version = EXCLUDED.key_version",
    )
    .bind(id)
    .bind(email.readable)
    .bind(email.sealed)
    .bind(email.fingerprint)
    .bind(row.version())
    .execute(conn)
    .await?;
    Ok(())
}

async fn send_letter(pool: &PgPool, keys: &ModuleKeys, recipient: &str) -> Uuid {
    let id = Uuid::now_v7();
    let sealer = keys.to_write().await.expect("a key to write with");
    let ties = [("kind", Some(b"letter".as_slice()))];
    let row = sealer.row(id).tied_to(&ties);
    let recipient = row.seal_in_place(&RECIPIENT, recipient).expect("sealed");
    sqlx::query("INSERT INTO things.letters VALUES ($1, 'letter', $2, $3, $4, $5)")
        .bind(id)
        .bind(recipient.readable)
        .bind(recipient.sealed)
        .bind(recipient.fingerprint)
        .bind(row.version())
        .execute(pool)
        .await
        .expect("a letter");
    id
}

/// Those that `keys` find.
async fn with_email(keys: &ModuleKeys, email: &str) -> Vec<Uuid> {
    keys.find(&EMAIL, email).await.expect("an answer")
}

async fn letters_to(keys: &ModuleKeys, recipient: &str) -> Vec<Uuid> {
    keys.find(&RECIPIENT, recipient).await.expect("an answer")
}

/// A new version of the key, and every row anew with it.
async fn rotate(keys: &ModuleKeys) -> Renewed {
    keys.new_version().await.expect("a new version");
    let mut renewed = Renewed::default();
    keys.renew(&mut renewed).await.expect("over every row");
    renewed
}

/// The fingerprint of a person's row, and its version.
async fn fingerprint(pool: &PgPool, id: Uuid) -> (Option<Vec<u8>>, Option<i32>) {
    sqlx::query_as("SELECT email_fingerprint, key_version FROM things.people WHERE id = $1")
        .bind(id)
        .fetch_one(pool)
        .await
        .expect("the row")
}

/// The lines that a thread logs.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl Log {
    fn text(&self) -> String {
        let lines = self.0.lock().expect("the lines");
        String::from_utf8_lossy(&lines).into_owned()
    }
}

impl io::Write for Log {
    fn write(&mut self, line: &[u8]) -> io::Result<usize> {
        self.0.lock().expect("the lines").extend_from_slice(line);
        Ok(line.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Keeps what this thread logs until the guard drops.
fn logged() -> (Log, DefaultGuard) {
    // The test binary's own subscriber first: while tracing knows of one
    // alone, it keeps the answer whether that one wants an event.
    drop(TracedErrors::start());
    let log = Log::default();
    let lines = log.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer(move || lines.clone())
        .finish();
    (log, tracing::subscriber::set_default(subscriber))
}

#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn a_row_is_found_by_its_value_whatever_form_it_has(pool: PgPool) {
    migrate(&pool).await;
    let mut people = Vec::new();
    for (mode, email) in [(ON, "on"), (BOTH, "both"), (OFF, "off")] {
        let keys = module_keys(&pool, "things", LISTED, mode).await;
        let id = sign_up(&pool, &keys, email).await.expect("nobody has it");
        people.push((email, id));
        if mode == ON {
            // Now `both` and `off` can be tried beside it.
            assert!(!is_readable_in(&pool, "things.people", email).await);
        }
    }
    let before = Uuid::now_v7();
    let from_before = format!("INSERT INTO things.people (id, email) VALUES ('{before}', 'old')");
    run(&pool, from_before).await;
    people.push(("old", before));

    for mode in [BOTH, OFF] {
        let keys = instance(&pool, mode).await;
        for (email, id) in &people {
            assert_eq!(with_email(&keys, email).await, [*id], "{email} {mode:?}");
            assert_eq!(sign_up(&pool, &keys, email).await, None, "{email} {mode:?}");
        }
        assert!(with_email(&keys, "ON").await.is_empty());
        assert!(with_email(&keys, "").await.is_empty());
    }
    // Does not start while there are readable ones, which do not count then.
    let keys = unread_module_keys(&pool, "things", LISTED);
    for (email, id) in &people {
        let counts = ["on", "both"].contains(email);
        let expected = if counts { vec![*id] } else { Vec::new() };
        assert_eq!(with_email(&keys, email).await, expected, "{email}");
    }
}

/// As an instance of a release without encryption does, while `both`: it
/// knows of the readable column alone.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn a_value_that_a_release_before_changed_or_took_away_does_not_come_back(pool: PgPool) {
    const BOB: &str = "bob@example.com";
    migrate(&pool).await;
    let both = instance(&pool, BOTH).await;
    let hers = sign_up(&pool, &both, ADA).await.expect("nobody has it");
    let his = sign_up(&pool, &both, BOB).await.expect("nobody has it");
    for (id, value) in [(hers, format!("'{EVE}'")), (his, "NULL".to_owned())] {
        let changed = format!("UPDATE things.people SET email = {value} WHERE id = '{id}'");
        run(&pool, changed).await;
    }
    let traced = TracedErrors::start();
    let is_so = async |keys: &ModuleKeys| {
        assert_eq!(with_email(keys, EVE).await, [hers]);
        assert!(with_email(keys, ADA).await.is_empty());
        assert!(with_email(keys, BOB).await.is_empty());
    };

    for keys in [&both, &instance(&pool, OFF).await] {
        is_so(keys).await;
    }

    assert_eq!(rotate(&both).await.left_out(), 0);
    is_so(&instance(&pool, ON).await).await;
    assert_eq!(traced.events(), [], "nobody did anything wrong");
    let again = sign_up(&pool, &both, ADA).await;
    assert!(again.is_some(), "whose address nobody has any more");
}

/// Whoever can write to the table would else have an address of their own on
/// somebody's account as soon as an operator sets `both`.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn where_a_row_holds_two_values_none_counts_while_both(pool: PgPool) {
    migrate(&pool).await;
    let hers = sign_up(&pool, &instance(&pool, ON).await, ADA).await;
    let hers = hers.expect("nobody has it");
    let planted = format!("UPDATE things.people SET email = '{EVE}' WHERE id = '{hers}'");
    forge(&pool, "things.people", planted).await;
    let both = instance(&pool, BOTH).await;
    let traced = TracedErrors::start();

    for value in [ADA, EVE] {
        assert!(with_email(&both, value).await.is_empty(), "{value}");
    }

    let events = traced.events();
    assert_eq!(events.len(), 2, "{events:?}");
    for event in &events {
        assert!(event.message.starts_with("a row was left out"));
        assert_eq!(event.fields["row"], hers.to_string());
        assert!(!format!("{event:?}").contains('@'), "{event:?}");
    }
    let left = rotate(&both).await.left;
    let [left] = &left[..] else {
        panic!("{left:?}");
    };
    assert_eq!(left.row, hers);
    assert!(left.to_string().contains("is not the text"), "{left}");
    // What only `on` goes by is still hers.
    assert_eq!(with_email(&instance(&pool, ON).await, ADA).await, [hers]);
}

#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn all_rows_are_found_in_any_letter_case_page_by_page(pool: PgPool) {
    migrate(&pool).await;
    for mode in [ON, BOTH, OFF] {
        run(&pool, "DELETE FROM things.letters").await;
        let keys = instance(&pool, mode).await;
        let mut hers = Vec::new();
        for number in 0..2 * PAGE + 1 {
            let typed = ["ada@example.com", "Ada@Example.com", "ADA@EXAMPLE.COM"][number % 3];
            hers.push(send_letter(&pool, &keys, typed).await);
            send_letter(&pool, &keys, EVE).await;
        }

        assert_eq!(letters_to(&keys, "aDA@example.com").await, hers, "{mode:?}");
        assert_eq!(letters_to(&keys, "Eve@example.com").await.len(), hers.len());
        assert!(letters_to(&keys, "ada@example").await.is_empty());
        // What is tied to its value counts here too, unless none has to open.
        let moved =
            |letter: Uuid| format!("UPDATE things.letters SET kind = 'x' WHERE id = '{letter}'");
        forge(&pool, "things.letters", moved(hers[0])).await;
        let left = if mode == OFF { &hers } else { &hers[1..] };
        assert_eq!(letters_to(&keys, ADA).await, left, "{mode:?}");
        // Where a release from before changes it, one that is readable too
        // is found by that.
        run(&pool, moved(hers[1])).await;
        let left = if mode == ON { &hers[2..] } else { left };
        assert_eq!(letters_to(&keys, ADA).await, left, "{mode:?}");
    }
}

/// The second of the two rules: an instance hears of a new version within a
/// minute, and the rows have it at once.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn an_instance_that_has_not_heard_of_a_new_key_finds_the_rows_that_have_it(pool: PgPool) {
    migrate(&pool).await;
    let operator = instance(&pool, ON).await;
    let person = sign_up(&pool, &operator, ADA).await.expect("free");
    let letter = send_letter(&pool, &operator, ADA).await;
    let mut all = Vec::new();
    for mode in [ON, BOTH, OFF] {
        all.push((
            mode,
            instance(&pool, mode).await,
            instance(&pool, mode).await,
        ));
    }

    assert_eq!(rotate(&operator).await.left_out(), 0);

    for (mode, reader, writer) in all {
        assert_eq!(with_email(&reader, ADA).await, [person], "{mode:?}");
        assert_eq!(letters_to(&reader, ADA).await, [letter], "{mode:?}");
        assert_eq!(sign_up(&pool, &writer, ADA).await, None, "{mode:?}");
        // And writes with it from now on.
        let written = sign_up(&pool, &writer, &format!("{mode:?}")).await;
        let (_, version) = fingerprint(&pool, written.expect("free")).await;
        assert_eq!(version, Some(if mode == OFF { 0 } else { 2 }));
    }
}

/// The first of the two rules, where the two write with different versions,
/// so that no index would see that it is one address.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn who_claims_a_value_waits_for_who_claimed_it_before(pool: PgPool) {
    migrate(&pool).await;
    let (first, second) = (instance(&pool, ON).await, instance(&pool, ON).await);
    for is_kept in [true, false] {
        let email = format!("{is_kept}@example.com");
        let id = Uuid::now_v7();
        let mut tx = pool.begin().await.expect("begin");
        let claimed = first.claim(&mut tx, &EMAIL, id, &email).await;
        let claimed = claimed.expect("an answer").expect("free");
        save_person(&mut tx, &claimed, id, &email)
            .await
            .expect("saved");
        second.new_version().await.expect("a new version");

        let signed_up = {
            let (pool, second, email) = (pool.clone(), second.clone(), email.clone());
            tokio::spawn(async move { sign_up(&pool, &second, &email).await })
        };
        let waits = "SELECT EXISTS (SELECT 1 FROM pg_locks WHERE locktype = 'advisory' \
                     AND NOT granted AND database = (SELECT oid FROM pg_database \
                                                     WHERE datname = current_database()))";
        while !sqlx::query_scalar::<_, bool>(waits)
            .fetch_one(&pool)
            .await
            .expect("the locks")
        {
            assert!(!signed_up.is_finished(), "it does not wait");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        // Somebody else is not held up.
        let other = format!("another-{email}");
        assert!(sign_up(&pool, &second, &other).await.is_some());
        if is_kept {
            tx.commit().await.expect("commit");
        } else {
            tx.rollback().await.expect("rollback");
        }

        let signed_up = signed_up.await.expect("an answer");
        assert_eq!(signed_up.is_some(), !is_kept);
        assert_eq!(with_email(&first, &email).await.len(), 1);
        assert_eq!(with_email(&first, &email).await[0] == id, is_kept);
    }
}

#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn a_unique_value_is_written_only_as_it_was_claimed(pool: PgPool) {
    const NUMBER: EncryptedColumn = EncryptedColumn::new("things.accounts", "encrypted_number")
        .in_place_of("number")
        .unique_by("number_fingerprint", Same::Exact);
    const LONGER: &[EncryptedColumn] = &[EMAIL, RECIPIENT, NUMBER];
    migrate(&pool).await;
    for mode in [ON, BOTH, OFF] {
        instance(&pool, mode).await;
        // A start would look for the table of the numbers, which nobody
        // writes to here.
        let encryption = Encryption::for_tests().with_mode(mode);
        let keys = ModuleKeys::unread("things", pool.clone().into(), LONGER, &encryption);
        let (ada, eve) = (format!("ada {mode:?}"), format!("eve {mode:?}"));
        let id = sign_up(&pool, &keys, &ada).await.expect("free");
        let unclaimed = keys.to_write().await.expect("a key");
        let mut tx = pool.begin().await.expect("begin");
        // Its own again, as where its name is what changes.
        let claimed = keys.claim(&mut tx, &EMAIL, id, &ada).await;
        let claimed = claimed.expect("an answer").expect("it has it already");

        for refused in [
            unclaimed.row(id).seal_in_place(&EMAIL, &ada),
            claimed.row().seal_in_place(&EMAIL, &eve),
            claimed.row().seal_in_place(&NUMBER, &ada),
        ] {
            let why = reason(&refused.expect_err("not what was claimed"));
            assert!(why.contains("was not claimed for this row"), "{why}");
            assert!(!why.contains(&ada) && !why.contains(&eve));
        }
        let ties = [("kind", None)];
        let row = claimed.row().tied_to(&ties);
        row.seal_in_place(&EMAIL, &ada).expect("claimed");
        row.seal_in_place(&RECIPIENT, &eve)
            .expect("what is not unique needs no claim");

        // An address changes as a new one is taken.
        let claimed = keys.claim(&mut tx, &EMAIL, id, &eve).await;
        let claimed = claimed.expect("an answer").expect("free");
        save_person(&mut tx, &claimed, id, &eve)
            .await
            .expect("saved");
        tx.commit().await.expect("commit");
        assert_eq!(with_email(&keys, &eve).await, [id]);
        assert!(with_email(&keys, &ada).await.is_empty());
        assert!(!format!("{claimed:?}").contains(&eve));

        let mut tx = pool.begin().await.expect("begin");
        let error = keys.claim(&mut tx, &RECIPIENT, id, &ada).await;
        let why = reason(&error.expect_err("many letters may go to one"));
        assert!(why.contains("say `unique_by`"), "{why}");
    }
}

/// The trial of #461. Three instances sign up the same address at the same
/// moment, and one of them signs up another that is there already, while an
/// operator changes the key without a pause, and somebody looks for those
/// that are there. Without the first of the two rules, some addresses have
/// two rows; without the second, some that are there are not found. The
/// unique index sees neither: the fingerprints are those of two versions.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn an_address_has_one_row_and_is_found_all_the_while_that_the_key_changes(pool: PgPool) {
    const ADDRESSES: usize = 150;
    migrate(&pool).await;
    let mut instances = Vec::new();
    for _ in 0..5 {
        instances.push(instance(&pool, ON).await);
    }
    // The last that signs up looks as well, and so hears of each new key long
    // before the two others do.
    let (signs_up, looks_too) = (&instances[..3], &instances[2..]);
    let known: Arc<Mutex<Vec<(String, Uuid)>>> = Arc::default();
    let is_done = Arc::new(AtomicBool::new(false));

    let operator = instance(&pool, ON).await;
    let changed = tokio::spawn({
        let is_done = Arc::clone(&is_done);
        async move {
            let (mut changes, mut left) = (0, 0);
            while !is_done.load(Ordering::SeqCst) {
                left += rotate(&operator).await.left_out();
                changes += 1;
            }
            (changes, left)
        }
    });
    let looks = Arc::new(AtomicUsize::new(0));
    let looked: Vec<_> = looks_too
        .iter()
        .cloned()
        .map(|keys| {
            let (known, is_done, looks) = (known.clone(), is_done.clone(), looks.clone());
            tokio::spawn(async move {
                let mut missed = Vec::new();
                while !is_done.load(Ordering::SeqCst) {
                    let look = looks.fetch_add(1, Ordering::SeqCst);
                    let one = {
                        let known = known.lock().expect("the known ones");
                        known.get(look % known.len().max(1)).cloned()
                    };
                    if let Some((email, id)) = one {
                        let found = with_email(&keys, &email).await;
                        if found != [id] {
                            missed.push((email, found.len()));
                        }
                    }
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
                missed
            })
        })
        .collect();

    let address = |number: usize| format!("{number}@example.com");
    for number in 0..ADDRESSES {
        // Each looks while the one before is still busy, so that a new key
        // comes in between now and then.
        let signed_up: Vec<_> = signs_up
            .iter()
            .zip([0, 2, 4])
            .map(|(keys, start)| {
                let (pool, keys, email) = (pool.clone(), keys.clone(), address(number));
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(start)).await;
                    sign_up_slowly(&pool, &keys, &email, Duration::from_millis(6)).await
                })
            })
            .collect();
        let mut rows = Vec::new();
        for signed_up in signed_up {
            let id = signed_up.await.expect("an answer");
            rows.extend(id.map(|id| (address(number), id)));
        }
        let again = address(number / 2);
        let id = sign_up(&pool, &signs_up[number % 3], &again).await;
        rows.extend(id.map(|id| (again, id)));
        known.lock().expect("the known ones").extend(rows);
    }
    is_done.store(true, Ordering::SeqCst);
    let (changes, left) = changed.await.expect("each change of the key");
    let mut missed = Vec::new();
    for looked in looked {
        missed.extend(looked.await.expect("the looks"));
    }

    let known = known.lock().expect("the known ones").clone();
    let looks = looks.load(Ordering::SeqCst);
    println!(
        "{changes} changes of the key, {looks} looks of which {} missed, {} rows for {ADDRESSES}",
        missed.len(),
        known.len()
    );
    assert!(changes > 10, "the key has changed {changes} times");
    assert!(looks > ADDRESSES, "{looks} looks");
    assert_eq!(known.len(), ADDRESSES, "somebody signed up twice");
    assert_eq!(missed, [], "known addresses that were not found");
    assert_eq!(left, 0, "rows that could not get the new key");
}

#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn what_may_be_there_is_never_said_not_to_be(pool: PgPool) {
    migrate(&pool).await;
    let with = |mode, key: &str, previous: &[&str]| {
        Encryption::new(&EncryptionConfig {
            mode,
            key: Some(key.to_owned()),
            previous_keys: previous.iter().map(|&key| key.to_owned()).collect(),
        })
        .expect("root keys that will do")
    };
    let (old, new) = (
        "the old root key of 32 bytes....",
        "the new root key of 32 bytes....",
    );
    let start = async |encryption| {
        ModuleKeys::start("things", pool.clone().into(), LISTED, &encryption)
            .await
            .expect("it starts")
    };
    let lags = [
        start(with(ON, old, &[])).await,
        start(with(BOTH, old, &[])).await,
    ];
    let knows_both = start(with(ON, new, &[old])).await;
    rotate(&knows_both).await;
    sign_up(&pool, &knows_both, ADA).await.expect("free");

    // An instance that was not told of the new root key.
    for keys in lags {
        let why = reason(&keys.find(&EMAIL, ADA).await.expect_err("it cannot know"));
        assert!(
            why.starts_with("APP_ENCRYPTION_KEY is not the key"),
            "{why}"
        );
        let mut tx = pool.begin().await.expect("begin");
        let claimed = keys.claim(&mut tx, &EMAIL, Uuid::now_v7(), ADA).await;
        assert!(claimed.is_err(), "nor give the address to somebody else");
    }
}

/// As where the root key that locked it was thrown away: rows that need it
/// do not count, or cannot be read.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn a_retired_version_that_nothing_opens_keeps_no_row_from_being_found(pool: PgPool) {
    migrate(&pool).await;
    let ada = sign_up(&pool, &instance(&pool, ON).await, ADA).await;
    let ada = ada.expect("free");
    rotate(&instance(&pool, ON).await).await;
    let lost = RootKeys::random().lock("things", 1, Standing::Retired, &DataSecret::random());
    let retired = "UPDATE things.data_keys SET retired_at = now(), locked_key = $1 \
                   WHERE version = 1";
    let retired = sqlx::query(retired).bind(lost).execute(&pool).await;
    assert_eq!(retired.expect("retired").rows_affected(), 1);

    for mode in [ON, BOTH, OFF] {
        let keys = instance(&pool, mode).await;
        assert_eq!(with_email(&keys, ADA).await, [ada], "{mode:?}");
        assert_eq!(sign_up(&pool, &keys, ADA).await, None, "{mode:?}");
        assert!(with_email(&keys, EVE).await.is_empty(), "{mode:?}");
    }
}

/// `off` for good, with the root key thrown away.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn an_instance_without_a_root_key_finds_what_is_readable(pool: PgPool) {
    migrate(&pool).await;
    let on = instance(&pool, ON).await;
    let id = sign_up(&pool, &on, ADA).await.expect("free");
    let off = instance(&pool, OFF).await;
    assert_eq!(rotate(&off).await.rows, 1);
    assert_eq!(fingerprint(&pool, id).await, (None, Some(0)));

    let without = Encryption::new(&EncryptionConfig {
        mode: OFF,
        key: None,
        previous_keys: Vec::new(),
    });
    let without = without.expect("it needs none");
    let keys = ModuleKeys::start("things", pool.clone().into(), LISTED, &without).await;
    let keys = keys.expect("it starts");

    assert_eq!(with_email(&keys, ADA).await, [id]);
    assert_eq!(sign_up(&pool, &keys, ADA).await, None);
    let other = sign_up(&pool, &keys, EVE).await.expect("free");
    assert_eq!(with_email(&keys, EVE).await, [other]);
}

#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn a_new_key_makes_new_fingerprints_and_off_takes_them_away(pool: PgPool) {
    migrate(&pool).await;
    let on = instance(&pool, ON).await;
    let ada = sign_up(&pool, &on, ADA).await.expect("free");
    let letter = send_letter(&pool, &on, ADA).await;
    let (old, _) = fingerprint(&pool, ada).await;

    for (mode, version) in [(ON, 2), (BOTH, 3), (OFF, 0), (BOTH, 4), (ON, 5)] {
        // A start with `on` stops while there are readable ones.
        let keys = match mode {
            ON => unread_module_keys(&pool, "things", LISTED),
            _ => instance(&pool, mode).await,
        };
        let renewed = rotate(&keys).await;

        assert_eq!((renewed.rows, renewed.left_out()), (2, 0), "{mode:?}");
        let (new, on_version) = fingerprint(&pool, ada).await;
        assert_eq!(on_version, Some(version));
        assert_eq!(new.is_none(), mode == OFF);
        assert_ne!(new, old);
        assert_eq!(with_email(&keys, ADA).await, [ada], "{mode:?}");
        assert_eq!(letters_to(&keys, ADA).await, [letter], "{mode:?}");
        let mut again = Renewed::default();
        keys.renew(&mut again).await.expect("over every row");
        assert_eq!(again, Renewed::default(), "nothing is left to do");
    }
    // The workers do the same.
    let keys = instance(&pool, ON).await;
    keys.new_version().await.expect("a new version");
    assert_eq!(keys.tend(&|| false).await.expect("tended").rows, 2);
    assert_eq!(with_email(&instance(&pool, ON).await, ADA).await, [ada]);
}

/// Whoever can write to the database can keep somebody from signing in, as
/// they can by deleting the row. This ends with the next change of the key.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn a_wrong_fingerprint_is_put_right_with_the_key_and_named(pool: PgPool) {
    migrate(&pool).await;
    let on = instance(&pool, ON).await;
    let ada = sign_up(&pool, &on, ADA).await.expect("free");
    let eve = sign_up(&pool, &on, EVE).await.expect("free");
    let (hers, _) = fingerprint(&pool, eve).await;
    run(&pool, "UPDATE things.people SET email_fingerprint = NULL").await;
    sqlx::query("UPDATE things.people SET email_fingerprint = $1 WHERE id = $2")
        .bind(hers)
        .bind(ada)
        .execute(&pool)
        .await
        .expect("an admin's row with Eve's fingerprint");
    assert!(with_email(&on, EVE).await.is_empty());
    assert!(with_email(&on, ADA).await.is_empty());
    let traced = TracedErrors::start();

    let renewed = rotate(&on).await;

    assert_eq!((renewed.rows, renewed.left_out()), (2, 0));
    assert_eq!(with_email(&on, ADA).await, [ada]);
    assert_eq!(with_email(&on, EVE).await, [eve]);
    let events = traced.events();
    let [event] = events.as_slice() else {
        panic!("one row had a wrong one: {events:?}");
    };
    assert!(event.message.contains("it is put right"), "{event:?}");
    assert_eq!(event.fields["row"], ada.to_string());
    assert!(!format!("{event:?}").contains('@'));
}

/// `keys check` names a row that nothing finds by its value, or that takes the
/// place of another's.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn a_row_that_nothing_finds_by_its_value_is_named(pool: PgPool) {
    const NONE: &str = "has no fingerprint";
    const OTHER: &str = "has a fingerprint that is not its own";
    migrate(&pool).await;
    let on = instance(&pool, ON).await;
    let both = instance(&pool, BOTH).await;
    let people = async |keys: &ModuleKeys, whose: &str| {
        let mut ids = Vec::new();
        for name in ["ada", "eve", "bob"] {
            let email = format!("{name}@{whose}.example.com");
            ids.push(sign_up(&pool, keys, &email).await.expect("free"));
        }
        <[Uuid; 3]>::try_from(ids).expect("three")
    };
    let [_, eve, bob] = people(&on, "on").await;
    let [_, retyped, taken] = people(&both, "both").await;
    let letter = send_letter(&pool, &on, "Ada@Example.com").await;
    let check = async |mode| {
        let mut checked = Checked::default();
        let keys = instance(&pool, mode).await;
        keys.check_rows(&mut checked).await.expect("over every row");
        checked
    };
    for (mode, readable) in [(ON, 3), (BOTH, 0), (OFF, 0)] {
        let checked = check(mode).await;
        assert_eq!(checked.do_not_count(), 0, "{:?}", checked.broken);
        assert_eq!(
            (checked.rows, checked.unprotected),
            (8, readable),
            "{mode:?}"
        );
    }

    let nobody = Uuid::now_v7();
    for changed in [
        format!("UPDATE things.people SET email_fingerprint = '\\x00' WHERE id = '{eve}'"),
        format!("UPDATE things.people SET email_fingerprint = '\\x01' WHERE id = '{retyped}'"),
        format!("INSERT INTO things.people (id, email_fingerprint) VALUES ('{nobody}', '\\x02')"),
        format!(
            "UPDATE things.letters SET recipient_fingerprint = \
                 (SELECT email_fingerprint FROM things.people WHERE id = '{bob}') \
             WHERE id = '{letter}'"
        ),
    ] {
        assert_eq!(run(&pool, changed).await, 1);
    }
    // Looked at by instances that started before it was gone.
    let started = [&on, &both, &instance(&pool, OFF).await].map(Clone::clone);
    for id in [bob, taken] {
        let gone = "UPDATE things.people SET email_fingerprint = NULL WHERE id = ";
        assert_eq!(run(&pool, format!("{gone}'{id}'")).await, 1);
    }

    for (keys, mode) in started.iter().zip([ON, BOTH, OFF]) {
        let mut checked = Checked::default();
        keys.check_rows(&mut checked).await.expect("over every row");

        let named = checked
            .broken
            .iter()
            .map(|broken| (broken.row, broken.to_string()));
        let named: std::collections::BTreeMap<_, _> = named.collect();
        let mut expected = vec![
            (eve, OTHER),
            (retyped, OTHER),
            (nobody, OTHER),
            (letter, OTHER),
            (bob, NONE),
        ];
        if mode == ON {
            expected.push((taken, NONE));
        }
        assert_eq!(named.len(), expected.len(), "{mode:?}: {named:?}");
        for (id, why) in expected {
            let said = named.get(&id).unwrap_or_else(|| panic!("{mode:?} {why}"));
            assert!(said.contains(why), "{mode:?}: {said}");
            assert!(said.contains("nothing finds"), "{mode:?}: {said}");
        }
        // One with a readable value beside it is found by that.
        assert_eq!(checked.unprotected, 1, "{mode:?}");
    }
    let renewed = rotate(&on).await;
    assert_eq!(renewed.left_out(), 0, "{:?}", renewed.left);
    assert_eq!(check(ON).await.do_not_count(), 0);
}

/// Whoever takes a row's version away takes its value from everybody, and
/// nothing makes that worse: put back, the version opens it again.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn a_value_whose_row_names_no_version_is_named_and_stays_as_it_is(pool: PgPool) {
    migrate(&pool).await;
    let on = instance(&pool, ON).await;
    let hers = sign_up(&pool, &on, ADA).await.expect("nobody has it");
    for (version, mode) in ["NULL", "0", "-1"]
        .iter()
        .flat_map(|version| [ON, BOTH, OFF].map(|mode| (version, mode)))
    {
        run(
            &pool,
            format!("UPDATE things.people SET key_version = {version} WHERE id = '{hers}'"),
        )
        .await;
        let keys = instance(&pool, mode).await;

        let mut checked = Checked::default();
        keys.check_rows(&mut checked).await.expect("over every row");
        let mut renewed = Renewed::default();
        keys.renew(&mut renewed).await.expect("over every row");

        assert_eq!(renewed.rows, 0, "{version} {mode:?}");
        for named in [&checked.broken, &renewed.left] {
            let [named] = &named[..] else {
                panic!("{version} {mode:?}: {named:?}");
            };
            assert_eq!((named.row, named.counts_until_on), (hers, false));
            assert!(named.to_string().contains("names no version"), "{named}");
        }
        assert!(
            with_email(&keys, ADA).await.is_empty(),
            "{version} {mode:?}"
        );
    }
    run(
        &pool,
        "UPDATE things.people SET key_version = 1 WHERE email_fingerprint IS NOT NULL",
    )
    .await;
    assert_eq!(with_email(&on, ADA).await, [hers]);
}

/// It is in the way of the row whose fingerprint it is once `on` is set.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn while_off_a_fingerprint_beside_a_readable_value_is_taken_away(pool: PgPool) {
    migrate(&pool).await;
    let on = instance(&pool, ON).await;
    let hers = sign_up(&pool, &on, ADA).await.expect("nobody has it");
    let (hers, _) = fingerprint(&pool, hers).await;
    run(&pool, "DELETE FROM things.people").await;
    let off = instance(&pool, OFF).await;
    let his = sign_up(&pool, &off, EVE).await.expect("nobody has it");
    let planted = sqlx::query("UPDATE things.people SET email_fingerprint = $1 WHERE id = $2");
    planted
        .bind(hers)
        .bind(his)
        .execute(&pool)
        .await
        .expect("planted");
    let check = async || {
        let mut checked = Checked::default();
        off.check_rows(&mut checked).await.expect("over every row");
        checked
            .broken
            .iter()
            .map(|broken| broken.counts_until_on)
            .collect::<Vec<_>>()
    };
    assert_eq!(check().await, [true], "it is found by its readable value");

    let renewed = rotate(&off).await;

    assert_eq!((renewed.rows, renewed.left_out()), (1, 0));
    assert_eq!(fingerprint(&pool, his).await, (None, Some(0)));
    assert!(check().await.is_empty());
    assert_eq!(
        rotate(&off).await,
        Renewed::default(),
        "nothing is left to do"
    );
}

/// As where somebody signed up again while their row could not be found.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn two_rows_with_one_unique_value_keep_no_other_from_its_new_key(pool: PgPool) {
    migrate(&pool).await;
    let on = instance(&pool, ON).await;
    let mut all = vec![sign_up(&pool, &on, ADA).await.expect("free")];
    let changed = sign_up(&pool, &on, EVE).await.expect("free");
    let hidden = "UPDATE things.people SET email_fingerprint = '\\x00' WHERE id = ";
    run(&pool, format!("{hidden}'{}'", all[0])).await;
    let twice = sign_up(&pool, &on, ADA).await.expect("not found");
    for number in 0..5 {
        let email = format!("{number}@example.com");
        all.push(sign_up(&pool, &on, &email).await.expect("free"));
    }

    run(
        &pool,
        format!("UPDATE things.people SET encrypted_email = 'eve' WHERE id = '{changed}'"),
    )
    .await;

    let renewed = rotate(&on).await;

    assert_eq!((renewed.rows, renewed.left_out()), (6, 2));
    let left = renewed.left.iter();
    let (other, left): (Vec<_>, Vec<_>) = left.partition(|left| left.row == changed);
    let ([other], [left]) = (other.as_slice(), left.as_slice()) else {
        panic!("each once: {:?}", renewed.left);
    };
    assert_eq!(
        (other.table, left.table),
        ("things.people", "things.people")
    );
    // A pass takes them in no order, so it may be either of the two.
    assert!([all[0], twice].contains(&left.row), "{left}");
    assert_eq!(
        left.to_string(),
        format!(
            "the row {} of things.people cannot be written: another row holds a value of it that \
             one row alone may have, so change or delete one of the two (23505, for \
             people_email_fingerprint_key)",
            left.row
        )
    );
    all.push(twice);
    for id in all {
        let version = if id == left.row { 1 } else { 2 };
        assert_eq!(fingerprint(&pool, id).await.1, Some(version));
    }
    run(
        &pool,
        format!(
            "DELETE FROM things.people WHERE id IN ('{}', '{changed}')",
            left.row
        ),
    )
    .await;
    assert_eq!(rotate(&on).await.left_out(), 0);
}

/// Somebody may have taken it away.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn rows_without_a_fingerprint_get_one_and_the_log_says_how_many(pool: PgPool) {
    const TAKEN: &str = "UPDATE things.people SET email_fingerprint = NULL, key_version = 2";
    const SAID: &str = "rows had no fingerprint to be found by, and get one";
    migrate(&pool).await;
    let on = instance(&pool, ON).await;
    let ada = sign_up(&pool, &on, ADA).await.expect("free");
    sign_up(&pool, &on, EVE).await.expect("free");
    let (log, logs) = logged();
    rotate(&on).await;
    assert!(!log.text().contains(SAID), "{}", log.text());

    assert_eq!(run(&pool, TAKEN).await, 3, "one of them has no address");
    rotate(&on).await;

    let said = format!("{SAID} table=\"things.people\" rows=2\n");
    assert_eq!(log.text().matches(&said).count(), 1, "{}", log.text());
    drop(logs);
    assert_eq!(with_email(&on, ADA).await, [ada]);

    // With `both`, an operator looks at each row, also at one that the newest
    // version has encrypted.
    let both = instance(&pool, BOTH).await;
    rotate(&both).await;
    let taken = format!("UPDATE things.people SET email_fingerprint = NULL WHERE id = '{ada}'");
    run(&pool, taken).await;
    let mut renewed = Renewed::default();
    both.renew(&mut renewed).await.expect("over every row");
    assert_eq!((renewed.rows, renewed.left_out()), (1, 0));
    assert!(fingerprint(&pool, ada).await.0.is_some());

    // With `off`, they get none.
    let (log, logs) = logged();
    run(&pool, "UPDATE things.people SET email_fingerprint = NULL").await;
    assert_eq!(rotate(&instance(&pool, OFF).await).await.rows, 3);
    assert!(!log.text().contains(SAID), "{}", log.text());
    drop(logs);
}

/// As where the column got its fingerprint after it was encrypted.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn no_mode_begins_while_nothing_would_find_a_row(pool: PgPool) {
    migrate(&pool).await;
    let on = instance(&pool, ON).await;
    let start = async |mode| {
        let encryption = Encryption::for_tests().with_mode(mode);
        ModuleKeys::start("things", pool.clone().into(), LISTED, &encryption).await
    };
    // The key encrypted something else in the row, which has no address.
    assert_eq!(
        run(&pool, "UPDATE things.people SET key_version = 1").await,
        1
    );
    for mode in [ON, BOTH, OFF] {
        start(mode).await.expect("nobody looks for it");
    }
    let ada = sign_up(&pool, &on, ADA).await.expect("free");
    run(&pool, "UPDATE things.people SET email_fingerprint = NULL").await;

    for mode in [ON, BOTH, OFF] {
        let error = start(mode).await.expect_err("it would not be found");
        let KeysError::NoFingerprint { column } = error else {
            panic!("{error}");
        };
        assert_eq!(column, EMAIL.full_name());
    }
    assert_eq!(rotate(&on).await.rows, 2);
    assert_eq!(
        with_email(&start(ON).await.expect("it starts"), ADA).await,
        [ada]
    );

    // With a readable value beside it, it is found by that.
    let both = start(BOTH).await.expect("it starts");
    assert_eq!(rotate(&both).await.rows, 2);
    run(&pool, "UPDATE things.people SET email_fingerprint = NULL").await;
    for mode in [BOTH, OFF] {
        assert_eq!(
            with_email(&start(mode).await.expect("it starts"), ADA).await,
            [ada]
        );
    }
    assert!(start(ON).await.is_err());
}

/// Else it would go on for ever, while it holds a connection.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn a_look_ends_where_the_key_never_stops_changing(pool: PgPool) {
    migrate(&pool).await;
    let off = instance(&pool, OFF).await;
    for statement in [
        "ALTER TABLE things.data_keys RENAME TO kept",
        "INSERT INTO things.kept VALUES (gen_random_uuid(), 1, '\\x00', now())",
        "CREATE SEQUENCE things.made",
        "CREATE VIEW things.data_keys AS SELECT nextval('things.made')::integer AS version, \
             locked_key, retired_at FROM things.kept",
    ] {
        run(&pool, statement).await;
    }

    let error = off.find(&EMAIL, ADA).await.expect_err("it gives up");

    assert!(reason(&error).contains("has changed again and again"));
    let looks: i64 = sqlx::query_scalar("SELECT nextval('things.made')")
        .fetch_one(&pool)
        .await
        .expect("how often it looked and read");
    assert_eq!(usize::try_from(looks), Ok(2 * TRIES));
}

#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn nothing_is_found_by_a_column_whose_list_does_not_say_so(pool: PgPool) {
    const PHONE: EncryptedColumn =
        EncryptedColumn::new("things.people", "encrypted_phone").in_place_of("phone");
    const OTHER: EncryptedColumn = PHONE.found_by("phone_fingerprint", Same::Exact);
    const LISTS: [&[EncryptedColumn]; 2] = [&[PHONE], &[EMAIL]];
    migrate(&pool).await;

    for (list, column, why) in [
        (LISTS[0], PHONE, "which has no fingerprint"),
        (LISTS[1], OTHER, "is not on the list of columns"),
    ] {
        let keys = unread_module_keys(&pool, "things", list);
        let error = keys.find(&column, ADA).await.expect_err(why);
        assert!(reason(&error).contains(why), "{error:?}");
        let mut tx = pool.begin().await.expect("begin");
        let claimed = keys.claim(&mut tx, &column, Uuid::now_v7(), ADA).await;
        assert!(reason(&claimed.expect_err(why)).contains(why));
    }
}

/// What `encrypted_columns_are_there` says to the authors of a module's
/// migrations.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn a_module_is_told_what_its_tables_lack_to_find_a_row(pool: PgPool) {
    migrate(&pool).await;
    encrypted_columns_are_there(&pool, "things", LISTED).await;
    let readable = [("letters.kind", "it says nothing of anybody")];
    every_column_has_its_place(&pool, "things", LISTED, &readable).await;

    for (change, lacks) in [
        (
            "ALTER TABLE things.people DROP COLUMN email_fingerprint",
            "things.people has no column email_fingerprint",
        ),
        (
            "ALTER TABLE things.people ALTER COLUMN email_fingerprint TYPE TEXT",
            "things.people.email_fingerprint is text, not bytea",
        ),
        (
            "ALTER TABLE things.people DROP CONSTRAINT people_email_fingerprint_key",
            "things.people has a unique index on email_fingerprint of every row",
        ),
        (
            "ALTER TABLE things.people DROP CONSTRAINT people_email_fingerprint_key; \
             CREATE UNIQUE INDEX ON things.people (email_fingerprint) WHERE key_version > 0",
            "things.people has a unique index on email_fingerprint of every row",
        ),
        (
            "ALTER TABLE things.people DROP CONSTRAINT people_email_fingerprint_key; \
             CREATE UNIQUE INDEX ON things.people (email_fingerprint, key_version)",
            "things.people has a unique index on email_fingerprint of every row",
        ),
        // As it is after `CONCURRENTLY` found two rows with one value.
        (
            "UPDATE pg_index SET indisvalid = FALSE \
             WHERE indexrelid = 'things.people_email_fingerprint_key'::regclass",
            "things.people has a unique index on email_fingerprint of every row",
        ),
        (
            "ALTER TABLE things.people DROP CONSTRAINT people_email_key; \
             CREATE INDEX ON things.people (email)",
            "things.people has a unique index on email of every row",
        ),
        (
            "DROP INDEX things.letters_fingerprint_idx",
            "things.letters has an index on recipient_fingerprint of every row",
        ),
        (
            "DROP INDEX things.letters_recipient_idx; \
             CREATE INDEX ON things.letters (recipient)",
            "things.letters has an index on lower(recipient) of every row",
        ),
        (
            "DROP TRIGGER drop_the_value_before ON things.letters",
            "a release from before writes recipient alone",
        ),
    ] {
        run(&pool, "DROP SCHEMA things CASCADE").await;
        migrate(&pool).await;
        for change in change.split("; ") {
            run(&pool, change).await;
        }

        let pool = pool.clone();
        let check = async move {
            encrypted_columns_are_there(&pool, "things", LISTED).await;
        };
        let refused = tokio::spawn(check).await.expect_err(change).into_panic();

        let said = refused.downcast_ref::<String>().cloned();
        let said = said.or_else(|| refused.downcast_ref::<&str>().map(|&said| said.into()));
        let said = said.expect("a message");
        assert!(said.contains(lacks), "{change}: {said}");
    }
}
