//! Where whoever reads a message finds the document that it names
//! (ADR 0236).

/// The address of a document of Bento's, for a message that sends its reader
/// there: an error, a line of the log, or what a command prints.
///
/// The path alone leads most readers nowhere. A project that is built on
/// Bento's packages has no `docs/`, and whoever runs a server may have its
/// image and nothing else.
///
/// The path starts at the repository's root, and may end in the anchor of a
/// heading:
///
/// ```
/// let why = concat!(
///     "the root key is not set. How to set it: ",
///     kernel::document!("docs/guides/encrypt-sensitive-data.md#1-set-the-root-key"),
/// );
/// ```
///
/// - **It is the document as the release of the code has it**, at the tag
///   `v<version>`, so that its steps are those of the server that says so,
///   and that the address opens for as long as that server runs.
/// - **It is a `&'static str`, and a literal**, which `concat!` takes too, as
///   the arguments of `format!`, of tracing's macros and of thiserror's
///   `#[error(…)]` do. Put a space after it, or nothing: some programs take a
///   full stop or a bracket for a part of the address.
/// - **The repository and the version are those of the package that calls
///   it.** Every package of Bento's has them, and keeps them where a project
///   has taken a copy of it over. In a project's own code, the address would
///   lead into the project's repository: name no document of Bento's there.
///
/// A test in `xtask/src/documents.rs` checks that each document and heading
/// that it is called with is there.
#[macro_export]
macro_rules! document {
    ($path:literal) => {
        concat!(
            env!("CARGO_PKG_REPOSITORY"),
            "/blob/v",
            env!("CARGO_PKG_VERSION"),
            "/",
            $path
        )
    };
}

#[cfg(test)]
mod tests {
    /// As GitHub names a file at a tag, and as the tags of the releases are
    /// called.
    #[test]
    fn gives_the_document_as_the_release_has_it() {
        const ADDRESS: &str = crate::document!("docs/architecture.md#security");

        let (repository, file) = ADDRESS.split_once("/blob/").expect("a file on GitHub");
        assert_eq!(repository, env!("CARGO_PKG_REPOSITORY"));
        assert!(repository.starts_with("https://"), "{repository}");
        let (tag, path) = file.split_once('/').expect("a file at a tag");
        assert_eq!(tag, format!("v{}", env!("CARGO_PKG_VERSION")));
        assert_eq!(path, "docs/architecture.md#security");
    }

    #[test]
    fn is_a_literal_for_the_macros_that_ask_for_one() {
        let said = concat!("See ", crate::document!("docs/architecture.md"));
        assert_eq!(
            said,
            format!("See {}", crate::document!("docs/architecture.md"))
        );
    }
}
