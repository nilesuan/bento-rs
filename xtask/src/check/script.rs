//! The commands of a workflow's script: enough of the shell to tell what may
//! be a check from what the script does around it.

use std::{collections::BTreeSet, iter::Peekable, mem, str::Chars};

use super::ci::{BASE, PACKAGES};

/// What checks nothing, by the words that it starts with: the shell's own, and
/// what brings a job what it needs, or reads the history for it.
const PLUMBING: &[&str] = &[
    "[",
    "[[",
    "cargo install",
    "case",
    "cat",
    "cd",
    "continue",
    "curl",
    "docker compose",
    "done",
    "echo",
    "esac",
    "exit",
    "export",
    "fi",
    "for",
    "git cat-file",
    "git describe",
    "git fetch",
    "git ls-files",
    "git merge-base",
    "git rev-parse",
    "git show",
    "git tag",
    "mapfile",
    "mkdir",
    "printf",
    "read",
    "sed",
    "set",
    "sha256sum",
    "sleep",
    "tar",
    "test -n",
    "test -z",
    "trap",
    "true",
    "unzip",
    "}",
];

/// What makes another text of what it is given through a `|`. Elsewhere, as in
/// `if grep FIXME src/main.rs`, one of these may be a check.
const FILTERS: &[&str] = &[
    "awk", "cut", "grep", "head", "jq", "sort", "tail", "tr", "uniq", "wc",
];

/// What stands for a blank between quotes, which parts no two words.
const BLANK: char = '\u{1f}';

/// Words that the shell takes before a command.
const BEFORE: &[&str] = &[
    "!", "do", "elif", "else", "if", "then", "time", "until", "while", "{",
];

/// The commands of `script` that may be checks, each once: without what the
/// shell makes of its result, and with [`PACKAGES`] and [`BASE`] in place of
/// the packages that it is about and of what it compares them with.
///
/// A check that is written in [`PLUMBING`] alone, such as `[ -s report ]`, is
/// not among them.
pub(super) fn checks(script: &str) -> Vec<String> {
    let mut reader = Reader {
        rest: script.chars().peekable(),
        found: Vec::new(),
        functions: BTreeSet::new(),
        documents: Vec::new(),
    };
    reader.read(false);
    let Reader {
        found, functions, ..
    } = reader;
    let starts = |words: &str, with: &[&str]| {
        with.iter().any(|with| {
            let rest = words.strip_prefix(with);
            rest.is_some_and(|rest| rest.is_empty() || rest.starts_with(' '))
        })
    };
    let found: BTreeSet<String> = found
        .into_iter()
        .filter(|it| {
            let called = it.words.split(' ').next().unwrap_or_default();
            !(starts(&it.words, PLUMBING)
                || asks_what_changed(&it.words)
                || it.piped && starts(&it.words, FILTERS)
                || functions.contains(called))
        })
        .map(|it| {
            let words = it
                .words
                .replace("\"${packages[@]}\"", PACKAGES)
                .replace("--workspace", PACKAGES)
                .replace("cargo --locked xtask", "cargo xtask");
            since_any_base(words)
        })
        .collect();
    found.into_iter().collect()
}

/// Whether `words` ask if the change touches some files, as a job does to know
/// whether it has anything to do. Without a range of commits, they check that
/// what ran before them left the files as they were.
fn asks_what_changed(words: &str) -> bool {
    words.starts_with("git diff --quiet ") && words.contains("...")
}

/// `words`, with [`BASE`] in place of what a command of `xtask` compares the
/// change with: a job says that in words of its own.
fn since_any_base(words: String) -> String {
    let ours = words.starts_with("cargo xtask ");
    match words.split_once(" --base ").filter(|_| ours) {
        Some((command, rest)) => {
            let after = rest.find(' ').map_or("", |end| rest.split_at(end).1);
            format!("{command} --base {BASE}{after}")
        }
        None => words,
    }
}

/// A command of a script.
struct Command {
    words: String,
    /// Whether a `|` gives it what another writes.
    piped: bool,
}

struct Reader<'a> {
    rest: Peekable<Chars<'a>>,
    found: Vec<Command>,
    /// The functions that the script defines: what each does is read there.
    functions: BTreeSet<String>,
    /// The words that end the documents which start after this line, as
    /// `cat << END` has one.
    documents: Vec<String>,
}

impl Reader<'_> {
    /// Reads commands to the end of the script, or, of `$(…)` and `(…)`, to
    /// where that `closes`.
    fn read(&mut self, closes: bool) {
        let mut command = String::new();
        let mut piped = false;
        // How many commands came before this line.
        let mut before = self.found.len();
        while let Some(c) = self.rest.next() {
            match c {
                // A line that goes on, or a character that is only itself.
                '\\' => match self.rest.next() {
                    Some('\n') => command.push(' '),
                    Some(next) => command.extend([c, next]),
                    None => {}
                },
                '\'' | '"' => self.quoted(c, &mut command),
                '$' if self.rest.next_if_eq(&'(').is_some() => self.replaced(&mut command),
                _ if is_a_test(&command) && c != '\n' => command.push(c),
                '#' if command.is_empty() || command.ends_with(char::is_whitespace) => {
                    while self.rest.next_if(|next| *next != '\n').is_some() {}
                }
                // A list, `name=(…)`.
                '(' if command.ends_with('=') => self.list(&mut command),
                '(' if self.rest.next_if_eq(&')').is_some() => {
                    let name = mem::take(&mut command);
                    let name = name.split_whitespace().next_back();
                    self.functions.extend(name.map(str::to_owned));
                }
                '(' if self.rest.next_if_eq(&'(').is_some() => self.sum(),
                '(' => self.read(true),
                ')' if closes => break,
                // What a `case` compares with.
                ')' => {
                    self.found.truncate(before);
                    command.clear();
                }
                '<' if command.ends_with('<') && self.rest.peek() != Some(&'<') => {
                    command.pop();
                    if command.ends_with('<') {
                        // `<<<` gives a word, and not a document.
                        command.push_str("<<");
                    } else {
                        self.document();
                    }
                }
                '&' if command.ends_with('>') || self.rest.peek() == Some(&'>') => command.push(c),
                ';' | '|' | '&' | '\n' => {
                    self.add(&mut command, piped);
                    let twice = c != '\n' && self.rest.next_if_eq(&c).is_some();
                    piped = c == '|' && !twice;
                    if c == '\n' {
                        self.skip_documents();
                        before = self.found.len();
                    }
                }
                _ => command.push(c),
            }
        }
        self.add(&mut command, piped);
    }

    /// Reads to the `quote` that ends what one started.
    fn quoted(&mut self, quote: char, command: &mut String) {
        command.push(quote);
        while let Some(c) = self.rest.next() {
            match c {
                '\\' if quote == '"' => {
                    command.push(c);
                    command.extend(self.rest.next());
                }
                _ if c.is_whitespace() => command.push(BLANK),
                '$' if quote == '"' && self.rest.next_if_eq(&'(').is_some() => {
                    self.replaced(command);
                }
                _ => command.push(c),
            }
            if c == quote {
                break;
            }
        }
    }

    /// Reads what is in the place of its output, `$(…)`, and leaves that much
    /// in `command`. Of a sum, `$((…))`, it reads no command.
    fn replaced(&mut self, command: &mut String) {
        if self.rest.next_if_eq(&'(').is_some() {
            self.sum();
        } else {
            self.read(true);
        }
        command.push_str("$(…)");
    }

    /// Skips a sum, to the end of its `))`.
    fn sum(&mut self) {
        while self.rest.next_if(|c| *c != ')').is_some() {}
        self.rest.nth(1);
    }

    /// Skips what a list holds, to its end, but for what is in the place of
    /// its output.
    fn list(&mut self, command: &mut String) {
        while let Some(c) = self.rest.next() {
            match c {
                ')' => break,
                '\'' | '"' => self.quoted(c, command),
                '$' if self.rest.next_if_eq(&'(').is_some() => self.replaced(command),
                _ => {}
            }
        }
    }

    /// Reads the word that ends a document, after its `<<`.
    fn document(&mut self) {
        self.rest.next_if_eq(&'-');
        while self.rest.next_if(|c| *c == ' ').is_some() {}
        let mut ends = String::new();
        while let Some(c) = self
            .rest
            .next_if(|c| !c.is_whitespace() && !")|;&".contains(*c))
        {
            if !matches!(c, '\'' | '"') {
                ends.push(c);
            }
        }
        self.documents.push(ends);
    }

    /// Skips the documents that start on the line which has just ended.
    fn skip_documents(&mut self) {
        for ends in mem::take(&mut self.documents) {
            while self.rest.peek().is_some() {
                let line: String = self.rest.by_ref().take_while(|c| *c != '\n').collect();
                if line.trim() == ends {
                    break;
                }
            }
        }
    }

    /// Adds `command`, if there is one once its words are parted, without the
    /// shell's own before it and what it sets for it.
    fn add(&mut self, command: &mut String, piped: bool) {
        let command = mem::take(command);
        let words = command.split_whitespace();
        let words: Vec<&str> = words
            .skip_while(|word| BEFORE.contains(word) || sets(word))
            .collect();
        if !words.is_empty() {
            self.found.push(Command {
                words: words.join(" ").replace(BLANK, " "),
                piped,
            });
        }
    }
}

/// Whether `command` goes on with what `[[ … ]]` compares, where a `|` or a
/// `(` is part of a pattern.
fn is_a_test(command: &str) -> bool {
    command
        .rsplit_once("[[ ")
        .is_some_and(|(_, compared)| !compared.contains(" ]]"))
}

/// Whether `word` of a script sets a variable, as `failed=0` and `all+=(…)`.
fn sets(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        let name = name.strip_suffix('+').unwrap_or(name);
        let names = |c: char| c.is_ascii_alphanumeric() || c == '_';
        !name.is_empty() && name.chars().all(names)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The checks of `script`, which are `expected`, in any order.
    #[track_caller]
    fn holds(script: &str, expected: &[&str]) {
        let mut expected = expected.to_vec();
        expected.sort_unstable();
        assert_eq!(checks(script), expected, "{script}");
    }

    #[test]
    fn a_command_is_read_without_what_the_shell_makes_of_its_result() {
        let clippy = "cargo clippy <packages> --all-targets -- -D warnings";
        holds(
            "read -ra packages <<< \"$PACKAGES\"\n\
             if ! cargo clippy \"${packages[@]}\" --all-targets \\\n  -- -D warnings; then\n\
             \x20 echo \"::error::fix it, or say why\"\n  exit 1\nfi",
            &[clippy],
        );
        holds(
            "cargo clippy --workspace --all-targets -- -D warnings",
            &[clippy],
        );
        holds(
            "failed=0\nfor run in one two; do\n  CI=true cargo test -- \"$run\" || failed=1\n\
             done\nexit \"$failed\"",
            &["cargo test -- \"$run\""],
        );
        holds("cargo --locked xtask prove", &["cargo xtask prove"]);
        holds(
            "cargo --locked xtask migrations --base \"$BEFORE\"\n\
             cargo xtask migrations --base refs/remotes/origin/main\n\
             cargo xtask affected --base \"$BASE\" --github\n\
             other --base main",
            &[
                "cargo xtask migrations --base <base>",
                "cargo xtask affected --base <base> --github",
                "other --base main",
            ],
        );
        holds("RUSTDOCFLAGS='-D warnings' cargo doc", &["cargo doc"]);
    }

    /// Each of these stood unseen once, since its line starts with what checks
    /// nothing.
    #[test]
    fn a_check_is_found_wherever_it_stands_in_a_line() {
        holds("cd web && npm ci && npm test", &["npm ci", "npm test"]);
        holds(
            "for f in scripts/*.sh; do shellcheck \"$f\"; done",
            &["shellcheck \"$f\""],
        );
        holds("out=$(npm audit)", &["npm audit"]);
        holds("echo \"$(npm audit)\"", &["npm audit"]);
        holds("files=($(typos --files))", &["typos --files"]);
        holds("git ls-files | xargs typos", &["xargs typos"]);
        holds("! grep -rn FIXME modules", &["grep -rn FIXME modules"]);
        holds("git diff --check HEAD^", &["git diff --check HEAD^"]);
        holds("make && git diff --quiet", &["make", "git diff --quiet"]);
        holds("(cd web; npm test) &", &["npm test"]);
        holds(
            "while read -r f; do lint \"$f\"; done < <(list)",
            &["lint \"$f\"", "list"],
        );
        holds(
            "check() {\n  shellcheck \"$1\"\n}\ncheck one.sh",
            &["shellcheck \"$1\""],
        );
    }

    #[test]
    fn what_only_gets_a_job_ready_is_no_check() {
        holds(
            "version=$(sed -n 's/^rust-version = \"\\(.*\\)\"$/\\1/p' Cargo.toml)\n\
             test -n \"$version\"\n\
             tag=$(git tag --list 'v*' | { grep -E '^v[0-9]+$' || true; } | tail -n 1)\n\
             if [[ \"$tag\" =~ ^v(0|1)$ && -n \"$version\" ]]; then echo \"$tag\"; fi\n\
             docker compose up --detach --wait postgres 2>&1 # a comment; npm test\n\
             i=$((i + 1))\n((i > 2)) && xtask=(Cargo.lock xtask)",
            &[],
        );
        holds(
            "if git diff --quiet \"$base...HEAD\" -- server; then echo same; fi",
            &[],
        );
        holds(
            "case \"$EVENT\" in\n  pull_request | merge_group) base=HEAD^1 ;;\n  \
             push)\n    base=$BEFORE\n    ;;\nesac",
            &[],
        );
    }

    #[test]
    fn a_document_in_a_script_holds_no_command() {
        holds(
            "cat >> \"$GITHUB_OUTPUT\" << 'END'\npackages=--workspace\nruns<<END_OF_RUNS\n\
             npm test\nEND\nnpm run lint",
            &["npm run lint"],
        );
    }
}
