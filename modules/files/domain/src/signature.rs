//! How the files of some media types begin, and whether a file begins so,
//! proved. Policies take an upload's type for a fact (`files:ContentType`),
//! so the server refuses an upload whose type is one of [`CHECKED`] and whose
//! content does not begin as files of that type do (ADR 0162). Any other type
//! stays the uploader's word.
//!
//! `cargo xtask prove` checks that `begins` decides, for every file and
//! pattern there are, exactly what `begins_with` says (ADR 0091). An
//! ordinary build keeps only the code. How to change a function that is
//! proved: docs/guides/prove-a-function.md.

use vstd::prelude::*;

use crate::ContentType;

/// How a file begins: a byte, or `None` where any byte goes.
type Pattern = &'static [Option<u8>];

/// A [`Pattern`] of the bytes given, with `_` where any byte goes.
macro_rules! pattern {
    ($($byte:tt),+ $(,)?) => {
        &[$(pattern!(@ $byte)),+]
    };
    (@ _) => {
        None
    };
    (@ $byte:literal) => {
        Some($byte)
    };
}

/// \x89 P N G \r \n \x1A \n
const PNG: &[Pattern] = &[pattern![0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]];
const JPEG: &[Pattern] = &[pattern![0xFF, 0xD8, 0xFF]];
/// GIF87a, GIF89a
const GIF: &[Pattern] = &[
    pattern![0x47, 0x49, 0x46, 0x38, 0x37, 0x61],
    pattern![0x47, 0x49, 0x46, 0x38, 0x39, 0x61],
];
/// RIFF, the size, then WEBPVP
const WEBP: &[Pattern] = &[pattern![
    0x52, 0x49, 0x46, 0x46, _, _, _, _, 0x57, 0x45, 0x42, 0x50, 0x56, 0x50
]];
/// BM
const BMP: &[Pattern] = &[pattern![0x42, 0x4D]];
/// An icon, then a cursor: the standard calls both `image/x-icon`.
const ICO: &[Pattern] = &[
    pattern![0x00, 0x00, 0x01, 0x00],
    pattern![0x00, 0x00, 0x02, 0x00],
];
/// %PDF-
const PDF: &[Pattern] = &[pattern![0x25, 0x50, 0x44, 0x46, 0x2D]];
/// PK, then a file's header, or the end of an archive that holds nothing.
const ZIP: &[Pattern] = &[
    pattern![0x50, 0x4B, 0x03, 0x04],
    pattern![0x50, 0x4B, 0x05, 0x06],
];
const GZIP: &[Pattern] = &[pattern![0x1F, 0x8B, 0x08]];

/// The types whose files begin in a way of their own, and how: the patterns
/// of the MIME Sniffing Standard (<https://mimesniff.spec.whatwg.org/>), by
/// which browsers tell a file's type from its first bytes. A file of one of
/// these types begins as one of its patterns says, at least.
///
/// Each format is here by its name and by the other names that clients
/// send for it, so that a policy that allows one of those lets in no other
/// content: old browsers send `image/pjpeg` and `image/x-png`, browsers on
/// Windows `application/x-zip-compressed`, and Debian's `/etc/mime.types`
/// says `image/x-ms-bmp`. Any other name is the uploader's word, as any
/// other type is.
///
/// ZIP's second pattern, an archive that holds nothing, is not the
/// standard's. Audio and video are left out: an MP3 file need not begin with
/// what the standard looks for, and MP4 and WebM files take more than a
/// pattern to tell.
const CHECKED: &[(&str, &[Pattern])] = &[
    ("image/png", PNG),
    ("image/x-png", PNG),
    ("image/jpeg", JPEG),
    ("image/jpg", JPEG),
    ("image/pjpeg", JPEG),
    ("image/gif", GIF),
    ("image/webp", WEBP),
    ("image/bmp", BMP),
    ("image/x-bmp", BMP),
    ("image/x-ms-bmp", BMP),
    ("image/x-icon", ICO),
    ("image/vnd.microsoft.icon", ICO),
    ("application/pdf", PDF),
    ("application/x-pdf", PDF),
    ("application/zip", ZIP),
    ("application/x-zip-compressed", ZIP),
    ("application/gzip", GZIP),
    ("application/x-gzip", GZIP),
];

/// The most bytes that a pattern of [`CHECKED`] names: WebP's. A test keeps
/// it so.
pub const LONGEST_SIGNATURE: usize = 14;

/// How the files of a type of [`CHECKED`] begin: one of its patterns, at
/// least.
#[derive(Debug, Clone, Copy)]
pub struct Signatures(&'static [Pattern]);

impl Signatures {
    /// Whether a file whose first bytes are `first` begins as one of them
    /// says. `first` holds its first [`LONGEST_SIGNATURE`] bytes, or all of a
    /// shorter file: one that ends before a pattern does begins as it says
    /// no more than an empty one does.
    pub fn begin(&self, first: &[u8]) -> bool {
        self.0.iter().any(|pattern| begins(first, pattern))
    }
}

impl ContentType {
    /// How the files of this type begin, where it is one of [`CHECKED`],
    /// whose files begin in a way of their own: an upload of it must begin
    /// so. `None` for any other type, which is the uploader's word.
    pub fn signatures(&self) -> Option<Signatures> {
        let essence = self.essence();
        CHECKED
            .iter()
            .find(|(name, _)| *name == essence)
            .map(|(_, patterns)| Signatures(patterns))
    }
}

verus! {

/// Whether a byte is what a pattern asks for at its place.
pub(crate) open spec fn fits(byte: u8, wanted: Option<u8>) -> bool {
    match wanted {
        Some(expected) => byte == expected,
        None => true,
    }
}

/// What a pattern means: `bytes` has at least as many bytes as the pattern,
/// and each of its first ones is what the pattern asks for at that place.
pub(crate) open spec fn begins_with(bytes: Seq<u8>, pattern: Seq<Option<u8>>) -> bool {
    &&& pattern.len() <= bytes.len()
    &&& forall|i: int| 0 <= i < pattern.len() ==> fits(bytes[i], #[trigger] pattern[i])
}

/// Whether `bytes` begins as `pattern` says.
pub(crate) fn begins(bytes: &[u8], pattern: &[Option<u8>]) -> (found: bool)
    ensures
        found == begins_with(bytes@, pattern@),
{
    if pattern.len() > bytes.len() {
        return false;
    }
    let mut at: usize = 0;
    while let Some(&wanted) = pattern.get(at)
        invariant
            pattern.len() <= bytes.len(),
            at <= pattern.len(),
            forall|i: int| 0 <= i < at ==> fits(bytes[i], #[trigger] pattern[i]),
        ensures
            at == pattern.len(),
        decreases pattern.len() - at,
    {
        if let Some(expected) = wanted {
            match bytes.get(at) {
                Some(&byte) => {
                    if byte != expected {
                        assert(!fits(bytes[at as int], pattern[at as int]));
                        return false;
                    }
                },
                None => return false,
            }
        }
        at += 1;
    }
    true
}

} // verus!

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    /// The first 16 bytes of a real file of each type in [`CHECKED`], and
    /// where it came from: files that came with this machine's software, or
    /// that Pillow 13.0.0 and Python's `zipfile` and `gzip` wrote.
    const REAL: &[(&str, &[u8], &str)] = &[
        (
            "image/png",
            b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR",
            "git's gitweb/static/git-logo.png",
        ),
        (
            "image/jpeg",
            b"\xff\xd8\xff\xe0\x00\x10JFIF\x00\x01\x01\x01\x00\x48",
            "Go 1.25.1's image/testdata/video-001.jpeg",
        ),
        (
            "image/jpeg",
            b"\xff\xd8\xff\xee\x00\x0eAdobe\x00\x64\x00\x00\x00",
            "Go 1.25.1's image/testdata/video-001.rgb.jpeg",
        ),
        (
            "image/gif",
            b"GIF87a\xe2\x00\xe2\x00\xf0\x00\x00\x00\x00\xff",
            "LibreOffice's gallery/bigapple.gif",
        ),
        (
            "image/gif",
            b"GIF89a\x96\x00\x67\x00\xf7\x00\x00\x02\x02\x01",
            "Go 1.25.1's image/testdata/video-001.gif",
        ),
        (
            "image/webp",
            b"RIFF\x6e\x02\x00\x00WEBPVP8 ",
            "git-logo.png, saved as a lossy WebP by Pillow",
        ),
        (
            "image/webp",
            b"RIFF\xb2\x00\x00\x00WEBPVP8L",
            "git-logo.png, saved as a lossless WebP by Pillow",
        ),
        (
            "image/bmp",
            b"BM\xfe\x16\x00\x00\x00\x00\x00\x00\x36\x00\x00\x00\x28\x00",
            "git-logo.png, saved as a BMP by Pillow",
        ),
        (
            "image/x-icon",
            b"\x00\x00\x01\x00\x01\x00\x10\x10\x10\x00\x00\x00\x00\x00\x28\x01",
            "Clang 18's scan-view/share/bugcatcher.ico",
        ),
        (
            "image/vnd.microsoft.icon",
            b"\x00\x00\x01\x00\x01\x00\x10\x10\x10\x00\x00\x00\x00\x00\x28\x01",
            "Clang 18's scan-view/share/bugcatcher.ico",
        ),
        (
            "application/pdf",
            b"%PDF-1.4\n%\xc3\xa4\xc3\xbc\xc3\xb6",
            "LibreOffice's xpdfimport/xpdfimport_err.pdf",
        ),
        (
            "application/zip",
            b"PK\x03\x04\x14\x00\x00\x00\x08\x00\x08\x74\xed\x50\x78\x26",
            "Go 1.25.1's html/template/testdata/fs.zip",
        ),
        (
            "application/zip",
            b"PK\x05\x06\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00",
            "an archive that holds nothing, by Python's zipfile",
        ),
        (
            "application/gzip",
            b"\x1f\x8b\x08\x00\x00\x00\x00\x00\x02\x03\xec\x5c\xe9\x72\xdb\xc6",
            "Ubuntu's /usr/share/doc/adduser/changelog.gz",
        ),
        (
            "application/x-gzip",
            b"\x1f\x8b\x08\x00\xbc\x7c\x30\x6b\x02\xff\xcb\x48\xcd\xc9\xc9\x07",
            "Python's gzip",
        ),
    ];

    fn signatures(content_type: &str) -> Signatures {
        ContentType::parse(content_type)
            .unwrap()
            .signatures()
            .unwrap_or_else(|| panic!("{content_type} is checked"))
    }

    /// Every name of the format of a file of `content_type`.
    fn names_of(content_type: &str) -> impl Iterator<Item = &'static str> {
        let patterns = signatures(content_type).0;
        CHECKED
            .iter()
            .filter(move |(_, these)| *these == patterns)
            .map(|(name, _)| *name)
    }

    #[test]
    fn each_checked_type_has_a_real_file_that_begins_as_it_says() {
        for (content_type, patterns) in CHECKED {
            assert!(
                REAL.iter()
                    .any(|(kind, _, _)| signatures(kind).0 == *patterns),
                "{content_type} has no real file to try"
            );
        }
        for (content_type, first, source) in REAL {
            for name in names_of(content_type) {
                assert!(signatures(name).begin(first), "{source} begins as a {name}");
            }
        }
    }

    #[test]
    fn a_file_of_another_type_is_refused() {
        for (content_type, patterns) in CHECKED {
            for (other, first, source) in REAL {
                // The names of one format share its files.
                if signatures(other).0 == *patterns {
                    continue;
                }
                assert!(
                    !signatures(content_type).begin(first),
                    "{source}, a {other}, does not begin as a {content_type}"
                );
            }
        }
    }

    #[test]
    fn an_empty_file_or_html_is_refused_for_every_checked_type() {
        for (content_type, _) in CHECKED {
            let signatures = signatures(content_type);
            assert!(!signatures.begin(b""), "an empty file is no {content_type}");
            assert!(
                !signatures.begin(b"<!DOCTYPE html><s"),
                "HTML is no {content_type}"
            );
        }
    }

    #[test]
    fn a_file_that_ends_before_its_pattern_does_is_refused() {
        let png = signatures("image/png");
        assert!(png.begin(b"\x89PNG\r\n\x1a\n"));
        assert!(!png.begin(b"\x89PNG\r\n\x1a"));
        let webp = signatures("image/webp");
        assert!(webp.begin(b"RIFF\0\0\0\0WEBPVP"));
        assert!(!webp.begin(b"RIFF\0\0\0\0WEBPV"));
    }

    #[test]
    fn webp_takes_any_size() {
        let webp = signatures("image/webp");
        for size in [[0, 0, 0, 0], [0xff; 4], *b"WEBP", [0x12, 0x34, 0x56, 0x78]] {
            let mut first = b"RIFF".to_vec();
            first.extend(size);
            first.extend(b"WEBPVP8X");
            assert!(webp.begin(&first));
        }
        assert!(!webp.begin(b"RIFF\0\0\0\0WAVEfmt "));
    }

    #[test]
    fn parameters_and_case_do_not_change_what_is_checked() {
        let png = signatures("Image/PNG; name=x");
        assert!(png.begin(REAL[0].1));
        assert!(!png.begin(b"<html>"));
    }

    #[test]
    fn other_types_are_the_uploaders_word() {
        for content_type in [
            "application/octet-stream",
            "text/csv",
            "text/plain; charset=utf-8",
            "text/html",
            "image/svg+xml",
            "image/avif",
            // A name for JPEG images that some programs send, and that is
            // not in the table.
            "image/x-citrix-jpeg",
            "audio/mpeg",
            "video/mp4",
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        ] {
            assert!(
                ContentType::parse(content_type)
                    .unwrap()
                    .signatures()
                    .is_none(),
                "{content_type} is not checked"
            );
        }
    }

    #[test]
    fn the_table_holds_normalized_types_and_patterns_that_fit_its_longest() {
        let mut longest = 0;
        for (content_type, patterns) in CHECKED {
            assert_eq!(
                ContentType::parse(content_type).unwrap().as_str(),
                *content_type,
                "{content_type} is a normalized type without parameters"
            );
            assert!(!patterns.is_empty());
            for pattern in *patterns {
                assert!(!pattern.is_empty(), "{content_type}'s pattern names a byte");
                assert!(
                    pattern.first().copied().flatten().is_some(),
                    "{content_type}'s pattern begins with a byte"
                );
                longest = longest.max(pattern.len());
            }
        }
        assert_eq!(longest, LONGEST_SIGNATURE);
        let names: Vec<_> = CHECKED.iter().map(|(name, _)| name).collect();
        let mut unique = names.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(names.len(), unique.len(), "each type is in the table once");
    }

    #[test]
    fn the_checked_types_are_the_ones_the_documents_name() {
        let names: Vec<_> = CHECKED.iter().map(|(name, _)| *name).collect();
        assert_eq!(
            names,
            [
                "image/png",
                "image/x-png",
                "image/jpeg",
                "image/jpg",
                "image/pjpeg",
                "image/gif",
                "image/webp",
                "image/bmp",
                "image/x-bmp",
                "image/x-ms-bmp",
                "image/x-icon",
                "image/vnd.microsoft.icon",
                "application/pdf",
                "application/x-pdf",
                "application/zip",
                "application/x-zip-compressed",
                "application/gzip",
                "application/x-gzip",
            ],
            "a type checked or no longer checked changes which uploads are refused: \
             name the types in the upload's documentation in files-api's rest.rs, in \
             docs/architecture.md, docs/product/api-contract.md and \
             docs/product/assurance-case.md, in a new decision record, and in the changelog"
        );
    }

    /// What `begins_with` says, written as plainly as it can be.
    fn reference(bytes: &[u8], pattern: &[Option<u8>]) -> bool {
        pattern.len() <= bytes.len()
            && pattern
                .iter()
                .zip(bytes)
                .all(|(wanted, byte)| wanted.is_none_or(|wanted| wanted == *byte))
    }

    proptest! {
        #[test]
        fn begins_agrees_with_what_a_pattern_means(
            bytes in proptest::collection::vec(0u8..4, 0..20),
            pattern in proptest::collection::vec(proptest::option::of(0u8..4), 0..20),
        ) {
            prop_assert_eq!(begins(&bytes, &pattern), reference(&bytes, &pattern));
        }
    }
}
