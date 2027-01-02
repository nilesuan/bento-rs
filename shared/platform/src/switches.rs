//! The switches: which of a program's APIs, and which of its modules, run
//! (ADR 0170).
//!
//! What not every project uses has one. A file says what a project uses
//! everywhere, [`SWITCHES_FILE`] in the directory that the process starts
//! in, or the one that `APP_CONFIG_FILE` names:
//!
//! ```toml
//! [apis]
//! graphql = true
//!
//! [modules]
//! files = true
//! ```
//!
//! A variable makes an exception for one environment: `APP_GRAPHQL`, or
//! `FILES_ENABLED`, which is the module's name in capitals and `_ENABLED`.
//! The variable wins over the file, and the file over the default. All are
//! read once, as the process starts.
//!
//! The file holds switches and nothing else. It is committed, so it is no
//! place for a secret, and a feature flag, which an admin turns on while the
//! server runs, is in neither (ADR 0128).

use std::{
    collections::BTreeMap,
    fmt, fs, io,
    path::{Path, PathBuf},
};

/// The file of switches, unless `APP_CONFIG_FILE` names another. A program
/// without one goes by the variables and the defaults.
pub const SWITCHES_FILE: &str = "app.toml";

/// When a part of the program runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Runs {
    /// Whatever the settings say: it has no switch.
    Always,
    /// Unless it is turned off.
    UnlessTurnedOff,
    /// Once it is turned on.
    OnceTurnedOn,
}

/// Each API that a program can serve: its name in the file, its variable,
/// and when it is served.
const APIS: [(&str, &str, Runs); 2] = [
    ("rest", "APP_REST", Runs::Always),
    (GRAPHQL, "APP_GRAPHQL", Runs::OnceTurnedOn),
];

const GRAPHQL: &str = "graphql";

/// What a switch turns on, by the table of the file that holds it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Table {
    Apis,
    Modules,
}

impl Table {
    fn named(name: &str) -> Option<Self> {
        match name {
            "apis" => Some(Self::Apis),
            "modules" => Some(Self::Modules),
            _ => None,
        }
    }

    /// What it holds one of, for errors.
    fn part(self, name: &str) -> String {
        match self {
            Self::Apis => format!("the {name} API"),
            Self::Modules => format!("the {name} module"),
        }
    }
}

impl fmt::Display for Table {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Apis => "[apis]",
            Self::Modules => "[modules]",
        })
    }
}

/// What said whether a part is on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaidBy {
    /// Nothing did, so it is as it is without a word.
    Default,
    /// The file of switches, by the path that it was read from.
    File(PathBuf),
    /// The variable of this name.
    Variable(String),
}

impl fmt::Display for SaidBy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Default => f.write_str("by default"),
            Self::File(path) => path.display().fmt(f),
            Self::Variable(name) => f.write_str(name),
        }
    }
}

/// A part of the program that may be on or off.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Part {
    table: Table,
    name: &'static str,
    variable: String,
    runs: Runs,
}

/// Which of a program's APIs and modules are on, and what said so.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Switches {
    /// The APIs first, then the modules, in the program's order.
    switches: Vec<Switch>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Switch {
    part: Part,
    on: bool,
    said_by: SaidBy,
}

/// A switch that cannot be read, or that turns on or off what has none. It
/// names the variable, or the file and what is wrong in it.
#[derive(Debug, thiserror::Error)]
pub enum SwitchError {
    #[error("{} cannot be read: {cause}", file.display())]
    Unreadable { file: PathBuf, cause: io::Error },
    /// A file that is named has to be there.
    #[error("APP_CONFIG_FILE names {}, which cannot be read: {cause}", file.display())]
    NamedUnreadable { file: PathBuf, cause: io::Error },
    #[error("{}: {reason}", file.display())]
    File { file: PathBuf, reason: String },
    /// The value is left out: whatever was set there by mistake, no log
    /// keeps it.
    #[error("invalid value for {variable}: a switch is `true` or `false`")]
    Value { variable: String },
    #[error("{variable} is set, but {part} always runs, and has no switch: unset {variable}")]
    AlwaysOn { variable: String, part: String },
}

/// The variable of the switch of `module`: `FILES_ENABLED`.
pub fn module_variable(module: &str) -> String {
    format!("{}_ENABLED", module.to_ascii_uppercase())
}

impl Switches {
    /// Reads them from the process's environment, and from the file, for a
    /// program with `modules`, each with when it runs.
    pub fn from_env(
        modules: impl IntoIterator<Item = (&'static str, Runs)>,
    ) -> Result<Self, SwitchError> {
        // What is not UTF-8 is set, and is no switch's `true` or `false`.
        let lookup = |name: &str| {
            let value = std::env::var_os(name)?;
            Some(value.to_string_lossy().into_owned())
        };
        Self::from_lookup(modules, lookup, Path::new(""))
    }

    /// Reads them through `lookup`, which returns the value of a variable if
    /// it is set, and from the file in `dir`, which `APP_CONFIG_FILE` is
    /// relative to. Lets tests avoid touching the real environment.
    pub fn from_lookup(
        modules: impl IntoIterator<Item = (&'static str, Runs)>,
        lookup: impl Fn(&str) -> Option<String>,
        dir: &Path,
    ) -> Result<Self, SwitchError> {
        let apis = APIS.map(|(name, variable, runs)| Part {
            table: Table::Apis,
            name,
            variable: variable.to_owned(),
            runs,
        });
        let modules = modules.into_iter().map(|(name, runs)| Part {
            table: Table::Modules,
            name,
            variable: module_variable(name),
            runs,
        });
        let parts: Vec<Part> = apis.into_iter().chain(modules).collect();

        // Blank counts as unset, as a line of `.env` left empty.
        let named = lookup("APP_CONFIG_FILE").filter(|name| !name.trim().is_empty());
        let file = SwitchesFile::read(dir, named.as_deref(), &parts)?;
        let switches = parts
            .into_iter()
            .map(|part| {
                let (on, said_by) = match lookup(&part.variable) {
                    Some(value) => {
                        let on = of_variable(&part, &value)?;
                        (on, SaidBy::Variable(part.variable.clone()))
                    }
                    None => match file.says(&part) {
                        Some(on) => (on, SaidBy::File(file.path.clone())),
                        None => (part.runs != Runs::OnceTurnedOn, SaidBy::Default),
                    },
                };
                Ok(Switch { part, on, said_by })
            })
            .collect::<Result<_, SwitchError>>()?;
        Ok(Self { switches })
    }

    /// Whether the program serves GraphQL.
    pub fn graphql(&self) -> bool {
        self.is_on(Table::Apis, GRAPHQL)
    }

    /// Whether `module` is on. One that always runs is, and so is one that
    /// these switches know nothing of.
    pub fn module(&self, module: &str) -> bool {
        self.is_on(Table::Modules, module)
    }

    fn is_on(&self, table: Table, name: &str) -> bool {
        self.switches
            .iter()
            .find(|switch| switch.part.table == table && switch.part.name == name)
            .is_none_or(|switch| switch.on)
    }

    /// Each part that has a switch and is on, with what said so: the APIs,
    /// then the modules, in the program's order.
    pub fn on(&self) -> impl Iterator<Item = (&'static str, &SaidBy)> {
        self.switches
            .iter()
            .filter(|switch| switch.on && switch.part.runs != Runs::Always)
            .map(|switch| (switch.part.name, &switch.said_by))
    }
}

/// What the variable of `part` says.
fn of_variable(part: &Part, value: &str) -> Result<bool, SwitchError> {
    if part.runs == Runs::Always {
        return Err(SwitchError::AlwaysOn {
            variable: part.variable.clone(),
            part: part.table.part(part.name),
        });
    }
    value.parse().map_err(|_| SwitchError::Value {
        variable: part.variable.clone(),
    })
}

/// The file of switches, checked.
#[derive(Debug, Default)]
struct SwitchesFile {
    path: PathBuf,
    switches: BTreeMap<(Table, String), bool>,
}

impl SwitchesFile {
    /// Reads the file in `dir` that `named` names, or else
    /// [`SWITCHES_FILE`], which need not be there. Fails unless each name in
    /// it is that of one of `parts` with a switch.
    fn read(dir: &Path, named: Option<&str>, parts: &[Part]) -> Result<Self, SwitchError> {
        let path = PathBuf::from(named.unwrap_or(SWITCHES_FILE));
        let text = match (fs::read_to_string(dir.join(&path)), named) {
            (Ok(text), _) => text,
            (Err(cause), None) if cause.kind() == io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            (Err(cause), None) => return Err(SwitchError::Unreadable { file: path, cause }),
            (Err(cause), Some(_)) => {
                return Err(SwitchError::NamedUnreadable { file: path, cause });
            }
        };
        match switches_in(&text, parts) {
            Ok(switches) => Ok(Self { path, switches }),
            Err(reason) => Err(SwitchError::File { file: path, reason }),
        }
    }

    /// Whether it turns `part` on, or off, if it names it.
    fn says(&self, part: &Part) -> Option<bool> {
        self.switches
            .get(&(part.table, part.name.to_owned()))
            .copied()
    }
}

/// Each switch that `text`, a file of switches, sets. The error says what is
/// wrong, and where.
fn switches_in(text: &str, parts: &[Part]) -> Result<BTreeMap<(Table, String), bool>, String> {
    let file: toml::Table = toml::from_str(text).map_err(|err| {
        // The message alone: the whole error quotes the line, which a log
        // would then keep, whatever it holds.
        let before = err.span().and_then(|span| text.get(..span.start));
        let line = before.map_or(0, |before| before.matches('\n').count()) + 1;
        let what = err.message().replace('\n', ", ");
        format!("line {line} is not TOML: {what}")
    })?;
    let mut switches = BTreeMap::new();
    for (name, value) in file {
        let (Some(table), toml::Value::Table(set)) = (Table::named(&name), value) else {
            return Err(format!(
                "`{name}` does not belong here. The file has two tables of switches, [apis] and \
                 [modules], and nothing else: every other setting is a variable, and a feature \
                 is turned on while the server runs, by an admin or with `set-rollout`"
            ));
        };
        for (name, value) in set {
            let on = switch(table, &name, &value, parts)?;
            switches.insert((table, name), on);
        }
    }
    Ok(switches)
}

/// What `value` says of the part called `name`, in `table`.
fn switch(table: Table, name: &str, value: &toml::Value, parts: &[Part]) -> Result<bool, String> {
    let parts = || parts.iter().filter(|part| part.table == table);
    let switched = || {
        let with_one = parts().filter(|part| part.runs != Runs::Always);
        let names: Vec<&str> = with_one.map(|part| part.name).collect();
        match names.as_slice() {
            [] => format!("{table} takes nothing in this program"),
            names => format!("{table} takes {}", names.join(", ")),
        }
    };
    match parts().find(|part| part.name == name) {
        None => Err(format!(
            "{table} names `{name}`, which this program does not have. {}",
            switched()
        )),
        Some(part) if part.runs == Runs::Always => Err(format!(
            "{} always runs, and has no switch. {}",
            table.part(name),
            switched()
        )),
        Some(_) => value.as_bool().ok_or_else(|| {
            format!("{table} gives `{name}` another value than true or false, which a switch is")
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A program with one module of each kind.
    const MODULES: [(&str, Runs); 3] = [
        ("identity", Runs::Always),
        ("files", Runs::OnceTurnedOn),
        ("orders", Runs::UnlessTurnedOff),
    ];

    /// The switches, with `variables` set, and a file of each name in
    /// `files` that holds its text.
    fn read(variables: &[(&str, &str)], files: &[(&str, &str)]) -> Result<Switches, SwitchError> {
        let dir = tempfile::tempdir().expect("a new directory");
        for (name, text) in files {
            fs::write(dir.path().join(name), text).expect("the file is written");
        }
        let lookup = |name: &str| {
            let set = variables.iter().find(|(variable, _)| *variable == name);
            set.map(|(_, value)| (*value).to_owned())
        };
        Switches::from_lookup(MODULES, lookup, dir.path())
    }

    /// What is on, and what said so.
    fn on(variables: &[(&str, &str)], files: &[(&str, &str)]) -> Vec<String> {
        let switches = read(variables, files).expect("they are switches");
        let on = switches.on();
        on.map(|(name, said_by)| format!("{name} ({said_by})"))
            .collect()
    }

    /// What is wrong with them.
    fn refusal(variables: &[(&str, &str)], files: &[(&str, &str)]) -> String {
        let refused = read(variables, files).expect_err("something is wrong");
        refused.to_string()
    }

    #[test]
    fn what_a_project_did_not_add_itself_is_off_until_it_is_turned_on() {
        let switches = read(&[], &[]).unwrap();

        assert!(!switches.graphql());
        assert!(!switches.module("files"));
        assert!(switches.module("orders"), "the project's own");
        assert!(switches.module("identity"), "it always runs");
        assert_eq!(on(&[], &[]), ["orders (by default)"]);
    }

    #[test]
    fn a_variable_wins_over_the_file_and_the_file_over_the_default_both_ways() {
        let file = |on: bool| {
            format!("[apis]\ngraphql = {on}\n\n[modules]\nfiles = {on}\norders = {on}\n")
        };
        let (all_on, all_off) = (file(true), file(false));

        let by_file = on(&[], &[("app.toml", &all_on)]);
        let by_variable = on(
            &[("APP_GRAPHQL", "true"), ("FILES_ENABLED", "true")],
            &[("app.toml", &all_off)],
        );
        let back_off = on(
            &[("APP_GRAPHQL", "false"), ("ORDERS_ENABLED", "false")],
            &[("app.toml", &all_on)],
        );
        let without_a_file = on(&[("APP_GRAPHQL", "true")], &[]);

        assert_eq!(
            by_file,
            [
                "graphql (app.toml)",
                "files (app.toml)",
                "orders (app.toml)"
            ]
        );
        assert_eq!(
            by_variable,
            ["graphql (APP_GRAPHQL)", "files (FILES_ENABLED)"]
        );
        assert_eq!(back_off, ["files (app.toml)"]);
        assert_eq!(
            without_a_file,
            ["graphql (APP_GRAPHQL)", "orders (by default)"]
        );
    }

    #[test]
    fn a_file_may_say_nothing() {
        for text in ["", "# nothing yet\n", "[apis]\n[modules]\n"] {
            let on = on(&[], &[("app.toml", text)]);
            assert_eq!(on, ["orders (by default)"], "{text:?}");
        }
    }

    #[test]
    fn the_file_that_a_variable_names_is_read_instead_and_has_to_be_there() {
        let files = [
            ("app.toml", "[apis]\ngraphql = true\n"),
            ("staging.toml", "[modules]\nfiles = true\n"),
        ];

        let staging = on(&[("APP_CONFIG_FILE", "staging.toml")], &files);
        let blank = on(&[("APP_CONFIG_FILE", "")], &files);
        let missing = refusal(&[("APP_CONFIG_FILE", "stagin.toml")], &files);

        assert_eq!(staging, ["files (staging.toml)", "orders (by default)"]);
        assert_eq!(blank, ["graphql (app.toml)", "orders (by default)"]);
        assert!(
            missing.starts_with("APP_CONFIG_FILE names stagin.toml, which cannot be read: "),
            "{missing}"
        );
    }

    /// As a directory by its name, or a file that this user may not read.
    #[test]
    fn a_file_that_is_there_and_cannot_be_read_is_refused() {
        let dir = tempfile::tempdir().expect("a new directory");
        fs::create_dir(dir.path().join("app.toml")).expect("a directory of that name");

        let refused = Switches::from_lookup(MODULES, |_| None, dir.path());

        let said = refused.expect_err("it is a directory").to_string();
        assert!(said.starts_with("app.toml cannot be read: "), "{said}");
    }

    #[test]
    fn a_name_that_has_no_switch_is_refused_and_named() {
        for (text, says) in [
            (
                "[apis]\ngraphq = true\n",
                "app.toml: [apis] names `graphq`, which this program does not have. [apis] takes \
                 graphql",
            ),
            (
                "[modules]\nfile = true\n",
                "app.toml: [modules] names `file`, which this program does not have. [modules] \
                 takes files, orders",
            ),
            (
                // A feature: an admin turns it on.
                "[modules]\n\"orders:Reorder\" = true\n",
                "app.toml: [modules] names `orders:Reorder`, which this program does not have. \
                 [modules] takes files, orders",
            ),
            (
                "[modules]\nidentity = false\n",
                "app.toml: the identity module always runs, and has no switch. [modules] takes \
                 files, orders",
            ),
            (
                "[apis]\nrest = true\n",
                "app.toml: the rest API always runs, and has no switch. [apis] takes graphql",
            ),
        ] {
            assert_eq!(refusal(&[], &[("app.toml", text)]), says);
        }
    }

    #[test]
    fn what_is_no_switch_is_refused_and_named() {
        for (text, name) in [
            ("[features]\n\"orders:Reorder\" = true\n", "features"),
            ("[database]\nurl = \"postgres://db\"\n", "database"),
            ("graphql = true\n", "graphql"),
            ("apis = true\n", "apis"),
        ] {
            let refused = refusal(&[], &[("app.toml", text)]);
            let starts = format!("app.toml: `{name}` does not belong here. ");
            assert!(refused.starts_with(&starts), "{refused}");
        }
    }

    #[test]
    fn a_value_other_than_true_or_false_is_refused_by_the_name_of_its_switch_alone() {
        for value in ["\"true\"", "1", "[true]", "\"hunter2\""] {
            let text = format!("[modules]\nfiles = {value}\n");
            assert_eq!(
                refusal(&[], &[("app.toml", &text)]),
                "app.toml: [modules] gives `files` another value than true or false, which a \
                 switch is",
                "{value}"
            );
        }
        for value in ["yes", "1", "TRUE", " true", "", "hunter2"] {
            assert_eq!(
                refusal(&[("FILES_ENABLED", value)], &[]),
                "invalid value for FILES_ENABLED: a switch is `true` or `false`",
                "{value:?}"
            );
        }
    }

    #[test]
    fn a_variable_for_what_always_runs_is_refused_whatever_it_says() {
        for value in ["true", "false", "yes"] {
            assert_eq!(
                refusal(&[("IDENTITY_ENABLED", value)], &[]),
                "IDENTITY_ENABLED is set, but the identity module always runs, and has no \
                 switch: unset IDENTITY_ENABLED"
            );
            assert_eq!(
                refusal(&[("APP_REST", value)], &[]),
                "APP_REST is set, but the rest API always runs, and has no switch: unset APP_REST"
            );
        }
    }

    /// Whatever it holds, the log does not keep it.
    #[test]
    fn a_file_that_is_not_toml_is_refused_by_its_line_without_quoting_it() {
        let refused = refusal(
            &[],
            &[("app.toml", "[apis]\ngraphql = true\nsecret = hunter2\n")],
        );

        assert_eq!(
            refused,
            "app.toml: line 3 is not TOML: invalid string, expected `\"`, `'`"
        );
    }

    #[test]
    fn a_program_without_a_module_that_has_a_switch_says_so() {
        let dir = tempfile::tempdir().expect("a new directory");
        fs::write(dir.path().join("app.toml"), "[modules]\nfiles = true\n").unwrap();

        let refused = Switches::from_lookup([], |_| None, dir.path());

        assert_eq!(
            refused.expect_err("it has none").to_string(),
            "app.toml: [modules] names `files`, which this program does not have. [modules] \
             takes nothing in this program"
        );
    }
}
