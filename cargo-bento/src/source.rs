//! Where a project takes Bento from.

use std::path::{Path, PathBuf};

use checks::upgrade::Version;

/// Bento's repository, whose releases are its tags.
pub const REPOSITORY: &str = env!("CARGO_PKG_REPOSITORY");

/// Where a project takes Bento's packages from, and with them the files that
/// the project starts with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// What a tag of the repository names: a release.
    Tag(String),
    /// A commit of the repository.
    Rev(String),
    /// A checkout of it on this machine.
    Path(PathBuf),
    /// crates.io, in this version. Bento is not there yet, so no one but CI
    /// asks for it, which tries a project with the packages as they would be
    /// ([`crate::pack`]).
    CratesIo(String),
}

impl Source {
    /// The release that this command is of.
    pub fn of_this_command() -> Self {
        Self::Tag(format!("v{}", env!("CARGO_PKG_VERSION")))
    }

    /// The release `version`, by its tag.
    pub fn release(version: Version) -> Self {
        Self::Tag(format!("v{version}"))
    }

    /// What a project's manifest gives a dependency on `package`, one of
    /// Bento's, which `folder` of the repository holds. From crates.io, it
    /// takes any later version that breaks nothing, so that `cargo update`
    /// brings a fix.
    pub fn dependency(&self, package: &str, folder: &Path) -> String {
        let place = match self {
            Self::Tag(tag) => format!("git = {}, tag = {}", quoted(REPOSITORY), quoted(tag)),
            Self::Rev(commit) => format!("git = {}, rev = {}", quoted(REPOSITORY), quoted(commit)),
            Self::Path(root) => format!("path = {}", quoted(&root.join(folder).to_string_lossy())),
            Self::CratesIo(version) => format!("version = {}", quoted(version)),
        };
        format!("{{ package = {}, {place} }}", quoted(package))
    }

    /// What a manifest gives a dependency on `package` of this release, and of
    /// no later one.
    pub fn exactly(&self, package: &str) -> String {
        match self {
            Self::CratesIo(version) => Self::CratesIo(format!("={version}")),
            other => other.clone(),
        }
        .dependency(package, Path::new(""))
    }

    /// The repository, if Cargo fetches Bento from it.
    pub fn git(&self) -> Option<&'static str> {
        matches!(self, Self::Tag(_) | Self::Rev(_)).then_some(REPOSITORY)
    }

    /// Whether the files that a project starts with come in a package, and not
    /// in the repository.
    pub fn packed(&self) -> bool {
        matches!(self, Self::CratesIo(_))
    }

    /// What names, on GitHub, the files that a project was made from, where
    /// Bento's version is `version`. No one but its owner can read a checkout,
    /// which is most like what `main` holds.
    pub fn reference(&self, version: &str) -> String {
        match self {
            Self::Tag(name) | Self::Rev(name) => name.clone(),
            Self::Path(_) => "main".to_owned(),
            Self::CratesIo(_) => format!("v{version}"),
        }
    }

    /// What the project's manifest notes of where its Bento is from, beside
    /// the version, as a key and its value: nothing where that says it.
    pub fn note(&self) -> Option<(&'static str, String)> {
        match self {
            Self::Tag(_) | Self::CratesIo(_) => None,
            Self::Rev(commit) => Some(("rev", quoted(commit))),
            Self::Path(root) => Some(("path", quoted(&root.to_string_lossy()))),
        }
    }

    /// The command that installs this one as it is there.
    pub fn install(&self, version: &str) -> String {
        let place = match self {
            Self::Tag(tag) => format!("--git {REPOSITORY} --tag {tag} "),
            Self::Rev(commit) => format!("--git {REPOSITORY} --rev {commit} "),
            Self::Path(root) => {
                let package = root.join(env!("CARGO_PKG_NAME"));
                return format!("cargo install --locked --path {}", package.display());
            }
            Self::CratesIo(_) => format!("--version ={version} "),
        };
        format!("cargo install --locked {place}{}", env!("CARGO_PKG_NAME"))
    }

    /// Which Bento it is, for a person.
    pub fn describe(&self) -> String {
        match self {
            Self::Tag(tag) => format!("Bento {tag}"),
            Self::Rev(commit) => format!("Bento at commit {commit}"),
            Self::Path(root) => format!("the Bento in {}", root.display()),
            Self::CratesIo(version) => format!("Bento {version}"),
        }
    }
}

/// `text` as a string of TOML's.
pub fn quoted(text: &str) -> String {
    let mut quoted = String::from("\"");
    for c in text.chars() {
        match c {
            '"' | '\\' => quoted.extend(['\\', c]),
            c if c.is_control() => quoted.push_str(&format!("\\u{:04X}", u32::from(c))),
            c => quoted.push(c),
        }
    }
    quoted.push('"');
    quoted
}

#[cfg(test)]
mod tests {
    use super::*;

    fn every() -> [Source; 4] {
        [
            Source::Tag("v1.2.3".to_owned()),
            Source::Rev("0a1b2c3".to_owned()),
            Source::Path(PathBuf::from("/work/checkout")),
            Source::CratesIo("1.2.3".to_owned()),
        ]
    }

    #[test]
    fn each_source_names_a_package_as_cargo_reads_it() {
        let [tag, rev, path, crates_io] =
            every().map(|source| source.dependency("a-kernel", Path::new("shared/kernel")));

        let git = format!("{{ package = \"a-kernel\", git = \"{REPOSITORY}\"");
        assert_eq!(tag, format!("{git}, tag = \"v1.2.3\" }}"));
        assert_eq!(rev, format!("{git}, rev = \"0a1b2c3\" }}"));
        assert_eq!(
            path,
            r#"{ package = "a-kernel", path = "/work/checkout/shared/kernel" }"#
        );
        assert_eq!(crates_io, r#"{ package = "a-kernel", version = "1.2.3" }"#);
    }

    /// The files that a project starts with are those of the release that it
    /// asks for, whatever came after it.
    #[test]
    fn a_release_is_asked_for_alone() {
        let [tag, rev, _, crates_io] = every().map(|source| source.exactly("a-kernel"));
        let git = format!("{{ package = \"a-kernel\", git = \"{REPOSITORY}\"");
        assert_eq!(tag, format!("{git}, tag = \"v1.2.3\" }}"));
        assert_eq!(rev, format!("{git}, rev = \"0a1b2c3\" }}"));
        assert_eq!(crates_io, r#"{ package = "a-kernel", version = "=1.2.3" }"#);
    }

    #[test]
    fn a_reader_finds_the_files_that_a_project_was_made_from() {
        let references = every().map(|source| source.reference("1.2.3"));
        assert_eq!(references, ["v1.2.3", "0a1b2c3", "main", "v1.2.3"]);
    }

    #[test]
    fn a_manifest_notes_what_the_version_does_not_say() {
        let notes = every().map(|source| source.note());
        assert_eq!(
            notes,
            [
                None,
                Some(("rev", r#""0a1b2c3""#.to_owned())),
                Some(("path", r#""/work/checkout""#.to_owned())),
                None
            ]
        );
    }

    #[test]
    fn only_git_is_one_that_a_project_must_allow() {
        let git = every().map(|source| source.git().is_some());
        assert_eq!(git, [true, true, false, false]);
    }

    #[test]
    fn each_source_has_the_command_too() {
        let name = env!("CARGO_PKG_NAME");
        assert_eq!(
            every().map(|source| source.install("1.2.3")),
            [
                format!("cargo install --locked --git {REPOSITORY} --tag v1.2.3 {name}"),
                format!("cargo install --locked --git {REPOSITORY} --rev 0a1b2c3 {name}"),
                format!("cargo install --locked --path /work/checkout/{name}"),
                format!("cargo install --locked --version =1.2.3 {name}"),
            ]
        );
    }

    #[test]
    fn a_path_is_quoted_whatever_it_holds() {
        assert_eq!(quoted(r#"C:\work\"mine""#), r#""C:\\work\\\"mine\"""#);
        assert_eq!(quoted("a\tb"), r#""a\u0009b""#);
    }
}
