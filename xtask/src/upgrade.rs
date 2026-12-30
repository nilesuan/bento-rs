//! The guide to an upgrade, `UPGRADE.md` in the package of the framework, as
//! `cargo bento update` and the checks of a project read it
//! ([ADR 0203](../../docs/adr/0203-show-a-project-what-an-upgrade-asks.md)).
//!
//! It has a section for each release, the newest first, under `## 0.6.0`, and
//! one under `## Unreleased` for what no release has yet. Each says from which
//! release one deploy takes a project there, and what it asks of a project:
//! one `###` heading for each thing, or `Nothing to do.` So a program can tell
//! what a person reads there.

mod project;
mod releases;

use std::{fmt, path::Path};

use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Parser, Tag};

pub(crate) use project::Project;

use crate::{affected::git, metadata::Metadata, rename::is_the_original};

/// The package that a program is built on, which holds each of the others at
/// its own version, and the guide.
const FRAMEWORK: &str = "bento-framework";

/// The guide, in the folder of that package.
pub const GUIDE: &str = "UPGRADE.md";

/// The same file, in Bento's own repository.
pub(crate) const HERE: &str = "framework/UPGRADE.md";

/// The heading of what no release has yet.
const UNRELEASED: &str = "Unreleased";

/// How the line starts, and ends, that names the oldest release which one
/// deploy takes a project here from.
const FROM: (&str, &str) = ("One deploy takes a project here from ", " or later.");

/// What the section says of a release that asks a project for nothing.
const NOTHING: &str = "Nothing to do.";

/// What each thing that a release asks for says, in this order.
const SAYS: [&str; 3] = ["Likely to matter", "Search for", "Do"];

/// What is wrong with the guide, in Bento's own repository, or with the Bento
/// that a project uses. A copy of the repository has a version of its own, and
/// no release of Bento's to follow.
pub(crate) fn check(root: &Path, metadata: &Metadata) -> Result<Vec<String>, String> {
    if project::is_project(metadata) {
        return project::check(root, metadata);
    }
    let framework = metadata.packages.iter().find(|it| it.name == FRAMEWORK);
    Ok(match framework {
        Some(framework) if is_the_original(root) => releases::check(root, &framework.version),
        _ => Vec::new(),
    })
}

/// Whether the Bento in `checkout`, where Cargo keeps it at the commit `at`, was
/// made after `commit`, from it, and so has all that it had. `None` where git
/// cannot tell, as of a folder that Cargo did not get from git.
pub fn has(checkout: &Path, at: &str, commit: &str) -> Option<bool> {
    let git = |words: &[&str]| git(checkout, words).ok();
    // Of a folder in another repository, such as a project's own `vendor`, git
    // would tell of that one.
    let is_of_it = git(&["rev-parse", "HEAD"])?.trim() == at;
    // Cargo fetches the whole history, so a commit that is not there is none of
    // those before this one.
    let is_whole = git(&["rev-parse", "--is-shallow-repository"])?.trim() == "false";
    (is_of_it && is_whole).then(|| git(&["merge-base", "--is-ancestor", commit, "HEAD"]).is_some())
}

/// The number of a release: `0.6.0`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

impl Version {
    /// Reads `0.6.0`, and nothing longer or shorter, such as `v0.6.0` or
    /// `0.6.0-rc.1`: Bento has no other releases.
    pub fn parse(text: &str) -> Option<Self> {
        let mut parts = text.split('.').map(|part| {
            let digits = !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
            let canonical = part == "0" || !part.starts_with('0');
            part.parse().ok().filter(|_| digits && canonical)
        });
        let version = Self {
            major: parts.next()??,
            minor: parts.next()??,
            patch: parts.next()??,
        };
        parts.next().is_none().then_some(version)
    }

    /// Whether what works with one of the two may ask for edits to work with
    /// the other: releases that differ by more than a patch.
    pub fn same_minor(self, other: Self) -> bool {
        (self.major, self.minor) == (other.major, other.minor)
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// The whole guide.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Guide {
    /// The newest first, and what no release has yet before them.
    pub sections: Vec<Section>,
}

/// What the guide says of one release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    /// `None` for what no release has yet.
    pub version: Option<Version>,
    /// The oldest release that one deploy takes a project here from.
    pub from: Version,
    /// The headings of what it asks of a project: none, if it asks for
    /// nothing.
    pub asks: Vec<String>,
    /// The section as the guide has it, with its heading.
    pub text: String,
}

impl Guide {
    /// Reads the guide, and says what is wrong with one that a program could
    /// misread.
    pub fn parse(text: &str) -> Result<Self, String> {
        if let Some(hides) = hides(text) {
            return Err(hides);
        }
        let mut sections = Vec::new();
        for section in split(text, HeadingLevel::H2).into_iter().skip(1) {
            sections.push(Section::parse(section)?);
        }
        let versions: Vec<Version> = sections.iter().filter_map(|it| it.version).collect();
        if let Some(pair) = versions.windows(2).find(|pair| pair[0] <= pair[1]) {
            return Err(format!("{} stands above {}", pair[0], pair[1]));
        }
        if sections.iter().skip(1).any(|it| it.version.is_none()) {
            return Err(format!("`## {UNRELEASED}` is not the first section"));
        }
        if sections.is_empty() {
            return Err("it has no section, `## <release>`".to_owned());
        }
        Ok(Self { sections })
    }

    /// The releases that it has a section for, the newest first.
    pub fn releases(&self) -> impl Iterator<Item = (Version, &Section)> {
        self.sections
            .iter()
            .filter_map(|section| Some((section.version?, section)))
    }

    /// The sections of the releases after `before`, up to `last`, the oldest
    /// first: what a project passes that goes from the one to the other.
    pub fn passed(&self, before: Version, last: Version) -> Vec<&Section> {
        let mut passed: Vec<&Section> = self
            .releases()
            .filter(|(version, _)| *version > before && *version <= last)
            .map(|(_, section)| section)
            .collect();
        passed.reverse();
        passed
    }

    /// The last release up to `version` that asks a project for something.
    pub fn last_that_asks(&self, version: Version) -> Option<Version> {
        self.releases()
            .find(|(release, section)| *release <= version && !section.asks.is_empty())
            .map(|(release, _)| release)
    }

    /// The newest release that one deploy takes a project to while `deployed`
    /// serves, if any is newer.
    pub fn furthest(&self, deployed: Version) -> Option<Version> {
        self.releases()
            .find(|(release, section)| *release > deployed && section.from <= deployed)
            .map(|(release, _)| release)
    }
}

impl Section {
    /// Reads a section, from its heading on.
    fn parse(text: &str) -> Result<Self, String> {
        let (heading, body) = text.split_once('\n').unwrap_or((text, ""));
        let name = heading.trim_start_matches('#').trim();
        let version = match name {
            UNRELEASED => None,
            name => Some(Version::parse(name).ok_or_else(|| {
                format!(
                    "`## {name}` is neither a release, such as `## 0.6.0`, nor `## {UNRELEASED}`"
                )
            })?),
        };
        let wrong = |why: String| format!("`## {name}`: {why}");

        let parts = split(body, HeadingLevel::H3);
        let said = parts[0];
        let from: Vec<&str> = said
            .lines()
            .filter_map(|line| line.strip_prefix(FROM.0)?.strip_suffix(FROM.1))
            .collect();
        let from = match from.as_slice() {
            [from] => Version::parse(from),
            _ => None,
        };
        let from = from.ok_or_else(|| {
            wrong(format!(
                "a line of its own has to say, once, \"{}<release>{}\"",
                FROM.0, FROM.1
            ))
        })?;
        if version.is_some_and(|version| from >= version) {
            return Err(wrong(format!(
                "one deploy takes a project here from an older release, and {from} is none"
            )));
        }

        let mut asks = Vec::new();
        for part in &parts[1..] {
            let (heading, body) = part.split_once('\n').unwrap_or((part, ""));
            let title = heading.trim_start_matches('#').trim();
            let says: Vec<&str> = body
                .lines()
                .filter_map(|line| line.strip_prefix("- **")?.split_once(":**"))
                .map(|(label, _)| label)
                .collect();
            if says != SAYS {
                let labels = SAYS.map(|label| format!("`- **{label}:** …`"));
                return Err(wrong(format!(
                    "`### {title}` has to say {}, in this order",
                    labels.join(", ")
                )));
            }
            asks.push(title.to_owned());
        }
        let nothing = said.lines().any(|line| line == NOTHING);
        if nothing != asks.is_empty() {
            return Err(wrong(format!(
                "it has to hold either a `###` heading for each thing that it asks a project \
                 for, or a line \"{NOTHING}\""
            )));
        }
        Ok(Self {
            version,
            from,
            asks,
            text: format!("{}\n", text.trim_end()),
        })
    }
}

/// `text` in parts, each but the first from a heading of `level`, as GitHub
/// reads it: a line of code that starts with `## ` is none.
fn split(text: &str, level: HeadingLevel) -> Vec<&str> {
    let mut starts = Vec::new();
    let mut depth = 0_usize;
    for (event, at) in Parser::new(text).into_offset_iter() {
        match event {
            Event::Start(tag) => {
                if depth == 0 && matches!(tag, Tag::Heading { level: it, .. } if it == level) {
                    starts.push(at.start);
                }
                depth += 1;
            }
            Event::End(_) => depth -= 1,
            _ => {}
        }
    }
    let mut parts = Vec::new();
    let mut from = 0;
    for start in starts {
        parts.push(&text[from..start]);
        from = start;
    }
    parts.push(&text[from..]);
    parts
}

/// What in `text` hides the headings below it, if anything does: a code block
/// that nothing ends, or that ends below the heading of a release; or HTML,
/// such as a comment, which may do the same.
fn hides(text: &str) -> Option<String> {
    let of_a_release = |line: &str| {
        let name = line.strip_prefix("## ").map(str::trim);
        name.is_some_and(|name| name == UNRELEASED || Version::parse(name).is_some())
    };
    Parser::new(text)
        .into_offset_iter()
        .find_map(|(event, at)| {
            let block = &text[at.clone()];
            let wrong = match event {
                Event::Start(Tag::HtmlBlock) => "is HTML, which may hide what is below it",
                Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(_))) => {
                    let mark = block.chars().next()?;
                    let fence = block.chars().take_while(|c| *c == mark).count();
                    let last = block.lines().skip(1).last().unwrap_or_default().trim();
                    let ends = last.len() >= fence && last.chars().all(|c| c == mark);
                    if ends && !block.lines().any(of_a_release) {
                        return None;
                    }
                    "starts a code block that has no end, or ends below the heading of a release"
                }
                _ => return None,
            };
            let line = text[..at.start].matches('\n').count() + 1;
            Some(format!("line {line} {wrong}"))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Fixture, metadata::cargo_metadata};

    const TEXT: &str = "\
# Upgrade

What it is.

## Unreleased

One deploy takes a project here from 0.6.0 or later.

Nothing to do.

## 0.7.0

One deploy takes a project here from 0.6.0 or later.

### Say why

- **Likely to matter:** very.
- **Search for:** `Actor::system()`
- **Do:** say why:

  ```rust
  ## not a heading
  ### nor this
  ```

### Another

- **Likely to matter:** hardly.
- **Search for:** `one`
- **Do:** `two`

## 0.6.1

One deploy takes a project here from 0.5.0 or later.

Nothing to do.

## 0.6.0

One deploy takes a project here from 0.5.0 or later.

### A first

- **Likely to matter:** a little.
- **Search for:** `one`
- **Do:** `two`

## 0.5.0

One deploy takes a project here from 0.4.0 or later.

Nothing to do.
";

    fn version(text: &str) -> Version {
        Version::parse(text).expect("a version")
    }

    /// A copy's version is its own, and names no release of Bento's.
    #[test]
    fn only_the_original_is_held_to_the_guide_that_it_has() {
        for (binary, held) in [(concat!("ben", "to"), true), ("shop", false)] {
            let repository = Fixture::new();
            repository.write(
                "Cargo.toml",
                "[workspace]\nresolver = \"3\"\nmembers = [\"framework\", \"server\"]\n",
            );
            repository.write(
                "framework/Cargo.toml",
                "[package]\nname = \"bento-framework\"\nversion = \"3.1.0\"\n",
            );
            repository.write("framework/src/lib.rs", "");
            repository.write(
                "server/Cargo.toml",
                &format!(
                    "[package]\nname = \"server\"\n\n[[bin]]\nname = \"{binary}\"\n\
                     path = \"src/main.rs\"\n\n\
                     [dependencies]\nbento-framework = {{ path = \"../framework\" }}\n"
                ),
            );
            repository.write("server/src/main.rs", "fn main() {}\n");
            let found = || {
                let metadata = cargo_metadata(&repository.0).expect("the workspace");
                check(&repository.0, &metadata).expect("its files")
            };

            let without = found();
            assert_eq!(!without.is_empty(), held, "{binary}: {without:#?}");
            repository.write(HERE, TEXT);
            let behind = found();
            assert_eq!(behind.len(), usize::from(held), "{binary}: {behind:#?}");
            repository.write(HERE, &TEXT.replace("## 0.7.0", "## 3.1.0"));
            assert_eq!(found(), [""; 0], "{binary}");
        }
    }

    #[test]
    fn a_commit_has_those_that_it_was_made_from() {
        let repository = Fixture::new();
        let git = |words: &[&str]| {
            let who = ["-c", "user.name=A", "-c", "user.email=a@example.com"];
            let said = git(&repository.0, &[&who[..], words].concat()).expect("git does it");
            said.trim().to_owned()
        };
        git(&["init", "--quiet", "--initial-branch=main"]);
        let commit = |message: &str| {
            git(&["commit", "--quiet", "--allow-empty", "-m", message]);
            git(&["rev-parse", "HEAD"])
        };
        let first = commit("first");
        git(&["switch", "--quiet", "--create", "aside"]);
        let aside = commit("aside");
        git(&["switch", "--quiet", "main"]);
        let second = commit("second");

        let has = |at: &str, commit: &str| has(&repository.0, at, commit);
        assert_eq!(has(&second, &first), Some(true));
        assert_eq!(has(&second, &first[..7]), Some(true));
        assert_eq!(has(&second, &second), Some(true));
        assert_eq!(has(&second, &aside), Some(false));
        assert_eq!(
            has(&second, "0a1b2c3d4e5f60718293a4b5c6d7e8f901234567"),
            Some(false)
        );
        // Another repository's, or none.
        assert_eq!(has(&first, &first), None);
        assert_eq!(
            super::has(&Fixture::new().0.join("gone"), &second, &first),
            None
        );
    }

    #[test]
    fn a_version_has_three_numbers_and_nothing_else() {
        assert_eq!(
            Version::parse("0.10.2"),
            Some(Version {
                major: 0,
                minor: 10,
                patch: 2
            })
        );
        assert!(version("0.10.0") > version("0.9.9"));
        assert_eq!(version("0.10.2").to_string(), "0.10.2");
        for text in [
            "",
            "0.5",
            "0.5.0.1",
            "v0.5.0",
            "0.5.0-rc.1",
            "0.05.0",
            "0.5.",
            "0.+5.0",
            "0. 5.0",
        ] {
            assert_eq!(Version::parse(text), None, "{text:?}");
        }
        assert!(version("0.5.0").same_minor(version("0.5.9")));
        assert!(!version("0.5.0").same_minor(version("0.6.0")));
        assert!(!version("0.5.0").same_minor(version("1.5.0")));
    }

    #[test]
    fn reads_what_each_release_asks_for() {
        let guide = Guide::parse(TEXT).expect("a guide");
        let read: Vec<_> = guide
            .sections
            .iter()
            .map(|it| {
                let version = it.version.map(|it| it.to_string());
                (
                    version.unwrap_or_default(),
                    it.from.to_string(),
                    it.asks.join(" | "),
                )
            })
            .collect();
        let expected = [
            ("", "0.6.0", ""),
            ("0.7.0", "0.6.0", "Say why | Another"),
            ("0.6.1", "0.5.0", ""),
            ("0.6.0", "0.5.0", "A first"),
            ("0.5.0", "0.4.0", ""),
        ]
        .map(|(a, b, c)| (a.to_owned(), b.to_owned(), c.to_owned()));
        assert_eq!(read, expected);
        assert!(guide.sections[1].text.starts_with("## 0.7.0\n"));
        assert!(guide.sections[1].text.ends_with("- **Do:** `two`\n"));
    }

    #[test]
    fn says_what_a_project_passes() {
        let guide = Guide::parse(TEXT).expect("a guide");
        let passed = |before: &str, last: &str| {
            let passed = guide.passed(version(before), version(last));
            let versions = passed.iter().filter_map(|it| it.version);
            versions.map(|it| it.to_string()).collect::<Vec<_>>()
        };
        assert_eq!(passed("0.5.0", "0.7.0"), ["0.6.0", "0.6.1", "0.7.0"]);
        assert_eq!(passed("0.6.0", "0.6.1"), ["0.6.1"]);
        assert_eq!(passed("0.6.1", "0.6.1"), Vec::<String>::new());

        let asks = |of: &str| guide.last_that_asks(version(of)).map(|it| it.to_string());
        assert_eq!(asks("0.7.0").as_deref(), Some("0.7.0"));
        assert_eq!(asks("0.6.9").as_deref(), Some("0.6.0"));
        assert_eq!(asks("0.5.0"), None);

        let furthest = |from: &str| guide.furthest(version(from)).map(|it| it.to_string());
        assert_eq!(furthest("0.5.0").as_deref(), Some("0.6.1"));
        assert_eq!(furthest("0.6.0").as_deref(), Some("0.7.0"));
        assert_eq!(furthest("0.4.0").as_deref(), Some("0.5.0"));
        assert_eq!(furthest("0.7.0"), None);
        assert_eq!(furthest("0.3.0"), None);
    }

    /// A block ends with the mark that it starts with, as long or longer.
    #[test]
    fn a_heading_in_a_code_block_is_none() {
        let in_text = "  ```rust\n  ## not a heading\n  ### nor this\n  ```\n";
        for block in [
            "  ~~~\n  ```\n  ### nor this\n  ~~~\n",
            "  ````md\n  ```\n  ### nor this\n  ````\n",
            "  ```\n  ### nor this\n  `````\n",
        ] {
            let text = TEXT.replace(in_text, block);
            assert_ne!(text, TEXT);
            let guide = Guide::parse(&text).expect(block);
            assert_eq!(guide.sections.len(), 5, "{block}");
            assert_eq!(guide.sections[1].asks, ["Say why", "Another"], "{block}");
        }
    }

    #[test]
    fn a_code_block_hides_no_release() {
        let end = "  ```\n\n### Another";
        assert!(TEXT.contains(end));
        let left_open = TEXT.replace(end, "\n### Another");
        // Not in the item, it goes on to where the next one ends.
        let outside = left_open.replace("  ```rust", "```rust").replace(
            "- **Do:** `two`\n\n## 0.5.0",
            "- **Do:** `two`\n\n```sh\ntwo\n```\n\n## 0.5.0",
        );
        for text in [&left_open, &outside] {
            let refused = Guide::parse(text).expect_err("a release is missing");
            let line = text.lines().position(|line| line.contains("```rust"));
            let line = line.expect("the block") + 1;
            assert!(
                refused.starts_with(&format!("line {line} starts a code block that has no end")),
                "{refused}"
            );
        }
        // One that ends may hide a release too, but not another heading.
        let intro = "What it is.\n";
        let shows = |heading: &str| {
            let text = TEXT.replace(intro, &format!("{intro}\n```md\n{heading}\n```\n"));
            assert_ne!(text, TEXT);
            Guide::parse(&text).map(|guide| guide.sections.len())
        };
        assert_eq!(shows("## A heading"), Ok(5));
        for heading in ["## Unreleased", "## 0.8.0"] {
            let refused = shows(heading).expect_err(heading);
            assert!(refused.ends_with("ends below the heading of a release"));
        }
    }

    #[test]
    fn html_hides_no_release() {
        let newer = "\n## 0.6.1\n";
        assert!(TEXT.contains(newer));
        for html in ["<!-- Why.", "<!-- Not yet:\n\n## 0.6.2\n\n-->", "<details>"] {
            let text = TEXT.replace(newer, &format!("\n{html}\n{newer}"));
            let refused = Guide::parse(&text).expect_err("a release may be missing");
            let line = text.lines().position(|line| line.starts_with('<'));
            let line = line.expect("the HTML") + 1;
            assert_eq!(
                refused,
                format!("line {line} is HTML, which may hide what is below it")
            );
        }
    }

    #[test]
    fn says_what_a_program_could_misread() {
        let from = "One deploy takes a project here from 0.5.0 or later.\n";
        for (text, why) in [
            ("# Upgrade\n".to_owned(), "it has no section"),
            (format!("## v0.6.0\n{from}{NOTHING}\n"), "neither a release"),
            (format!("## 0.6.0\n{NOTHING}\n"), "has to say, once"),
            (
                format!("## 0.6.0\n{from}{from}{NOTHING}\n"),
                "has to say, once",
            ),
            (format!("## 0.6.0\n{from}"), "either a `###` heading"),
            (
                format!(
                    "## 0.6.0\n{from}{NOTHING}\n### A\n- **Likely to matter:** a\n- **Search for:** b\n- **Do:** c\n"
                ),
                "either a `###` heading",
            ),
            (
                format!("## 0.6.0\n{from}### A\n- **Search for:** b\n- **Do:** c\n"),
                "`### A` has to say",
            ),
            (format!("## 0.4.0\n{from}{NOTHING}\n"), "0.5.0 is none"),
            // No project could get to it.
            (format!("## 0.5.0\n{from}{NOTHING}\n"), "0.5.0 is none"),
            (
                format!("## 0.6.0\n{from}{NOTHING}\n## 0.6.0\n{from}{NOTHING}\n"),
                "0.6.0 stands above 0.6.0",
            ),
            (
                format!("## 0.6.0\n{from}{NOTHING}\n## Unreleased\n{from}{NOTHING}\n"),
                "is not the first section",
            ),
        ] {
            let refused = Guide::parse(&text).expect_err(&text);
            assert!(refused.contains(why), "{text}\n{refused}");
        }
    }
}
