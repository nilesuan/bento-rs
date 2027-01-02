//! On Postgres: what goes over the rows is mostly SQL.

mod check;
mod tied;

use std::{
    slice,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
};

use kernel::{Author, testing::TracedErrors};
use sqlx::{
    AssertSqlSafe, PgPool,
    migrate::{Migration, MigrationType, Migrator},
    postgres::PgPoolOptions,
};

use super::super::*;
use crate::{
    config::EncryptionConfig,
    crypto::{
        Encryption, SignedRow,
        keys::tests::{CHANGES, DATA_KEYS},
    },
    testing::{
        is_readable_in, that_hardly_waits_for_locks, the_trigger_for, with_read_only_reader,
    },
};

/// Took the place of a readable column, and is tied to another.
const TEXT: EncryptedColumn = EncryptedColumn::new("things.notes", "encrypted_text")
    .in_place_of("text")
    .tied_to(&["reader"]);
/// As that one, of a readable column that may be null.
const TITLE: EncryptedColumn =
    EncryptedColumn::new("things.notes", "encrypted_title").in_place_of_nullable("title");
/// Was there encrypted from the first.
const CODE: EncryptedColumn = EncryptedColumn::new("things.notes", "code");
/// In a table with an id of another name.
const PHONE: EncryptedColumn = EncryptedColumn::new("things.phones", "phone").with_id("user_id");
const TEAMS: SignedTable =
    SignedTable::new("things.teams", &["name", "open"]).with_lists(&[MEMBERS]);
const MEMBERS: SignedList = SignedList::new("things.members", "team_id", "user_id");
/// Holds nothing but whose list it is.
const PEOPLE: SignedTable = SignedTable::new("things.people", &[]).with_lists(&[ROLES]);
const ROLES: SignedList = SignedList::new("things.roles", "person_id", "role_id");
const ALL: Protected = Protected {
    encrypted: &[TEXT, TITLE, CODE, PHONE],
    signed: &[TEAMS, PEOPLE],
};
const EVERY_TABLE: [&str; 4] = [
    "things.notes",
    "things.phones",
    "things.teams",
    "things.people",
];

const ON: EncryptionMode = EncryptionMode::On;
const BOTH: EncryptionMode = EncryptionMode::Both;
const OFF: EncryptionMode = EncryptionMode::Off;

async fn migrate(pool: &PgPool) {
    for statement in [
        "CREATE SCHEMA things",
        DATA_KEYS,
        CHANGES,
        "CREATE TABLE things.notes (id UUID PRIMARY KEY, text TEXT NOT NULL DEFAULT '', \
             encrypted_text BYTEA, title TEXT, encrypted_title BYTEA, code BYTEA, \
             reader TEXT, key_version INTEGER)",
        "CREATE INDEX notes_key_version_idx ON things.notes (key_version)",
        "CREATE INDEX notes_text_idx ON things.notes (id) WHERE text <> ''",
        "CREATE INDEX notes_title_idx ON things.notes (id) WHERE title IS NOT NULL",
        "CREATE TABLE things.phones (user_id UUID PRIMARY KEY, phone BYTEA NOT NULL, \
             key_version INTEGER NOT NULL)",
        "CREATE INDEX phones_key_version_idx ON things.phones (key_version)",
        "CREATE TABLE things.teams (id UUID PRIMARY KEY, name TEXT NOT NULL, \
             open BOOLEAN, key_version INTEGER, signature BYTEA)",
        "CREATE INDEX teams_key_version_idx ON things.teams (key_version)",
        "CREATE TABLE things.members (team_id UUID NOT NULL, user_id UUID NOT NULL, \
             PRIMARY KEY (team_id, user_id))",
        "CREATE TABLE things.people (id UUID PRIMARY KEY, key_version INTEGER, signature BYTEA)",
        "CREATE INDEX people_key_version_idx ON things.people (key_version)",
        "CREATE TABLE things.roles (person_id UUID NOT NULL, role_id UUID NOT NULL, \
             PRIMARY KEY (person_id, role_id))",
    ] {
        run(pool, statement).await;
    }
    for statement in the_trigger_for("things.notes", ALL.encrypted) {
        run(pool, statement).await;
    }
}

/// Runs `statement`, which changes `things.notes`, as somebody does who is in
/// the way of its triggers.
async fn forge(pool: &PgPool, statement: String) {
    run(pool, "ALTER TABLE things.notes DISABLE TRIGGER USER").await;
    run(pool, statement).await;
    run(pool, "ALTER TABLE things.notes ENABLE TRIGGER USER").await;
}

async fn run(pool: &PgPool, statement: impl Into<String>) -> u64 {
    let statement = statement.into();
    let done = sqlx::query(AssertSqlSafe(statement.clone()))
        .execute(pool)
        .await;
    done.unwrap_or_else(|error| panic!("{statement}: {error}"))
        .rows_affected()
}

/// An instance of its own, whose root key is this test process's.
async fn instance(pool: &PgPool, mode: EncryptionMode) -> ModuleKeys {
    with_root_keys(pool, &Encryption::for_tests().with_mode(mode)).await
}

async fn with_root_keys(pool: &PgPool, encryption: &Encryption) -> ModuleKeys {
    let database = with_read_only_reader(pool.clone());
    ModuleKeys::start("things", database, ALL, encryption)
        .await
        .expect("it starts")
}

fn encryption(mode: EncryptionMode, key: &str, previous: &[&str]) -> Encryption {
    let previous_keys = previous.iter().map(|&key| key.to_owned()).collect();
    Encryption::new(&EncryptionConfig {
        mode,
        key: Some(key.to_owned()),
        previous_keys,
    })
    .expect("root keys that will do")
}

fn a_root_key() -> String {
    format!("{}{}", Uuid::new_v4(), Uuid::new_v4())
}

/// The key of one more version, and going over every row: the command.
async fn rotate(keys: &ModuleKeys) -> Renewed {
    keys.new_version().await.expect("a new version");
    renew(keys).await
}

async fn renew(keys: &ModuleKeys) -> Renewed {
    let mut renewed = Renewed::default();
    keys.renew(&mut renewed).await.expect("over every row");
    renewed
}

async fn tend(keys: &ModuleKeys) -> Renewed {
    keys.tend(&|| false).await.expect("over what is old")
}

/// Saves a note, as an adapter does.
async fn save_note(pool: &PgPool, keys: &ModuleKeys, text: &str, code: Option<&[u8]>) -> Uuid {
    let id = Uuid::now_v7();
    let sealer = keys.to_write().await.expect("a key to write with");
    let ties = [("reader", Some(b"ada".as_slice()))];
    let row = sealer.row(id).tied_to(&ties);
    let text = row.seal_in_place(&TEXT, text).expect("sealed");
    let code = code.map(|code| row.seal(&CODE, code).expect("sealed"));
    sqlx::query(
        "INSERT INTO things.notes (id, text, encrypted_text, code, reader, key_version) \
         VALUES ($1, $2, $3, $4, 'ada', $5)",
    )
    .bind(id)
    .bind(text.readable)
    .bind(text.sealed)
    .bind(code)
    .bind(row.version())
    .execute(pool)
    .await
    .expect("a note");
    id
}

type Note = (Option<String>, Option<Vec<u8>>);

/// What the row of a note holds.
#[derive(sqlx::FromRow)]
struct NoteRow {
    text: String,
    encrypted_text: Option<Vec<u8>>,
    code: Option<Vec<u8>>,
    reader: String,
    key_version: Option<i32>,
}

/// A note, as an adapter reads it with `keys`.
async fn note(pool: &PgPool, keys: &ModuleKeys, id: Uuid) -> Result<Note, Unopened> {
    let held: NoteRow = sqlx::query_as("SELECT * FROM things.notes WHERE id = $1")
        .bind(id)
        .fetch_one(pool)
        .await
        .expect("the note");
    let opener = keys.to_read([held.key_version]).await.expect("the keys");
    let ties = [("reader", Some(held.reader.as_bytes()))];
    let row = opener.row(id, held.key_version).tied_to(&ties);
    let text = row.open_in_place(&TEXT, held.encrypted_text.as_deref(), Some(&held.text))?;
    let code = held.code.map(|code| row.open(&CODE, &code)).transpose()?;
    Ok((text, code))
}

async fn save_phone(pool: &PgPool, keys: &ModuleKeys, phone: &str) -> Uuid {
    let user = Uuid::now_v7();
    let sealer = keys.to_write().await.expect("a key to write with");
    let row = sealer.row(user);
    sqlx::query("INSERT INTO things.phones (user_id, phone, key_version) VALUES ($1, $2, $3)")
        .bind(user)
        .bind(row.seal(&PHONE, phone.as_bytes()).expect("sealed"))
        .bind(row.version())
        .execute(pool)
        .await
        .expect("a phone");
    user
}

async fn phone(pool: &PgPool, keys: &ModuleKeys, user: Uuid) -> Result<String, Unopened> {
    let (phone, version): (Vec<u8>, i32) =
        sqlx::query_as("SELECT phone, key_version FROM things.phones WHERE user_id = $1")
            .bind(user)
            .fetch_one(pool)
            .await
            .expect("the phone");
    let opener = keys.to_read([version]).await.expect("the keys");
    opener.row(user, version).open_text(&PHONE, &phone)
}

/// Saves a team with its members, as an adapter does.
async fn save_team(pool: &PgPool, keys: &ModuleKeys, name: &str, members: &[Uuid]) -> Uuid {
    let id = Uuid::now_v7();
    let mut team = TEAMS
        .new_row(id, &[("name", &name), ("open", &true)])
        .expect("a team");
    let sealer = keys.to_write().await.expect("a key to write with");
    let mut tx = pool.begin().await.expect("begin");
    sqlx::query("INSERT INTO things.teams (id, name, open) VALUES ($1, $2, true)")
        .bind(id)
        .bind(name)
        .execute(&mut *tx)
        .await
        .expect("a team");
    for member in members {
        team.add(&MEMBERS, *member);
        sqlx::query("INSERT INTO things.members (team_id, user_id) VALUES ($1, $2)")
            .bind(id)
            .bind(member)
            .execute(&mut *tx)
            .await
            .expect("a member");
    }
    let saved = sealer.save_signatures(&mut tx, &TEAMS, &[team]).await;
    saved.expect("signed");
    tx.commit().await.expect("commit");
    id
}

/// A row of `table`, if it counts for `keys`.
async fn signed(
    pool: &PgPool,
    keys: &ModuleKeys,
    table: &SignedTable,
    id: Uuid,
) -> Result<SignedRow, String> {
    let mut tx = pool.begin().await.expect("begin");
    let row = keys.lock(&mut tx, table, id).await;
    let row = row.map_err(|error| format!("{:?}", error.source().map(ToString::to_string)))?;
    row.ok_or_else(|| "there is none".to_owned())
}

/// Gives a person a role, as an adapter does.
async fn give_role(pool: &PgPool, keys: &ModuleKeys, person: Uuid, role: Uuid) {
    let sealer = keys.to_write().await.expect("a key to write with");
    let mut tx = pool.begin().await.expect("begin");
    let row = sealer.lock_or_make(&mut tx, &PEOPLE, person).await;
    let mut row = row.expect("the person's row");
    row.add(&ROLES, role);
    sqlx::query("INSERT INTO things.roles (person_id, role_id) VALUES ($1, $2)")
        .bind(person)
        .bind(role)
        .execute(&mut *tx)
        .await
        .expect("a role");
    let saved = sealer.save_signatures(&mut tx, &PEOPLE, &[row]).await;
    saved.expect("signed");
    tx.commit().await.expect("commit");
}

/// The versions that rows are on, in every table, with how many there are.
async fn on_each(pool: &PgPool) -> Vec<(Option<i32>, i64)> {
    let all = EVERY_TABLE.map(|table| format!("SELECT key_version FROM {table}"));
    sqlx::query_as(AssertSqlSafe(format!(
        "SELECT key_version, count(*) FROM ({}) AS rows GROUP BY key_version ORDER BY 1",
        all.join(" UNION ALL ")
    )))
    .fetch_all(pool)
    .await
    .expect("the rows")
}

/// Everything that the tables of data hold, to see that nothing changed.
async fn everything(pool: &PgPool) -> Vec<String> {
    let mut held = Vec::new();
    for table in EVERY_TABLE {
        let rows = format!("SELECT to_jsonb(stored)::text FROM {table} AS stored ORDER BY 1");
        let rows: Vec<String> = sqlx::query_scalar(AssertSqlSafe(rows))
            .fetch_all(pool)
            .await
            .expect("the rows");
        held.extend(rows);
    }
    held
}

/// Each version: its number, whether it is unused, and whether it is retired.
async fn versions(pool: &PgPool) -> Vec<(i32, bool, bool)> {
    sqlx::query_as(
        "SELECT version, unused_since IS NOT NULL, retired_at IS NOT NULL \
         FROM things.data_keys ORDER BY version",
    )
    .fetch_all(pool)
    .await
    .expect("the versions")
}

/// Lets `time` pass for the instances, and for nothing else.
async fn pass(time: Duration) {
    tokio::time::pause();
    tokio::time::advance(time).await;
    tokio::time::resume();
}

/// Lets an hour pass for the database: what it noted is as much older.
async fn an_hour_in_the_database(pool: &PgPool) {
    run(
        pool,
        "UPDATE things.data_keys SET unused_since = unused_since - INTERVAL '1 hour'",
    )
    .await;
}

/// An hour later, by every clock.
async fn an_hour_later(pool: &PgPool) {
    an_hour_in_the_database(pool).await;
    pass(UNUSED_FOR).await;
}

/// A login that may do what an instance does, and owns nothing. A role is
/// every database's: [`drop_login`] takes it away in the end.
async fn make_login(pool: &PgPool) -> String {
    let login = format!("instances_{}", Uuid::new_v4().simple());
    for statement in [
        format!("CREATE ROLE {login}"),
        format!("GRANT USAGE ON SCHEMA things TO {login}"),
        format!("GRANT ALL ON ALL TABLES IN SCHEMA things TO {login}"),
    ] {
        run(pool, statement).await;
    }
    login
}

/// The connections of `login`, each with this `setting`.
fn connect_as(pool: &PgPool, login: &str, setting: (&str, &str)) -> PgPool {
    let options = (*pool.connect_options()).clone();
    PgPoolOptions::new()
        .max_connections(2)
        .connect_lazy_with(options.options([("role", login), setting]))
}

async fn drop_login(pool: &PgPool, login: &str) {
    run(pool, format!("DROP OWNED BY {login}")).await;
    run(pool, format!("DROP ROLE {login}")).await;
}

/// Why not every table could be gone over.
fn why_not<T: fmt::Debug>(refused: Result<T, AppError>) -> String {
    let refused = refused.expect_err("not every table");
    refused.source().expect("why").to_string()
}

fn reasons(renewed: &Renewed) -> Vec<String> {
    renewed.left.iter().map(ToString::to_string).collect()
}

/// One row of each kind, and what an adapter reads of them.
struct OfEach {
    note: Uuid,
    phone: Uuid,
    team: Uuid,
    person: Uuid,
}

impl OfEach {
    const ROWS: u64 = 4;

    async fn save(pool: &PgPool, keys: &ModuleKeys) -> Self {
        let person = Uuid::now_v7();
        give_role(pool, keys, person, Uuid::from_u128(7)).await;
        Self {
            note: save_note(pool, keys, "a secret", Some(b"4711")).await,
            phone: save_phone(pool, keys, "+63 2 8123 4567").await,
            team: save_team(pool, keys, "Reds", &[person]).await,
            person,
        }
    }

    /// Checks that `keys` read each as it was written.
    async fn is_as_written(&self, pool: &PgPool, keys: &ModuleKeys) {
        let written = (Some("a secret".to_owned()), Some(b"4711".to_vec()));
        assert_eq!(note(pool, keys, self.note).await, Ok(written));
        let number = phone(pool, keys, self.phone).await;
        assert_eq!(number, Ok("+63 2 8123 4567".to_owned()));
        let team = signed(pool, keys, &TEAMS, self.team).await.expect("a team");
        assert!(team.has(&MEMBERS, self.person));
        let person = signed(pool, keys, &PEOPLE, self.person).await;
        assert!(person.expect("a person").has(&ROLES, Uuid::from_u128(7)));
    }
}

#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn a_new_key_takes_every_row_and_each_reads_as_before(pool: PgPool) {
    migrate(&pool).await;
    for (number, mode) in [(1, ON), (2, BOTH)] {
        let (keys, other) = (instance(&pool, mode).await, instance(&pool, mode).await);
        let rows = OfEach::save(&pool, &keys).await;

        let renewed = rotate(&keys).await;

        assert_eq!(renewed.rows, OfEach::ROWS * number, "{mode:?}");
        assert_eq!(renewed.left_out(), 0, "{:?}", renewed.left);
        let newest = i32::try_from(number).expect("small") + 1;
        let rows_in_all = i64::try_from(OfEach::ROWS * number).expect("small");
        assert_eq!(on_each(&pool).await, [(Some(newest), rows_in_all)]);
        // One that has not heard of the new version.
        for keys in [&keys, &other, &instance(&pool, ON).await] {
            rows.is_as_written(&pool, keys).await;
        }
        assert_eq!(renew(&keys).await, Renewed::default(), "once is enough");
    }
}

/// The operator reads who made it and when, and nobody reads the key, nor
/// what else the module records there and may not offer.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn each_new_version_is_among_the_modules_changes(pool: PgPool) {
    migrate(&pool).await;
    let keys = instance(&pool, ON).await;

    assert_eq!(keys.new_version().await.expect("made"), Some(2));
    run(
        &pool,
        "INSERT INTO things.changes (id, changed_at, actor_kind, action, resource) \
         VALUES (gen_random_uuid(), now(), 'system', 'things:DeleteThing', 'urn:bento::things:thing/1')",
    )
    .await;

    let filter = ChangeFilter::default();
    let page = PageRequest::first(10).expect("a page");
    let changes = keys.list_changes(&filter, &page).await.expect("the list");
    let changes = changes.into_items();
    let made: Vec<_> = changes
        .iter()
        .map(|change| (change.by, change.action.as_str(), change.resource.as_str()))
        .collect();
    assert_eq!(
        made,
        [2, 1]
            .map(|version| {
                let key = format!("urn:bento::things:key/{version}");
                (Author::System, "things:MakeKey", key)
            })
            .each_ref()
            .map(|(by, action, key)| (*by, *action, key.as_str()))
    );
    // Without the record, there is no version either.
    run(
        &pool,
        "ALTER TABLE things.changes ADD CHECK (action = '') NOT VALID",
    )
    .await;
    keys.new_version().await.expect_err("it cannot be recorded");
    assert_eq!(versions(&pool).await.len(), 2);
    assert_eq!(
        instance(&pool, OFF).await.new_version().await.expect("off"),
        None,
        "it writes with none"
    );
}

/// Whoever can write to the database would have what they put there made
/// good by the next change of the key.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn what_does_not_count_is_left_as_it_is_and_named(pool: PgPool) {
    migrate(&pool).await;
    let keys = instance(&pool, ON).await;
    let rows = OfEach::save(&pool, &keys).await;
    let moved = save_note(&pool, &keys, "moved", None).await;
    let retold = save_note(&pool, &keys, "retold", None).await;
    let half = save_note(&pool, &keys, "half", Some(b"4711")).await;
    let renamed = save_team(&pool, &keys, "Blues", &[]).await;
    let joined = save_team(&pool, &keys, "Greens", &[]).await;
    let promoted = Uuid::now_v7();
    give_role(&pool, &keys, promoted, Uuid::from_u128(1)).await;
    let (made_up, unsigned, listed) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
    for forged in [
        format!(
            "UPDATE things.notes SET encrypted_text = \
                 (SELECT encrypted_text FROM things.notes WHERE id = '{}') WHERE id = '{moved}'",
            rows.note
        ),
        format!("UPDATE things.notes SET reader = 'mallory' WHERE id = '{retold}'"),
        format!("UPDATE things.notes SET code = '\\x00' WHERE id = '{half}'"),
        format!(
            "INSERT INTO things.notes (id, text, key_version) VALUES ('{made_up}', 'forged', 7)"
        ),
        format!("UPDATE things.teams SET name = 'forged' WHERE id = '{renamed}'"),
        format!("INSERT INTO things.members VALUES ('{joined}', gen_random_uuid())"),
        format!("INSERT INTO things.teams (id, name) VALUES ('{unsigned}', 'forged')"),
        format!("INSERT INTO things.roles VALUES ('{promoted}', gen_random_uuid())"),
        format!("INSERT INTO things.roles VALUES ('{listed}', gen_random_uuid())"),
    ] {
        run(&pool, forged).await;
    }
    let forged = [
        moved, retold, half, renamed, joined, unsigned, promoted, listed,
    ];
    keys.new_version().await.expect_err("a row names version 7");
    run(
        &pool,
        "UPDATE things.notes SET key_version = 1 WHERE key_version = 7",
    )
    .await;
    let named = |table: &str, id: Uuid, why: &str| {
        // By chance, an id may have the code in it.
        let (id, code) = (id.to_string(), "4711");
        let others = why.replace(&id, "");
        assert!(
            !others.contains("forged") && !others.contains(code),
            "{why}"
        );
        why.contains(table) && why.contains(&id)
    };
    let before = everything(&pool).await;

    let renewed = rotate(&keys).await;

    assert_eq!(renewed.rows, OfEach::ROWS);
    rows.is_as_written(&pool, &keys).await;
    let left: BTreeSet<Uuid> = renewed.left.iter().map(|left| left.row).collect();
    assert_eq!(left, forged.into_iter().chain([made_up]).collect());
    for left in &renewed.left {
        assert!(named(left.table, left.row, &left.to_string()), "{left}");
    }
    let after = everything(&pool).await;
    let untouched = before.iter().filter(|row| after.contains(row)).count();
    let in_a_table = forged.len() + 1 - 1;
    assert_eq!(untouched, in_a_table, "each as it was, to the byte");
    // And a worker leaves them as well, and says so.
    let traced = TracedErrors::start();
    let tended = tend(&keys).await;
    assert_eq!(tended.rows, 0);
    assert_eq!(everything(&pool).await, after);
    let events = traced.events();
    assert_eq!(events.len(), 1, "{events:?}");
    assert!(events[0].message.starts_with("rows keep an older version"));
    assert!(!format!("{events:?}").contains("forged"));
    // Not again each minute, unless there is something else to do.
    assert_eq!(tend(&keys).await, Renewed::default());
    pass(RESTS_FOR).await;
    assert_eq!(tend(&keys).await.left_out(), tended.left_out());
}

/// The step before `on`: the operator has looked at what is there.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn while_both_an_operator_takes_every_row_as_it_counts_and_a_worker_does_not(pool: PgPool) {
    migrate(&pool).await;
    let (person, member) = (Uuid::now_v7(), Uuid::now_v7());
    let [text, empty, team] = [Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7()];
    for from_before in [
        format!("INSERT INTO things.notes (id, text, reader) VALUES ('{text}', 'old', 'ada')"),
        format!("INSERT INTO things.notes (id, reader) VALUES ('{empty}', 'ada')"),
        format!("INSERT INTO things.teams (id, name) VALUES ('{team}', 'Reds')"),
        format!("INSERT INTO things.members VALUES ('{team}', '{member}')"),
        format!("INSERT INTO things.roles VALUES ('{person}', '{member}')"),
    ] {
        run(&pool, from_before).await;
    }
    let keys = instance(&pool, BOTH).await;
    let rows = OfEach::save(&pool, &keys).await;
    let changed = save_note(&pool, &keys, "as it was", None).await;
    let lost = save_note(&pool, &keys, "", None).await;
    let planted = save_note(&pool, &keys, "hers", None).await;
    let typed = Uuid::now_v7();
    forge(
        &pool,
        format!("UPDATE things.notes SET text = 'mine' WHERE id = '{planted}'"),
    )
    .await;
    for by_an_old_release in [
        format!("UPDATE things.notes SET text = 'as it is' WHERE id = '{changed}'"),
        format!("UPDATE things.notes SET encrypted_text = '\\x00' WHERE id = '{lost}'"),
        format!(
            "UPDATE things.teams SET name = 'Blues' WHERE id = '{}'",
            rows.team
        ),
        // Or by somebody who knows of versions.
        format!(
            "INSERT INTO things.notes (id, text, reader, key_version) \
             VALUES ('{typed}', 'typed in', 'ada', 1)"
        ),
    ] {
        run(&pool, by_an_old_release).await;
    }
    keys.new_version().await.expect("made");
    let before = on_each(&pool).await;

    let tended = tend(&keys).await;

    // The one's note, phone and roles. Not the team, which was renamed.
    assert_eq!(tended.rows, OfEach::ROWS - 1);
    let left: BTreeSet<Uuid> = tended.left.iter().map(|left| left.row).collect();
    assert_eq!(left, [planted, lost, typed, rows.team].into());
    assert!(
        reasons(&tended)
            .iter()
            .any(|why| why.contains("is not the text"))
    );
    assert_ne!(on_each(&pool).await, before);

    let renewed = renew(&keys).await;

    // What the worker left but for one that nothing opens, and one that holds
    // two texts; and what no version was on: the two notes, the team, and a
    // row for the person.
    assert_eq!(renewed.rows, 2 + 4);
    let left: Vec<Uuid> = renewed.left.iter().map(|left| left.row).collect();
    assert_eq!(left, [lost, planted]);
    run(
        &pool,
        format!("DELETE FROM things.notes WHERE id IN ('{lost}', '{planted}')"),
    )
    .await;

    let on = instance(&pool, ON).await;
    let texts = [
        (text, "old"),
        (changed, "as it is"),
        (typed, "typed in"),
        (rows.note, "a secret"),
    ];
    for (id, expected) in texts {
        let (found, _) = note(&pool, &on, id).await.expect("it counts");
        assert_eq!(found.as_deref(), Some(expected));
    }
    assert_eq!(note(&pool, &on, empty).await, Ok((None, None)));
    for (table, id, list) in [(TEAMS, team, MEMBERS), (PEOPLE, person, ROLES)] {
        let row = signed(&pool, &on, &table, id).await.expect("it counts");
        assert!(row.has(&list, member), "{id}");
    }
    signed(&pool, &on, &TEAMS, rows.team)
        .await
        .expect("renamed");

    // Then `on` takes the readable copies away by itself.
    assert!(is_readable_in(&pool, "things.notes", "a secret").await);
    let emptied = tend(&on).await;
    assert_eq!((emptied.rows, emptied.left_out()), (4, 0));
    for text in ["old", "as it is", "a secret"] {
        assert!(!is_readable_in(&pool, "things.notes", text).await, "{text}");
    }
    let (found, _) = note(&pool, &on, text).await.expect("it counts");
    assert_eq!(found.as_deref(), Some("old"));
    assert_eq!(tend(&on).await, Renewed::default());
}

/// More than one batch of them.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn everybody_without_a_row_is_named_and_gets_one_while_both(pool: PgPool) {
    migrate(&pool).await;
    let on = instance(&pool, ON).await;
    let (known, role) = (Uuid::now_v7(), Uuid::now_v7());
    give_role(&pool, &on, known, role).await;
    let people = BATCH + BATCH + 1;
    let listed = format!(
        "INSERT INTO things.roles SELECT gen_random_uuid(), '{role}' FROM generate_series(1, {people})"
    );
    assert_eq!(
        run(&pool, listed).await,
        u64::try_from(people).expect("a count")
    );

    let named = renew(&on).await;

    assert_eq!(named.rows, 0);
    assert_eq!(named.left_out(), u64::try_from(people).expect("a count"));
    for left in &named.left {
        assert_ne!(left.row, known);
        assert!(
            left.to_string().contains("no row in things.people"),
            "{left}"
        );
    }
    assert_eq!(on_each(&pool).await, [(Some(1), 1)], "and made none");

    let both = renew(&instance(&pool, BOTH).await).await;

    assert_eq!(both.left_out(), 0);
    assert_eq!(both.rows, u64::try_from(people).expect("a count"));
    let people = i64::try_from(people).expect("a count");
    assert_eq!(on_each(&pool).await, [(Some(1), 1 + people)]);
    assert_eq!(renew(&instance(&pool, ON).await).await.left_out(), 0);
}

/// Somebody put it there: Bento counts from 1.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn there_is_no_version_after_the_last_that_a_column_holds(pool: PgPool) {
    migrate(&pool).await;
    let keys = instance(&pool, ON).await;
    let last = "INSERT INTO things.data_keys (id, version, locked_key, created_at, retired_at) \
                VALUES (gen_random_uuid(), 2147483647, 'x', now(), now())";
    run(&pool, last).await;

    let refused = keys.new_version().await.expect_err("there is none");

    let refused = format!("{refused:?}");
    assert!(refused.contains("there is none after it"), "{refused}");
    // Nor at a start that would make the first.
    run(&pool, "DELETE FROM things.data_keys WHERE version = 1").await;
    let encryption = Encryption::for_tests();
    let refused = ModuleKeys::start("things", pool.clone().into(), ALL, &encryption).await;
    let refused = refused.expect_err("there is none").to_string();
    assert!(
        refused.contains("version 2147483647 of the things module's key"),
        "{refused}"
    );
    assert_eq!(run(&pool, "DELETE FROM things.data_keys").await, 1);
}

/// The way back to a release that knows of no encryption.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn while_both_what_was_encrypted_alone_becomes_readable_as_well(pool: PgPool) {
    migrate(&pool).await;
    let rows = OfEach::save(&pool, &instance(&pool, ON).await).await;
    assert!(!is_readable_in(&pool, "things.notes", "a secret").await);
    let both = instance(&pool, BOTH).await;

    rotate(&both).await;

    let text: String = sqlx::query_scalar("SELECT text FROM things.notes")
        .fetch_one(&pool)
        .await
        .expect("the note");
    assert_eq!(text, "a secret");
    rows.is_as_written(&pool, &instance(&pool, ON).await).await;
}

/// A title, as an adapter saves it: `None` for a note without one.
async fn save_title(pool: &PgPool, keys: &ModuleKeys, title: Option<&str>) -> Uuid {
    let id = Uuid::now_v7();
    let sealer = keys.to_write().await.expect("a key to write with");
    let row = sealer.row(id);
    let title = title.map(|title| row.seal_in_place(&TITLE, title).expect("sealed"));
    let (readable, sealed) = title.map_or((None, None), |title| (title.readable, title.sealed));
    sqlx::query(
        "INSERT INTO things.notes (id, title, encrypted_title, reader, key_version) \
         VALUES ($1, $2, $3, 'ada', $4)",
    )
    .bind(id)
    .bind(readable)
    .bind(sealed)
    .bind(row.version())
    .execute(pool)
    .await
    .expect("a note");
    id
}

/// What the row holds for a title: readable, and whether encrypted too.
async fn held_title(pool: &PgPool, id: Uuid) -> (Option<String>, bool) {
    sqlx::query_as("SELECT title, encrypted_title IS NOT NULL FROM things.notes WHERE id = $1")
        .bind(id)
        .fetch_one(pool)
        .await
        .expect("the note")
}

/// A title, as an adapter reads it with `keys`.
async fn title(pool: &PgPool, keys: &ModuleKeys, id: Uuid) -> Result<Option<String>, String> {
    let (readable, sealed, version): (Option<String>, Option<Vec<u8>>, Option<i32>) =
        sqlx::query_as(
            "SELECT title, encrypted_title, key_version FROM things.notes WHERE id = $1",
        )
        .bind(id)
        .fetch_one(pool)
        .await
        .expect("the note");
    let opener = keys.to_read([version]).await.expect("the keys");
    let row = opener.row(id, version);
    row.open_in_place(&TITLE, sealed.as_deref(), readable.as_deref())
        .map_err(|unopened| unopened.to_string())
}

const TITLES: [Option<&str>; 3] = [None, Some(""), Some("a secret")];

/// Where the readable column may be null, a null is no value, and an empty
/// text is one: whatever it was written with, and whatever goes over it.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn a_column_that_may_be_null_goes_from_each_form_to_each(pool: PgPool) {
    migrate(&pool).await;
    for (from, to) in [(BOTH, ON), (ON, BOTH), (BOTH, OFF), (ON, OFF), (OFF, BOTH)] {
        let (writes, goes_over) = (instance(&pool, from).await, instance(&pool, to).await);
        let mut notes = Vec::new();
        for text in TITLES {
            let id = save_title(&pool, &writes, text).await;
            let readable = text.filter(|_| from != ON).map(str::to_owned);
            let held = held_title(&pool, id).await;
            assert_eq!(held, (readable, text.is_some() && from != OFF), "{from:?}");
            notes.push((id, text.map(str::to_owned)));
        }

        // As an operator does, and then nothing is left to do.
        assert_eq!(rotate(&goes_over).await.left, []);
        assert_eq!(renew(&goes_over).await, Renewed::default());

        for (id, text) in &notes {
            let readable = text.clone().filter(|_| to != ON);
            let held = held_title(&pool, *id).await;
            assert_eq!(held, (readable, text.is_some() && to != OFF), "{to:?}");
            for reads in [ON, BOTH, OFF] {
                if (to, reads, text.is_some()) == (OFF, ON, true) {
                    continue;
                }
                let found = title(&pool, &instance_unchecked(&pool, reads).await, *id).await;
                assert_eq!(found.as_ref(), Ok(text), "{from:?} {to:?} {reads:?}");
            }
        }
        run(&pool, "DELETE FROM things.notes").await;
    }
}

/// As [`instance`], which reads although `on` would not start.
async fn instance_unchecked(pool: &PgPool, mode: EncryptionMode) -> ModuleKeys {
    let database = with_read_only_reader(pool.clone());
    let encryption = Encryption::for_tests().with_mode(mode);
    ModuleKeys::unread("things", database, ALL, &encryption)
}

/// The rows that a release before left, and the copies that `both` keeps.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn a_text_from_before_is_encrypted_where_the_column_may_be_null(pool: PgPool) {
    migrate(&pool).await;
    let [empty, told, none] = [Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7()];
    for (id, text) in [(empty, "''"), (told, "'a secret'"), (none, "NULL")] {
        let row =
            format!("INSERT INTO things.notes (id, title, reader) VALUES ('{id}', {text}, 'ada')");
        run(&pool, row).await;
    }
    let both = instance(&pool, BOTH).await;
    // No worker takes what nothing shows that Bento wrote.
    assert_eq!(tend(&both).await, Renewed::default());
    assert_eq!(both.status().await.expect("the status").without, 2);
    let renewed = renew(&both).await;
    assert_eq!(
        (renewed.rows, renewed.left_out()),
        (2, 0),
        "none has no value"
    );
    assert_eq!(both.status().await.expect("the status").without, 0);

    let on = instance(&pool, ON).await;
    let emptied = tend(&on).await;
    assert_eq!((emptied.rows, emptied.left_out()), (2, 0));
    for (id, text) in [(empty, Some("")), (told, Some("a secret")), (none, None)] {
        assert_eq!(held_title(&pool, id).await, (None, text.is_some()));
        let found = title(&pool, &on, id).await;
        assert_eq!(found, Ok(text.map(str::to_owned)));
    }
    assert_eq!(tend(&on).await, Renewed::default());

    // An earlier release beside `both` changes one, and empties another.
    renew(&both).await;
    run(
        &pool,
        format!("UPDATE things.notes SET title = '' WHERE id = '{told}'"),
    )
    .await;
    run(
        &pool,
        format!("UPDATE things.notes SET title = 'told' WHERE id = '{empty}'"),
    )
    .await;
    both.new_version().await.expect("made");
    let tended = tend(&both).await;
    let left: BTreeSet<Uuid> = tended.left.iter().map(|left| left.row).collect();
    assert_eq!(left, [empty, told].into());
    assert!(
        reasons(&tended)
            .iter()
            .all(|why| why.contains("is stored readable"))
    );
    assert_eq!(renew(&both).await.left_out(), 0);
    let on = instance(&pool, ON).await;
    assert_eq!(title(&pool, &on, told).await, Ok(Some(String::new())));
    assert_eq!(title(&pool, &on, empty).await, Ok(Some("told".to_owned())));
}

#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn while_off_every_value_becomes_readable_and_no_row_stays_signed(pool: PgPool) {
    migrate(&pool).await;
    let root = a_root_key();
    let on = with_root_keys(&pool, &encryption(ON, &root, &[])).await;
    let rows = OfEach::save(&pool, &on).await;
    let broken = save_phone(&pool, &on, "+63").await;
    run(
        &pool,
        format!("UPDATE things.phones SET phone = '\\x00' WHERE user_id = '{broken}'"),
    )
    .await;
    let off = with_root_keys(&pool, &encryption(OFF, &root, &[])).await;
    assert_eq!(tend(&off).await, Renewed::default(), "no worker does");

    let renewed = rotate(&off).await;

    assert_eq!(versions(&pool).await.len(), 1, "nothing to encrypt with it");
    assert_eq!((renewed.rows, renewed.left_out()), (OfEach::ROWS, 1));
    assert_eq!(on_each(&pool).await, [(Some(0), 4), (Some(1), 1)]);
    let (text, code, is_gone): (String, Vec<u8>, bool) =
        sqlx::query_as("SELECT text, code, encrypted_text IS NULL FROM things.notes")
            .fetch_one(&pool)
            .await
            .expect("the note");
    assert_eq!(text, "a secret");
    assert_eq!(code, b"4711");
    assert!(is_gone);
    let signatures: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(signature) FROM things.teams) \
              + (SELECT count(signature) FROM things.people)",
    )
    .fetch_one(&pool)
    .await
    .expect("the signatures");
    assert_eq!(signatures, 0);

    // From then on, nothing needs a root key.
    run(&pool, "DELETE FROM things.phones WHERE key_version = 1").await;
    let none = Encryption::new(&EncryptionConfig {
        mode: OFF,
        key: None,
        previous_keys: Vec::new(),
    });
    let without = with_root_keys(&pool, &none.expect("off needs none")).await;
    rows.is_as_written(&pool, &without).await;
}

/// The command, and the worker of each instance.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn several_at_once_write_each_row_once(pool: PgPool) {
    migrate(&pool).await;
    let keys = instance(&pool, ON).await;
    let mut notes = Vec::new();
    for number in 0..40 {
        notes.push(save_note(&pool, &keys, &number.to_string(), None).await);
    }
    // More than a batch, on the version that they were made with.
    let others = i64::try_from(BATCH).expect("small") * 3;
    sqlx::query(
        "INSERT INTO things.notes (id, reader, key_version) \
         SELECT gen_random_uuid(), 'ada', 1 FROM generate_series(1, $1)",
    )
    .bind(others)
    .execute(&pool)
    .await
    .expect("more notes");
    let (one, other) = (instance(&pool, ON).await, instance(&pool, ON).await);
    keys.new_version().await.expect("made");

    let (by_command, by_one, by_other) = tokio::join!(renew(&keys), tend(&one), tend(&other));

    let all = others + 40;
    let written = by_command.rows + by_one.rows + by_other.rows;
    assert_eq!(written, u64::try_from(all).expect("small"));
    assert_eq!(
        by_command.left_out() + by_one.left_out() + by_other.left_out(),
        0
    );
    assert_eq!(on_each(&pool).await, [(Some(2), all)]);
    for (number, id) in notes.into_iter().enumerate() {
        let (text, _) = note(&pool, &keys, id).await.expect("it counts");
        assert_eq!(text, Some(number.to_string()));
    }
}

#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn one_that_is_cut_off_is_gone_on_with(pool: PgPool) {
    migrate(&pool).await;
    let keys = instance(&pool, ON).await;
    let rows = OfEach::save(&pool, &keys).await;
    let others = i64::try_from(BATCH).expect("small") * 3;
    sqlx::query(
        "INSERT INTO things.notes (id, reader, key_version) \
         SELECT gen_random_uuid(), 'ada', 1 FROM generate_series(1, $1)",
    )
    .bind(others)
    .execute(&pool)
    .await
    .expect("more notes");
    keys.new_version().await.expect("made");

    // One is told to stop, and one just ends, wherever it is. It asks before
    // it looks for a batch, and before it writes one.
    let asked = AtomicU32::new(0);
    let stopped = keys
        .tend(&|| asked.fetch_add(1, Ordering::SeqCst) >= 2)
        .await;
    assert_eq!(stopped.expect("it stops").rows, 500);
    assert_eq!(
        versions(&pool).await,
        [(1, false, false), (2, false, false)]
    );
    let mut renewed = Renewed::default();
    let ends = Duration::from_millis(30);
    let ended = tokio::time::timeout(ends, keys.renew(&mut renewed)).await;
    assert!(ended.is_err(), "it was not done yet");

    rotate(&keys).await;
    let all = others + i64::try_from(OfEach::ROWS).expect("small");
    assert_eq!(on_each(&pool).await, [(Some(3), all)]);
    rows.is_as_written(&pool, &keys).await;
}

/// As a worker that sends an email holds it.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn a_row_that_somebody_holds_is_waited_for_by_an_operator_alone(pool: PgPool) {
    migrate(&pool).await;
    let keys = instance(&pool, ON).await;
    let held = save_note(&pool, &keys, "held", None).await;
    let free = save_note(&pool, &keys, "free", None).await;
    keys.new_version().await.expect("made");
    let mut holder = pool.begin().await.expect("begin");
    sqlx::query("SELECT 1 FROM things.notes WHERE id = $1 FOR UPDATE")
        .bind(held)
        .execute(&mut *holder)
        .await
        .expect("held");

    let tended = tend(&keys).await;
    assert_eq!((tended.rows, tended.left_out()), (1, 0), "the other one");
    note(&pool, &keys, free).await.expect("it counts");
    assert_eq!(on_each(&pool).await, [(Some(1), 1), (Some(2), 1)]);
    let used: Vec<bool> = versions(&pool)
        .await
        .iter()
        .map(|(_, unused, _)| *unused)
        .collect();
    assert_eq!(used, [false, false], "it is still on the old one");

    let (renewed, ()) = tokio::join!(renew(&keys), async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        holder.commit().await.expect("done with it");
    });
    assert_eq!((renewed.rows, renewed.left_out()), (1, 0));
    assert_eq!(on_each(&pool).await, [(Some(2), 2)]);
}

/// The time after which nobody writes with the old version, whatever the
/// instance: 10 minutes that it goes by what it has read.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn an_older_version_is_retired_once_no_row_needed_it_for_an_hour(pool: PgPool) {
    migrate(&pool).await;
    let (keys, lagging) = (instance(&pool, ON).await, instance(&pool, ON).await);
    let rows = OfEach::save(&pool, &keys).await;
    keys.new_version().await.expect("made");

    // It has just moved rows off it.
    assert_eq!(tend(&keys).await.rows, OfEach::ROWS);
    assert_eq!(
        versions(&pool).await,
        [(1, false, false), (2, false, false)]
    );
    tend(&keys).await;
    assert_eq!(versions(&pool).await, [(1, true, false), (2, false, false)]);

    // One that has not heard of the new version yet writes with the old.
    an_hour_in_the_database(&pool).await;
    let late = save_note(&pool, &lagging, "late", None).await;
    pass(UNUSED_FOR).await;
    assert_eq!(tend(&keys).await.rows, 1);
    assert_eq!(
        versions(&pool).await,
        [(1, false, false), (2, false, false)]
    );
    tend(&keys).await;
    an_hour_in_the_database(&pool).await;
    tend(&keys).await;
    let retired = |version| versions_retired(&pool, version);
    assert!(
        !retired(1).await,
        "this instance has not looked for an hour"
    );
    run(&pool, "UPDATE things.data_keys SET unused_since = now()").await;
    pass(UNUSED_FOR).await;
    tend(&keys).await;
    assert!(!retired(1).await, "nor has the database's clock seen one");
    let other = instance(&pool, ON).await;
    tend(&other).await;
    an_hour_in_the_database(&pool).await;
    tend(&other).await;
    assert!(
        !retired(1).await,
        "one that has just started asks for its own"
    );

    tend(&keys).await;

    assert_eq!(versions(&pool).await, [(1, true, true), (2, true, false)]);
    rows.is_as_written(&pool, &keys).await;
    note(&pool, &keys, late)
        .await
        .expect("it was moved in time");
    for _ in 0..3 {
        an_hour_later(&pool).await;
        tend(&keys).await;
    }
    assert!(!retired(2).await, "the newest never is");
    instance(&pool, ON)
        .await
        .to_write()
        .await
        .expect("it starts");
}

/// As where somebody has taken the newer ones away by hand.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn the_only_version_in_use_is_never_retired(pool: PgPool) {
    migrate(&pool).await;
    let keys = instance(&pool, ON).await;
    keys.new_version().await.expect("made");
    tend(&keys).await;
    an_hour_later(&pool).await;
    run(&pool, "DELETE FROM things.data_keys WHERE version = 2").await;

    let mut unused = std::mem::take(&mut keys.0.tending.lock().await.unused);
    assert!(unused.contains_key(&1));
    keys.retire(1, false, &mut unused).await.expect("looked");

    assert!(!versions_retired(&pool, 1).await);
}

/// How version 1 is locked now, and what its row holds if `root` locks it
/// anew as `standing`.
async fn locked_as(
    pool: &PgPool,
    opens: &ModuleKeys,
    root: &ModuleKeys,
    standing: Standing,
) -> Vec<u8> {
    let locked: Vec<u8> =
        sqlx::query_scalar("SELECT locked_key FROM things.data_keys WHERE version = 1")
            .fetch_one(pool)
            .await
            .expect("version 1");
    let of = |keys: &ModuleKeys| keys.0.encryption.root.clone().expect("a root key");
    let unlocked = of(opens).open("things", 1, &locked).expect("it opens");
    of(root).lock("things", 1, standing, &unlocked.secret)
}

/// Waits until somebody waits for a row that a transaction here holds.
async fn somebody_waits(pool: &PgPool) {
    let waits = "SELECT EXISTS (SELECT 1 FROM pg_stat_activity \
                 WHERE datname = current_database() AND wait_event_type = 'Lock')";
    for _ in 0..400 {
        if sqlx::query_scalar(waits)
            .fetch_one(pool)
            .await
            .expect("an answer")
        {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("nobody waits");
}

/// A version 1 that has been unused for an hour, an instance with the old
/// root key, which is about to retire it, and one with the new root key.
async fn about_to_be_retired(pool: &PgPool) -> (ModuleKeys, ModuleKeys) {
    migrate(pool).await;
    let (old, new) = (a_root_key(), a_root_key());
    let worker = with_root_keys(pool, &encryption(ON, &old, &[&new])).await;
    let operator = with_root_keys(pool, &encryption(ON, &new, &[&old])).await;
    worker.new_version().await.expect("made");
    tend(&worker).await;
    an_hour_later(pool).await;
    (worker, operator)
}

/// Sets what version 1 is `locked` with, as `set` says, while `other` waits
/// for its row. Returns what that did, and how the version stands then.
async fn locked_before<T>(
    pool: &PgPool,
    (set, locked): (&str, Vec<u8>),
    other: impl Future<Output = T>,
    keys: &ModuleKeys,
) -> (T, VersionStatus) {
    let mut tx = pool.begin().await.expect("begin");
    let update = format!("UPDATE things.data_keys SET {set} WHERE version = 1");
    let updated = sqlx::query(AssertSqlSafe(update)).bind(locked);
    updated.execute(&mut *tx).await.expect("version 1");
    let (done, ()) = tokio::join!(other, async {
        somebody_waits(pool).await;
        tx.commit().await.expect("commit");
    });
    let status = keys.status().await.expect("read");
    let first = status.versions.last().expect("version 1");
    (done, first.clone())
}

/// By an operator, as a worker is about to retire it: the old root key must
/// not come back.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn a_version_that_was_just_locked_anew_is_not_retired(pool: PgPool) {
    let (worker, operator) = about_to_be_retired(&pool).await;
    let anew = locked_as(&pool, &worker, &operator, Standing::Live).await;

    let update = ("locked_key = $1", anew);
    let (_, first) = locked_before(&pool, update, tend(&worker), &operator).await;

    assert!(
        matches!(first.standing, VersionStanding::Older { .. }),
        "{first:?}"
    );
    assert_eq!(first.root_key, Some(RootKey::Current));
}

/// By a worker, as an operator is about to lock it anew: it must not count
/// again.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn a_version_that_was_just_retired_is_locked_anew_as_retired(pool: PgPool) {
    let (worker, operator) = about_to_be_retired(&pool).await;
    let retired = locked_as(&pool, &worker, &worker, Standing::Retired).await;

    let update = ("locked_key = $1, retired_at = now()", retired);
    let (relocked, first) = locked_before(&pool, update, operator.relock(), &operator).await;

    assert_eq!(relocked.expect("locked").anew, [2, 1]);
    assert!(
        matches!(first.standing, VersionStanding::Retired { .. }),
        "{first:?}"
    );
    assert_eq!(first.root_key, Some(RootKey::Current));
}

async fn versions_retired(pool: &PgPool, version: i32) -> bool {
    let versions = versions(pool).await;
    let retired = versions.into_iter().find(|(number, ..)| *number == version);
    retired.is_some_and(|(_, _, retired)| retired)
}

/// Whoever put it there had it from a backup.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn what_needs_a_retired_version_does_not_count_and_holds_nothing_up(pool: PgPool) {
    migrate(&pool).await;
    let keys = instance(&pool, ON).await;
    let rows = OfEach::save(&pool, &keys).await;
    let broken = save_team(&pool, &keys, "Blues", &[]).await;
    run(
        &pool,
        format!("UPDATE things.teams SET name = 'forged' WHERE id = '{broken}'"),
    )
    .await;
    run(
        &pool,
        "CREATE TABLE things.backup AS SELECT * FROM things.notes",
    )
    .await;
    rotate(&keys).await;

    // The one that nobody signed is still on it, and needs nothing.
    tend(&keys).await;
    assert_eq!(on_each(&pool).await, [(Some(1), 1), (Some(2), 4)]);
    an_hour_later(&pool).await;
    tend(&keys).await;
    assert!(versions_retired(&pool, 1).await);

    run(
        &pool,
        "UPDATE things.notes AS now SET encrypted_text = old.encrypted_text, code = old.code, \
             key_version = old.key_version FROM things.backup AS old WHERE now.id = old.id",
    )
    .await;
    // Whoever takes the note of it away changes nothing.
    run(
        &pool,
        "UPDATE things.data_keys SET retired_at = NULL, unused_since = NULL",
    )
    .await;
    for keys in [&keys, &instance(&pool, ON).await] {
        let why = note(&pool, keys, rows.note).await.expect_err("put back");
        assert!(why.to_string().contains("which was retired"), "{why}");
    }
    assert_eq!(tend(&keys).await, Renewed::default(), "no worker takes it");
    let renewed = renew(&keys).await;
    assert_eq!((renewed.rows, renewed.left_out()), (0, 2));

    // An operator who wants it back says so.
    let both = instance(&pool, BOTH).await;
    renew(&both).await;
    rows.is_as_written(&pool, &instance(&pool, ON).await).await;
}

/// The one value would be lost with the version that opens it.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn a_version_stays_while_one_value_of_a_broken_row_opens(pool: PgPool) {
    migrate(&pool).await;
    let keys = instance(&pool, ON).await;
    let half = save_note(&pool, &keys, "half", Some(b"4711")).await;
    run(&pool, "UPDATE things.notes SET code = '\\x00'").await;
    assert_eq!(rotate(&keys).await.left_out(), 1);

    for _ in 0..3 {
        tend(&keys).await;
        an_hour_later(&pool).await;
    }

    assert_eq!(
        versions(&pool).await,
        [(1, false, false), (2, false, false)]
    );
    run(&pool, "UPDATE things.notes SET code = NULL").await;
    assert_eq!(tend(&keys).await.rows, 1, "once it is mended");
    let (text, _) = note(&pool, &keys, half).await.expect("it counts");
    assert_eq!(text.as_deref(), Some("half"));
}

/// Two instances, one of which has not heard of the other's new version.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn an_instance_that_lags_takes_no_row_back_to_an_older_version(pool: PgPool) {
    migrate(&pool).await;
    let (keys, lagging) = (instance(&pool, ON).await, instance(&pool, ON).await);
    let rows = OfEach::save(&pool, &keys).await;
    rotate(&keys).await;

    assert_eq!(tend(&lagging).await, Renewed::default());

    assert_eq!(on_each(&pool).await, [(Some(2), 4)]);
    rows.is_as_written(&pool, &lagging).await;
}

/// Two commands at once, one of which began before the other's version.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn a_command_that_lags_takes_no_row_back_to_an_older_version(pool: PgPool) {
    migrate(&pool).await;
    let (keys, lagging) = (instance(&pool, BOTH).await, instance(&pool, BOTH).await);
    let rows = OfEach::save(&pool, &keys).await;
    rotate(&keys).await;

    let mut renewed = Renewed::default();
    let done = lagging.go_over(By::Operator, 1, &[], &|| false, &mut renewed);
    done.await.expect("it goes over them");

    assert_eq!(renewed, Renewed::default());
    assert_eq!(on_each(&pool).await, [(Some(2), 4)]);
    rows.is_as_written(&pool, &lagging).await;
}

/// While other tasks write, some of them with the version before.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn no_row_is_lost_that_is_written_meanwhile(pool: PgPool) {
    migrate(&pool).await;
    let keys = instance(&pool, ON).await;
    let team = save_team(&pool, &keys, "Reds", &[]).await;
    let mut writers = Vec::new();
    let is_done = Arc::new(AtomicBool::new(false));
    for writer in 0..4_u128 {
        let (pool, is_done) = (pool.clone(), is_done.clone());
        let keys = instance(&pool, ON).await;
        writers.push(tokio::spawn(async move {
            let mut written = Vec::new();
            while !is_done.load(Ordering::SeqCst) {
                let text = format!("{writer} {}", written.len());
                let id = save_note(&pool, &keys, &text, Some(text.as_bytes())).await;
                let member = Uuid::now_v7();
                let sealer = keys.to_write().await.expect("a key");
                let mut tx = pool.begin().await.expect("begin");
                let row = keys.lock(&mut tx, &TEAMS, team).await;
                let mut row = row.expect("it counts").expect("the team");
                row.add(&MEMBERS, member);
                sqlx::query("INSERT INTO things.members VALUES ($1, $2)")
                    .bind(team)
                    .bind(member)
                    .execute(&mut *tx)
                    .await
                    .expect("a member");
                let saved = sealer.save_signatures(&mut tx, &TEAMS, &[row]).await;
                saved.expect("signed");
                tx.commit().await.expect("commit");
                written.push((id, text));
            }
            written
        }));
    }
    for _ in 0..3 {
        let renewed = rotate(&keys).await;
        assert_eq!(renewed.left_out(), 0, "{:?}", renewed.left);
    }
    is_done.store(true, Ordering::SeqCst);
    let mut written = Vec::new();
    for writer in writers {
        written.extend(writer.await.expect("it writes"));
    }
    let last = instance(&pool, ON).await;
    tend(&last).await;

    let all = written.len();
    assert!(all > 20, "they wrote {all}");
    let rows = i64::try_from(all).expect("small") + 1;
    assert_eq!(on_each(&pool).await, [(Some(4), rows)]);
    for (id, text) in written {
        let expected = (Some(text.clone()), Some(text.into_bytes()));
        assert_eq!(note(&pool, &last, id).await, Ok(expected));
    }
    let team = signed(&pool, &last, &TEAMS, team).await.expect("it counts");
    assert_eq!(team.items(&MEMBERS).count(), all);
}

/// The four steps for a new root key.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn a_new_root_key_locks_every_version_and_writes_no_row(pool: PgPool) {
    migrate(&pool).await;
    let (old, new) = (a_root_key(), a_root_key());
    let before = with_root_keys(&pool, &encryption(ON, &old, &[])).await;
    let rows = OfEach::save(&pool, &before).await;
    rotate(&before).await;
    tend(&before).await;
    an_hour_later(&pool).await;
    tend(&before).await;
    assert!(versions_retired(&pool, 1).await);
    let held = everything(&pool).await;

    // One after the other, each instance has the new one, and then writes
    // with it.
    let added = with_root_keys(&pool, &encryption(ON, &old, &[&new])).await;
    let changed = with_root_keys(&pool, &encryption(ON, &new, &[&old])).await;
    assert_eq!(added.previous_root_keys().await.expect("read"), [].into());
    assert_eq!(
        changed.previous_root_keys().await.expect("read"),
        [1].into()
    );

    let relocked = changed.relock().await.expect("locked");

    assert_eq!(relocked.anew, [2, 1], "a retired one as well");
    assert!(relocked.already.is_empty() && relocked.unopened.is_empty());
    assert_eq!(changed.previous_root_keys().await.expect("read"), [].into());
    let again = changed.relock().await.expect("nothing to do");
    assert_eq!((again.anew.len(), again.already), (0, vec![2, 1]));
    rows.is_as_written(&pool, &added).await;
    let after = with_root_keys(&pool, &encryption(ON, &new, &[])).await;
    rows.is_as_written(&pool, &after).await;
    assert_eq!(everything(&pool).await, held, "no row of data was written");
    assert!(versions_retired(&pool, 1).await);
    let status = after.status().await.expect("read");
    let standing: Vec<_> = status
        .versions
        .iter()
        .map(|status| status.standing)
        .collect();
    assert!(
        matches!(
            standing[..],
            [
                VersionStanding::Newest,
                VersionStanding::Retired { at: Some(_) }
            ]
        ),
        "{standing:?}"
    );

    // With neither, it names what it cannot open, and changes nothing.
    let database = with_read_only_reader(pool.clone());
    let wrong = encryption(ON, &a_root_key(), &[]);
    let wrong = ModuleKeys::unread("things", database, ALL, &wrong);
    let relocked = wrong.relock().await.expect("it says so");
    assert_eq!(relocked.unopened, [2, 1]);
    wrong.new_version().await.expect_err("nobody could read it");
    rows.is_as_written(&pool, &after).await;
}

/// The others retire the version that it knows, an hour after they have
/// stopped using it, and all that it still wrote would be lost.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn an_instance_that_was_not_told_of_the_new_root_key_stops_writing(pool: PgPool) {
    migrate(&pool).await;
    let (old, new) = (a_root_key(), a_root_key());
    let forgotten = with_root_keys(&pool, &encryption(ON, &old, &[])).await;
    let told = with_root_keys(&pool, &encryption(ON, &new, &[&old])).await;
    let rows = OfEach::save(&pool, &forgotten).await;
    told.new_version().await.expect("a new version");

    pass(Duration::from_secs(60)).await;

    let refused = forgotten.to_write().await.err().expect("it writes nothing");
    let refused = refused.source().expect("why").to_string();
    assert!(
        refused.contains("no root key in the settings opens version 2 of the things module's key"),
        "{refused}"
    );
    let tended = forgotten.tend(&|| false).await;
    assert!(tended.is_err(), "nor do its workers");
    // What the version that it knows wrote, it reads as before.
    rows.is_as_written(&pool, &forgotten).await;
    // Once the versions are locked anew, it opens none.
    told.relock().await.expect("locked");
    pass(Duration::from_secs(60)).await;
    let refused = forgotten.to_write().await.err().expect("it writes nothing");
    let refused = refused.source().expect("why").to_string();
    assert!(refused.contains("opens version 2"), "{refused}");
    told.to_write().await.expect("it goes on");
}

/// As the guide has it. Else what a copy of production signs would count in
/// production, and the root key of the copy would open what production uses.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn a_copy_of_a_database_gets_keys_of_its_own(pool: PgPool) {
    migrate(&pool).await;
    let (productions, own) = (a_root_key(), a_root_key());
    let production = with_root_keys(&pool, &encryption(ON, &productions, &[])).await;
    let rows = OfEach::save(&pool, &production).await;
    // The versions that a root key opens, of those that there are.
    let opens = async |root: &str| -> (Vec<i32>, usize) {
        let database = with_read_only_reader(pool.clone());
        let keys = ModuleKeys::unread("things", database, ALL, &encryption(ON, root, &[]));
        let versions = keys.status().await.expect("read").versions;
        let opened = versions.iter().filter(|status| status.root_key.is_some());
        (
            opened.map(|status| status.version).collect(),
            versions.len(),
        )
    };
    assert_eq!(opens(&productions).await, (vec![1], 1));

    let copy = with_root_keys(&pool, &encryption(ON, &own, &[&productions])).await;
    let renewed = rotate(&copy).await;
    assert_eq!((renewed.rows, renewed.left_out()), (OfEach::ROWS, 0));
    assert_eq!(opens(&productions).await, (vec![1], 2), "not the new one");
    let relocked = copy.relock().await.expect("locked");
    assert_eq!((relocked.anew, relocked.already), (vec![1], vec![2]));
    assert_eq!(opens(&productions).await, (vec![], 2));
    assert_eq!(opens(&own).await, (vec![2, 1], 2), "production's as well");
    let delete = "DELETE FROM things.data_keys \
                  WHERE version < (SELECT max(version) FROM things.data_keys)";
    assert_eq!(run(&pool, delete).await, 1);

    let copy = with_root_keys(&pool, &encryption(ON, &own, &[])).await;
    rows.is_as_written(&pool, &copy).await;
    assert_eq!(tend(&copy).await, Renewed::default());
    assert_eq!(
        rotate(&copy).await.left_out(),
        0,
        "and goes on as any other"
    );
}

/// An instance with the settings from before locks nothing back.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn retiring_leaves_the_root_key_as_it_is(pool: PgPool) {
    migrate(&pool).await;
    let (old, new) = (a_root_key(), a_root_key());
    let lagging = with_root_keys(&pool, &encryption(ON, &old, &[&new])).await;
    lagging.new_version().await.expect("made");
    tend(&lagging).await;
    let changed = with_root_keys(&pool, &encryption(ON, &new, &[&old])).await;
    changed.relock().await.expect("locked");
    an_hour_later(&pool).await;

    tend(&lagging).await;

    assert!(versions_retired(&pool, 1).await);
    assert_eq!(changed.previous_root_keys().await.expect("read"), [].into());
}

#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn the_status_counts_the_rows_on_each_version_and_on_none(pool: PgPool) {
    migrate(&pool).await;
    let (old, new) = (a_root_key(), a_root_key());
    let before = with_root_keys(&pool, &encryption(ON, &old, &[])).await;
    OfEach::save(&pool, &before).await;
    before.new_version().await.expect("made");
    save_note(&pool, &before, "newer", None).await;
    let both = with_root_keys(&pool, &encryption(BOTH, &new, &[&old])).await;
    both.new_version().await.expect("made");
    for loose in [
        "INSERT INTO things.notes (id, text) VALUES (gen_random_uuid(), 'readable')",
        "INSERT INTO things.notes (id) VALUES (gen_random_uuid())",
        "INSERT INTO things.phones VALUES (gen_random_uuid(), '\\x00', 0)",
        "INSERT INTO things.teams (id, name) VALUES (gen_random_uuid(), 'unsigned')",
        "INSERT INTO things.roles VALUES (gen_random_uuid(), gen_random_uuid())",
        "INSERT INTO things.phones VALUES (gen_random_uuid(), '\\x00', 9)",
    ] {
        run(&pool, loose).await;
    }

    let KeyStatus { versions, without } = both.status().await.expect("read");

    assert_eq!(without, 4, "an empty note holds nothing");
    let previous = Some(RootKey::Previous(1));
    let older = VersionStanding::Older { unused_since: None };
    let found: Vec<_> = versions
        .iter()
        .map(|found| (found.version, found.standing, found.rows, found.root_key))
        .collect();
    assert_eq!(
        found,
        [
            (9, VersionStanding::Missing, 1, None),
            (3, VersionStanding::Newest, 0, Some(RootKey::Current)),
            (2, older, 1, previous),
            (1, older, 4, previous),
        ]
    );
    let database = with_read_only_reader(pool.clone());
    let wrong = encryption(ON, &a_root_key(), &[]);
    let wrong = ModuleKeys::unread("things", database, ALL, &wrong);
    let status = wrong.status().await.expect("read all the same");
    let locked = status
        .versions
        .iter()
        .filter(|found| found.standing == VersionStanding::Locked && found.root_key.is_none());
    assert_eq!(locked.count(), 3);
}

/// Each version, how it stands, and how many rows are on it.
async fn standings(keys: &ModuleKeys) -> Vec<(i32, VersionStanding, u64)> {
    let KeyStatus { versions, .. } = keys.status().await.expect("read");
    let versions = versions.iter();
    versions
        .map(|found| (found.version, found.standing, found.rows))
        .collect()
}

/// As where somebody has written other numbers into the table.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn the_status_says_as_which_version_one_opens_whose_number_was_changed(pool: PgPool) {
    use VersionStanding::{Locked, Missing, Newest, Older, Renumbered};
    migrate(&pool).await;
    let keys = instance(&pool, ON).await;
    keys.new_version().await.expect("made");
    save_note(&pool, &keys, "a note", None).await;
    let older = Older { unused_since: None };
    let whole = [(2, Newest, 1), (1, older, 0)];
    assert_eq!(standings(&keys).await, whole);

    run(&pool, "UPDATE things.data_keys SET version = version + 6").await;
    let (first, second) = (Renumbered { own: 1 }, Renumbered { own: 2 });
    let found = [(8, second, 0), (7, first, 0), (2, Missing, 1)];
    assert_eq!(standings(&keys).await, found);

    // A copy of one that is there is not said to be another.
    let copy = "INSERT INTO things.data_keys (id, version, locked_key, created_at) \
                SELECT gen_random_uuid(), 5, locked_key, created_at \
                FROM things.data_keys WHERE version = 7";
    run(&pool, copy).await;
    run(
        &pool,
        "UPDATE things.data_keys SET version = 1 WHERE version = 7",
    )
    .await;
    let found = [
        (8, second, 0),
        (5, Locked, 0),
        (2, Missing, 1),
        (1, Newest, 0),
    ];
    assert_eq!(standings(&keys).await, found);

    // Two that have each other's number.
    run(&pool, "DELETE FROM things.data_keys WHERE version = 5").await;
    run(
        &pool,
        "UPDATE things.data_keys SET version = 9 WHERE version = 1",
    )
    .await;
    run(
        &pool,
        "UPDATE things.data_keys SET version = 1 WHERE version = 8",
    )
    .await;
    run(
        &pool,
        "UPDATE things.data_keys SET version = 2 WHERE version = 9",
    )
    .await;
    let found = [(2, first, 1), (1, second, 0)];
    assert_eq!(standings(&keys).await, found);
    run(
        &pool,
        "UPDATE things.data_keys SET version = 9 WHERE version = 2",
    )
    .await;
    run(
        &pool,
        "UPDATE things.data_keys SET version = 2 WHERE version = 1",
    )
    .await;
    run(
        &pool,
        "UPDATE things.data_keys SET version = 1 WHERE version = 9",
    )
    .await;
    assert_eq!(standings(&keys).await, whole);

    // The next after one far above the others that somebody added.
    let garbled = "INSERT INTO things.data_keys (id, version, locked_key, created_at, retired_at) \
                   VALUES (gen_random_uuid(), 5000, '\\x00', now(), now())";
    run(&pool, garbled).await;
    keys.new_version().await.expect("made");
    save_note(&pool, &keys, "a later one", None).await;
    run(
        &pool,
        "UPDATE things.data_keys SET version = 7 WHERE version = 5001",
    )
    .await;
    let found = [
        (5001, Missing, 1),
        (5000, Locked, 0),
        (7, Renumbered { own: 5001 }, 0),
        (2, Newest, 1),
        (1, older, 0),
    ];
    assert_eq!(standings(&keys).await, found);
}

/// The times in the table are for reading alone, and somebody may have
/// written any there.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn a_time_that_nobody_meant_is_none_and_holds_nothing_up(pool: PgPool) {
    migrate(&pool).await;
    let keys = instance(&pool, ON).await;
    keys.new_version().await.expect("made");
    let written = "UPDATE things.data_keys SET created_at = 'infinity', \
                   unused_since = '294000-01-01', retired_at = '-infinity' WHERE version = 1";
    run(&pool, written).await;

    let KeyStatus { versions, .. } = keys.status().await.expect("read all the same");
    let older = VersionStanding::Older { unused_since: None };
    let first = versions.last().expect("the first");
    assert_eq!((first.standing, first.made_at), (older, None));
    assert_eq!(keys.relock().await.expect("all of them").already, [2, 1]);

    // A time that has yet to come says nothing of when a row last used it.
    run(&pool, "UPDATE things.data_keys SET retired_at = NULL").await;
    tend(&keys).await;
    an_hour_later(&pool).await;
    tend(&keys).await;
    assert!(versions_retired(&pool, 1).await);
}

/// What the release before lists: one table less, and one column less.
const BEFORE_A_TABLE: Protected = Protected {
    encrypted: &[TEXT, CODE],
    signed: &[],
};
const BEFORE_A_COLUMN: Protected = Protected {
    encrypted: &[CODE, PHONE],
    signed: &[TEAMS, PEOPLE],
};

/// The migrations of a program that has those with these versions.
fn migrations(versions: &[i64]) -> &'static Migrator {
    let migrations = versions.iter().map(|&version| {
        let no_statement = sqlx::SqlStr::from_static("");
        let (up, transacted) = (MigrationType::Simple, false);
        Migration::new(version, "a change".into(), up, no_statement, transacted)
    });
    Box::leak(Box::new(Migrator::with_migrations(migrations.collect())))
}

/// Notes in the module's history that the migration `version` ran.
async fn migrated(pool: &PgPool, version: i64) {
    run(
        pool,
        "CREATE TABLE IF NOT EXISTS things._sqlx_migrations (version BIGINT PRIMARY KEY)",
    )
    .await;
    run(
        pool,
        format!("INSERT INTO things._sqlx_migrations VALUES ({version})"),
    )
    .await;
}

/// An instance of the release before, which has the first migration, and
/// `lists`.
async fn of_the_release_before(pool: &PgPool, lists: Protected) -> ModuleKeys {
    let database = with_read_only_reader(pool.clone());
    ModuleKeys::start("things", database, lists, &Encryption::for_tests())
        .await
        .expect("it starts")
        .with_migrations(migrations(&[1]))
}

fn is_of_a_newer_release<T: fmt::Debug>(done: Result<T, AppError>) -> bool {
    let error = done.expect_err("a newer release's tables");
    let cause = error.source().and_then(|cause| cause.downcast_ref());
    matches!(cause, Some(KeysError::NewerTables { module: "things" }))
}

/// A newer release encrypts one column more of a table. Its rows have one
/// version for all of their columns.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn a_release_leaves_the_rows_alone_that_a_newer_one_has_more_in(pool: PgPool) {
    migrate(&pool).await;
    migrated(&pool, 1).await;
    let older = of_the_release_before(&pool, BEFORE_A_COLUMN).await;
    let newer = instance(&pool, ON).await;
    let newer = newer.with_migrations(migrations(&[1, 2]));
    // Only the migration says that there is more: it comes before any row.
    let before = rotate(&older).await;
    migrated(&pool, 2).await;
    let id = save_note(&pool, &newer, "a secret", Some(b"4711")).await;
    let holds = (Some("a secret".to_owned()), Some(b"4711".to_vec()));

    assert!(is_of_a_newer_release(older.new_version().await));
    let mut renewed = Renewed::default();
    assert!(is_of_a_newer_release(older.renew(&mut renewed).await));
    assert_eq!(versions(&pool).await.len(), 2);
    newer.new_version().await.expect("it may");
    let logged = TracedErrors::start();
    let tended = tend(&older).await;
    assert_eq!((renewed, tended), (Renewed::default(), Renewed::default()));
    assert_eq!(logged.events(), []);
    assert_eq!(note(&pool, &newer, id).await.as_ref(), Ok(&holds));

    let tended = tend(&newer).await;
    assert_eq!((before.rows, tended.rows), (0, 1));
    assert_eq!(note(&pool, &newer, id).await.as_ref(), Ok(&holds));
}

/// It encrypts a whole table more, which the release before never looks at.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn a_release_retires_no_version_that_a_newer_one_may_need(pool: PgPool) {
    migrate(&pool).await;
    migrated(&pool, 1).await;
    let older = of_the_release_before(&pool, BEFORE_A_TABLE).await;
    let newer = instance(&pool, ON).await;
    let user = save_phone(&pool, &newer, "+63").await;
    rotate(&older).await;
    tend(&older).await;
    an_hour_later(&pool).await;

    migrated(&pool, 2).await;
    tend(&older).await;
    // Nor one that has looked for a newer release just before it came.
    let mut unused = BTreeMap::from([(1, Instant::now() - UNUSED_FOR)]);
    let retired = older.retire(1, false, &mut unused).await;

    assert!(is_of_a_newer_release(retired));
    assert_eq!(
        versions(&pool).await,
        [(1, true, false), (2, false, false)],
        "it stays, though the release before has not needed it for an hour"
    );
    assert_eq!(phone(&pool, &newer, user).await.as_deref(), Ok("+63"));
}

/// The migration ends while a batch holds its rows: what adds a column waits
/// for them, and so does whoever writes to them.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn a_batch_looks_for_a_newer_release_once_it_holds_its_rows(pool: PgPool) {
    migrate(&pool).await;
    migrated(&pool, 1).await;
    let older = of_the_release_before(&pool, BEFORE_A_COLUMN).await;
    let id = save_note(&pool, &instance(&pool, ON).await, "", Some(b"4711")).await;
    older.new_version().await.expect("no newer one yet");
    migrated(&pool, 2).await;
    let tables = tables(&older.0.protected);
    let notes = tables.first().expect("the notes");

    let by = By::Operator;
    let batch = older.batch(notes, "TRUE", &[id], by, Held::Skip).await;

    assert!(is_of_a_newer_release(batch.map(|batch| batch.from)));
    assert_eq!(on_each(&pool).await, [(Some(1), 1)]);
}

/// The login of the instances may have no part in the migrations, but this
/// has to be read: without it, nobody knows of a newer release.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn a_login_that_may_not_read_the_history_is_told_what_to_grant(pool: PgPool) {
    migrate(&pool).await;
    migrated(&pool, 1).await;
    // A role is every database's: one of its own, taken away in the end.
    let login = format!("instances_{}", Uuid::new_v4().simple());
    for statement in [
        format!("CREATE ROLE {login}"),
        format!("GRANT USAGE ON SCHEMA things TO {login}"),
        format!("GRANT ALL ON ALL TABLES IN SCHEMA things TO {login}"),
        format!("REVOKE ALL ON things._sqlx_migrations FROM {login}"),
    ] {
        run(&pool, statement).await;
    }
    let options = (*pool.connect_options()).clone();
    let theirs = PgPoolOptions::new()
        .max_connections(2)
        .connect_lazy_with(options.options([("role", login.as_str())]));
    let keys = instance(&theirs, ON).await;
    let keys = keys.with_migrations(migrations(&[1]));

    let refused = keys.new_version().await.map_err(|error| {
        let cause = error.source().map(ToString::to_string);
        cause.expect("a cause")
    });
    let tended = keys.tend(&|| false).await;
    let made = versions(&pool).await.len();
    run(
        &pool,
        format!("GRANT SELECT ON things._sqlx_migrations TO {login}"),
    )
    .await;
    let granted = keys.new_version().await;

    theirs.close().await;
    run(&pool, format!("DROP OWNED BY {login}")).await;
    run(&pool, format!("DROP ROLE {login}")).await;
    let refused = refused.expect_err("it may not read it");
    assert!(
        refused.contains("GRANT SELECT ON things._sqlx_migrations TO"),
        "{refused}"
    );
    assert!(tended.is_err());
    assert_eq!((made, granted.expect("it may")), (1, Some(2)));
}

/// `keys rotate` goes over rows where no start has looked at the list. With a
/// value tied to what is written anew, each row would lose it.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn a_list_that_cannot_work_ends_it_before_anything_is_written(pool: PgPool) {
    const TIED: &[EncryptedColumn] = &[TITLE, CODE.tied_to(&["encrypted_title"])];
    migrate(&pool).await;
    let from_before = "INSERT INTO things.notes (id, title) VALUES (gen_random_uuid(), 'old')";
    run(&pool, from_before).await;
    let before = everything(&pool).await;
    for mode in [ON, BOTH, OFF] {
        let encryption = Encryption::for_tests().with_mode(mode);
        let keys = ModuleKeys::unread("things", pool.clone().into(), TIED, &encryption);

        let refused = [
            keys.renew(&mut Renewed::default()).await.err(),
            keys.check_rows(&mut Checked::default()).await.err(),
            // Which makes none with `off`.
            keys.new_version().await.err().filter(|_| mode != OFF),
        ];

        for (index, refused) in refused.iter().enumerate() {
            let why = refused.as_ref().and_then(|error| error.source());
            let why = why.map(ToString::to_string).unwrap_or_default();
            let is_refused = why.contains("code is tied to encrypted_title");
            assert!(is_refused || (mode, index) == (OFF, 2), "{mode:?}: {why}");
        }
    }
    assert_eq!(everything(&pool).await, before);
    assert!(versions(&pool).await.is_empty());
}

/// Which of the two is right, only a person can say.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn a_readable_value_that_is_not_the_encrypted_one_is_kept(pool: PgPool) {
    migrate(&pool).await;
    let both = instance(&pool, BOTH).await;
    let id = save_note(&pool, &both, "the old name", None).await;
    save_note(&pool, &both, "the same", None).await;
    let planted = format!("UPDATE things.notes SET text = 'the new name' WHERE id = '{id}'");
    forge(&pool, planted).await;
    let on = instance(&pool, ON).await;
    let readable = "SELECT string_agg(text, ',') FROM things.notes WHERE text <> ''";

    let tended = tend(&on).await;
    let commanded = rotate(&on).await;
    let while_both = rotate(&both).await;

    for renewed in [&tended, &commanded, &while_both] {
        assert_eq!(renewed.left_out(), 1);
        let why = reasons(renewed).concat();
        assert!(why.contains(&id.to_string()), "{why}");
        assert!(!why.contains("name"), "{why}");
    }
    assert_eq!((tended.rows, commanded.rows, while_both.rows), (1, 1, 1));
    let left: String = sqlx::query_scalar(readable)
        .fetch_one(&pool)
        .await
        .expect("what is left readable");
    assert_eq!(left.split(',').max(), Some("the same"));
    assert!(left.contains("the new name"), "{left}");
    // Whoever has looked at it takes the wrong one away.
    let decided = format!("UPDATE things.notes SET encrypted_text = NULL WHERE id = '{id}'");
    run(&pool, decided).await;
    assert_eq!(rotate(&both).await.left_out(), 0);
    let on = instance(&pool, ON).await;
    rotate(&on).await;
    let counts = note(&pool, &on, id).await.expect("it counts");
    assert_eq!(counts.0.as_deref(), Some("the new name"));
}

/// What an encrypted column holds, and a check of the table refuses in the
/// readable one.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn a_row_that_postgres_refuses_holds_up_no_other(pool: PgPool) {
    migrate(&pool).await;
    let on = instance(&pool, ON).await;
    let secret = "a secret of more than twenty letters";
    let mut refused = Vec::new();
    for number in 0..6 {
        let text = match number {
            1 => "not this",
            4 => secret,
            _ => "short",
        };
        let id = save_note(&pool, &on, text, None).await;
        if text != "short" {
            refused.push(id);
        }
    }
    run(
        &pool,
        "ALTER TABLE things.notes ADD CONSTRAINT notes_text_fits CHECK (length(text) < 20), \
             ADD CONSTRAINT notes_text_may_be CHECK (text <> 'not this')",
    )
    .await;
    let both = instance(&pool, BOTH).await;

    let logged = TracedErrors::start();
    let renewed = rotate(&both).await;
    let tended = tend(&both).await;

    assert_eq!((renewed.rows, renewed.left_out()), (4, 2));
    let expected: Vec<String> = refused
        .iter()
        .zip(["notes_text_may_be", "notes_text_fits"])
        .map(|(id, constraint)| {
            format!(
                "the row {id} of things.notes cannot be written: Postgres refuses it \
                 (23514, for {constraint})"
            )
        })
        .collect();
    assert_eq!(reasons(&renewed), expected);
    let logged = format!("{:?}", logged.events());
    assert!(logged.contains("notes_text_"), "{logged}");
    assert!(!logged.contains(secret), "{logged}");
    // A worker takes no more from it, and says so.
    assert_eq!((tended.rows, reasons(&tended)), (0, expected));
    assert_eq!(on_each(&pool).await, [(Some(1), 2), (Some(2), 4)]);
}

/// Has `body` run for each row of the encrypted and of the signed table that
/// is to change, as a trigger that a module's migrations made: of those with
/// one of `ids`, or of every one.
async fn trigger(pool: &PgPool, body: &str, ids: Option<&[Uuid]>) {
    run(pool, "DROP FUNCTION IF EXISTS things.stops CASCADE").await;
    run(
        pool,
        format!(
            "CREATE FUNCTION things.stops() RETURNS trigger LANGUAGE plpgsql \
             AS $$ BEGIN {body} END; $$"
        ),
    )
    .await;
    for (table, id) in [("things.phones", "user_id"), ("things.teams", "id")] {
        let which = ids.map_or("true".to_owned(), |ids| {
            let ids: Vec<String> = ids.iter().map(|id| format!("'{id}'")).collect();
            format!("OLD.{id} IN ({})", ids.join(", "))
        });
        run(
            pool,
            format!(
                "CREATE TRIGGER stops BEFORE UPDATE ON {table} FOR EACH ROW \
                 WHEN ({which}) EXECUTE FUNCTION things.stops()"
            ),
        )
        .await;
    }
}

/// Three phones and three teams, and the second of each.
async fn save_some(pool: &PgPool, keys: &ModuleKeys) -> [Uuid; 2] {
    let mut seconds = Vec::new();
    for number in 0..3 {
        let phone = save_phone(pool, keys, "+63").await;
        let team = save_team(pool, keys, "sales", &[phone]).await;
        if number == 1 {
            seconds.extend([phone, team]);
        }
    }
    seconds.try_into().expect("two")
}

/// Whatever a trigger has against a row, and also one that says nothing.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn a_row_that_a_trigger_stops_holds_up_no_other(pool: PgPool) {
    migrate(&pool).await;
    // As one that is busy, it takes a while to roll back what was dropped,
    // and to let go of the rows.
    let busy = PgPoolOptions::new()
        .after_release(|_, _| {
            Box::pin(async {
                tokio::time::sleep(Duration::from_millis(50)).await;
                Ok(true)
            })
        })
        .connect_lazy_with((*pool.connect_options()).clone());
    let on = instance(&busy, ON).await;
    let stopped = save_some(&pool, &on).await;
    for (version, body, why) in [
        (
            2,
            "RAISE 'frozen' USING ERRCODE = 'insufficient_privilege';",
            "Postgres refuses it (42501)",
        ),
        (
            3,
            "PERFORM * FROM things.gone; RETURN NEW;",
            "Postgres refuses it (42P01)",
        ),
        (4, "RETURN NULL;", "Postgres leaves it as it is"),
        (5, "RETURN OLD;", "Postgres leaves it as it is"),
        (
            6,
            "RAISE 'too long' USING ERRCODE = 'query_canceled';",
            "Postgres takes longer for it than it may (57014)",
        ),
    ] {
        trigger(&pool, body, Some(&stopped)).await;
        on.new_version().await.expect("a new version");

        // A worker, which tries nothing again.
        let tended = tend(&on).await;

        assert_eq!((tended.rows, tended.left_out()), (4, 2), "{body}");
        for (id, left) in stopped.iter().zip(&tended.left) {
            assert_eq!(left.row, *id);
            assert!(left.to_string().contains(why), "{left}");
        }
        assert_eq!(on_each(&pool).await, [(Some(1), 2), (Some(version), 4)]);
    }
    busy.close().await;
}

/// A code of its own choice says nothing of the database, and what it quotes
/// of the row is for no log.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn whatever_code_a_trigger_raises_it_holds_up_one_row(pool: PgPool) {
    migrate(&pool).await;
    let both = instance(&pool, BOTH).await;
    let mut notes = Vec::new();
    for number in 0..5 {
        let text = format!("the secret of {number}");
        notes.push(save_note(&pool, &both, &text, None).await);
    }
    save_team(&pool, &both, "sales", &[]).await;
    let stopped = notes[1];
    let logged = TracedErrors::start();
    let codes = [
        "connection_failure",
        "read_only_sql_transaction",
        "serialization_failure",
        "configuration_limit_exceeded",
        "object_not_in_prerequisite_state",
        "admin_shutdown",
        "io_error",
    ];
    for (code, version) in codes.iter().zip(2..) {
        run(&pool, "DROP FUNCTION IF EXISTS things.stops CASCADE").await;
        run(
            &pool,
            format!(
                "CREATE FUNCTION things.stops() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN \
                     RAISE 'closed: %', OLD.text USING ERRCODE = '{code}'; END; $$"
            ),
        )
        .await;
        run(
            &pool,
            format!(
                "CREATE TRIGGER stops BEFORE UPDATE ON things.notes FOR EACH ROW \
                 WHEN (OLD.id = '{stopped}') EXECUTE FUNCTION things.stops()"
            ),
        )
        .await;
        both.new_version().await.expect("a new version");

        let tended = tend(&both).await;
        let later = tend(&both).await;
        // An operator's does not wait and try again either.
        let commanded = tokio::time::timeout(Duration::from_secs(1), renew(&both)).await;

        let commanded = commanded.expect("at once");
        let rows = [tended.rows, later.rows, commanded.rows];
        assert_eq!(rows, [5, 0, 0], "{code}");
        for renewed in [&tended, &later, &commanded] {
            let left: Vec<Uuid> = renewed.left.iter().map(|left| left.row).collect();
            assert_eq!(left, [stopped], "{code}");
        }
        assert_eq!(on_each(&pool).await, [(Some(1), 1), (Some(version), 5)]);
        // The version that the row needs stays, and no other but the newest.
        let versions = versions(&pool).await;
        let unused = versions.iter().filter(|(_, is_unused, _)| *is_unused);
        let unused: Vec<i32> = unused.map(|(version, ..)| *version).collect();
        assert_eq!(unused, (2..version).collect::<Vec<_>>(), "{code}");
    }
    let logged = format!("{:?}", logged.events());
    assert!(logged.contains("Postgres refuses it (55000)"), "{logged}");
    assert!(!logged.contains("the secret of"), "{logged}");
}

/// Once they are all that is left on an old version, they look as if Postgres
/// wrote no row at all.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn rows_that_are_refused_each_time_fail_no_later_pass(pool: PgPool) {
    migrate(&pool).await;
    let both = instance(&pool, BOTH).await;
    let lagging = instance(&pool, BOTH).await;
    let mut refused = Vec::new();
    for language in ["english", "klingon", "german", "vulcan", "french"] {
        let id = save_note(&pool, &both, language, None).await;
        if ["klingon", "vulcan"].contains(&language) {
            refused.push(id);
        }
    }
    // Undefined, says Postgres of it, as of a column that is not there.
    run(
        &pool,
        "ALTER TABLE things.notes ADD CONSTRAINT notes_text_is_known \
             CHECK (text::regconfig IS NOT NULL) NOT VALID",
    )
    .await;
    both.new_version().await.expect("a new version");
    let code = "Postgres refuses it (42704)";

    let first = tend(&both).await;
    // In a table after that one.
    save_phone(&pool, &lagging, "+63").await;
    let later = tend(&both).await;
    let last = tend(&both).await;

    assert_eq!((first.rows, later.rows, last.rows), (3, 1, 0));
    for renewed in [&first, &later, &last] {
        let left: Vec<Uuid> = renewed.left.iter().map(|left| left.row).collect();
        assert_eq!(left, refused);
        let reasons = reasons(renewed);
        assert!(reasons.iter().all(|why| why.contains(code)), "{reasons:?}");
    }
    assert_eq!(on_each(&pool).await, [(Some(1), 2), (Some(2), 4)]);
    // Nor do they keep a version that they do not need.
    let commanded = rotate(&both).await;
    assert_eq!((commanded.rows, commanded.left_out()), (4, 2));
    assert_eq!(tend(&both).await.left_out(), 2);
    assert_eq!(
        versions(&pool).await,
        [(1, false, false), (2, true, false), (3, false, false)]
    );
}

/// What is wrong with a table says nothing of the others. It is told in
/// Postgres's own words, and none of its rows is named.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn what_no_row_is_to_blame_for_ends_the_table_alone(pool: PgPool) {
    migrate(&pool).await;
    let on = instance(&pool, ON).await;
    let login = make_login(&pool).await;
    for statement in [
        format!("REVOKE UPDATE ON things.phones FROM {login}"),
        format!("GRANT UPDATE (phone) ON things.phones TO {login}"),
    ] {
        run(&pool, statement).await;
    }
    let mut refused = Vec::new();
    // With the second, Postgres says of every error where it was, as it does
    // of one in a function.
    for setting in [("jit", "off"), ("log_parameter_max_length_on_error", "64")] {
        save_some(&pool, &on).await;
        let theirs = connect_as(&pool, &login, setting);
        let keys = instance(&theirs, ON).await;
        keys.new_version().await.expect("a new version");
        let mut renewed = Renewed::default();
        let commanded = keys.renew(&mut renewed).await;
        let tended = keys.tend(&|| false).await;
        theirs.close().await;
        refused.push((renewed, commanded, tended));
    }
    let noted = versions(&pool).await;
    // Whether the phones still need the first, nobody knows who may not read
    // them.
    run(
        &pool,
        format!("REVOKE SELECT ON things.phones FROM {login}"),
    )
    .await;
    let theirs = connect_as(&pool, &login, ("jit", "off"));
    let keys = ModuleKeys::unread(
        "things",
        theirs.clone().into(),
        ALL,
        &Encryption::for_tests(),
    );
    let unread = keys.tend(&|| false).await;
    theirs.close().await;

    drop_login(&pool, &login).await;
    let refused_phones = "not every table could be gone over to its end: things.phones: \
         permission denied for table phones (42501)";
    assert_eq!(why_not(unread), refused_phones);
    // Nothing needs the second.
    assert_eq!(
        noted,
        [(1, false, false), (2, true, false), (3, false, false)]
    );
    assert_eq!(versions(&pool).await, noted);
    for ((renewed, commanded, tended), teams) in refused.into_iter().zip([3, 6]) {
        assert_eq!(why_not(commanded), refused_phones);
        assert_eq!(why_not(tended), refused_phones);
        assert_eq!((renewed.rows, renewed.left_out()), (teams, 0));
    }
    assert_eq!(on_each(&pool).await, [(Some(1), 6), (Some(3), 6)]);
}

/// Also one that shows only once there is a row, as for a function that a
/// check calls, and where the rows of a table hold only lists, so that it is
/// gone over twice.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn a_right_that_the_login_lacks_names_the_table_once(pool: PgPool) {
    migrate(&pool).await;
    let on = instance(&pool, ON).await;
    save_phones(&pool, &on, 30).await;
    give_role(&pool, &on, Uuid::now_v7(), Uuid::now_v7()).await;
    let login = make_login(&pool).await;
    for statement in [
        "CREATE FUNCTION things.is_phone(BYTEA) RETURNS boolean LANGUAGE plpgsql \
             AS $$ BEGIN RETURN true; END; $$"
            .to_owned(),
        "ALTER TABLE things.phones ADD CHECK (things.is_phone(phone))".to_owned(),
        "REVOKE EXECUTE ON FUNCTION things.is_phone FROM PUBLIC".to_owned(),
        format!("REVOKE SELECT ON things.roles FROM {login}"),
    ] {
        run(&pool, statement).await;
    }
    let theirs = connect_as(&pool, &login, ("jit", "off"));
    let (database, encryption) = (theirs.clone().into(), Encryption::for_tests());
    let keys = ModuleKeys::unread("things", database, ALL, &encryption);
    keys.new_version().await.expect("a new version");
    let mut renewed = Renewed::default();

    let commanded = keys.renew(&mut renewed).await;

    theirs.close().await;
    drop_login(&pool, &login).await;
    assert_eq!(
        why_not(commanded),
        "not every table could be gone over to its end: things.phones: none of 4 rows, one after \
         the other, could be written, as if the database were at fault, and not they. The last: \
         Postgres refuses it (42501); things.people: permission denied for table roles (42501)"
    );
    assert_eq!((renewed.rows, renewed.left_out()), (0, 4));
    // The same code, where the function chose it, is of each row.
    run(
        &pool,
        "CREATE OR REPLACE FUNCTION things.is_phone(BYTEA) RETURNS boolean LANGUAGE plpgsql \
             AS $$ BEGIN RAISE 'closed' USING ERRCODE = 'insufficient_privilege'; END; $$",
    )
    .await;
    let tended = tend(&on).await;
    assert_eq!((tended.rows, tended.left_out()), (1, 30));
}

/// What a pass does not see it would leave behind, and an hour later retire
/// the version that it needs. Or it would sign a list without what is hidden.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn what_a_policy_hides_ends_the_table(pool: PgPool) {
    migrate(&pool).await;
    let on = instance(&pool, ON).await;
    let rows = OfEach::save(&pool, &on).await;
    let login = make_login(&pool).await;
    let mut refused = Vec::new();
    for (policies, table, of) in [
        // They see no row.
        (
            &[
                "ALTER TABLE things.phones ENABLE ROW LEVEL SECURITY",
                "CREATE POLICY hides ON things.phones USING (false)",
            ][..],
            "things.phones",
            "phones",
        ),
        // They see each, and none to change.
        (
            &[
                "DROP POLICY hides ON things.phones",
                "CREATE POLICY shows ON things.phones FOR SELECT USING (true)",
                "CREATE POLICY hides ON things.phones FOR UPDATE USING (false)",
            ],
            "things.phones",
            "phones",
        ),
        // They see each team, and nobody in it.
        (
            &[
                "ALTER TABLE things.phones DISABLE ROW LEVEL SECURITY",
                "ALTER TABLE things.members ENABLE ROW LEVEL SECURITY",
                "CREATE POLICY hides ON things.members USING (false)",
            ],
            "things.teams",
            "members",
        ),
    ] {
        for policy in policies {
            run(&pool, *policy).await;
        }
        let theirs = connect_as(&pool, &login, ("jit", "off"));
        let keys = instance(&theirs, BOTH).await;
        keys.new_version().await.expect("a new version");

        let commanded = keys.renew(&mut Renewed::default()).await;
        let tended = keys.tend(&|| false).await.map(|_| ());
        an_hour_later(&pool).await;
        let later = keys.tend(&|| false).await.map(|_| ());

        theirs.close().await;
        for result in [commanded, tended, later] {
            refused.push((result, table, of));
        }
    }

    drop_login(&pool, &login).await;
    for (refused, table, of) in refused {
        assert_eq!(
            why_not(refused),
            format!(
                "not every table could be gone over to its end: {table}: query would be affected \
                 by row-level security policy for table \"{of}\" (42501)"
            )
        );
    }
    // The team is on the third since the second round, and all else on the
    // fourth.
    let is_retired = versions(&pool).await.into_iter().map(|held| held.2);
    assert_eq!(is_retired.collect::<Vec<_>>(), [true, true, false, false]);
    rows.is_as_written(&pool, &on).await;
    // Whom the policies do not bind changes the key.
    assert_eq!(rotate(&on).await.rows, OfEach::ROWS);
    assert_eq!(on_each(&pool).await, [(Some(5), 4)]);
}

/// It cannot change the key, but it reads and writes with it.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn a_login_that_a_policy_binds_makes_the_first_version(pool: PgPool) {
    migrate(&pool).await;
    let login = make_login(&pool).await;
    for table in ["things.data_keys", "things.changes", "things.phones"] {
        run(
            &pool,
            format!("ALTER TABLE {table} ENABLE ROW LEVEL SECURITY"),
        )
        .await;
        run(
            &pool,
            format!("CREATE POLICY shows ON {table} USING (true)"),
        )
        .await;
    }
    let theirs = connect_as(&pool, &login, ("jit", "off"));

    let (database, encryption) = (theirs.clone().into(), Encryption::for_tests());
    let started = ModuleKeys::start("things", database, ALL, &encryption).await;
    let read = match &started {
        Ok(keys) => {
            let saved = save_phone(&theirs, keys, "+63").await;
            Some(phone(&theirs, keys, saved).await)
        }
        Err(_) => None,
    };

    theirs.close().await;
    drop_login(&pool, &login).await;
    started.expect("it starts");
    assert_eq!(read, Some(Ok("+63".to_owned())));
    assert_eq!(versions(&pool).await, [(1, false, false)]);
}

/// As one that Postgres shows to whoever looks, and not to who would lock it.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn a_row_that_cannot_be_had_is_not_asked_for_again_at_once(pool: PgPool) {
    migrate(&pool).await;
    run(&pool, "CREATE SEQUENCE things.tries").await;
    run(
        &pool,
        "CREATE FUNCTION things.is_shown() RETURNS boolean LANGUAGE plpgsql AS $$ BEGIN \
             IF current_setting('transaction_read_only') = 'on' THEN RETURN true; END IF; \
             PERFORM nextval('things.tries'); RETURN false; END; $$",
    )
    .await;
    let on = instance(&pool, ON).await;
    let phone = save_phone(&pool, &on, "+63").await;
    let tables = tables(&on.0.protected);
    let phones = tables.get(1).expect("the phones");
    let (mut pace, mut renewed) = (Pace::new(), Renewed::default());
    let shown = "things.is_shown()";

    let waits = on.wait_for(phones, shown, vec![phone], &mut pace, &mut renewed);
    let waited = tokio::time::timeout(Duration::from_millis(1_500), waits).await;

    assert!(waited.is_err(), "it goes on waiting");
    let tries = tries(&pool).await;
    assert!((2..10).contains(&tries), "{tries}");
}

/// Of a row that is not as it was written, nothing would open, or count, any
/// more. One trigger changes it as it is written, one right after, and one
/// would at the end of the transaction.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn what_a_trigger_makes_of_a_row_is_undone(pool: PgPool) {
    migrate(&pool).await;
    let on = instance(&pool, ON).await;
    let (mut notes, mut teams) = (Vec::new(), Vec::new());
    for _ in 0..3 {
        notes.push(save_note(&pool, &on, "a secret", None).await);
        teams.push(save_team(&pool, &on, "sales", &[]).await);
    }
    let changed = [notes[1], teams[1]];
    for (version, timing, waits) in [
        (2, "TRIGGER tidies BEFORE", ""),
        (3, "TRIGGER tidies AFTER", ""),
        (
            4,
            "CONSTRAINT TRIGGER tidies AFTER",
            "DEFERRABLE INITIALLY DEFERRED",
        ),
    ] {
        for ((table, column), id) in [("notes", "reader"), ("teams", "name")].iter().zip(changed) {
            let body = if version == 2 {
                format!("NEW.{column} = upper(NEW.{column}); RETURN NEW;")
            } else {
                format!(
                    "UPDATE things.{table} SET {column} = upper({column}) WHERE id = NEW.id; \
                     RETURN NULL;"
                )
            };
            for statement in [
                format!("DROP FUNCTION IF EXISTS things.tidies_{table} CASCADE"),
                format!(
                    "CREATE FUNCTION things.tidies_{table}() RETURNS trigger LANGUAGE plpgsql \
                     AS $$ BEGIN {body} END; $$"
                ),
                format!(
                    "CREATE {timing} UPDATE ON things.{table} {waits} FOR EACH ROW \
                     WHEN (OLD.id = '{id}' AND pg_trigger_depth() = 0) \
                     EXECUTE FUNCTION things.tidies_{table}()"
                ),
            ] {
                run(&pool, statement).await;
            }
        }
        on.new_version().await.expect("a new version");

        let tended = tend(&on).await;

        assert_eq!((tended.rows, tended.left_out()), (4, 2), "{timing}");
        for (id, left) in changed.iter().zip(&tended.left) {
            assert_eq!(left.row, *id);
            let why = left.to_string();
            assert!(why.contains("or makes something else of it"), "{why}");
        }
        assert_eq!(on_each(&pool).await, [(Some(1), 2), (Some(version), 4)]);
        let held = note(&pool, &on, notes[1]).await;
        assert_eq!(held, Ok((Some("a secret".to_owned()), None)), "{timing}");
        signed(&pool, &on, &TEAMS, teams[1]).await.expect(timing);
    }
}

/// It may quote whatever it has read, in words of its own or in Postgres's,
/// and what is wrong with a table is for the log.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn what_fails_in_a_function_is_told_by_its_code_alone(pool: PgPool) {
    migrate(&pool).await;
    let both = instance(&pool, BOTH).await;
    save_note(&pool, &both, "the secret of one", None).await;
    let text = "(SELECT text FROM things.notes)";
    let logged = TracedErrors::start();
    for (body, code) in [
        (format!("RAISE 'closed: %', {text};"), "(P0001)"),
        (format!("ASSERT false, {text};"), "(P0004)"),
        (format!("PERFORM {text}::integer;"), "(22P02)"),
        (format!("EXECUTE format('SELECT %I', {text});"), "(42703)"),
    ] {
        run(&pool, "DROP FUNCTION IF EXISTS things.stops CASCADE").await;
        run(
            &pool,
            format!(
                "CREATE FUNCTION things.stops() RETURNS trigger LANGUAGE plpgsql \
                 AS $$ BEGIN {body} RETURN NULL; END; $$"
            ),
        )
        .await;
        run(
            &pool,
            "CREATE TRIGGER stops BEFORE UPDATE ON things.notes FOR EACH STATEMENT \
                 EXECUTE FUNCTION things.stops()",
        )
        .await;
        both.new_version().await.expect("a new version");

        let commanded = both.renew(&mut Renewed::default()).await;
        let tended = both.tend(&|| false).await;

        for why in [why_not(commanded), why_not(tended)] {
            assert!(why.contains("things.notes: Postgres gives an"), "{why}");
            assert!(why.ends_with(code), "{why}");
            assert!(!why.contains("the secret of"), "{why}");
        }
    }
    // A cast that is in no function has no place to tell.
    let cast = sqlx::query("SELECT 'the secret of one'::text::integer");
    let error = AppError::internal(cast.execute(&pool).await.expect_err("it is none"));
    let why = against_a_table(&error).expect("of a statement");
    assert!(why.ends_with("(22P02)"), "{why}");
    assert!(!why.contains("the secret of"), "{why}");
    let logged = format!("{:?}", logged.events());
    assert!(!logged.contains("the secret of"), "{logged}");
}

/// It takes each of its statements to the end of its time to find out.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn a_table_that_somebody_locks_waits_for_the_next_pass(pool: PgPool) {
    migrate(&pool).await;
    // Its statements say themselves how long they wait.
    let on = instance(&that_hardly_waits_for_locks(&pool), ON).await;
    save_some(&pool, &on).await;
    on.new_version().await.expect("a new version");
    let mut theirs = pool.begin().await.expect("begin");
    sqlx::query("LOCK TABLE things.phones IN SHARE MODE")
        .execute(&mut *theirs)
        .await
        .expect("the lock");

    let refused = on.tend(&|| false).await.expect_err("it is locked");

    let refused = refused.source().expect("why").to_string();
    assert!(refused.contains("things.phones: "), "{refused}");
    assert!(refused.contains("(57014)"), "{refused}");
    assert!(!refused.contains("things.teams"), "{refused}");
    assert_eq!(on_each(&pool).await, [(Some(1), 3), (Some(2), 3)]);
    theirs.rollback().await.expect("the lock is gone");
    let tended = tend(&on).await;
    assert_eq!((tended.rows, tended.left_out()), (3, 0));
}

/// A look for rows may take half a minute, and a session gives up on a lock
/// sooner.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn a_table_that_is_locked_for_a_moment_is_gone_over_in_the_same_pass(pool: PgPool) {
    migrate(&pool).await;
    let on = instance(&that_hardly_waits_for_locks(&pool), ON).await;
    save_some(&pool, &on).await;
    on.new_version().await.expect("a new version");
    let mut theirs = pool.begin().await.expect("begin");
    sqlx::query("LOCK TABLE things.phones")
        .execute(&mut *theirs)
        .await
        .expect("the lock");

    let (tended, ()) = tokio::join!(tend(&on), async {
        tokio::time::sleep(Duration::from_millis(500)).await;
        theirs.rollback().await.expect("the lock is gone");
    });

    assert_eq!((tended.rows, tended.left_out()), (6, 0));
}

/// Nor is there anything to say of a row then.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn a_database_that_is_read_only_names_each_table_and_no_row(pool: PgPool) {
    migrate(&pool).await;
    let on = instance(&pool, ON).await;
    save_some(&pool, &on).await;
    on.new_version().await.expect("a new version");
    let options = (*pool.connect_options()).clone();
    let options = options.options([("default_transaction_read_only", "on")]);
    let read_only = PgPoolOptions::new().connect_lazy_with(options);
    let keys = instance(&read_only, ON).await;

    let logged = TracedErrors::start();
    let refused = keys.tend(&|| false).await.expect_err("it is read-only");

    let refused = refused.source().expect("why").to_string();
    for table in ["things.phones: cannot", "things.teams: cannot"] {
        assert!(refused.contains(table), "{refused}");
    }
    assert!(
        refused.contains("read-only transaction (25006)"),
        "{refused}"
    );
    assert_eq!(logged.events().len(), 0, "no row is named");
    read_only.close().await;
}

/// A connection that broke says nothing of a row or a table, and the next
/// table would have none either.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn a_connection_that_breaks_ends_the_pass(pool: PgPool) {
    migrate(&pool).await;
    let on = instance(&pool, ON).await;
    let [phone, _] = save_some(&pool, &on).await;
    let ends = "PERFORM pg_terminate_backend(pg_backend_pid()); PERFORM pg_sleep(1); RETURN NEW;";
    trigger(&pool, ends, Some(&[phone])).await;
    on.new_version().await.expect("a new version");

    let broken = on
        .tend(&|| false)
        .await
        .expect_err("its connection is gone");

    let broken = broken.source().expect("why");
    assert!(broken.is::<sqlx::Error>(), "{broken}");
    assert_eq!(on_each(&pool).await, [(Some(1), 6)]);
}

/// As many phones, in the order of their ids.
async fn save_phones(pool: &PgPool, keys: &ModuleKeys, phones: usize) -> Vec<Uuid> {
    let mut saved = Vec::new();
    for _ in 0..phones {
        saved.push(save_phone(pool, keys, "+63").await);
    }
    saved
}

/// The body of a trigger that takes too long, and counts how often it does.
const TOO_SLOW: &str =
    "PERFORM nextval('things.tries'); RAISE 'too long' USING ERRCODE = 'query_canceled';";

/// How often something was tried, by the sequence that counts it.
async fn tries(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT last_value FROM things.tries")
        .fetch_one(pool)
        .await
        .expect("how often")
}

/// Four in a row look like a slow database, and end the pass. Another begins
/// with other rows, so that each is tried in the end, wherever it is.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn slow_rows_keep_no_other_from_being_written(pool: PgPool) {
    migrate(&pool).await;
    run(&pool, "CREATE SEQUENCE things.tries").await;
    let on = instance(&pool, ON).await;
    for slow in [&[0, 1, 2][..], &[0, 1, 2, 8], &[0, 1, 2, 3, 4, 8]] {
        run(&pool, "DROP FUNCTION IF EXISTS things.stops CASCADE").await;
        run(&pool, "DELETE FROM things.phones").await;
        let phones = save_phones(&pool, &on, 9).await;
        let slow: Vec<Uuid> = slow.iter().map(|number: &usize| phones[*number]).collect();
        trigger(&pool, TOO_SLOW, Some(&slow)).await;
        on.new_version().await.expect("a new version");
        let left = async || -> Vec<Uuid> {
            let left = "SELECT user_id FROM things.phones WHERE key_version < \
                 (SELECT max(version) FROM things.data_keys) ORDER BY user_id";
            let left = sqlx::query_scalar(left).fetch_all(&pool).await;
            left.expect("the phones")
        };

        // Three end none. That the first tries of so many passes are all of
        // slow ones happens once in more than a million times.
        let passes = if slow.len() < IN_A_ROW { 1 } else { 40 };
        for _ in 0..passes {
            let _ = on.tend(&|| false).await;
            pass(RESTS_FOR).await;
            if left().await == slow {
                break;
            }
        }

        assert_eq!(left().await, slow);
        // Now there is no other left to try.
        let last = on.tend(&|| false).await;
        if slow.len() > IN_A_ROW {
            assert!(why_not(last).contains("none of 4 rows"));
        } else {
            let last = last.expect("none is left to try");
            let left: Vec<Uuid> = last.left.iter().map(|left| left.row).collect();
            assert_eq!((last.rows, left), (0, slow));
        }
    }
}

/// It may have been only a lock. The log says so, and not what a trigger says
/// of the row.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn an_operator_tries_a_slow_row_again_and_quotes_none(pool: PgPool) {
    migrate(&pool).await;
    run(&pool, "CREATE SEQUENCE things.tries").await;
    let both = instance(&pool, BOTH).await;
    let id = save_note(&pool, &both, "the secret of one", None).await;
    run(
        &pool,
        "CREATE FUNCTION things.stops() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN \
             IF nextval('things.tries') < 3 THEN \
                 RAISE 'too long: %', OLD.text USING ERRCODE = 'query_canceled'; \
             END IF; RETURN NEW; END; $$",
    )
    .await;
    run(
        &pool,
        "CREATE TRIGGER stops BEFORE UPDATE ON things.notes FOR EACH ROW \
             EXECUTE FUNCTION things.stops()",
    )
    .await;

    both.new_version().await.expect("a new version");
    let tables = tables(&both.0.protected);
    let notes = tables.first().expect("the notes");
    let (by, held) = (By::Operator, Held::Skip);

    let refused = both.batch(notes, "TRUE", &[id], by, held).await;
    let renewed = renew(&both).await;

    let refused = refused.err().expect("it is too slow");
    let said = refused.source().expect("why").to_string();
    assert!(said.contains("the secret of one"), "{said}");
    assert_eq!(told(&refused), Refusal::TooSlow.to_string());
    assert_eq!((renewed.rows, renewed.left_out()), (1, 0));
}

/// Each try takes as long as a statement may, and there may be a million.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn a_table_whose_rows_are_all_too_slow_is_given_up_in_time(pool: PgPool) {
    migrate(&pool).await;
    run(&pool, "CREATE SEQUENCE things.tries").await;
    let on = instance(&pool, ON).await;
    let phones = save_phones(&pool, &on, 40).await;
    let team = save_team(&pool, &on, "sales", &[]).await;
    trigger(&pool, TOO_SLOW, Some(&phones)).await;
    on.new_version().await.expect("a new version");

    let refused = why_not(on.tend(&|| false).await);

    assert!(
        refused.contains("things.phones: none of 4 rows"),
        "{refused}"
    );
    assert!(refused.contains("(57014)"), "{refused}");
    // 40, 20, 10, 5, 2, 1, 1, 3, 1, 2 and 1.
    assert_eq!(tries(&pool).await, 11);
    signed(&pool, &on, &TEAMS, team)
        .await
        .expect("the next table");
    assert_eq!(on_each(&pool).await, [(Some(1), 40), (Some(2), 1)]);

    // Also where a batch has become as small as one row.
    let tables = tables(&on.0.protected);
    let table = tables.get(1).expect("the phones");
    let mut pace = Pace::new();
    let mut fails = Vec::new();
    for phone in &phones[..6] {
        let one = slice::from_ref(phone);
        let batch = on.batch_or_halves(table, "TRUE", one, By::Worker, &mut pace, &|| false);
        fails.push(batch.await.failed.is_some());
    }
    assert_eq!(fails, [false, false, false, false, true, true]);
}

/// With `both`, each who has something on a list gets a row, and whoever
/// cannot have one is named: `on` would not start for them.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn whoever_can_have_no_row_is_named_and_holds_up_no_other(pool: PgPool) {
    migrate(&pool).await;
    let both = instance(&pool, BOTH).await;
    let mut people: Vec<Uuid> = (0..4).map(|_| Uuid::now_v7()).collect();
    for person in &people {
        run(
            &pool,
            format!("INSERT INTO things.roles VALUES ('{person}', gen_random_uuid())"),
        )
        .await;
    }
    let without = people.remove(1);
    run(&pool, "CREATE TABLE things.accounts (id UUID PRIMARY KEY)").await;
    for person in &people {
        run(
            &pool,
            format!("INSERT INTO things.accounts VALUES ('{person}')"),
        )
        .await;
    }
    run(
        &pool,
        "ALTER TABLE things.people ADD CONSTRAINT people_id_fkey \
             FOREIGN KEY (id) REFERENCES things.accounts",
    )
    .await;

    let refused = renew(&both).await;

    let named = |refusal: &str| {
        format!(
            "{without} has something in things.roles and no row in things.people, which would \
             sign it, and none can be made: {refusal}"
        )
    };
    assert_eq!(refused.rows, 3);
    assert_eq!(
        reasons(&refused),
        [named("Postgres refuses it (23503, for people_id_fkey)")]
    );
    // One that a trigger passes over, without a word.
    run(
        &pool,
        "ALTER TABLE things.people DROP CONSTRAINT people_id_fkey",
    )
    .await;
    run(
        &pool,
        "CREATE FUNCTION things.stops() RETURNS trigger LANGUAGE plpgsql \
             AS $$ BEGIN RETURN NULL; END; $$",
    )
    .await;
    run(
        &pool,
        "CREATE TRIGGER stops BEFORE INSERT ON things.people FOR EACH ROW \
             EXECUTE FUNCTION things.stops()",
    )
    .await;
    let passed_over = renew(&both).await;
    assert_eq!(
        reasons(&passed_over),
        [named(&Refusal::PassedOver.to_string())]
    );
    // Once it can have one, nothing keeps `on` from starting.
    run(&pool, "DROP FUNCTION things.stops CASCADE").await;
    let made = renew(&both).await;
    assert_eq!((made.rows, made.left_out()), (1, 0));
    instance(&pool, ON).await;
}

/// Has Postgres take too long for more than two phones or teams at once.
async fn take_too_long_for_more_than_two(pool: &PgPool) {
    run(
        pool,
        "CREATE FUNCTION things.stops() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN \
             IF (SELECT count(*) FROM made) > 2 THEN \
                 RAISE 'too long' USING ERRCODE = 'query_canceled'; \
             END IF; RETURN NULL; END; $$",
    )
    .await;
    for table in ["things.phones", "things.teams"] {
        run(
            pool,
            format!(
                "CREATE TRIGGER stops AFTER UPDATE ON {table} REFERENCING NEW TABLE AS made \
                 FOR EACH STATEMENT EXECUTE FUNCTION things.stops()"
            ),
        )
        .await;
    }
}

/// Each try takes seconds, and whoever stops the process waits for it.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn once_told_to_stop_a_pass_tries_no_more_rows(pool: PgPool) {
    migrate(&pool).await;
    let on = instance(&pool, ON).await;
    save_phones(&pool, &on, 8).await;
    take_too_long_for_more_than_two(&pool).await;
    on.new_version().await.expect("a new version");
    // It asks before each look, two at the notes and one at the phones, and
    // before each try: with 8 of them, 4 and 2.
    let asked = AtomicU32::new(0);
    let stop = || asked.fetch_add(1, Ordering::Relaxed) >= 6;

    let stopped = on.tend(&stop).await.expect("it ends early");
    let next = tend(&on).await;

    assert_eq!((stopped.rows, stopped.left_out()), (2, 0));
    assert_eq!((next.rows, next.left_out()), (6, 0));
}

/// Rows with very long lists: as many as one batch takes would never be done
/// in time.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn what_takes_too_long_at_once_is_taken_in_parts(pool: PgPool) {
    migrate(&pool).await;
    let on = instance(&pool, ON).await;
    for _ in 0..7 {
        save_phone(&pool, &on, "+63").await;
        save_team(&pool, &on, "sales", &[]).await;
    }
    take_too_long_for_more_than_two(&pool).await;

    // Without a second try of what took too long, which would take as long.
    let renewed = tokio::time::timeout(Duration::from_secs(5), rotate(&on)).await;

    let renewed = renewed.expect("in time");
    assert_eq!((renewed.rows, renewed.left_out()), (14, 0));
    assert_eq!(on_each(&pool).await, [(Some(2), 14)]);
    // The next batch comes with as many as went well, and the one after it
    // with more.
    on.new_version().await.expect("a new version");
    let tables = tables(&on.0.protected);
    let phones = tables.get(1).expect("the phones");
    let ids = on.look(phones, "TRUE", Rows::After(None, BATCH)).await;
    let (ids, _) = ids.expect("the phones");
    let mut pace = Pace::new();
    let mut write = async |ids: &[Uuid]| {
        let by = By::Worker;
        let batch = on.batch_or_halves(phones, "TRUE", ids, by, &mut pace, &|| false);
        (batch.await.from.len(), pace.at_once)
    };
    assert_eq!(write(&ids).await, (7, 2));
    assert_eq!(write(&ids[..2]).await, (0, 4));
}

/// Without a signature its rows count while `APP_ENCRYPTION` is `off`, so
/// that no root key is needed to take the signatures away. What is encrypted
/// still needs its own.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn while_off_a_module_that_only_signs_needs_no_root_key(pool: PgPool) {
    migrate(&pool).await;
    let on = instance(&pool, ON).await;
    save_team(&pool, &on, "sales", &[Uuid::now_v7()]).await;
    let off = Encryption::new(&EncryptionConfig {
        mode: OFF,
        key: None,
        previous_keys: Vec::new(),
    });
    let off = off.expect("it needs no root key");
    let start = |lists: Protected| {
        let database = with_read_only_reader(pool.clone());
        ModuleKeys::start("things", database, lists, &off)
    };
    let signed = Protected::from(&[TEAMS, PEOPLE][..]);

    let keys = start(signed).await.expect("it starts");
    let renewed = renew(&keys).await;

    assert_eq!((renewed.rows, renewed.left_out()), (1, 0));
    assert_eq!(on_each(&pool).await, [(Some(0), 1)]);
    save_note(&pool, &on, "a secret", None).await;
    let refused = start(ALL).await.err();
    assert!(matches!(refused, Some(KeysError::NoRootKey { .. })));
    // Nor does it miss a version of its rows that is gone.
    save_team(&pool, &on, "support", &[]).await;
    run(&pool, "DELETE FROM things.data_keys").await;
    let keys = start(signed).await.expect("it starts");
    assert_eq!(renew(&keys).await.rows, 1);
    let refused = start(ALL).await.err();
    assert!(matches!(
        refused,
        Some(KeysError::LostKey {
            table: "things.notes",
            ..
        })
    ));
}
