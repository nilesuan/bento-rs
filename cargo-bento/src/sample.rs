//! A small repository that stands in for Bento's in tests: one crate, one
//! example, one document, and a recipe that makes projects of them.

use std::{fs, path::PathBuf};

use tempfile::TempDir;

use crate::{release::Release, source::Source};

/// Its files, each by its path from the root.
const FILES: &[(&str, &str)] = &[
    (
        "Cargo.toml",
        r#"[workspace.package]
version = "1.2.3"
edition = "2024"

[workspace.dependencies]
kernel = { package = "sample-kernel", path = "shared/kernel" }

# Why this one.
uuid = "1.29.3"

[workspace.lints.rust]
unsafe_code = "forbid"
"#,
    ),
    ("Cargo.lock", ""),
    ("server/Cargo.toml", "[[bin]]\nname = \"sample\"\n"),
    (
        "Dockerfile",
        "# As docs/why.md says of sample.\nRUN cargo build --bin sample\n",
    ),
    ("docs/why.md", "# Why\n"),
    (
        "modules/orders/Cargo.toml",
        "[package]\nname = \"orders\"\nedition.workspace = true\nlicense.workspace = true\n",
    ),
    (
        ".github/workflows/build.yml",
        "      - uses: actions/checkout@0a1b # v1.0\n        with:\n          tool: a-tool@4.5.6\n",
    ),
    (
        "cargo-bento/template/recipe.toml",
        r#"format = 1
taken = ["Dockerfile", "modules/orders"]
example = ["modules/orders", "ORDERS.md"]
read = [".github/workflows/build.yml", "Cargo.toml"]
"#,
    ),
    (
        "cargo-bento/template/Cargo.toml.tmpl",
        "[workspace]\n# example:start\nmembers = [\"modules/orders\"]\n# example:end\n\n\
         [workspace.package]\nedition = {{workspace edition}}\n",
    ),
    (
        "cargo-bento/template/README.md",
        "# {{name}}\n\nSee [why](docs/why.md), and the [Dockerfile](Dockerfile).\n",
    ),
    ("cargo-bento/template/ORDERS.md", "An example.\n"),
    (
        "cargo-bento/template/EMPTY.md.tmpl",
        "<!-- no-example:start -->\nNo example.\n<!-- no-example:end -->\n",
    ),
];

/// That repository, or one that is different, in a folder of its own.
pub struct Sample(TempDir);

impl Sample {
    pub fn new() -> Self {
        let this = Self(tempfile::tempdir().expect("a temporary folder"));
        FILES
            .iter()
            .fold(this, |this, (path, text)| this.with(path, text))
    }

    /// The same with `text` in the file at `path`.
    pub fn with(self, path: &str, text: &str) -> Self {
        let path = self.root().join(path);
        fs::create_dir_all(path.parent().expect("a folder")).expect("make the folder");
        fs::write(path, text).expect("write the file");
        self
    }

    /// The same with `text` at the end of the file at `path`.
    pub fn with_more(self, path: &str, text: &str) -> Self {
        let before = fs::read_to_string(self.root().join(path)).expect("read the file");
        self.with(path, &format!("{before}{text}"))
    }

    /// The same without the file at `path`.
    pub fn without(self, path: &str) -> Self {
        fs::remove_file(self.root().join(path)).expect("remove the file");
        self
    }

    pub fn root(&self) -> PathBuf {
        self.0.path().to_path_buf()
    }

    /// What it makes projects of, for a project that takes the release of its
    /// version.
    pub fn release(&self) -> Result<Release, String> {
        Release::at(self.root(), Source::Tag("v1.2.3".to_owned()))
    }
}
