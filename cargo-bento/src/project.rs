//! The files of a project: what a release's recipe makes of the answers that
//! a person gave.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

use checks::rename::{self, Names};

use crate::{
    addresses::Addresses,
    manifest::Manifest,
    recipe::{Recipe, holds},
    release::Release,
    source::{REPOSITORY, Source, quoted},
    template,
};

/// What a person decides of a project when it starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answers {
    /// What it is called: its folder, its program and its database.
    pub name: String,
    /// Whether it starts with the example, the module `orders`.
    pub example: bool,
}

/// How a project names the release that it is on: where it takes that from,
/// and its version.
#[derive(Debug, Clone, Copy)]
pub struct Named<'a> {
    pub source: &'a Source,
    pub version: &'a str,
}

impl<'a> Named<'a> {
    pub fn of(release: &'a Release) -> Self {
        Self {
            source: &release.source,
            version: &release.version,
        }
    }

    /// What names, on GitHub, the files of that release.
    pub fn reference(&self) -> String {
        self.source.reference(self.version)
    }
}

/// Writes the project that `release` makes with `answers` into `folder`,
/// which is there and empty, and says which files it has. The lockfile is
/// not one of them: Cargo writes it ([`crate::lock`]).
///
/// The same release and the same answers make the same files, so what two
/// releases make of a project's answers shows what the newer one changes.
pub fn write(
    release: &Release,
    answers: &Answers,
    folder: &Path,
) -> Result<BTreeSet<String>, String> {
    let files = files(release, answers)?;
    for (path, text) in &files {
        let full = folder.join(path);
        full.parent()
            .map_or(Ok(()), fs::create_dir_all)
            .and_then(|()| fs::write(&full, text))
            .map_err(|err| format!("could not write {}: {err}", full.display()))?;
    }
    Ok(files.into_keys().collect())
}

/// The files of that project, each by its path from the project's root.
pub fn files(release: &Release, answers: &Answers) -> Result<BTreeMap<String, String>, String> {
    files_named(release, answers, Named::of(release))
}

/// The same files, but where they say which release the project is on, they
/// name `named`. So what differs between a release's files under two names is
/// the name alone, which an update changes before it merges anything
/// ([`crate::raise`]).
pub fn files_named(
    release: &Release,
    answers: &Answers,
    named: Named<'_>,
) -> Result<BTreeMap<String, String>, String> {
    rename::check_name(&answers.name)?;
    let recipe = &release.recipe;
    let wanted = |path: &str| answers.example || !holds(&recipe.example, path);

    // What is written by hand, without the blocks that this project does not
    // get. One that held nothing else is no file of it.
    let mut written = BTreeMap::new();
    for (path, text) in release.written.iter().filter(|(path, _)| wanted(path)) {
        let text = template::blocks(text, &|condition| condition_of(answers, condition))
            .map_err(|err| format!("{path}: {err}"))?;
        if !text.trim().is_empty() {
            written.insert(path.clone(), text);
        }
    }
    let mut taken = BTreeSet::new();
    for listed in &recipe.taken {
        let theirs = release.files.iter().filter(|path| within(listed, path));
        let before = taken.len();
        taken.extend(theirs.filter(|path| wanted(path)).cloned());
        if taken.len() == before && wanted(listed) {
            return Err(format!(
                "the repository has no {listed}, which the recipe takes"
            ));
        }
    }
    if let Some(twice) = written.keys().find(|path| taken.contains(*path)) {
        return Err(format!(
            "the recipe both takes {twice} and has one of its own"
        ));
    }

    let its_own = written.keys().chain(&taken).chain(&recipe.later);
    let project: BTreeSet<String> = its_own.cloned().collect();
    let current = rename::binary_name(&release.read("server/Cargo.toml")?)
        .ok_or("Bento's server/Cargo.toml names no program")?;
    let packages = release.manifest.packages().into_keys().collect();
    let writer = Writer {
        release,
        named,
        answers,
        recipe,
        addresses: Addresses {
            project: &project,
            repository: &release.files,
            url: REPOSITORY,
            reference: &named.reference(),
        },
        names: Names::new(&current, &answers.name, &packages),
    };
    let mut files = BTreeMap::new();
    for (path, text) in &written {
        let text = writer.written(path, text);
        files.insert(path.clone(), text.map_err(|err| format!("{path}: {err}"))?);
    }
    let root = files.get("Cargo.toml").map_or(Ok(None), |text| {
        Manifest::parse(text)
            .map(Some)
            .map_err(|err| format!("the project's Cargo.toml: {err}"))
    })?;
    for path in &taken {
        let text = writer.taken(path, root.as_ref());
        files.insert(path.clone(), text.map_err(|err| format!("{path}: {err}"))?);
    }
    Ok(files)
}

fn within(listed: &str, path: &str) -> bool {
    holds(&[listed.to_owned()], path)
}

/// Whether the project gets the blocks of `condition`.
fn condition_of(answers: &Answers, condition: &str) -> Result<bool, String> {
    match condition {
        "example" => Ok(answers.example),
        "no-example" => Ok(!answers.example),
        _ => Err(format!("no condition is called `{condition}`")),
    }
}

/// What makes each file of one project.
struct Writer<'a> {
    release: &'a Release,
    named: Named<'a>,
    answers: &'a Answers,
    recipe: &'a Recipe,
    addresses: Addresses<'a>,
    names: Names<'a>,
}

impl Writer<'_> {
    /// A file that is written by hand: its placeholders last, so that nothing
    /// reads the project's name for Bento's.
    fn written(&self, path: &str, text: &str) -> Result<String, String> {
        let text = self.addressed(path, text)?;
        template::fill(&text, &|word, argument| self.value(word, argument))
    }

    /// A file of the repository, in a project whose root manifest is `root`.
    fn taken(&self, path: &str, root: Option<&Manifest>) -> Result<String, String> {
        let mut text = self.release.read(path)?;
        for section in self.recipe.leave_out.iter().filter(|it| it.file == path) {
            text = without_section(&text, &section.heading)?;
        }
        if let Some(root) = root.filter(|_| path.ends_with("/Cargo.toml")) {
            text = inheriting(&text, root);
        }
        let mut text = self.renamed(&self.addressed(path, &text)?);
        for replacement in self.recipe.replace.iter().filter(|it| it.file == path) {
            let fill = |text: &str, named| {
                template::fill(text, &|word, of| self.value_named(named, word, of))
            };
            // What is there is of the release itself, whatever it is called.
            let old = fill(&replacement.text, Named::of(self.release))?;
            let new = fill(&replacement.with, self.named)?;
            if text.matches(old.as_str()).count() != 1 {
                return Err(format!(
                    "it does not hold {old:?} once, which the recipe replaces"
                ));
            }
            text = text.replace(&old, &new);
        }
        Ok(text)
    }

    /// `text`, of the project's file at `path`, with the address of each file
    /// of Bento's that it names and the project lacks.
    fn addressed(&self, path: &str, text: &str) -> Result<String, String> {
        if path.ends_with(".md") {
            self.addresses.in_markdown(path, text)
        } else {
            Ok(self.addresses.in_comments(text))
        }
    }

    /// `text`, a part of a file of the repository's, as a project has it.
    fn quoted_from_the_repository(&self, text: &str) -> String {
        self.renamed(&self.addresses.in_comments(text))
    }

    /// `text` with the project's name in place of Bento's, but in the
    /// address of Bento's repository.
    fn renamed(&self, text: &str) -> String {
        self.names.rename(text, Some((REPOSITORY, REPOSITORY)))
    }

    /// What stands in place of `{{word argument}}`.
    fn value(&self, word: &str, argument: &str) -> Result<String, String> {
        self.value_named(self.named, word, argument)
    }

    /// The same, where the project is on `named`.
    fn value_named(&self, named: Named<'_>, word: &str, argument: &str) -> Result<String, String> {
        let (release, source) = (self.release, named.source);
        let missing = || format!("the repository has no {word} {argument}");
        Ok(match (word, argument) {
            ("name", "") => self.answers.name.clone(),
            ("example", "") => self.answers.example.to_string(),
            // Bento's version, and how to say which Bento it is.
            ("version", "") => named.version.to_owned(),
            ("source", "") => source.describe(),
            // What the project's manifest notes of the source, if anything.
            ("note", "") => source
                .note()
                .map(|(key, value)| format!("{key} = {value}"))
                .unwrap_or_default(),
            // The repository that Cargo may fetch from, if it does.
            ("git", "") => source.git().map(quoted).unwrap_or_default(),
            // Bento's repository; all of it as the release has it; and one
            // file of that, such as one that the project has its own of.
            ("repository", "") => REPOSITORY.to_owned(),
            ("address", "") => self.addresses.of_the_root(),
            ("address", path) => self.addresses.of(path).ok_or_else(missing)?,
            // A value of the root manifest's `[workspace.package]`.
            ("workspace", key) => {
                let value = release.manifest.package_value(key).ok_or_else(missing)?;
                quoted(value)
            }
            // One of Bento's packages, as a dependency.
            ("package", name) => {
                let packages = release.manifest.packages();
                source.dependency(name, packages.get(name).ok_or_else(missing)?)
            }
            // The root manifest's entry of an outside crate, or its tables.
            ("crate", name) => {
                let entry = release.manifest.dependency(name).ok_or_else(missing)?;
                self.quoted_from_the_repository(entry)
            }
            ("tables", start) => {
                let tables = release.manifest.tables(start).ok_or_else(missing)?;
                self.quoted_from_the_repository(&tables)
            }
            // An action, or a tool that one installs, as the workflows pin it.
            ("action", name) => self.pin("uses: ", name)?.ok_or_else(missing)?,
            ("tool", name) => self.pin("tool: ", name)?.ok_or_else(missing)?,
            _ => return Err(format!("nothing is called {{{{{word} {argument}}}}}")),
        })
    }

    /// What the workflows that the recipe reads say after `key` of `name`, up
    /// to the end of the line: `<name>@<version>`.
    fn pin(&self, key: &str, name: &str) -> Result<Option<String>, String> {
        let start = format!("{name}@");
        for path in self.recipe.read.iter().filter(|it| it.ends_with(".yml")) {
            let text = self.release.read(path)?;
            let pin = text
                .lines()
                .filter_map(|line| line.split_once(key))
                .find(|(_, value)| value.starts_with(&start));
            if let Some((_, value)) = pin {
                return Ok(Some(value.to_owned()));
            }
        }
        Ok(None)
    }
}

/// `text`, Markdown, without the section whose heading is `heading`: up to the
/// next heading of its level or above.
fn without_section(text: &str, heading: &str) -> Result<String, String> {
    let level = |line: &str| {
        let hashes = line.bytes().take_while(|&byte| byte == b'#').count();
        (hashes > 0 && line[hashes..].starts_with(' ')).then_some(hashes)
    };
    let mut kept = String::with_capacity(text.len());
    let mut fenced = false;
    let mut inside = None;
    let mut found = false;
    for line in text.split_inclusive('\n') {
        fenced ^= line.starts_with("```");
        if let Some(level) = level(line).filter(|_| !fenced) {
            if line[level..].trim() == heading {
                inside = Some(level);
                found = true;
            } else if inside.is_some_and(|outer| level <= outer) {
                inside = None;
            }
        }
        if inside.is_none() {
            kept.push_str(line);
        }
    }
    // A section at the end leaves the empty line that was above it.
    if found {
        Ok(format!("{}\n", kept.trim_end()))
    } else {
        Err(format!(
            "it has no section called {heading:?}, which the recipe leaves out"
        ))
    }
}

/// `manifest`, a crate's, without what it takes from a root's that gives it to
/// `root`'s crates no more, such as the repository's licence: Cargo refuses a
/// crate that asks for a value that is not there.
fn inheriting(manifest: &str, root: &Manifest) -> String {
    manifest
        .split_inclusive('\n')
        .filter(|line| {
            let key = line.trim_end().strip_suffix(".workspace = true");
            // Only a field of `[package]` that a project may lack.
            !key.is_some_and(|key| {
                ["license", "repository"].contains(&key) && root.package_value(key).is_none()
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sample::Sample;

    const RECIPE: &str = "cargo-bento/template/recipe.toml";

    fn answers(example: bool) -> Answers {
        Answers {
            name: "shop".to_owned(),
            example,
        }
    }

    /// The files that `sample` makes of a project with the example.
    fn made(sample: Sample) -> Result<BTreeMap<String, String>, String> {
        files(&sample.release()?, &answers(true))
    }

    /// What a hand-written file that holds `text` becomes.
    fn filled(text: &str) -> Result<String, String> {
        let mut files = made(Sample::new().with("cargo-bento/template/it.yml", text))?;
        Ok(files.remove("it.yml").expect("the file is one of them"))
    }

    #[test]
    fn a_project_is_what_the_recipe_takes_and_what_is_written_by_hand() {
        let sample = Sample::new();
        let release = sample.release().expect("a release");
        let made = |example| {
            let files = files(&release, &answers(example)).expect("a project");
            files.into_keys().collect::<Vec<_>>()
        };
        assert_eq!(
            made(true),
            [
                "Cargo.toml",
                "Dockerfile",
                "ORDERS.md",
                "README.md",
                "modules/orders/Cargo.toml",
            ]
        );
        // EMPTY.md holds nothing but a block, of the condition that holds
        // here alone.
        assert_eq!(
            made(false),
            ["Cargo.toml", "Dockerfile", "EMPTY.md", "README.md"]
        );
    }

    #[test]
    fn writes_them_into_the_folder() {
        let folder = tempfile::tempdir().expect("a temporary folder");
        let sample = Sample::new();
        let release = sample.release().expect("a release");
        let written = write(&release, &answers(true), folder.path()).expect("a project");
        let files = files(&release, &answers(true)).expect("the same project");
        assert_eq!(written, files.keys().cloned().collect());
        for (path, text) in files {
            let there = fs::read_to_string(folder.path().join(&path)).expect("the file is there");
            assert_eq!(there, text, "{path}");
        }
    }

    #[test]
    fn a_file_has_the_projects_name_and_the_address_of_what_the_project_lacks() {
        let files = made(Sample::new()).expect("a project");
        assert_eq!(
            files["Dockerfile"],
            format!(
                "# As {REPOSITORY}/blob/v1.2.3/docs/why.md says of shop.\n\
                 RUN cargo build --bin shop\n"
            )
        );
        assert_eq!(
            files["README.md"],
            format!(
                "# shop\n\nSee [why]({REPOSITORY}/blob/v1.2.3/docs/why.md), and the \
                 [Dockerfile](Dockerfile).\n"
            )
        );
    }

    #[test]
    fn a_crate_inherits_only_what_the_projects_manifest_gives() {
        let files = made(Sample::new()).expect("a project");
        assert_eq!(
            files["modules/orders/Cargo.toml"],
            "[package]\nname = \"orders\"\nedition.workspace = true\n"
        );

        let licensed = Sample::new().with(
            "cargo-bento/template/Cargo.toml.tmpl",
            "[workspace.package]\nlicense = \"MIT\"\n",
        );
        let files = made(licensed).expect("a project");
        assert!(files["modules/orders/Cargo.toml"].contains("license.workspace = true"));
    }

    #[test]
    fn a_placeholder_stands_for_what_the_release_says() {
        for (text, value) in [
            ("{{name}} {{example}}", "shop true"),
            ("{{version}} is {{source}}", "1.2.3 is Bento v1.2.3"),
            ("{{workspace edition}}", "\"2024\""),
            ("{{crate uuid}}", "# Why this one.\nuuid = \"1.29.3\""),
            (
                "{{tables workspace.lints}}",
                "[workspace.lints.rust]\nunsafe_code = \"forbid\"",
            ),
            (
                "uses: {{action actions/checkout}}",
                "uses: actions/checkout@0a1b # v1.0",
            ),
            ("tool: {{tool a-tool}}", "tool: a-tool@4.5.6"),
            // Nothing to note, and nothing else on its line.
            ("a\n{{note}}\nb", "a\nb"),
        ] {
            assert_eq!(filled(text).as_deref(), Ok(value), "{text}");
        }
        let git = |of: &str| format!("git = \"{REPOSITORY}\", tag = \"{of}\"");
        assert_eq!(
            filled("{{package sample-kernel}}"),
            Ok(format!(
                "{{ package = \"sample-kernel\", {} }}",
                git("v1.2.3")
            ))
        );
        assert_eq!(filled("[{{git}}]"), Ok(format!("[\"{REPOSITORY}\"]")));
        assert_eq!(
            filled("{{repository}} {{address}} {{address docs/why.md}}"),
            Ok(format!(
                "{REPOSITORY} {REPOSITORY}/tree/v1.2.3 {REPOSITORY}/blob/v1.2.3/docs/why.md"
            ))
        );
    }

    #[test]
    fn a_placeholder_of_what_is_not_there_is_refused() {
        for (text, why) in [
            ("{{package a-web}}", "the repository has no package a-web"),
            (
                "{{address docs/gone.md}}",
                "the repository has no address docs/gone.md",
            ),
            ("{{crate tokio}}", "the repository has no crate tokio"),
            ("{{tables profile}}", "the repository has no tables profile"),
            ("{{action a/b}}", "the repository has no action a/b"),
            (
                "{{workspace license}}",
                "the repository has no workspace license",
            ),
            ("{{name of}}", "nothing is called {{name of}}"),
            ("# checked:start", "no condition is called `checked`"),
        ] {
            assert_eq!(filled(text), Err(format!("it.yml: {why}")));
        }
    }

    #[test]
    fn the_manifest_notes_how_the_project_was_made() {
        let notes = |source: &Source| {
            let sample = Sample::new().with(
                "cargo-bento/template/Cargo.toml.tmpl",
                "[workspace.metadata.bento]\nrelease = \"{{version}}\"\n{{note}}\n\
                 answers = { name = \"{{name}}\", example = {{example}} }\n",
            );
            let release = Release::at(sample.root(), source.clone()).expect("a release");
            let made = files(&release, &answers(false)).expect("a project");
            made["Cargo.toml"].replace("[workspace.metadata.bento]\nrelease = \"1.2.3\"\n", "")
        };
        let answers = "answers = { name = \"shop\", example = false }\n";
        assert_eq!(notes(&Source::Tag("v1.2.3".to_owned())), answers);
        assert_eq!(
            notes(&Source::Rev("0a1b2c3".to_owned())),
            format!("rev = \"0a1b2c3\"\n{answers}")
        );
        assert_eq!(
            notes(&Source::Path("/work/checkout".into())),
            format!("path = \"/work/checkout\"\n{answers}")
        );
    }

    #[test]
    fn the_recipe_leaves_a_section_out_and_replaces_a_text() {
        let sample = Sample::new()
            .with("Dockerfile", "# One\n\nsample\n\n## Two\n\n2\n\n# Three\n")
            .with_more(
                RECIPE,
                "[[leave-out]]\nfile = \"Dockerfile\"\nheading = \"Two\"\n\
                 [[replace]]\nfile = \"Dockerfile\"\ntext = \"{{name}}\"\n\
                 with = \"{{name}}, on {{version}}\"\n",
            );
        let files = made(sample).expect("a project");
        assert_eq!(files["Dockerfile"], "# One\n\nshop, on 1.2.3\n\n# Three\n");
    }

    #[test]
    fn a_section_ends_where_one_of_its_level_starts() {
        let text = "# A\n\na\n\n## B\n\n### C\n\n```sh\n# D\n```\n\n## E\n\ne\n";
        assert_eq!(
            without_section(text, "B").as_deref(),
            Ok("# A\n\na\n\n## E\n\ne\n")
        );
        assert_eq!(
            without_section(text, "E").as_deref(),
            Ok("# A\n\na\n\n## B\n\n### C\n\n```sh\n# D\n```\n")
        );
        assert!(without_section(text, "D").is_err());
    }

    #[test]
    fn refuses_a_recipe_that_does_not_fit_the_repository() {
        let leave_out = "[[leave-out]]\nfile = \"Dockerfile\"\nheading = \"Gone\"\n";
        let replace = "[[replace]]\nfile = \"Dockerfile\"\ntext = \"gone\"\nwith = \"\"\n";
        let written = "cargo-bento/template/Dockerfile.tmpl";
        for (sample, why) in [
            (
                Sample::new().without("Dockerfile"),
                "the repository has no Dockerfile, which the recipe takes",
            ),
            (
                Sample::new().with(written, "FROM scratch\n"),
                "the recipe both takes Dockerfile and has one of its own",
            ),
            (
                Sample::new().with_more(RECIPE, leave_out),
                "Dockerfile: it has no section called \"Gone\", which the recipe leaves out",
            ),
            (
                Sample::new().with_more(RECIPE, replace),
                "Dockerfile: it does not hold \"gone\" once, which the recipe replaces",
            ),
        ] {
            assert_eq!(made(sample), Err(why.to_owned()));
        }
    }

    #[test]
    fn refuses_a_name_that_no_project_can_have() {
        let release = Sample::new().release().expect("a release");
        let mut answers = answers(true);
        answers.name = "My Shop".to_owned();
        assert!(files(&release, &answers).is_err());
    }
}
