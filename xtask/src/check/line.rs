//! A command that a check runs: how it is started, how it is shown, and what
//! of its output a person needs.

use std::{
    io::{self, IsTerminal, Read},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use super::ci::PACKAGES;

/// A command, as a check runs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Line {
    pub env: Vec<(&'static str, &'static str)>,
    /// The program and its arguments, with [`PACKAGES`] for the packages that
    /// the change affects.
    pub words: Vec<String>,
    /// The folder that it runs in, if that is not the workspace's.
    pub folder: Option<PathBuf>,
    /// What to say of it beside the command, such as the services that it
    /// finds.
    pub about: Option<String>,
}

impl Line {
    pub fn new<'a>(words: impl IntoIterator<Item = &'a str>) -> Self {
        Self {
            env: Vec::new(),
            words: words.into_iter().map(str::to_owned).collect(),
            folder: None,
            about: None,
        }
    }

    /// The command, for the workspace at `root`, where `packages` select
    /// those that the change affects.
    pub fn command(&self, root: &Path, packages: &[String]) -> Command {
        let mut words = self.words.iter().flat_map(|word| match word.as_str() {
            PACKAGES => packages,
            _ => std::slice::from_ref(word),
        });
        let mut command = match words.next().map_or("", String::as_str) {
            "cargo" => crate::cargo(root),
            program => Command::new(program),
        };
        command
            .args(words)
            .envs(self.env.iter().copied())
            .current_dir(self.folder.as_deref().unwrap_or(root));
        command
    }

    /// The command as a shell takes it, with `packages` for those that the
    /// change affects.
    pub fn shown(&self, packages: &str) -> String {
        let env = self
            .env
            .iter()
            .map(|(name, value)| format!("{name}={}", quoted(value)));
        let words = self.words.iter().map(|word| match word.as_str() {
            PACKAGES => packages.to_owned(),
            word => quoted(word),
        });
        let mut line = env.chain(words).collect::<Vec<_>>().join(" ");
        if let Some(folder) = &self.folder {
            line = format!("(cd {} && {line})", quoted(&folder.display().to_string()));
        }
        if let Some(about) = &self.about {
            line.push_str(&format!("  # {about}"));
        }
        line
    }
}

/// `word` as a shell takes it for one.
pub(super) fn quoted(word: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "-_./:=@%+,".contains(c);
    if !word.is_empty() && word.chars().all(plain) {
        word.to_owned()
    } else {
        format!("'{}'", word.replace('\'', r"'\''"))
    }
}

/// What the program that `words` start writes, if it is there and succeeds.
pub(super) fn said(root: &Path, words: &[&str]) -> Option<String> {
    let line = Line::new(words.iter().copied());
    let output = line.command(root, &[]).output().ok()?;
    let said = String::from_utf8_lossy(&output.stdout).into_owned();
    output.status.success().then_some(said)
}

/// Runs `command`, and returns whether it succeeded and what it wrote, to
/// both of its outputs, in the order that it did.
///
/// To someone at a terminal, what goes to its standard error shows as it
/// runs, and is not returned: there Cargo says what it compiles.
pub(super) fn run(mut command: Command) -> io::Result<(bool, String)> {
    let (mut reader, writer) = io::pipe()?;
    if !io::stderr().is_terminal() {
        command.stderr(writer.try_clone()?);
    }
    command.stdout(writer).stdin(Stdio::null());
    let mut child = command.spawn()?;
    // It has the ends that are written to, and the reader waits for the last
    // of them to close.
    drop(command);
    let mut wrote = Vec::new();
    reader.read_to_end(&mut wrote)?;
    let succeeded = child.wait()?.success();
    Ok((succeeded, String::from_utf8_lossy(&wrote).into_owned()))
}

/// What a check wrote, without the tests that passed or did not run, among
/// which the one that failed is hard to find.
pub(super) fn without_what_passed(wrote: &str) -> String {
    let mut kept = String::new();
    // What one program of tests wrote, until it says how they went.
    let mut program = String::new();
    for line in wrote.lines() {
        let start = line.trim_start();
        if start.starts_with("Running ") || start.starts_with("Doc-tests ") {
            keep(&mut kept, &mut program);
        }
        let test = line.starts_with("test ");
        if test && (line.ends_with(" ... ok") || line.contains(" ... ignored")) {
            continue;
        }
        program.push_str(line);
        program.push('\n');
        if line.starts_with("test result: ok.") {
            program.clear();
        } else if line.starts_with("test result: ") {
            keep(&mut kept, &mut program);
        }
    }
    keep(&mut kept, &mut program);
    kept
}

/// Moves `program` to the end of `kept`, unless it has nothing but space.
fn keep(kept: &mut String, program: &mut String) {
    if !program.trim().is_empty() {
        kept.push_str(program);
    }
    program.clear();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_is_shown_as_a_shell_takes_it() {
        let mut line = Line::new(["cargo", "doc", PACKAGES, "--no-deps", "it's $HERE", ""]);
        line.env.push(("RUSTDOCFLAGS", "-D warnings"));
        assert_eq!(
            line.shown("-p kernel"),
            r"RUSTDOCFLAGS='-D warnings' cargo doc -p kernel --no-deps 'it'\''s $HERE' ''"
        );
        line.folder = Some("/tmp/a b".into());
        line.env.clear();
        line.words.truncate(2);
        assert_eq!(line.shown(""), "(cd '/tmp/a b' && cargo doc)");
    }

    #[test]
    fn a_command_is_started_with_the_packages_as_words_of_their_own() {
        let line = Line::new(["tool", "test", PACKAGES, "--locked"]);
        let packages = ["-p", "kernel", "-p", "web"].map(str::to_owned);
        let command = line.command(Path::new("/work"), &packages);
        assert_eq!(command.get_program(), "tool");
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            ["test", "-p", "kernel", "-p", "web", "--locked"]
        );
        assert_eq!(command.get_current_dir(), Some(Path::new("/work")));
    }

    #[test]
    fn only_what_failed_is_kept_of_the_tests() {
        let wrote = "   Compiling orders v0.1.0
     Running unittests src/lib.rs (target/debug/deps/orders-1)

running 2 tests
test one ... ok
test two ... ignored, needs Postgres

test result: ok. 1 passed; 0 failed; 1 ignored

     Running tests/api.rs (target/debug/deps/api-2)

running 2 tests
test three ... ok
test four ... FAILED

failures:

---- four stdout ----
left: 1

test result: FAILED. 1 passed; 1 failed

   Doc-tests orders

running 0 tests

test result: ok. 0 passed; 0 failed

error: 1 target failed:
";
        assert_eq!(
            without_what_passed(wrote),
            "   Compiling orders v0.1.0
     Running tests/api.rs (target/debug/deps/api-2)

running 2 tests
test four ... FAILED

failures:

---- four stdout ----
left: 1

test result: FAILED. 1 passed; 1 failed

error: 1 target failed:
"
        );
        // To a terminal, Cargo's own lines go elsewhere, and a program that
        // stopped says nothing of how its tests went.
        assert_eq!(
            without_what_passed(
                "running 1 test\ntest a ... FAILED\ntest result: FAILED. 0 passed\n\
                 running 1 test\ntest b ... ok\ntest result: ok. 1 passed\n\
                 running 1 test\n"
            ),
            "running 1 test\ntest a ... FAILED\ntest result: FAILED. 0 passed\nrunning 1 test\n"
        );
    }
}
