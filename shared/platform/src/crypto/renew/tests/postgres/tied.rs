//! Values that are tied to what another encrypted one of their row says
//! ([`EncryptedColumn::tied_to`]).

use super::{check::check, *};
use crate::{crypto::Same, testing::encrypted_columns_are_there};

/// Goes to its address alone, about what it says it is about.
const TEXT: EncryptedColumn = EncryptedColumn::new("things.letters", "encrypted_text")
    .in_place_of("text")
    .tied_to(&["address", "title"]);
const ADDRESS: EncryptedColumn = EncryptedColumn::new("things.letters", "encrypted_address")
    .in_place_of("address")
    .found_by("address_fingerprint", Same::AnyCase);
const TITLE: EncryptedColumn =
    EncryptedColumn::new("things.letters", "encrypted_title").in_place_of_nullable("title");
/// Was there encrypted from the first, and is tied to a readable value too.
const CODE: EncryptedColumn =
    EncryptedColumn::new("things.letters", "code").tied_to(&["reader", "address"]);
const LISTED: &[EncryptedColumn] = &[TEXT, ADDRESS, TITLE, CODE];

const TO: &str = "ada@example.com";
const ABOUT: &str = "Reset your password";

/// What [`save`] writes: a letter's text, its address, its title and its
/// code.
const WRITTEN: [Option<&str>; 4] = [Some("a link"), Some(TO), Some(ABOUT), Some("4711")];

async fn migrate(pool: &PgPool) {
    for statement in [
        "CREATE SCHEMA things",
        DATA_KEYS,
        CHANGES,
        "CREATE TABLE things.letters (id UUID PRIMARY KEY, text TEXT NOT NULL DEFAULT '', \
             encrypted_text BYTEA, address TEXT NOT NULL DEFAULT '', encrypted_address BYTEA, \
             address_fingerprint BYTEA, title TEXT, encrypted_title BYTEA, code BYTEA, \
             reader TEXT NOT NULL DEFAULT 'ada', key_version INTEGER)",
        "CREATE INDEX letters_key_version_idx ON things.letters (key_version)",
        "CREATE INDEX letters_text_idx ON things.letters (id) WHERE text <> ''",
        "CREATE INDEX letters_address_idx ON things.letters (id) WHERE address <> ''",
        "CREATE INDEX letters_title_idx ON things.letters (id) WHERE title IS NOT NULL",
        "CREATE INDEX letters_found_idx ON things.letters (address_fingerprint)",
        "CREATE INDEX letters_lower_idx ON things.letters (lower(address))",
    ] {
        run(pool, statement).await;
    }
    for statement in the_trigger_for("things.letters", LISTED) {
        run(pool, statement).await;
    }
}

async fn instance(pool: &PgPool, mode: EncryptionMode) -> ModuleKeys {
    let encryption = Encryption::for_tests().with_mode(mode);
    ModuleKeys::start("things", pool.clone().into(), LISTED, &encryption)
        .await
        .expect("it starts")
}

/// Saves a letter, as an adapter does.
async fn save(pool: &PgPool, keys: &ModuleKeys) -> Uuid {
    save_to(pool, keys, TO).await
}

/// As [`save`], to `address`.
async fn save_to(pool: &PgPool, keys: &ModuleKeys, address: &str) -> Uuid {
    let id = Uuid::now_v7();
    let sealer = keys.to_write().await.expect("a key to write with");
    let ties = [
        ("reader", Some(b"ada".as_slice())),
        ("address", Some(address.as_bytes())),
        ("title", Some(ABOUT.as_bytes())),
    ];
    let row = sealer.row(id).tied_to(&ties);
    let text = row.seal_in_place(&TEXT, "a link").expect("sealed");
    let address = row.seal_in_place(&ADDRESS, address).expect("sealed");
    let title = row.seal_in_place(&TITLE, ABOUT).expect("sealed");
    sqlx::query(
        "INSERT INTO things.letters (id, text, encrypted_text, address, encrypted_address, \
             address_fingerprint, title, encrypted_title, code, key_version) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
    )
    .bind(id)
    .bind(text.readable)
    .bind(text.sealed)
    .bind(address.readable)
    .bind(address.sealed)
    .bind(address.fingerprint)
    .bind(title.readable)
    .bind(title.sealed)
    .bind(row.seal(&CODE, b"4711").expect("sealed"))
    .bind(row.version())
    .execute(pool)
    .await
    .expect("a letter");
    id
}

/// What the row of a letter holds.
#[derive(sqlx::FromRow)]
struct LetterRow {
    text: String,
    encrypted_text: Option<Vec<u8>>,
    address: String,
    encrypted_address: Option<Vec<u8>>,
    title: Option<String>,
    encrypted_title: Option<Vec<u8>>,
    code: Option<Vec<u8>>,
    reader: String,
    key_version: Option<i32>,
}

/// A letter, as an adapter reads it with `keys`: what others are tied to
/// first.
async fn letter(
    pool: &PgPool,
    keys: &ModuleKeys,
    id: Uuid,
) -> Result<[Option<String>; 4], Unopened> {
    let held: LetterRow = sqlx::query_as("SELECT * FROM things.letters WHERE id = $1")
        .bind(id)
        .fetch_one(pool)
        .await
        .expect("the letter");
    let opener = keys.to_read([held.key_version]).await.expect("the keys");
    let row = opener.row(id, held.key_version);
    let sealed = held.encrypted_address.as_deref();
    let address = row.open_in_place(&ADDRESS, sealed, Some(&held.address))?;
    // It may not be null, so it is an empty text where there is none.
    let address = Some(address.unwrap_or_default());
    let title = row.open_in_place(
        &TITLE,
        held.encrypted_title.as_deref(),
        held.title.as_deref(),
    )?;
    let ties = [
        ("reader", Some(held.reader.as_bytes())),
        ("address", address.as_deref().map(str::as_bytes)),
        ("title", title.as_deref().map(str::as_bytes)),
    ];
    let row = row.tied_to(&ties);
    let text = row.open_in_place(&TEXT, held.encrypted_text.as_deref(), Some(&held.text))?;
    let code = held
        .code
        .map(|code| row.open_text(&CODE, &code))
        .transpose()?;
    Ok([text, address, title, code])
}

async fn is_as_written(pool: &PgPool, keys: &ModuleKeys, id: Uuid) {
    is_as_written_to(pool, keys, id, TO).await;
}

/// As [`is_as_written`], for one to `address`.
async fn is_as_written_to(pool: &PgPool, keys: &ModuleKeys, id: Uuid, address: &str) {
    let read = letter(pool, keys, id).await.expect("it counts");
    let [text, _, title, code] = WRITTEN;
    let written = [text, Some(address), title, code];
    assert_eq!(read.each_ref().map(Option::as_deref), written);
}

/// Has the row hold `address` and its title readable alone, beside its text,
/// encrypted alone: as a release leaves it that knows of the text only.
async fn the_text_alone_is_encrypted(pool: &PgPool, id: Uuid, address: &str) {
    let readable = format!(
        "UPDATE things.letters SET address = '{address}', encrypted_address = NULL, \
             address_fingerprint = NULL, title = '{ABOUT}', encrypted_title = NULL \
         WHERE id = '{id}'"
    );
    assert_eq!(run(pool, readable).await, 1);
}

/// The tie is to what the other value says, and not to what a column holds:
/// else a change of the key, or of the setting, would lose the text. Also
/// where the address is an empty text, which is no value once it is encrypted
/// alone, but what the release before tied the text to.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn it_goes_from_each_form_to_each_with_each_key(pool: PgPool) {
    migrate(&pool).await;
    let (on, both, off) = (
        instance(&pool, ON).await,
        instance(&pool, BOTH).await,
        instance(&pool, OFF).await,
    );
    let mut letters = Vec::new();
    for address in [TO, ""] {
        let from_before = Uuid::now_v7();
        let ties_nothing = format!(
            "INSERT INTO things.letters (id, text, address, title, code) \
             VALUES ('{from_before}', 'a link', '{address}', '{ABOUT}', '4711')"
        );
        run(&pool, ties_nothing).await;
        let text_alone = save_to(&pool, &on, address).await;
        the_text_alone_is_encrypted(&pool, text_alone, address).await;
        letters.extend([(from_before, address), (text_alone, address)]);
        for keys in [&on, &both, &off] {
            letters.push((save_to(&pool, keys, address).await, address));
        }
    }

    // Each counts as it is, before anybody goes over them.
    for keys in [&both, &off] {
        for (id, address) in &letters {
            is_as_written_to(&pool, keys, *id, address).await;
        }
        let checked = check(keys).await;
        assert_eq!((checked.rows, checked.do_not_count()), (10, 0));
    }
    // To `on` it goes by `both`, as the guide has it.
    for keys in [&both, &off, &both, &on, &both, &on, &off, &both, &on] {
        let renewed = rotate(keys).await;

        assert_eq!((renewed.rows, renewed.left_out()), (10, 0));
        let checked = check(keys).await;
        assert_eq!((checked.rows, checked.do_not_count()), (10, 0));
        for (id, address) in &letters {
            is_as_written_to(&pool, keys, *id, address).await;
        }
        assert_eq!(renew(keys).await.rows, 0, "it is done");
    }
    // And so does a worker, which nobody asked.
    on.new_version().await.expect("a new version");
    let tended = tend(&on).await;
    assert_eq!((tended.rows, tended.left_out()), (10, 0));
    for (id, address) in &letters {
        is_as_written_to(&pool, &on, *id, address).await;
    }
}

/// A release from before knows nothing of what is encrypted. Once it changes
/// what the text is tied to, that opens no more, but the text is readable
/// too, and counts: with `on` again once it is encrypted anew.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn it_counts_beside_what_a_release_from_before_changes(pool: PgPool) {
    migrate(&pool).await;
    let (on, both, off) = (
        instance(&pool, ON).await,
        instance(&pool, BOTH).await,
        instance(&pool, OFF).await,
    );
    let readable_too = save(&pool, &both).await;
    let alone = save(&pool, &on).await;
    let changed = "UPDATE things.letters SET title = 'Your receipt'";
    assert_eq!(run(&pool, changed).await, 2);
    let [text, address, _, code] = WRITTEN;
    let written = [text, address, Some("Your receipt"), code];

    for keys in [&both, &off] {
        let read = letter(&pool, keys, readable_too).await.expect("it counts");
        assert_eq!(read.each_ref().map(Option::as_deref), written);
    }
    // Whoever changed this one gains nothing.
    for keys in [&both, &off] {
        let why = letter(&pool, keys, alone).await.expect_err("it opens");
        assert!(why.is_for_good(), "{why}");
        assert!(why.to_string().contains("encrypted_text"), "{why}");
    }
    for keys in [&both, &on] {
        let renewed = rotate(keys).await;
        assert_eq!((renewed.rows, renewed.left_out()), (1, 1));
        let read = letter(&pool, keys, readable_too).await.expect("it counts");
        assert_eq!(read.each_ref().map(Option::as_deref), written);
    }
}

/// What somebody does who can write to the table, and has no key: they keep
/// what is encrypted of a letter to somebody else, have an instance with
/// `both` encrypt their own address there, and put the rest back.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn it_does_not_open_beside_another_value_that_the_module_encrypted(pool: PgPool) {
    migrate(&pool).await;
    let (on, both, off) = (
        instance(&pool, ON).await,
        instance(&pool, BOTH).await,
        instance(&pool, OFF).await,
    );
    let mut letters = Vec::new();
    for changed in ["address = 'eve@example.com'", "title = 'Your receipt'"] {
        let id = save(&pool, &on).await;
        run(
            &pool,
            format!(
                "CREATE TABLE things.kept_{} AS TABLE things.letters",
                id.simple()
            ),
        )
        .await;
        // The trigger takes away what was encrypted of a value that changes.
        let forged = format!(
            "UPDATE things.letters SET key_version = NULL, encrypted_text = NULL, code = NULL, \
                 address = '{TO}', title = '{ABOUT}', text = 'theirs' WHERE id = '{id}'"
        );
        run(&pool, forged).await;
        run(
            &pool,
            format!("UPDATE things.letters SET {changed} WHERE id = '{id}'"),
        )
        .await;
        letters.push(id);
    }
    assert_eq!(renew(&both).await.rows, 2);
    assert_eq!(renew(&on).await.rows, 2, "and it is encrypted alone");
    for id in &letters {
        let put_back = format!(
            "UPDATE things.letters AS now SET encrypted_text = kept.encrypted_text \
             FROM things.kept_{} AS kept WHERE now.id = kept.id AND now.id = '{id}'",
            id.simple()
        );
        run(&pool, put_back).await;
    }
    let before = held(&pool).await;

    for keys in [&on, &both, &off] {
        let checked = check(keys).await;
        assert_eq!((checked.rows, checked.do_not_count()), (2, 2));
        let renewed = rotate(keys).await;
        assert_eq!((renewed.rows, renewed.left_out()), (0, 2));
        let named = checked.broken.iter().map(ToString::to_string);
        for why in named.chain(reasons(&renewed)) {
            assert!(why.contains("letters.encrypted_text of the row"), "{why}");
            assert!(why.contains("does not open with version 1"), "{why}");
        }
        for id in &letters {
            let why = letter(&pool, keys, *id).await.expect_err("it is another's");
            assert!(why.is_for_good(), "{why}");
        }
    }
    assert_eq!(held(&pool).await, before, "it stays for whoever looks");
}

/// What the table holds, to see that nothing changed.
async fn held(pool: &PgPool) -> Vec<String> {
    sqlx::query_scalar("SELECT to_jsonb(stored)::text FROM things.letters AS stored ORDER BY id")
        .fetch_all(pool)
        .await
        .expect("the rows")
}

/// Whoever looks for what is wrong is told of the one that is, and not of all
/// that is tied to it. Its version stays for what else it opens.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn where_the_other_does_not_open_that_one_is_named(pool: PgPool) {
    migrate(&pool).await;
    let (on, both, off) = (
        instance(&pool, ON).await,
        instance(&pool, BOTH).await,
        instance(&pool, OFF).await,
    );
    let copied = save(&pool, &both).await;
    run(&pool, "UPDATE things.letters SET code = NULL").await;
    let alone = save(&pool, &on).await;
    // Neither its title nor its address opens, and the readable address is
    // the one that the text was written with.
    let text_alone = save(&pool, &on).await;
    the_text_alone_is_encrypted(&pool, text_alone, TO).await;
    run(
        &pool,
        "UPDATE things.letters SET encrypted_address = '\\x00'",
    )
    .await;
    run(
        &pool,
        format!("UPDATE things.letters SET encrypted_title = '\\x00' WHERE id = '{text_alone}'"),
    )
    .await;

    for (keys, count) in [(&on, false), (&both, false), (&off, true)] {
        let checked = check(keys).await;
        assert_eq!((checked.rows, checked.do_not_count()), (3, 3));
        for broken in &checked.broken {
            let why = broken.to_string();
            assert!(
                why.contains("letters.encrypted_address of the row"),
                "{why}"
            );
            assert!(why.contains("does not open with version 1"), "{why}");
            // With `off`, each of its values has a readable copy.
            let counts = count && broken.row == copied;
            assert_eq!(broken.counts_until_on, counts, "{why}");
        }
    }
    for keys in [&on, &both] {
        for id in [copied, alone, text_alone] {
            let why = letter(&pool, keys, id).await.expect_err("it is broken");
            assert!(why.to_string().contains("encrypted_address"), "{why}");
        }
        let why = reasons(&rotate(keys).await);
        assert_eq!(why.len(), 3, "{why:?}");
        assert!(
            why.iter().all(|why| why.contains("encrypted_address")),
            "{why:?}"
        );
    }

    run(
        &pool,
        format!("DELETE FROM things.letters WHERE id <> '{text_alone}'"),
    )
    .await;
    for _ in 0..3 {
        tend(&on).await;
        an_hour_later(&pool).await;
    }
    let versions = versions(&pool).await;
    assert_eq!(versions.first(), Some(&(1, false, false)), "its text opens");
    // With `off`, a readable value counts whatever is encrypted beside it.
    is_as_written(&pool, &off, text_alone).await;
}

#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn the_helper_takes_a_list_with_such_a_tie(pool: PgPool) {
    migrate(&pool).await;

    encrypted_columns_are_there(&pool, "things", LISTED).await;
}

/// What the helper finds wrong with the tables of `columns`, if anything.
async fn what_the_helper_says(
    pool: &PgPool,
    columns: &'static [EncryptedColumn],
) -> Option<String> {
    // It looks for the module's first key, and has it retired in the end.
    for from_before in ["DELETE FROM things.data_keys", "DELETE FROM things.changes"] {
        run(pool, from_before).await;
    }
    let pool = pool.clone();
    let check = async move {
        encrypted_columns_are_there(&pool, "things", columns).await;
    };
    let refused = tokio::spawn(check).await.err()?.into_panic();
    Some(*refused.downcast::<String>().expect("a message"))
}

/// Else a text would no longer count though it can be read, or be gone though
/// it cannot.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn a_module_is_told_what_its_trigger_does_where_a_tie_changes(pool: PgPool) {
    const CHANGED: &str = "NEW.encrypted_text = OLD.encrypted_text \
         AND (NEW.text IS DISTINCT FROM OLD.text \
              OR (NEW.text <> '' AND (NEW.address IS DISTINCT FROM OLD.address \
                                      OR NEW.title IS DISTINCT FROM OLD.title)))";
    migrate(&pool).await;
    let made = the_trigger_for("things.letters", LISTED);
    let [function, trigger] =
        made.map(|statement| statement.replace("CREATE", "CREATE OR REPLACE"));
    let with = |condition: &str| {
        assert!(function.contains(CHANGED), "{function}");
        function.replace(CHANGED, condition)
    };
    let lost = "which the value of encrypted_text is tied to, so that it opens no more";
    let gone = "a trigger takes away what encrypted_text holds";

    for (change, says) in [
        (
            // As a table's whose values are tied to nothing.
            with(
                "NEW.encrypted_text = OLD.encrypted_text \
                 AND NEW.text IS DISTINCT FROM OLD.text",
            ),
            format!("changes address alone, {lost}"),
        ),
        (
            trigger.replace("OF address, ", "OF "),
            format!("changes address alone, {lost}"),
        ),
        (
            with(&CHANGED.replace("OR NEW.title IS DISTINCT FROM OLD.title", "")),
            format!("changes title alone, {lost}"),
        ),
        (
            // Neither is true where one of the two is a null.
            with(&CHANGED.replace(
                "NEW.title IS DISTINCT FROM OLD.title",
                "NEW.title <> OLD.title",
            )),
            format!("changes title alone, {lost}"),
        ),
        (
            with(&CHANGED.replace("NEW.text <> '' AND ", "")),
            format!("{gone} where address changes, though text does not hold the value"),
        ),
        (
            with(
                "NEW.text <> '' AND (NEW.address IS DISTINCT FROM OLD.address \
                                     OR NEW.title IS DISTINCT FROM OLD.title) \
                 OR NEW.encrypted_text = OLD.encrypted_text \
                    AND NEW.text IS DISTINCT FROM OLD.text",
            ),
            "a trigger changes what is written together with address".to_owned(),
        ),
    ] {
        run(&pool, change.clone()).await;

        let said = what_the_helper_says(&pool, LISTED).await.expect(&change);

        assert!(said.contains(&says), "{change}: {said}");
        for as_it_was in [&function, &trigger] {
            run(&pool, as_it_was).await;
        }
    }
}

/// A table may keep what a value is tied to as it is, such as whose the row
/// is. No release changes that then, so nothing has to come of it, whether
/// the trigger that empties the value knows of it or not. What it does where
/// the table lets something else change has to be right all the same.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn a_tie_that_a_table_lets_nobody_change_asks_nothing_of_its_trigger(pool: PgPool) {
    const NOTE: EncryptedColumn =
        EncryptedColumn::new("things.notes", "encrypted_note").in_place_of_nullable("note");
    const TIED: &[EncryptedColumn] = &[NOTE.tied_to(&["owner_id", "kind"])];
    const REFUSES: &str = "RAISE EXCEPTION 'a note stays its owner''s'";
    for statement in [
        "CREATE SCHEMA things",
        DATA_KEYS,
        CHANGES,
        "CREATE TABLE things.notes (id UUID PRIMARY KEY, note TEXT, encrypted_note BYTEA, \
             owner_id UUID NOT NULL, kind TEXT, key_version INTEGER)",
        "CREATE INDEX notes_key_version_idx ON things.notes (key_version)",
        "CREATE INDEX notes_note_idx ON things.notes (id) WHERE note IS NOT NULL",
    ] {
        run(&pool, statement).await;
    }
    let keeps_the_owner = async |then: &str| {
        for statement in [
            format!(
                "CREATE OR REPLACE FUNCTION things.keep_the_owner() RETURNS trigger \
                     LANGUAGE plpgsql AS $$ \
                 BEGIN \
                     IF NEW.owner_id IS DISTINCT FROM OLD.owner_id THEN {then}; END IF; \
                     RETURN NEW; \
                 END; $$"
            ),
            "CREATE OR REPLACE TRIGGER keep_the_owner BEFORE UPDATE ON things.notes \
             FOR EACH ROW EXECUTE FUNCTION things.keep_the_owner()"
                .to_owned(),
        ] {
            run(&pool, statement).await;
        }
    };
    let empties_it_with = async |ties: &'static [&'static str]| {
        for statement in the_trigger_for("things.notes", &[NOTE.tied_to(ties)]) {
            run(&pool, statement.replace("CREATE", "CREATE OR REPLACE")).await;
        }
    };

    for refuses in [
        REFUSES.to_owned(),
        // As a constraint does, and with the code of the whole class.
        format!("{REFUSES} USING ERRCODE = 'restrict_violation'"),
        format!("{REFUSES} USING ERRCODE = '23000'"),
    ] {
        keeps_the_owner(&refuses).await;
        for known in [&["owner_id", "kind"][..], &["kind"]] {
            empties_it_with(known).await;
            let said = what_the_helper_says(&pool, TIED).await;
            assert_eq!(said, None, "{refuses}, {known:?}");
        }
    }

    let lost = "which the value of encrypted_note is tied to, so that it opens no more";
    for (then, known, says) in [
        (
            REFUSES,
            &["owner_id"][..],
            format!("changes kind alone, {lost}"),
        ),
        ("NULL", &["kind"], format!("changes owner_id alone, {lost}")),
        // One that refuses another kind lets a note have its first.
        (
            "NULL; END IF; IF NEW.kind <> OLD.kind THEN RAISE EXCEPTION 'no'",
            &["owner_id"],
            format!("changes kind alone, {lost}"),
        ),
        // A mistake in a trigger refuses nothing.
        (
            "NEW.kind := 1 / 0",
            &["owner_id", "kind"],
            "division by zero".to_owned(),
        ),
        // A trigger may not keep a value from being emptied, or filled again.
        (
            "NULL; END IF; IF NEW.note IS DISTINCT FROM OLD.note THEN RAISE EXCEPTION 'no'",
            &["owner_id", "kind"],
            "a trigger refuses that note changes".to_owned(),
        ),
    ] {
        keeps_the_owner(then).await;
        empties_it_with(known).await;
        let said = what_the_helper_says(&pool, TIED).await.expect(then);
        assert!(said.contains(&says), "{then}, {known:?}: {said}");
    }
}

/// Where the table refuses what its trigger makes of the row, and not the
/// change, the release before could not write there any more.
#[sqlx::test]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn a_key_version_that_may_not_be_null_is_no_refusal(pool: PgPool) {
    const PAIR: &[EncryptedColumn] = &[
        EncryptedColumn::new("things.pairs", "encrypted_text")
            .in_place_of("text")
            .tied_to(&["address"]),
        EncryptedColumn::new("things.pairs", "encrypted_address").in_place_of("address"),
    ];
    for statement in [
        "CREATE SCHEMA things",
        DATA_KEYS,
        CHANGES,
        "CREATE TABLE things.pairs (id UUID PRIMARY KEY, text TEXT NOT NULL, \
             encrypted_text BYTEA, address TEXT NOT NULL, encrypted_address BYTEA, \
             key_version INTEGER NOT NULL)",
        "CREATE INDEX pairs_key_version_idx ON things.pairs (key_version)",
        "CREATE INDEX pairs_text_idx ON things.pairs (id) WHERE text <> ''",
        "CREATE INDEX pairs_address_idx ON things.pairs (id) WHERE address <> ''",
    ] {
        run(&pool, statement).await;
    }
    for statement in the_trigger_for("things.pairs", PAIR) {
        run(&pool, statement).await;
    }

    let said = what_the_helper_says(&pool, PAIR).await.expect("it is told");
    assert!(said.contains("null value in column"), "{said}");

    let may_be_null = "ALTER TABLE things.pairs ALTER COLUMN key_version DROP NOT NULL";
    run(&pool, may_be_null).await;
    assert_eq!(what_the_helper_says(&pool, PAIR).await, None);
}
