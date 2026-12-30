use std::error::Error as _;

use kernel::testing::TracedErrors;

use super::*;
use crate::{
    crypto::{
        Protected,
        cipher::RootKeys,
        keys::tests::{counted, counted_opener, version},
    },
    testing::{changed, in_mode, module_keys_without_a_database},
};

mod postgres;

/// Who signs in: the domain has brought the address into lower case.
const EMAIL: EncryptedColumn = EncryptedColumn::new("things.people", "encrypted_email")
    .in_place_of_nullable("email")
    .unique_by("email_fingerprint", Same::Exact);
/// Who a letter goes to, as somebody typed it.
const RECIPIENT: EncryptedColumn = EncryptedColumn::new("things.letters", "encrypted_recipient")
    .in_place_of("recipient")
    .found_by("recipient_fingerprint", Same::AnyCase)
    .tied_to(&["kind"]);
const LISTED: &[EncryptedColumn] = &[EMAIL, RECIPIENT];

const ON: EncryptionMode = EncryptionMode::On;
const BOTH: EncryptionMode = EncryptionMode::Both;
const OFF: EncryptionMode = EncryptionMode::Off;

const ADA: &str = "ada@example.com";
const EVE: &str = "eve@example.com";

fn reason(error: &AppError) -> String {
    error.source().expect("its reason").to_string()
}

fn key(root: &RootKeys, number: i32) -> Arc<DataKey> {
    match version(root, number, Standing::Live) {
        Version::Open(_, key) => key,
        Version::Locked { .. } => panic!("it is open"),
    }
}

#[test]
fn a_fingerprint_says_that_two_values_of_a_column_are_the_same_and_nothing_else() {
    const OTHER_COLUMN: EncryptedColumn = EncryptedColumn::new("things.people", "phone");
    const OTHER_TABLE: EncryptedColumn = EncryptedColumn::new("things.others", "encrypted_email");
    let root = RootKeys::random();
    let (key, newer) = (key(&root, 1), key(&root, 2));
    let of = |same, key: &DataKey, column: &EncryptedColumn, value: &str| {
        let fingerprint = Fingerprint {
            name: "email_fingerprint",
            same,
            unique: false,
        };
        fingerprint.of(key, column, value)
    };

    let exact = of(Same::Exact, &key, &EMAIL, ADA);

    assert_eq!(exact.len(), 32);
    assert_eq!(exact, of(Same::Exact, &key, &EMAIL, ADA));
    for other in [
        of(Same::Exact, &key, &EMAIL, EVE),
        of(Same::Exact, &key, &EMAIL, "Ada@Example.com"),
        of(Same::Exact, &newer, &EMAIL, ADA),
        of(Same::Exact, &key, &OTHER_COLUMN, ADA),
        of(Same::Exact, &key, &OTHER_TABLE, ADA),
    ] {
        assert_ne!(exact, other);
    }
    let in_any_case = of(Same::AnyCase, &key, &EMAIL, "ÅDA@Example.com");
    assert_eq!(
        in_any_case,
        of(Same::AnyCase, &key, &EMAIL, "åda@example.COM")
    );
    assert_ne!(
        in_any_case,
        of(Same::AnyCase, &key, &EMAIL, "ada@example.com")
    );
}

/// Whoever can write to the database can put one that is there on any row.
#[test]
fn a_fingerprint_alone_finds_no_row() {
    let root = RootKeys::random();
    let (live, retired) = (key(&root, 2), key(&root, 1));
    let (ada, eve) = (Uuid::now_v7(), Uuid::now_v7());
    let sealed = |key: &DataKey, row: Uuid, value: &str| {
        let parts: [&[u8]; 4] = [
            b"value",
            b"things.people",
            b"encrypted_email",
            row.as_bytes(),
        ];
        let place = crate::crypto::cipher::Place::new(&parts);
        Some(key.values.seal(&place, value.as_bytes()))
    };
    // Each has the fingerprint of the address that is looked for, Eve's.
    let rows = [
        (eve, Some(2), sealed(&live, eve, EVE), [true; 3]),
        // An admin's row, which Eve would sign in as.
        (ada, Some(2), sealed(&live, ada, ADA), [false; 3]),
        (ada, Some(2), sealed(&live, eve, EVE), [false; 3]),
        (ada, Some(2), None, [false; 3]),
        (ada, None, Some(EVE.into()), [false; 3]),
        (ada, Some(0), Some(EVE.into()), [false; 3]),
        (ada, Some(9), sealed(&live, ada, EVE), [false; 3]),
        // Put back from a copy of the database.
        (
            ada,
            Some(1),
            sealed(&retired, ada, EVE),
            [false, true, true],
        ),
    ];
    let traced = TracedErrors::start();

    let counts = counted(|meter| {
        for (id, version, sealed, found) in rows {
            for (mode, found) in [ON, BOTH, OFF].into_iter().zip(found) {
                let versions = [
                    (1, Version::Open(Standing::Retired, Arc::clone(&retired))),
                    (2, Version::Open(Standing::Live, Arc::clone(&live))),
                ];
                let opener = counted_opener(mode, versions, meter);
                let row = Candidate {
                    id,
                    version,
                    sealed: sealed.clone(),
                    readable: None,
                    is_readable: false,
                    ties: Vec::new(),
                };
                let wanted = Wanted {
                    column: EMAIL,
                    replaced: EMAIL.replaces.expect("a readable one"),
                    fingerprint: EMAIL.fingerprint.expect("a fingerprint"),
                    value: EVE,
                };
                let held = holds(&row, &wanted, &opener);
                assert_eq!(held, Some(found), "{version:?} {mode:?}");
            }
        }
    });

    let events = traced.events();
    assert_eq!(events.len(), 6 * 3 + 1);
    for event in &events {
        assert!(event.message.starts_with("a row was left out"));
        assert_eq!(event.fields["row"], ada.to_string());
        assert!(!format!("{event:?}").contains('@'), "{event:?}");
    }
    let expected = [
        // In each mode: two whose value is another or none, and one that does
        // not open.
        ("changed things.people", 3 * 3),
        ("retired_key things.people", 1),
        // Two that name no version, and one of a version that there is not.
        ("things.people unknown_key", 3 * 3),
    ];
    assert_eq!(
        counts,
        expected.map(|(what, count)| (what.to_owned(), count))
    );
}

/// `keys` say what is wrong with a list before they make anything.
#[test]
fn a_list_says_what_cannot_be_found_by() {
    const PHONE: EncryptedColumn = EncryptedColumn::new("things.people", "encrypted_phone")
        .in_place_of("phone")
        .unique_by("phone_fingerprint", Same::Exact);
    const NAME: EncryptedColumn = EncryptedColumn::new("things.people", "name");
    const NICK: EncryptedColumn =
        EncryptedColumn::new("things.nicks", "encrypted_nick").in_place_of("nick");
    const LISTS: [(&[EncryptedColumn], &str); 4] = [
        (
            &[NAME.found_by("name_fingerprint", Same::Exact)],
            "which takes no readable column's place",
        ),
        (&[EMAIL, PHONE], "has two unique encrypted columns"),
        (
            &[EMAIL, NICK.unique_by("nick_fingerprint", Same::AnyCase)],
            "things.nicks.encrypted_nick is unique in any letter case",
        ),
        (
            &[EMAIL, NAME.tied_to(&["email_fingerprint"])],
            "is tied to email_fingerprint",
        ),
    ];

    for (list, why) in LISTS {
        let mistake = Protected::from(list).mistake().expect(why).to_string();
        assert!(mistake.contains(why), "{mistake}");
    }
    let mistake = Protected::from(LISTED).mistake();
    assert!(mistake.is_none(), "{mistake:?}");
}

/// What it stands beside is found by it after the key has changed, since
/// nothing could make it anew; and nobody makes it without the key.
#[tokio::test]
async fn a_lasting_code_is_the_same_after_the_key_has_changed() {
    let keys = module_keys_without_a_database("things", LISTED);
    let code = async |keys: &ModuleKeys, parts: &[&[u8]]| {
        let code = keys.lasting_code(parts).await;
        code.expect("a code")
    };
    let parts: &[&[u8]] = &[b"calls", b"ada@example.com"];

    let first = code(&keys, parts).await.expect("one with `on`");
    let later = changed(&changed(&keys));
    assert_eq!(code(&later, parts).await, Some(first));
    assert_eq!(code(&in_mode(&later, BOTH), parts).await, Some(first));
    assert_eq!(code(&in_mode(&later, OFF), parts).await, None);
    assert_ne!(
        code(&keys, &[b"call", b"sada@example.com"]).await,
        Some(first)
    );
    let others = module_keys_without_a_database("things", LISTED);
    assert_ne!(code(&others, parts).await, Some(first));
}
