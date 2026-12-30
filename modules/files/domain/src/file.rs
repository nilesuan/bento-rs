use std::fmt;

use kernel::Timestamp;
use uuid::Uuid;

use crate::FileError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FileId(Uuid);

impl FileId {
    /// A new, time-ordered (UUIDv7) id.
    pub fn generate() -> Self {
        Self(Uuid::now_v7())
    }

    pub fn from_uuid(id: Uuid) -> Self {
        Self(id)
    }

    pub fn as_uuid(self) -> Uuid {
        self.0
    }
}

impl fmt::Display for FileId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// Who uploaded a file and owns it. To the files module it is only an id;
/// that it is a users-module id is decided by whoever signs callers in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct OwnerId(Uuid);

impl OwnerId {
    pub fn from_uuid(id: Uuid) -> Self {
        Self(id)
    }

    pub fn as_uuid(self) -> Uuid {
        self.0
    }
}

/// A file's name, as the uploader gave it: what a download is saved as.
///
/// 1 to [`FileName::MAX_CHARS`] characters once trimmed, with no `/` or
/// `\`, so that it is never a path, no control characters, which could
/// break the headers it is sent in, and none of Unicode's invisible
/// text-direction controls (its marks, embeddings, overrides and isolates),
/// which can make `invoice\u{202e}fdp.exe` display as `invoiceexe.pdf`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileName(String);

impl FileName {
    pub const MAX_CHARS: usize = 255;

    pub fn parse(name: &str) -> Result<Self, FileError> {
        let name = name.trim();
        let length = name.chars().count();
        let forbidden = |c: char| {
            c == '/'
                || c == '\\'
                || c.is_control()
                || matches!(
                    c,
                    '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
                )
        };
        if length == 0
            || length > Self::MAX_CHARS
            || name == "."
            || name == ".."
            || name.chars().any(forbidden)
        {
            return Err(FileError::InvalidName);
        }
        Ok(Self(name.to_owned()))
    }

    /// A name as it was stored, by this release or an earlier one. Earlier
    /// releases accepted U+061C ARABIC LETTER MARK: it is read as U+FFFD
    /// REPLACEMENT CHARACTER, so that every name those releases stored
    /// still loads, and none displays out of order. Otherwise as
    /// [`FileName::parse`].
    pub fn from_stored(stored: &str) -> Result<Self, FileError> {
        Self::parse(&stored.replace('\u{061c}', "\u{fffd}"))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A media type: `image/png`, or `text/plain; charset=utf-8` with
/// parameters. The type and subtype are lowercased, so that policies can
/// compare them exactly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContentType(String);

impl ContentType {
    pub const MAX_LENGTH: usize = 255;

    /// What content of an unknown type is: `application/octet-stream`.
    pub fn octet_stream() -> Self {
        Self("application/octet-stream".to_owned())
    }

    pub fn parse(value: &str) -> Result<Self, FileError> {
        let value = value.trim();
        if value.len() > Self::MAX_LENGTH || !value.bytes().all(|b| (b' '..=b'~').contains(&b)) {
            return Err(FileError::InvalidContentType);
        }
        let (essence, parameters) = match value.split_once(';') {
            Some((essence, parameters)) => (essence.trim(), parameters.trim()),
            None => (value, ""),
        };
        let (kind, subtype) = essence
            .split_once('/')
            .filter(|(kind, subtype)| is_token(kind) && is_token(subtype))
            .ok_or(FileError::InvalidContentType)?;
        let mut normalized = format!(
            "{}/{}",
            kind.to_ascii_lowercase(),
            subtype.to_ascii_lowercase()
        );
        if !parameters.is_empty() {
            normalized.push_str("; ");
            normalized.push_str(parameters);
        }
        if normalized.len() > Self::MAX_LENGTH {
            return Err(FileError::InvalidContentType);
        }
        Ok(Self(normalized))
    }

    /// The whole value, parameters included.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The type and subtype alone: `text/plain` for
    /// `text/plain; charset=utf-8`.
    pub fn essence(&self) -> &str {
        self.0
            .split_once(';')
            .map_or(&self.0, |(essence, _)| essence)
    }
}

/// An RFC 9110 token: what a type or a subtype may be made of.
fn is_token(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

/// Where a file's content is kept in the [`BlobStore`](crate::BlobStore).
///
/// 1 to 200 characters out of `a-z`, `0-9`, `.`, `_` and `-`, starting with
/// a letter or a digit. Every store can keep such a key as it is: as a file
/// name on any filesystem, including those that ignore case, and as an S3
/// key. Two different keys never name the same content. Keys sort by their
/// bytes, as S3 lists them.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BlobKey(String);

impl BlobKey {
    pub const MAX_LENGTH: usize = 200;

    /// The key a new file's content is stored under: its id.
    pub fn for_file(id: FileId) -> Self {
        Self(id.to_string())
    }

    /// `None` if `key` is not a valid key.
    pub fn parse(key: &str) -> Option<Self> {
        let valid = key.len() <= Self::MAX_LENGTH
            && key
                .bytes()
                .next()
                .is_some_and(|first| first.is_ascii_lowercase() || first.is_ascii_digit())
            && key.bytes().all(|b| {
                b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
            });
        valid.then(|| Self(key.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Whether it is a key that an upload makes: a file's id, a UUID as it
    /// is usually written. The sweep of the contents that no record names
    /// removes no other (ADR 0164).
    pub fn is_a_file_id(&self) -> bool {
        self.0.len() == 36 && Uuid::try_parse(&self.0).is_ok()
    }
}

impl fmt::Display for BlobKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A file's record: everything about it but its content, which is kept
/// under [`File::blob_key`]. Fields are private so every `File` is valid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct File {
    id: FileId,
    owner_id: OwnerId,
    name: FileName,
    content_type: ContentType,
    size_bytes: u64,
    blob_key: BlobKey,
    created_at: Timestamp,
}

impl File {
    /// The record of a file being uploaded, with content `size_bytes` long.
    pub fn upload(
        owner_id: OwnerId,
        name: FileName,
        content_type: ContentType,
        size_bytes: u64,
        now: Timestamp,
    ) -> Self {
        let id = FileId::generate();
        Self {
            id,
            owner_id,
            name,
            content_type,
            size_bytes,
            blob_key: BlobKey::for_file(id),
            created_at: now,
        }
    }

    /// The same record, once the content is stored, which may be long after
    /// its upload began. A list shows the newest first, so whoever has read
    /// one, and asks for what is newer, would never see a file that is older
    /// than when it was there to be seen.
    pub fn stored(self, now: Timestamp) -> Self {
        Self {
            created_at: now,
            ..self
        }
    }

    /// Rebuilds a record from storage. For repository adapters only.
    pub fn restore(
        id: FileId,
        owner_id: OwnerId,
        name: FileName,
        content_type: ContentType,
        size_bytes: u64,
        blob_key: BlobKey,
        created_at: Timestamp,
    ) -> Self {
        Self {
            id,
            owner_id,
            name,
            content_type,
            size_bytes,
            blob_key,
            created_at,
        }
    }

    pub fn id(&self) -> FileId {
        self.id
    }

    pub fn owner_id(&self) -> OwnerId {
        self.owner_id
    }

    pub fn name(&self) -> &FileName {
        &self.name
    }

    pub fn content_type(&self) -> &ContentType {
        &self.content_type
    }

    pub fn size_bytes(&self) -> u64 {
        self.size_bytes
    }

    pub fn blob_key(&self) -> &BlobKey {
        &self.blob_key
    }

    pub fn created_at(&self) -> Timestamp {
        self.created_at
    }
}

/// What the erasure of an owner needs of each of their files: its record, and
/// the content that the record names. Not its name, which may not open any
/// more (ADR 0184): that keeps no file from being erased.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileToErase {
    pub id: FileId,
    pub blob_key: BlobKey,
}

impl From<&File> for FileToErase {
    fn from(file: &File) -> Self {
        Self {
            id: file.id,
            blob_key: file.blob_key.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_trimmed_and_may_hold_any_language() {
        assert_eq!(
            FileName::parse("  Résumé 2026.pdf ").unwrap().as_str(),
            "Résumé 2026.pdf"
        );
        assert_eq!(
            FileName::parse("報告書.txt").unwrap().as_str(),
            "報告書.txt"
        );
        assert!(FileName::parse(&"a".repeat(FileName::MAX_CHARS)).is_ok());
    }

    #[test]
    fn names_that_are_paths_or_could_mislead_are_refused() {
        for name in [
            "",
            "   ",
            ".",
            "..",
            "../etc/passwd",
            "a/b",
            "a\\b",
            "line\nbreak",
            "tab\there",
            "invoice\u{202e}fdp.exe",
            "invoice\u{61c}.pdf",
            &"a".repeat(FileName::MAX_CHARS + 1),
        ] {
            assert_eq!(
                FileName::parse(name),
                Err(FileError::InvalidName),
                "{name:?}"
            );
        }
    }

    #[test]
    fn a_stored_arabic_letter_mark_is_read_as_a_replacement_character() {
        assert_eq!(
            FileName::from_stored("invoice\u{61c}.pdf")
                .unwrap()
                .as_str(),
            "invoice\u{fffd}.pdf"
        );
        assert_eq!(
            FileName::from_stored("\u{61c}").unwrap().as_str(),
            "\u{fffd}"
        );
        assert_eq!(
            FileName::from_stored("invoice\u{202e}fdp.exe"),
            Err(FileError::InvalidName),
            "any other character a name may not hold is still refused"
        );
    }

    #[test]
    fn content_types_are_normalized_and_keep_their_parameters() {
        let content_type = ContentType::parse(" Text/Plain ;charset=UTF-8 ").unwrap();

        assert_eq!(content_type.as_str(), "text/plain; charset=UTF-8");
        assert_eq!(content_type.essence(), "text/plain");
        assert_eq!(
            ContentType::parse("image/svg+xml").unwrap().essence(),
            "image/svg+xml"
        );
        assert_eq!(
            ContentType::octet_stream().as_str(),
            "application/octet-stream"
        );
    }

    #[test]
    fn content_type_length_is_checked_after_normalization() {
        let prefix = "Text/Plain;name=";
        let suffix = "x".repeat(ContentType::MAX_LENGTH - prefix.len() - 1);
        let value = format!("{prefix}{suffix}");
        let normalized = ContentType::parse(&value).unwrap();

        assert_eq!(normalized.as_str(), format!("text/plain; name={suffix}"));
        assert_eq!(normalized.as_str().len(), 255);
        assert_eq!(
            ContentType::parse(&format!("{value}x")),
            Err(FileError::InvalidContentType)
        );
    }

    #[test]
    fn values_that_are_not_media_types_are_refused() {
        for value in [
            "",
            "text",
            "text/",
            "/plain",
            "text/plain/extra",
            "text /plain",
            "text/pla in",
            "text/plain\r\nX-Injected: 1",
            "text/plain; charset=ütf-8",
            &format!("text/{}", "x".repeat(ContentType::MAX_LENGTH)),
        ] {
            assert_eq!(
                ContentType::parse(value),
                Err(FileError::InvalidContentType),
                "{value:?}"
            );
        }
    }

    #[test]
    fn blob_keys_are_portable() {
        let id = FileId::generate();
        assert_eq!(BlobKey::for_file(id).as_str(), id.to_string());
        assert!(BlobKey::parse(&id.to_string()).is_some());
        assert!(BlobKey::parse("report-2026_v1.pdf").is_some());

        for key in [
            "",
            ".hidden",
            "-dash",
            "UPPER",
            "a/b",
            "a\\b",
            "ü",
            &"a".repeat(201),
        ] {
            assert_eq!(BlobKey::parse(key), None, "{key:?}");
        }
    }

    #[test]
    fn only_the_keys_that_uploads_make_are_files_ids() {
        let id = FileId::generate();
        assert!(BlobKey::for_file(id).is_a_file_id());
        // Of any version, as the random keys that #463 plans.
        let random = Uuid::from_bytes([0x5a; 16]).to_string();
        assert!(BlobKey::parse(&random).unwrap().is_a_file_id());

        let simple = id.as_uuid().simple().to_string();
        let longer = format!("{id}0");
        let mut shorter = id.to_string();
        shorter.pop();
        let not_hex = id
            .to_string()
            .replacen(|c: char| c.is_ascii_hexdigit(), "g", 1);
        for key in [
            "index.html",
            "robots.txt",
            &simple,
            &longer,
            &shorter,
            &not_hex,
        ] {
            let key = BlobKey::parse(key).unwrap();
            assert!(!key.is_a_file_id(), "{key}");
        }
    }

    #[test]
    fn an_upload_keeps_its_content_under_its_id() {
        let file = File::upload(
            OwnerId::from_uuid(Uuid::now_v7()),
            FileName::parse("a.txt").unwrap(),
            ContentType::octet_stream(),
            3,
            Timestamp::from_timestamp(0, 0).unwrap(),
        );

        assert_eq!(file.blob_key(), &BlobKey::for_file(file.id()));
        assert_eq!(file.size_bytes(), 3);
    }

    mod properties {
        use proptest::prelude::*;
        use proptest::string::string_regex;

        use super::*;

        /// The text-direction marks, embeddings, overrides and isolates
        /// that a file name may not hold.
        const DIRECTION: [char; 12] = [
            '\u{061c}', '\u{200e}', '\u{200f}', '\u{202a}', '\u{202b}', '\u{202c}', '\u{202d}',
            '\u{202e}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
        ];

        /// Text made mostly of `special` characters, with any others among
        /// them.
        fn text_of(special: &'static [char], max: usize) -> impl Strategy<Value = String> {
            prop::collection::vec(
                prop_oneof![3 => prop::sample::select(special), 1 => any::<char>()],
                0..=max,
            )
            .prop_map(String::from_iter)
        }

        /// Mostly names that pass, some past the longest, and mostly what
        /// names may not hold.
        fn file_name_text() -> impl Strategy<Value = String> {
            prop_oneof![
                string_regex("[ .a-zA-Z0-9é報_-]{0,260}").unwrap(),
                text_of(
                    &[
                        'a', '.', ' ', '/', '\\', '\t', '\n', '\u{0}', '\u{85}', '\u{a0}',
                        '\u{3000}', '報', '\u{61c}', '\u{200e}', '\u{202e}', '\u{2066}',
                        '\u{2069}',
                    ],
                    24,
                ),
            ]
        }

        /// Names as earlier releases may have stored them, with U+061C
        /// among their characters.
        fn stored_file_name_text() -> impl Strategy<Value = String> {
            string_regex("[ .a-zA-Z0-9é報_\u{61c}-]{1,255}").unwrap()
        }

        /// Mostly media types, in any case and with parameters, some past
        /// the longest, and mostly what media types may not hold.
        fn content_type_text() -> impl Strategy<Value = String> {
            prop_oneof![
                string_regex(concat!(
                    " {0,2}[A-Za-z0-9!#$%&'*+.^_`|~-]{1,12}",
                    "/[A-Za-z0-9!#$%&'*+.^_`|~-]{1,12} {0,2}(; ?[ -~]{0,24})?",
                ))
                .unwrap(),
                string_regex("[a-z]{1,8}/[a-z]{1,8};[ -~]{230,250}").unwrap(),
                text_of(
                    &[
                        'a', 'B', '/', ';', ' ', '=', '"', '\t', '\r', '\n', '\u{0}', '\u{7f}',
                        'é', '\u{a0}',
                    ],
                    24,
                ),
            ]
        }

        /// A key as its docs describe one: 1 to 200 characters out of
        /// `a-z`, `0-9`, `.`, `_` and `-`, starting with a letter or a
        /// digit.
        fn is_portable(key: &str) -> bool {
            let letter_or_digit = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
            (1..=BlobKey::MAX_LENGTH).contains(&key.chars().count())
                && key.starts_with(letter_or_digit)
                && key
                    .chars()
                    .all(|c| letter_or_digit(c) || matches!(c, '.' | '_' | '-'))
        }

        proptest! {
            #[test]
            fn a_file_name_is_never_a_path_and_never_misleads(raw in file_name_text()) {
                if let Ok(name) = FileName::parse(&raw) {
                    let text = name.as_str();
                    prop_assert_eq!(text, raw.trim());
                    prop_assert!((1..=FileName::MAX_CHARS).contains(&text.chars().count()));
                    prop_assert!(text != "." && text != "..");
                    let forbidden =
                        |c: char| c == '/' || c == '\\' || c.is_control() || DIRECTION.contains(&c);
                    prop_assert!(!text.chars().any(forbidden));
                    prop_assert_eq!(FileName::parse(text), Ok(name.clone()));
                    prop_assert_eq!(FileName::from_stored(text), Ok(name.clone()));
                }
            }

            #[test]
            fn every_name_that_earlier_releases_stored_still_loads(
                raw in prop_oneof![file_name_text(), stored_file_name_text()],
            ) {
                // What they stored: the name trimmed, 1 to 255 characters,
                // not `.` or `..`, with no `/`, `\`, control character or
                // text-direction control but U+061C.
                let stored = raw.trim();
                let forbidden = |c: char| {
                    c == '/'
                        || c == '\\'
                        || c.is_control()
                        || (DIRECTION.contains(&c) && c != '\u{61c}')
                };
                if (1..=FileName::MAX_CHARS).contains(&stored.chars().count())
                    && stored != "."
                    && stored != ".."
                    && !stored.chars().any(forbidden)
                {
                    let name = FileName::from_stored(stored);
                    prop_assert!(name.is_ok(), "{stored:?}");
                }
            }

            #[test]
            fn a_content_type_is_the_same_in_any_case_and_reads_back_the_same(
                raw in content_type_text(),
            ) {
                if let Ok(content_type) = ContentType::parse(&raw) {
                    let essence = content_type.essence();
                    let parameters = content_type.as_str().strip_prefix(essence);
                    let shouted = format!(
                        "{}{}",
                        essence.to_ascii_uppercase(),
                        parameters.unwrap_or_default(),
                    );
                    let stored = content_type.as_str();
                    prop_assert_eq!(essence, essence.to_ascii_lowercase());
                    prop_assert!(stored.len() <= ContentType::MAX_LENGTH);
                    prop_assert_eq!(ContentType::parse(&shouted), Ok(content_type.clone()));
                    prop_assert_eq!(ContentType::parse(stored), Ok(content_type.clone()));
                }
            }

            #[test]
            fn blob_keys_are_exactly_the_portable_names(
                raw in prop_oneof![
                    string_regex("[a-z0-9._-]{0,205}").unwrap(),
                    text_of(&['a', '0', '.', '_', '-', 'A', '/', '\\', ' ', 'ü', '\u{0}'], 12),
                ],
            ) {
                prop_assert_eq!(BlobKey::parse(&raw).is_some(), is_portable(&raw));
            }

            #[test]
            fn every_file_s_content_is_kept_under_a_valid_key(id in any::<u128>()) {
                let key = BlobKey::for_file(FileId::from_uuid(Uuid::from_u128(id)));

                prop_assert_eq!(BlobKey::parse(key.as_str()), Some(key));
            }
        }
    }
}
