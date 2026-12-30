//! The arithmetic: how a value is encrypted, and what each key is made
//! from. Nothing here knows of a database.

use std::sync::Arc;

use aws_lc_rs::{
    aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey},
    cmac, hkdf, hmac,
    rand::{self, SystemRandom},
};

/// The bytes of every key here.
const KEY_BYTES: usize = 32;

/// Half of the random bytes in front of an encrypted value.
const HALF_NONCE_BYTES: usize = 12;

/// Random bytes, for a key or a nonce.
fn random() -> [u8; KEY_BYTES] {
    rand::generate(&SystemRandom::new())
        .expect("aws-lc ends the process rather than give no random bytes")
        .expose()
}

/// A key for one use, which `label` names, made from `secret` with
/// HKDF-SHA256 (RFC 5869). Two labels give keys that say nothing of each
/// other.
fn derived(secret: &[u8], label: &'static str) -> [u8; KEY_BYTES] {
    let mut key = [0; KEY_BYTES];
    hkdf::Salt::none(hkdf::HKDF_SHA256)
        .extract(secret)
        .expand(&[label.as_bytes()], hkdf::HKDF_SHA256)
        .and_then(|made| made.fill(&mut key))
        .expect("HKDF-SHA256 gives 32 bytes at once");
    key
}

/// `parts` in their order, each behind its length, so that no two lists of
/// parts are the same bytes.
fn joined(parts: &[&[u8]]) -> Vec<u8> {
    let mut joined = Vec::new();
    for part in parts {
        let length = u64::try_from(part.len()).expect("a length has at most 64 bits");
        joined.extend_from_slice(&length.to_be_bytes());
        joined.extend_from_slice(part);
    }
    joined
}

/// Where a value belongs. It is encrypted together with its place, and
/// opens nowhere else.
pub(super) struct Place(Vec<u8>);

impl Place {
    /// The place that `parts` name, in their order: no two lists of parts
    /// make one place.
    pub fn new(parts: &[&[u8]]) -> Self {
        Self(joined(parts))
    }
}

/// Encrypts with XAES-256-GCM (<https://c2sp.org/XAES-256-GCM>):
/// AES-256-GCM, with a key of its own for each value. That key is made from
/// this one and the first half of the 24 random bytes in front of the value,
/// so that one key is good for more values than anybody has: 2^80, where
/// AES-256-GCM by itself, with random nonces, stops at 2^32.
pub(super) struct Cipher(cmac::Key);

impl Cipher {
    fn new(key: &[u8; KEY_BYTES]) -> Self {
        Self(cmac::Key::new(cmac::AES_256, key).expect("a key of AES-256 has 32 bytes"))
    }

    /// The key of the one value that `salt` was made for.
    fn key(&self, salt: &[u8; HALF_NONCE_BYTES]) -> LessSafeKey {
        let half = |counter: u8| {
            let mut mac = cmac::Context::with_key(&self.0);
            mac.update(&[0, counter, b'X', 0])
                .and_then(|()| mac.update(salt))
                .and_then(|()| mac.sign())
                .expect("AES-256 has a CMAC of every message")
        };
        let key = [half(1).as_ref(), half(2).as_ref()].concat();
        LessSafeKey::new(
            UnboundKey::new(&AES_256_GCM, &key).expect("two CMACs of 16 bytes are a key's 32"),
        )
    }

    /// `value`, encrypted for `place`: 24 random bytes, then as many as the
    /// value has, then 16 that prove both the value and its place.
    pub fn seal(&self, place: &Place, value: &[u8]) -> Vec<u8> {
        let random = random();
        let halves = random.split_first_chunk().and_then(|(salt, rest)| {
            let (nonce, _) = rest.split_first_chunk()?;
            Some((salt, nonce))
        });
        let (salt, nonce) = halves.expect("32 bytes have two halves of 12 in them");
        let mut sealed = value.to_vec();
        self.key(salt)
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(*nonce),
                Aad::from(&place.0),
                &mut sealed,
            )
            .expect("no value that a column holds is as long as 64 GiB");
        [salt.as_slice(), nonce.as_slice(), sealed.as_slice()].concat()
    }

    /// The value that [`seal`](Self::seal) encrypted for `place`. `None` if
    /// it was changed since, or was encrypted for another place, or with
    /// another key: which of them, nothing can tell.
    pub fn open(&self, place: &Place, sealed: &[u8]) -> Option<Vec<u8>> {
        let (salt, rest) = sealed.split_first_chunk()?;
        let (nonce, value) = rest.split_first_chunk()?;
        let mut value = value.to_vec();
        let length = self
            .key(salt)
            .open_in_place(
                Nonce::assume_unique_for_key(*nonce),
                Aad::from(&place.0),
                &mut value,
            )
            .ok()?
            .len();
        value.truncate(length);
        Some(value)
    }
}

/// Signs with HMAC-SHA256 (RFC 2104): only who has the key can make the code
/// of a message, or check one.
pub(super) struct Signer(hmac::Key);

impl Signer {
    fn new(key: &[u8; KEY_BYTES]) -> Self {
        Self(hmac::Key::new(hmac::HMAC_SHA256, key))
    }

    /// The code of `parts`, in their order: 32 bytes, always the same.
    pub fn sign(&self, parts: &[&[u8]]) -> Vec<u8> {
        hmac::sign(&self.0, &joined(parts)).as_ref().to_vec()
    }

    /// Whether `code` is what [`sign`](Self::sign) makes of `parts`. How
    /// long it takes does not say where a wrong one differs.
    pub fn checks(&self, parts: &[&[u8]], code: &[u8]) -> bool {
        hmac::verify(&self.0, &joined(parts), code).is_ok()
    }
}

/// The secret of one version of a module's key, as it is locked and kept.
pub(super) struct DataSecret([u8; KEY_BYTES]);

impl DataSecret {
    pub fn random() -> Self {
        Self(random())
    }
}

/// One version of a module's key, ready for use: a key for each use, made
/// from the version's secret.
pub(super) struct DataKey {
    /// Encrypts the module's values.
    pub values: Cipher,
    /// Signs the module's rows.
    pub rows: Signer,
    /// Makes the fingerprints that rows are found by.
    pub fingerprints: Signer,
}

impl DataKey {
    fn new(secret: &DataSecret) -> Self {
        Self {
            values: Cipher::new(&derived(&secret.0, "values")),
            rows: Signer::new(&derived(&secret.0, "signatures")),
            fingerprints: Signer::new(&derived(&secret.0, "fingerprints")),
        }
    }
}

/// Whether the values that a version of a key encrypted still count. It is
/// locked in with the version's secret, so that changing the database does
/// not change it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Standing {
    Live,
    /// No row used it any more: one that does was put back.
    Retired,
}

impl Standing {
    fn name(self) -> &'static str {
        match self {
            Self::Live => "live",
            Self::Retired => "retired",
        }
    }
}

/// The highest number that [`RootKeys::own_number`] looks for of those that
/// no row names. The server counts from 1, and one on with each change of the
/// key: so many are enough for one a week over nineteen years.
const LAST_OWN_NUMBER: i32 = 1_000;

/// What locks the modules' keys, and nothing else: the root key, and those
/// that it replaced, which still open what they locked.
pub(super) struct RootKeys {
    current: Cipher,
    previous: Vec<Cipher>,
}

impl RootKeys {
    pub fn new<'a>(current: &str, previous: impl IntoIterator<Item = &'a str>) -> Self {
        let cipher = |secret: &str| Cipher::new(&derived(secret.as_bytes(), "root key"));
        Self {
            current: cipher(current),
            previous: previous.into_iter().map(cipher).collect(),
        }
    }

    /// A root key that nobody has written down.
    pub fn random() -> Self {
        Self {
            current: Cipher::new(&random()),
            previous: Vec::new(),
        }
    }

    /// The place of a version's secret: whose it is, and how it stands.
    fn place(module: &str, version: i32, standing: Standing) -> Place {
        Place::new(&[
            b"data key",
            module.as_bytes(),
            &version.to_be_bytes(),
            standing.name().as_bytes(),
        ])
    }

    /// Locks the secret of a version of `module`'s key, with how it stands.
    pub fn lock(
        &self,
        module: &str,
        version: i32,
        standing: Standing,
        secret: &DataSecret,
    ) -> Vec<u8> {
        self.current
            .seal(&Self::place(module, version, standing), &secret.0)
    }

    /// Opens what [`lock`](Self::lock) locked, with whichever root key fits,
    /// and says how the version stands. `None` if none fits.
    pub fn unlock(
        &self,
        module: &str,
        version: i32,
        locked: &[u8],
    ) -> Option<(Standing, Arc<DataKey>)> {
        let unlocked = self.open(module, version, locked)?;
        Some((unlocked.standing, Arc::new(DataKey::new(&unlocked.secret))))
    }

    /// As [`unlock`](Self::unlock), for who changes the root key, or how the
    /// version stands: with the secret, to lock it anew.
    pub fn open(&self, module: &str, version: i32, locked: &[u8]) -> Option<Unlocked> {
        [Standing::Live, Standing::Retired]
            .into_iter()
            .find_map(|standing| {
                let place = Self::place(module, version, standing);
                let (previous, secret) = [&self.current]
                    .into_iter()
                    .chain(&self.previous)
                    .enumerate()
                    .find_map(|(number, root)| Some((number, root.open(&place, locked)?)))?;
                Some(Unlocked {
                    standing,
                    secret: DataSecret(secret.try_into().ok()?),
                    previous,
                })
            })
    }

    /// The number of a version that does not open under the one that its row
    /// has: the one that the server gave it, which somebody has changed there
    /// since. `None` if no root key opens it under any that may be its own.
    /// `named` are the numbers that rows name.
    pub fn own_number(&self, module: &str, locked: &[u8], named: &[i32]) -> Option<i32> {
        let mut numbers = named.iter().copied().chain(1..=LAST_OWN_NUMBER);
        numbers.find(|&number| self.open(module, number, locked).is_some())
    }

    /// Locks what [`open`](Self::open) opened, as `standing` from now on,
    /// with the root key that locked it before: which one that is changes
    /// only when an operator says so.
    pub fn restand(
        &self,
        module: &str,
        version: i32,
        standing: Standing,
        unlocked: &Unlocked,
    ) -> Vec<u8> {
        let root = match unlocked.previous.checked_sub(1) {
            None => &self.current,
            Some(index) => self.previous.get(index).unwrap_or(&self.current),
        };
        root.seal(&Self::place(module, version, standing), &unlocked.secret.0)
    }

    /// How many root keys the current one replaced, of those in the settings.
    pub fn previous(&self) -> usize {
        self.previous.len()
    }
}

/// What a root key opened.
pub(super) struct Unlocked {
    pub standing: Standing,
    pub secret: DataSecret,
    /// Which root key opened it: 0 for the current one, or the number of the
    /// previous one, as the settings list them.
    pub previous: usize,
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::crypto::{EncryptedColumn, Same};

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    /// The bytes that `text` writes down in hex.
    pub fn unhex(text: &str) -> Vec<u8> {
        let byte = |digits| {
            let digits = str::from_utf8(digits).expect("ASCII");
            u8::from_str_radix(digits, 16).expect("hex")
        };
        text.as_bytes().chunks(2).map(byte).collect()
    }

    /// Its own examples, at <https://c2sp.org/XAES-256-GCM>: what they
    /// encrypt is `XAES-256-GCM`, behind the random bytes
    /// `ABCDEFGHIJKLMNOPQRSTUVWX`.
    #[test]
    fn opens_what_the_specification_encrypts() {
        for (key, place, sealed) in [
            (
                [1; KEY_BYTES],
                "",
                "4142434445464748494a4b4c4d4e4f505152535455565758\
                 ce546ef63c9cc60765923609b33a9a1974e96e52daf2fcf7075e2271",
            ),
            (
                [3; KEY_BYTES],
                "c2sp.org/XAES-256-GCM",
                "4142434445464748494a4b4c4d4e4f505152535455565758\
                 986ec1832593df5443a179437fd083bf3fdb41abd740a21f71eb769d",
            ),
        ] {
            let place = Place(place.as_bytes().to_vec());

            let opened = Cipher::new(&key).open(&place, &unhex(sealed));

            assert_eq!(opened.as_deref(), Some(b"XAES-256-GCM".as_slice()));
        }
    }

    #[test]
    fn a_value_opens_as_it_was_and_never_looks_the_same_twice() {
        let cipher = Cipher::new(&random());
        let place = Place::new(&[b"here"]);

        for value in [b"".as_slice(), b"a", "Grüße".as_bytes(), &[0; 5_000]] {
            let (one, other) = (cipher.seal(&place, value), cipher.seal(&place, value));

            assert_eq!(one.len(), 24 + value.len() + 16);
            assert_ne!(one, other, "two of the same value say nothing of it");
            assert_eq!(cipher.open(&place, &one).as_deref(), Some(value));
            assert_eq!(cipher.open(&place, &other).as_deref(), Some(value));
        }
    }

    #[test]
    fn a_value_that_was_changed_cut_or_moved_does_not_open() {
        let cipher = Cipher::new(&random());
        let place = Place::new(&[b"here"]);
        let sealed = cipher.seal(&place, b"a value");

        for changed in 0..sealed.len() {
            let mut other = sealed.clone();
            other[changed] ^= 1;
            assert_eq!(cipher.open(&place, &other), None, "byte {changed}");
            assert_eq!(
                cipher.open(&place, &sealed[..changed]),
                None,
                "{changed} bytes"
            );
        }
        assert_eq!(cipher.open(&Place::new(&[b"there"]), &sealed), None);
        assert_eq!(Cipher::new(&random()).open(&place, &sealed), None);
        assert_eq!(
            cipher.open(&place, &sealed).as_deref(),
            Some(b"a value".as_slice())
        );
    }

    #[test]
    fn no_two_lists_of_parts_are_the_same() {
        let lists: [&[&[u8]]; 6] = [
            &[],
            &[b""],
            &[b"", b""],
            &[b"ab", b"c"],
            &[b"a", b"bc"],
            &[b"abc"],
        ];

        let signer = Signer::new(&random());
        for (index, one) in lists.iter().enumerate() {
            let code = signer.sign(one);
            for other in &lists[index + 1..] {
                assert_ne!(Place::new(one).0, Place::new(other).0, "{one:?} {other:?}");
                assert!(!signer.checks(other, &code), "{one:?} {other:?}");
            }
        }
    }

    /// The first example of RFC 4231, whose key is 20 bytes: here it is
    /// filled up with the zeros that HMAC adds by itself.
    #[test]
    fn signs_as_the_specification_does() {
        let mut key = [0; KEY_BYTES];
        key[..20].fill(0x0b);
        let signer = Signer::new(&key);

        let code = hmac::sign(&signer.0, b"Hi There");

        assert_eq!(
            hex(code.as_ref()),
            "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
        );
    }

    #[test]
    fn a_code_is_for_what_was_signed_alone_and_whole() {
        let signer = Signer::new(&random());
        let code = signer.sign(&[b"a row", b"admin"]);

        assert_eq!(code.len(), 32);
        assert!(signer.checks(&[b"a row", b"admin"], &code));
        assert!(!signer.checks(&[b"a row", b"user"], &code));
        assert!(!Signer::new(&random()).checks(&[b"a row", b"admin"], &code));
        for changed in 0..code.len() {
            let mut other = code.clone();
            other[changed] ^= 1;
            assert!(
                !signer.checks(&[b"a row", b"admin"], &other),
                "byte {changed}"
            );
            let cut = &code[..changed];
            assert!(
                !signer.checks(&[b"a row", b"admin"], cut),
                "{changed} bytes"
            );
        }
    }

    #[test]
    fn a_version_opens_with_the_root_key_that_locked_it_until_that_is_taken_away() {
        let secrets: [String; 3] = [(); 3].map(|()| hex(&random()));
        let [old, new, other] = secrets.each_ref().map(String::as_str);
        let locked =
            RootKeys::new(old, []).lock("orders", 1, Standing::Live, &DataSecret::random());
        let standing = |root: RootKeys| root.unlock("orders", 1, &locked).map(|(found, _)| found);

        assert_eq!(standing(RootKeys::new(old, [])), Some(Standing::Live));
        assert_eq!(
            standing(RootKeys::new(new, [other, old])),
            Some(Standing::Live)
        );
        assert_eq!(standing(RootKeys::new(new, [other])), None);
    }

    #[test]
    fn a_locked_version_is_tied_to_its_module_its_number_and_how_it_stands() {
        let root = RootKeys::random();
        let secret = DataSecret::random();
        let place = Place::new(&[b"a value"]);
        let value = DataKey::new(&secret).values.seal(&place, b"kept");

        for standing in [Standing::Live, Standing::Retired] {
            let locked = root.lock("orders", 1, standing, &secret);

            let (found, key) = root.unlock("orders", 1, &locked).expect("it opens");
            assert_eq!(found, standing);
            assert_eq!(
                key.values.open(&place, &value).as_deref(),
                Some(b"kept".as_slice())
            );
            assert!(root.unlock("orders", 2, &locked).is_none());
            assert!(root.unlock("users", 1, &locked).is_none());
        }
    }

    /// Else the next release would find no row that this one wrote.
    #[test]
    fn a_version_whose_number_was_changed_is_found_by_its_own() {
        let root = RootKeys::random();
        for (number, standing) in [
            (1, Standing::Live),
            (3, Standing::Retired),
            (LAST_OWN_NUMBER, Standing::Live),
        ] {
            let locked = root.lock("orders", number, standing, &DataSecret::random());
            assert_eq!(root.own_number("orders", &locked, &[]), Some(number));
            assert_eq!(root.own_number("files", &locked, &[number]), None);
            let another = RootKeys::random();
            assert_eq!(another.own_number("orders", &locked, &[number]), None);
        }
        // One so high is found by the rows that name it.
        let high = LAST_OWN_NUMBER + 1;
        let locked = root.lock("orders", high, Standing::Live, &DataSecret::random());
        assert_eq!(root.own_number("orders", &locked, &[]), None);
        assert_eq!(root.own_number("orders", &locked, &[2, high]), Some(high));
    }

    #[test]
    fn a_fingerprint_is_the_same_in_every_release() {
        const EMAIL: EncryptedColumn =
            EncryptedColumn::new("customers.customers", "encrypted_email")
                .found_by("email_fingerprint", Same::AnyCase);
        let key = DataKey::new(&DataSecret([7; KEY_BYTES]));
        let fingerprint = EMAIL.fingerprint.expect("it has one");

        assert_eq!(
            hex(&fingerprint.of(&key, &EMAIL, "Ada@Example.com")),
            "29cb56b6dee836d652377af178e057766e580454d783aab3b7bccf1ec5761cb5"
        );
    }

    /// Else what one use gives away would weaken the other.
    #[test]
    fn each_use_of_a_secret_has_a_key_of_its_own() {
        let secret = random();

        assert_ne!(derived(&secret, "one use"), derived(&secret, "another"));
        assert_ne!(derived(&secret, "one use"), secret);
        assert_eq!(derived(&secret, "one use"), derived(&secret, "one use"));
        let key = DataKey::new(&DataSecret(secret));
        assert_ne!(
            key.rows.sign(&[b"a row"]),
            key.fingerprints.sign(&[b"a row"])
        );
    }
}
