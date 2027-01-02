//! What CI runs for a change, read from the workflows: its jobs, the commands
//! in them, and the version of each tool.
//!
//! The reader knows the YAML that workflows are written in, block style with a
//! key on each line, and for what starts a workflow the flow style too. A job
//! in which it finds no check is named as one that it cannot read
//! ([`super::report::strangers`]). What a workflow may hold is
//! [`crate::workflows`]' to check.

use std::{fs, path::Path};

use super::script;

/// The packages that a command is about, in place of how each workflow names
/// them.
pub(super) const PACKAGES: &str = "<packages>";

/// What a command of `xtask` compares the change with, in place of how each
/// job names that.
pub(super) const BASE: &str = "<base>";

/// The jobs that start for a change: on a push to its branch, or on its pull
/// request.
#[derive(Debug, Default)]
pub(super) struct Ci {
    pub jobs: Vec<Job>,
    /// What xtask is built from, as the workflows that ask it have it.
    xtask: Vec<String>,
}

/// A job of a workflow.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Job {
    /// The file that holds it.
    pub workflow: String,
    /// What its check is called on a pull request: its id, without a name.
    pub name: String,
    pub steps: Vec<Step>,
}

/// A step of a job.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Step {
    /// Its name, or else what it runs.
    pub name: String,
    /// The action or the image that it runs.
    uses: Option<String>,
    /// The commands that it runs, as [`script::checks`] reads them, and its
    /// image with that image's arguments.
    pub commands: Vec<String>,
    /// Its `env:` and its `with:`.
    given: Vec<(String, String)>,
}

/// A tool as CI runs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Pinned {
    pub version: String,
    /// The image that CI runs it from, if it does, with its digest.
    pub image: Option<String>,
}

impl Ci {
    /// Reads the workflows of the repository at `root`. One that is checked
    /// elsewhere has none.
    pub fn read(root: &Path) -> Self {
        let Ok(files) = fs::read_dir(root.join(".github/workflows")) else {
            return Self::default();
        };
        let mut workflows: Vec<(String, String)> = files
            .filter_map(|file| {
                let path = file.ok()?.path();
                let name = path.file_name()?.to_string_lossy().into_owned();
                let text = fs::read_to_string(&path).ok()?;
                crate::workflows::is_workflow(&name).then_some((name, text))
            })
            .collect();
        workflows.sort();
        Self::of(&workflows)
    }

    /// The CI that `workflows` make, each with its file's name and its text:
    /// those that start for a change, and those that one of these calls.
    pub fn of(workflows: &[(String, String)]) -> Self {
        let mut ci = Self::default();
        let mut waiting: Vec<&(String, String)> = workflows
            .iter()
            .filter(|(_, text)| starts_for_a_change(&entries(&lines_of(text))))
            .collect();
        let mut read: Vec<&str> = Vec::new();
        while !waiting.is_empty() {
            let (name, text) = waiting.remove(0);
            if read.contains(&name.as_str()) {
                continue;
            }
            read.push(name);
            for called in ci.add(name, text) {
                let here = called.strip_prefix("./.github/workflows/");
                match workflows.iter().find(|(name, _)| here == Some(name)) {
                    Some(workflow) => waiting.push(workflow),
                    // One of another repository: what it does is not known.
                    None => ci.jobs.push(Job {
                        workflow: name.clone(),
                        name: called.clone(),
                        steps: vec![Step {
                            uses: Some(called),
                            ..Step::default()
                        }],
                    }),
                }
            }
        }
        ci
    }

    /// Adds the jobs of the workflow `text`, in the file `name`, and returns
    /// the workflows that its jobs call in place of steps of their own.
    fn add(&mut self, name: &str, text: &str) -> Vec<String> {
        let lines = lines_of(text);
        let listed = lines
            .iter()
            .find_map(|line| line.trim().strip_prefix("xtask=(")?.strip_suffix(')'))
            .unwrap_or_default();
        self.xtask
            .extend(listed.split_whitespace().map(str::to_owned));
        let mut calls = Vec::new();
        for job in entries(&lines)
            .iter()
            .filter(|it| it.key == "jobs")
            .flat_map(|it| entries(&it.below))
        {
            let keys = entries(&job.below);
            if let Some(uses) = keys.iter().find(|it| it.key == "uses") {
                calls.push(uses.value.clone());
                continue;
            }
            let named = keys.iter().find(|it| it.key == "name");
            self.jobs.push(Job {
                workflow: name.to_owned(),
                name: named.map_or_else(|| job.key.clone(), |it| it.value.clone()),
                steps: keys
                    .iter()
                    .filter(|it| it.key == "steps")
                    .flat_map(|it| items(&it.below))
                    .map(|lines| step(&lines))
                    .collect(),
            });
        }
        calls
    }

    /// Every command that CI runs for a change.
    pub fn commands(&self) -> impl Iterator<Item = &str> {
        self.jobs
            .iter()
            .flat_map(|job| &job.steps)
            .flat_map(|step| &step.commands)
            .map(String::as_str)
    }

    /// Whether CI asks xtask what a change affects, and checks that alone.
    pub fn asks_xtask(&self) -> bool {
        self.commands()
            .any(|it| it.starts_with("cargo xtask affected"))
    }

    /// Whether CI would not ask xtask about a change to `file`, which xtask
    /// is built from, and checks everything.
    pub fn distrusts(&self, file: &Path) -> bool {
        self.xtask.iter().any(|path| file.starts_with(path))
    }

    /// The version of `tool` that CI runs, where a job installs or runs it.
    pub fn tool(&self, tool: &str) -> Option<Pinned> {
        self.jobs
            .iter()
            .flat_map(|job| &job.steps)
            .find_map(|step| step.tool(tool))
    }
}

/// Actions that bring a job what it needs, and check nothing.
const SET_UP: &[&str] = &[
    "Swatinem/rust-cache",
    "actions/cache",
    "actions/cache/restore",
    "actions/cache/save",
    "actions/checkout",
    "actions/download-artifact",
    "actions/upload-artifact",
    "dtolnay/rust-toolchain",
    "step-security/harden-runner",
    "taiki-e/install-action",
];

impl Step {
    /// The action that this step checks something with, if it runs one.
    pub fn checks_with(&self) -> Option<String> {
        let action = self.uses.as_deref()?.split('@').next()?;
        // An image's command is among the others.
        let known = action.starts_with("docker://")
            || SET_UP.contains(&action)
            // As `actions/setup-node` does.
            || action.split('/').nth(1).is_some_and(|name| name.starts_with("setup-"));
        (!known).then(|| action.to_owned())
    }

    fn given(&self, key: &str) -> Option<&str> {
        let (_, value) = self.given.iter().find(|(given, _)| given == key)?;
        Some(value)
    }

    /// The version of `tool`, if this step installs it or runs its image:
    /// `tool: <tool>@<version>`, as `taiki-e/install-action` takes it, `VERSION`
    /// in a step called `Install <tool>`, or the tag of its image.
    fn tool(&self, tool: &str) -> Option<Pinned> {
        let only = |version: &str| {
            Some(Pinned {
                version: version.to_owned(),
                image: None,
            })
        };
        if let Some(installed) = self.given("tool") {
            return installed
                .split([',', ' '])
                .filter_map(|it| it.split_once('@'))
                .find(|(name, _)| *name == tool)
                .and_then(|(_, version)| only(version));
        }
        if self.name.strip_prefix("Install ") == Some(tool) {
            return only(self.given("VERSION")?);
        }
        let image = self.uses.as_ref()?.strip_prefix("docker://")?;
        let (name, tag) = image.split('@').next()?.rsplit_once(':')?;
        (name.rsplit('/').next() == Some(tool)).then(|| Pinned {
            version: tag.trim_start_matches('v').to_owned(),
            image: Some(image.to_owned()),
        })
    }
}

/// A key, the value beside it, and the lines below it that belong to it.
struct Entry<'a> {
    key: String,
    value: String,
    below: Vec<&'a str>,
}

/// The lines of `text` that are neither empty nor a comment.
fn lines_of(text: &str) -> Vec<&str> {
    let says = |line: &&str| !matches!(line.trim_start().chars().next(), None | Some('#'));
    text.lines().filter(says).collect()
}

/// The entries of a block of `lines`, which all start as far in as the first.
/// The items of a list may start there too, and belong to the key above.
fn entries<'a>(lines: &[&'a str]) -> Vec<Entry<'a>> {
    let level = lines.first().map_or(0, |line| indentation(line));
    let mut found: Vec<Entry<'a>> = Vec::new();
    for line in lines {
        if indentation(line) > level || line.trim_start().starts_with("- ") {
            if let Some(entry) = found.last_mut() {
                entry.below.push(line);
            }
        } else if let Some((key, value)) = line.trim().split_once(':') {
            found.push(Entry {
                key: unquoted(key),
                value: unquoted(value.split(" #").next().unwrap_or_default()),
                below: Vec::new(),
            });
        }
    }
    found
}

/// The items of a list, each as the lines of its entries: the first one's
/// without its `- `.
fn items<'a>(lines: &[&'a str]) -> Vec<(String, Vec<&'a str>)> {
    let level = lines.first().map_or(0, |line| indentation(line));
    let mut found: Vec<(String, Vec<&'a str>)> = Vec::new();
    for line in lines {
        if indentation(line) == level && line.trim_start().starts_with("- ") {
            found.push((line.replacen("- ", "  ", 1), Vec::new()));
        } else if let Some((_, rest)) = found.last_mut() {
            rest.push(line);
        }
    }
    found
}

/// The text that `entry` gives its key: beside it, or below, where `|` keeps
/// its lines and `>` makes one of them.
fn text_of(entry: &Entry) -> String {
    match entry.value.chars().next() {
        Some('>') => {
            let words = entry.below.iter().flat_map(|line| line.split_whitespace());
            words.collect::<Vec<_>>().join(" ")
        }
        None | Some('|') => entry.below.join("\n"),
        Some(_) => entry.value.clone(),
    }
}

fn step((first, rest): &(String, Vec<&str>)) -> Step {
    let lines: Vec<&str> = [first.as_str()].into_iter().chain(rest.clone()).collect();
    let keys = entries(&lines);
    let value = |key: &str| keys.iter().find(|it| it.key == key);
    let given: Vec<(String, String)> = keys
        .iter()
        .filter(|it| it.key == "with" || it.key == "env")
        .flat_map(|it| entries(&it.below))
        .map(|it| {
            let value = text_of(&it);
            (it.key, value)
        })
        .collect();
    let uses = value("uses").map(|it| it.value.clone());
    let mut commands = value("run").map_or_else(Vec::new, |run| script::checks(&text_of(run)));
    if let Some(image) = uses.as_ref().and_then(|it| it.strip_prefix("docker://")) {
        let image = image.split(['@', ':']).next().unwrap_or_default();
        let args = given.iter().find(|(key, _)| key == "args");
        let args = args.map_or("", |(_, args)| args);
        commands.push(format!("docker://{image} {args}").trim_end().to_owned());
    }
    Step {
        name: value("name").map_or_else(
            || {
                let runs = uses.iter().chain(&commands).next();
                runs.cloned().unwrap_or_default()
            },
            |it| it.value.clone(),
        ),
        uses,
        commands,
        given,
    }
}

/// Whether a workflow starts for a change, by its entries: on each pull
/// request, or on a push to a branch that it does not name.
fn starts_for_a_change(workflow: &[Entry]) -> bool {
    let events = workflow.iter().filter(|it| it.key == "on").flat_map(held);
    events.into_iter().any(|event| match event.key.as_str() {
        "merge_group" | "pull_request" | "pull_request_target" => true,
        "push" => {
            let filters = held(&event);
            let filter = |key: &str| filters.iter().find(|it| it.key == key);
            match filter("branches") {
                // A name is that of a branch which changes are merged into.
                Some(branches) => held(branches).iter().any(|it| it.key.contains('*')),
                None => filter("branches-ignore").is_some() || filter("tags").is_none(),
            }
        }
        _ => false,
    })
}

/// What `entry` holds, whichever way it is written: the entries of a mapping,
/// and of a list, or for one value, each as a key.
fn held<'a>(entry: &Entry<'a>) -> Vec<Entry<'a>> {
    let level = entry.below.first().map_or(0, |line| indentation(line));
    let items = entry.below.iter().filter_map(|line| {
        let item = line.trim_start().strip_prefix("- ")?;
        (indentation(line) == level).then(|| flow(item.split(" #").next().unwrap_or_default()))
    });
    let mut held = flow(&entry.value);
    held.extend(items.flatten());
    held.extend(entries(&entry.below));
    held
}

/// The entries of `text` in flow style, `{…}` or `[…]`, or the one value that
/// it is.
fn flow<'a>(text: &str) -> Vec<Entry<'a>> {
    let text = text.trim();
    let inside = ["{}", "[]"].iter().find_map(|pair| {
        let (opens, closes) = pair.split_at(1);
        text.strip_prefix(opens)?.strip_suffix(closes)
    });
    let mut parts = vec![String::new()];
    let mut depth = 0_usize;
    for c in inside.unwrap_or(text).chars() {
        match c {
            '{' | '[' => depth += 1,
            '}' | ']' => depth = depth.saturating_sub(1),
            _ => {}
        }
        match parts.last_mut() {
            Some(part) if c != ',' || depth > 0 => part.push(c),
            _ => parts.push(String::new()),
        }
    }
    parts
        .iter()
        .filter(|part| !part.trim().is_empty())
        .map(|part| {
            let (key, value) = part.split_once(':').unwrap_or((part, ""));
            Entry {
                key: unquoted(key),
                value: unquoted(value),
                below: Vec::new(),
            }
        })
        .collect()
}

fn indentation(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

fn unquoted(text: &str) -> String {
    text.trim().trim_matches(['"', '\'']).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORKFLOW: &str = r#"
name: Push
on:
  push:
    branches-ignore: [main]
jobs:
  # A job of several steps.
  lint:
    name: "Format and lint" # as the pull request shows it
    runs-on: ubuntu-latest
    env:
      PACKAGES: ${{ needs.changes.outputs.packages }}
    steps:
      - uses: actions/checkout@3d3c42e # v7
        with:
          persist-credentials: false
      - run: cargo fmt --all --check
      - name: Lint
        run: |
          xtask=(Cargo.lock Cargo.toml xtask)
          cargo --locked xtask affected --base "$BASE" --github
          read -ra packages <<< "$PACKAGES"
          failed=0
          if ! cargo clippy "${packages[@]}" --all-targets \
            --locked -- -D warnings; then
            echo "::error::fix it"
          fi
          for run in one two; do
            CI=true cargo test --workspace -- "$run" || failed=1
          done
          base=$(git merge-base "$BASE" HEAD)
          exit "$failed"
  tools:
    steps:
      - uses: taiki-e/install-action@v2
        with:
          tool: cargo-deny@0.22.3, cargo-machete@0.10.1
      - name: Install ast-grep
        env:
          VERSION: 0.44.0
        run: curl --output "$RUNNER_TEMP/ast-grep.zip" "https://example.com/$VERSION"
      - uses: docker://ghcr.io/zizmorcore/zizmor:v1.28.0@sha256:0a1b
        with:
          args: --min-severity low .
      - uses: acme/scan-action@v1
"#;

    fn read(text: &str) -> Ci {
        Ci::of(&[("push.yml".to_owned(), text.to_owned())])
    }

    #[test]
    fn the_jobs_of_a_workflow_are_read_with_their_steps() {
        let ci = read(WORKFLOW);
        let jobs: Vec<&str> = ci.jobs.iter().map(|job| job.name.as_str()).collect();
        assert_eq!(jobs, ["Format and lint", "tools"]);
        let steps: Vec<&str> = ci.jobs[0].steps.iter().map(|it| it.name.as_str()).collect();
        assert_eq!(
            steps,
            [
                "actions/checkout@3d3c42e",
                "cargo fmt --all --check",
                "Lint"
            ]
        );
    }

    /// YAML lets a list start as far in as its key, and many write it so.
    #[test]
    fn a_list_of_steps_is_read_wherever_it_starts() {
        let ci = read(
            "on: pull_request\njobs:\n  web:\n    steps:\n    - uses: actions/checkout@v7\n    \
             - name: Test\n      run: |\n        cd web\n        npm test\n    - run: >\n        \
             npm run\n        lint\n    timeout-minutes: 5\n",
        );
        assert_eq!(ci.jobs[0].steps.len(), 3);
        assert_eq!(
            ci.commands().collect::<Vec<_>>(),
            ["npm test", "npm run lint"]
        );
    }

    #[test]
    fn a_workflow_that_another_calls_is_read_with_it() {
        let called = "on: workflow_call\njobs:\n  web:\n    steps:\n      - run: npm test\n";
        let calls = "on: pull_request\njobs:\n  here:\n    uses: ./.github/workflows/web.yml\n  \
                     gone:\n    uses: ./.github/workflows/gone.yml\n  \
                     theirs:\n    uses: acme/ci/.github/workflows/scan.yml@0a1b # v2\n";
        let files = [
            ("ci.yml", calls),
            ("web.yml", called),
            ("other.yml", called),
        ];
        let ci = Ci::of(&files.map(|(name, text)| (name.to_owned(), text.to_owned())));

        assert_eq!(ci.commands().collect::<Vec<_>>(), ["npm test"]);
        let steps = ci.jobs.iter().flat_map(|job| &job.steps);
        let others: Vec<String> = steps.filter_map(Step::checks_with).collect();
        assert_eq!(
            others,
            [
                "./.github/workflows/gone.yml",
                "acme/ci/.github/workflows/scan.yml"
            ]
        );
    }

    #[test]
    fn the_commands_of_a_script_are_read_without_what_the_shell_makes_of_them() {
        assert_eq!(
            read(WORKFLOW).commands().collect::<Vec<_>>(),
            [
                "cargo fmt --all --check",
                "cargo clippy <packages> --all-targets --locked -- -D warnings",
                "cargo test <packages> -- \"$run\"",
                "cargo xtask affected --base <base> --github",
                "docker://ghcr.io/zizmorcore/zizmor --min-severity low .",
            ]
        );
    }

    #[test]
    fn an_action_that_checks_something_is_told_from_one_that_sets_up() {
        let ci = read(WORKFLOW);
        let found = ci.jobs.iter().flat_map(|job| &job.steps);
        let found: Vec<String> = found.filter_map(Step::checks_with).collect();
        assert_eq!(found, ["acme/scan-action"]);
    }

    #[test]
    fn a_tool_has_the_version_that_the_workflow_installs_or_runs() {
        let ci = read(WORKFLOW);
        for (tool, version, image) in [
            ("cargo-deny", "0.22.3", None),
            ("cargo-machete", "0.10.1", None),
            ("ast-grep", "0.44.0", None),
            (
                "zizmor",
                "1.28.0",
                Some("ghcr.io/zizmorcore/zizmor:v1.28.0@sha256:0a1b"),
            ),
        ] {
            let pinned = ci.tool(tool).unwrap_or_else(|| panic!("no {tool}"));
            assert_eq!(pinned.version, version, "{tool}");
            assert_eq!(pinned.image.as_deref(), image, "{tool}");
        }
        assert_eq!(ci.tool("actionlint"), None);
    }

    #[test]
    fn a_change_to_what_xtask_is_built_from_is_told_as_the_workflow_does() {
        let ci = read(WORKFLOW);
        assert!(ci.asks_xtask());
        for (file, distrusted) in [
            ("xtask/src/lib.rs", true),
            ("Cargo.lock", true),
            ("modules/orders/domain/Cargo.toml", false),
            ("docs/testing.md", false),
        ] {
            assert_eq!(ci.distrusts(Path::new(file)), distrusted, "{file}");
        }
        assert!(!read(&WORKFLOW.replace("xtask affected", "fmt")).asks_xtask());
    }

    #[test]
    fn only_what_starts_for_a_change_is_read() {
        for (on, starts) in [
            ("on: pull_request", true),
            ("on: [workflow_dispatch, push]", true),
            ("on: push", true),
            ("on:\n  pull_request:\n    paths: ['**.rs']", true),
            ("on:\n  push:\n    branches: [main]\n  pull_request:", true),
            ("on:\n  push:\n    branches-ignore: [main]", true),
            ("on:\n  push:\n    branches: ['**']", true),
            (
                "on:\n  push:\n    branches:\n      - main\n      - feature/*",
                true,
            ),
            (
                "on:\n  push:\n    branches-ignore: [main]\n    tags: ['v*']",
                true,
            ),
            ("on: {pull_request: {branches: [main]}}", true),
            ("on: {push: {branches: [main]}, merge_group: {}}", true),
            ("on:\n- workflow_dispatch\n- pull_request", true),
            ("on: pull_request_target", true),
            ("on: {push: {branches: [main]}}", false),
            (
                "on:\n  push:\n    branches:\n    - main # where it is released",
                false,
            ),
            ("on:\n  push:\n    branches: [main]", false),
            ("on:\n  push:\n    tags: ['v*']", false),
            (
                "on:\n  schedule:\n    - cron: '1 2 * * 3'\n  workflow_dispatch:",
                false,
            ),
            ("on:\n  workflow_call:", false),
        ] {
            let text = WORKFLOW.replace("on:\n  push:\n    branches-ignore: [main]", on);
            assert_eq!(!read(&text).jobs.is_empty(), starts, "{on}");
        }
    }
}
