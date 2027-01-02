//! The tools that Cargo does not bring: whether one is on this machine, at
//! the version that CI runs, and else how to get it.

use std::path::Path;

use super::{Missing, ci::Pinned, line::said};
use crate::affected::git;

/// A tool that Cargo does not bring.
pub(super) struct Tool {
    /// What the workflows call it.
    pub name: &'static str,
    /// The words that start it.
    pub starts: &'static [&'static str],
    /// The argument that has it say its version.
    version: &'static str,
    /// What installs a version of it, which takes the place of `{}`, or where
    /// that version is.
    install: &'static str,
}

pub(super) const MACHETE: Tool = Tool {
    name: "cargo-machete",
    starts: &["cargo-machete"],
    version: "--version",
    install: "cargo install cargo-machete --version {} --locked",
};

pub(super) const DENY: Tool = Tool {
    name: "cargo-deny",
    starts: &["cargo", "deny"],
    version: "--version",
    install: "cargo install cargo-deny --version {} --locked",
};

pub(super) const ACTIONLINT: Tool = Tool {
    name: "actionlint",
    starts: &["actionlint"],
    version: "-version",
    install: "go install github.com/rhysd/actionlint/cmd/actionlint@v{}",
};

pub(super) const ZIZMOR: Tool = Tool {
    name: "zizmor",
    starts: &["zizmor"],
    version: "--version",
    install: "cargo install zizmor --version {} --locked",
};

pub(super) const AST_GREP: Tool = Tool {
    name: "ast-grep",
    starts: &["ast-grep"],
    version: "--version",
    install: "cargo install ast-grep --version {} --locked",
};

// Built by `go install`, it does not know its own version.
pub(super) const BETTERLEAKS: Tool = Tool {
    name: "betterleaks",
    starts: &["betterleaks"],
    version: "version",
    install: "https://github.com/betterleaks/betterleaks/releases/tag/v{}",
};

pub(super) const OASDIFF: Tool = Tool {
    name: "oasdiff",
    starts: &["oasdiff"],
    version: "--version",
    install: "go install github.com/oasdiff/oasdiff@v{}",
};

impl Tool {
    /// The words that start this tool at the version that CI runs: its own, or
    /// those that start CI's image of it, where that image is on this machine.
    ///
    /// Another version may find more than CI's, or less.
    pub fn find(&self, root: &Path, pinned: &Pinned) -> Result<Vec<String>, Missing> {
        let Pinned { version, image } = pinned;
        let installed = said(root, &[self.starts, &[self.version]].concat());
        let installed = installed.as_deref().and_then(version_in);
        if installed == Some(version) {
            return Ok(self.starts.iter().map(|word| (*word).to_owned()).collect());
        }
        if let Some(image) = image
            && said(root, &["docker", "image", "inspect", image]).is_some()
        {
            return Ok(from_image(root, image));
        }
        let name = self.name;
        let install = self.install.replace("{}", version);
        Err(Missing::here(
            match installed {
                Some(installed) => {
                    format!("{name} {installed} is installed, and CI runs {version}")
                }
                None => format!("{name} {version} is not installed"),
            },
            match image {
                Some(image) => format!("{install}, or docker pull {image}"),
                None => install,
            },
        ))
    }
}

/// The words that run `image` on the repository at `root`, which it can read
/// and not change, without a network: the folder may hold what no commit has,
/// such as `.env`. A linked worktree has its history in another folder.
fn from_image(root: &Path, image: &str) -> Vec<String> {
    let mut folders = vec![root.display().to_string()];
    let history = ["rev-parse", "--path-format=absolute", "--git-common-dir"];
    if let Ok(history) = git(root, &history)
        && !Path::new(history.trim()).starts_with(root)
    {
        folders.push(history.trim().to_owned());
    }
    let mut words: Vec<String> = ["docker", "run", "--rm", "--network", "none"]
        .map(str::to_owned)
        .to_vec();
    for folder in &folders {
        words.extend(["--volume".to_owned(), format!("{folder}:{folder}:ro")]);
    }
    words.extend([
        "--workdir".to_owned(),
        root.display().to_string(),
        image.to_owned(),
    ]);
    words
}

/// The version that a program says it is: the first of its words that is three
/// numbers.
fn version_in(said: &str) -> Option<&str> {
    said.split_whitespace()
        .map(|word| word.trim_start_matches('v'))
        .find(|word| {
            let mut numbers = word.split('.');
            numbers.clone().count() == 3 && numbers.all(|it| it.parse::<u32>().is_ok())
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_tool_says_its_version_in_its_own_way() {
        for (said, version) in [
            ("0.10.1\n", Some("0.10.1")),
            ("cargo-deny 0.22.3\n", Some("0.22.3")),
            ("oasdiff version 1.46.0\n", Some("1.46.0")),
            // Built by `go install`, and a release's.
            (
                "v1.7.12\ninstalled by building from source\nbuilt with go1.26.1 compiler\n",
                Some("1.7.12"),
            ),
            ("dev\n", None),
            ("", None),
        ] {
            assert_eq!(version_in(said), version, "{said}");
        }
    }
}
