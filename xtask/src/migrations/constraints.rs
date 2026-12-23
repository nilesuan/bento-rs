//! The constraints that no migration has validated, which `cargo xtask
//! migrations --all` lists.
//!
//! It follows every `CREATE TABLE`, `ALTER TABLE` and `DROP TABLE`, in the
//! order the migrations run, but not what a `DO` block does, what a `CASCADE`
//! drops elsewhere, or what a later change to a table does to its partitions
//! and to the tables that inherit from it. A constraint that a migration
//! gives no name gets the one that Postgres gives it, since a later migration
//! validates it, or drops it, by that name. It is worked out from the SQL,
//! which this reads as words and not as Postgres's parser does, so a
//! migration that validates a name that no constraint has here means one
//! whose name was worked out wrong.

use std::{
    collections::BTreeMap,
    fmt, fs,
    path::{Path, PathBuf},
};

use super::{Migration, Statement, Words, all, in_name, statements};

/// A constraint that a migration adds to a table `NOT VALID`, and that no
/// later one validates: Postgres checks the rows written since, and has not
/// checked the older ones.
#[derive(Debug)]
pub struct Unvalidated {
    /// The migration that adds it, and the line where the statement starts,
    /// counted from 1.
    pub path: PathBuf,
    pub line: usize,
    /// Its table and its name, as the later migrations leave them.
    pub table: String,
    pub name: String,
}

impl fmt::Display for Unvalidated {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (table, name) = (quoted(&self.table), quoted(&self.name));
        write!(
            f,
            "{table} {name} ({}:{}) checks new rows only. Once no row breaks it, validate it in \
             a new migration: ALTER TABLE {table} VALIDATE CONSTRAINT {name};",
            self.path.display(),
            self.line
        )
    }
}

/// `name`, with quotes where Postgres would fold it to lower case, or take it
/// for a number or a keyword.
fn quoted(name: &str) -> String {
    if name.contains('"') {
        return name.to_owned();
    }
    let parts = name.split('.').zip(0..).map(|(part, at)| {
        let plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_';
        let number = part.starts_with(|c: char| c.is_ascii_digit());
        // After a dot, a keyword is a name.
        if !part.chars().all(plain) || number || (at == 0 && reserved(part)) {
            format!("\"{part}\"")
        } else {
            part.to_owned()
        }
    });
    parts.collect::<Vec<_>>().join(".")
}

/// Whether Postgres 18 takes `word` for a name only in quotes.
fn reserved(word: &str) -> bool {
    const RESERVED: &str = "\
        all analyse analyze and any array as asc asymmetric authorization binary both case cast \
        check collate collation column concurrently constraint create cross current_catalog \
        current_date current_role current_schema current_time current_timestamp current_user \
        default deferrable desc distinct do else end except false fetch for foreign freeze from \
        full grant group having ilike in initially inner intersect into is isnull join lateral \
        leading left like limit localtime localtimestamp natural not notnull null offset on only \
        or order outer overlaps placing primary references returning right select session_user \
        similar some symmetric system_user table tablesample then to trailing true union unique \
        user using variadic verbose when where window with";
    RESERVED.split(' ').any(|reserved| reserved == word)
}

/// The constraints of every module that are still `NOT VALID` once every
/// migration has run. That may be right, while old rows that break one are
/// being fixed, so this is a report, and no rule of [`lint`](super::lint).
pub fn unvalidated(root: &Path) -> Result<Vec<Unvalidated>, String> {
    let mut migrations = Vec::new();
    for Migration { path, .. } in all(root)? {
        let sql = fs::read_to_string(root.join(&path))
            .map_err(|err| format!("{}: {err}", path.display()))?;
        migrations.push((path, sql));
    }
    Ok(left_unvalidated(&migrations))
}

/// What [`unvalidated`] finds in `migrations`, in the order they run.
fn left_unvalidated(migrations: &[(PathBuf, String)]) -> Vec<Unvalidated> {
    let mut tables = Tables::default();
    for (path, sql) in migrations {
        for statement in statements(sql) {
            tables.run(path, &statement);
        }
    }
    let left = tables.constraints.into_iter().filter_map(|it| {
        let (path, line) = it.unvalidated?;
        Some(Unvalidated {
            path,
            line,
            table: it.table,
            name: it.name,
        })
    });
    left.collect()
}

/// A check, a foreign key or a `NOT NULL`: what may be `NOT VALID`.
#[derive(Clone)]
struct Constraint {
    table: String,
    name: String,
    /// Whether a migration gave it that name, rather than Postgres.
    named: bool,
    /// What the name ends with, if Postgres chose it: `check`, `fkey` or
    /// `not_null`.
    kind: &'static str,
    /// The columns that it reads, and the table that it references. Postgres
    /// drops it with any of them.
    columns: Vec<String>,
    references: Option<String>,
    /// The migration that added it `NOT VALID`, and the statement's line,
    /// until a migration validates it.
    unvalidated: Option<(PathBuf, usize)>,
}

/// The tables, as the migrations that have run leave them.
#[derive(Default)]
struct Tables {
    /// Each table's columns, where the migrations say what they are.
    columns: BTreeMap<String, Vec<String>>,
    /// In the order they were added.
    constraints: Vec<Constraint>,
}

impl Tables {
    fn run(&mut self, path: &Path, statement: &Statement) {
        let tokens: Vec<String> = statement.tokens.iter().map(|word| cut(word)).collect();
        let words = Words::new(&tokens);
        if words.starts_with(&["DROP", "TABLE"]) {
            for table in words.tables(2) {
                self.columns.remove(table);
                self.constraints
                    .retain(|it| it.table != table && it.references.as_deref() != Some(table));
            }
        } else if let Some((table, open)) = words.created_table() {
            self.create(table, &words, open);
        } else if let Some((table, actions)) = words.altered_table() {
            self.alter(table, &actions, &(path.to_owned(), statement.line));
        }
    }

    /// Makes `table`, whose columns and constraints are in the parentheses
    /// at `open`.
    fn create(&mut self, table: &str, words: &Words, open: usize) {
        if self.columns.contains_key(table) {
            // `IF NOT EXISTS` leaves it as it is.
            return;
        }
        // `PARTITION OF users.changes (…)` lists its own after the parent,
        // and `OF users.address (…)` after the type.
        let partition = words.is(open, "PARTITION");
        let typed = words.is(open, "OF");
        let list = match (partition, typed) {
            (true, _) => open + 3,
            (_, true) => open + 2,
            _ => open,
        };
        let elements = if words.is(list, "(") {
            words.items(list)
        } else {
            Vec::new()
        };
        // The tables that give it their columns.
        let mut others: Vec<&str> = Vec::new();
        others.extend(words.get(open + 2).filter(|_| partition));
        if let Some(inherits) = words.position("INHERITS") {
            let parents = words.items(inherits + 1);
            others.extend(parents.iter().filter_map(|parent| parent.get(0)));
        }
        for like in elements.iter().filter(|element| element.is(0, "LIKE")) {
            let other = like.get(1).unwrap_or_default();
            others.push(other);
            let has = |option, what| like.has_sequence(&[option, what]);
            let checks = (has("INCLUDING", "ALL") || has("INCLUDING", "CONSTRAINTS"))
                && !has("EXCLUDING", "CONSTRAINTS");
            self.copy_constraints(other, table, checks);
        }
        // What a query or a type gives it is not known here.
        let query = elements.is_empty() && words.has("AS");
        let given: Option<Vec<_>> = others.iter().map(|it| self.columns.get(*it)).collect();
        if let Some(given) = given.filter(|_| !query && !typed) {
            let own = elements.iter().filter_map(new_column).map(str::to_owned);
            let columns = given.into_iter().flatten().cloned().chain(own).collect();
            self.columns.insert(table.to_owned(), columns);
        }
        for element in &elements {
            self.add(table, element, None);
        }
    }

    /// Gives `table` the constraints that `LIKE` copies from another, under
    /// the names they have there: its `NOT NULL`s, and with `INCLUDING
    /// CONSTRAINTS` or `INCLUDING ALL` its `checks`.
    fn copy_constraints(&mut self, from: &str, table: &str, checks: bool) {
        let copied: Vec<Constraint> = self
            .constraints
            .iter()
            .filter(|it| it.table == from)
            .filter(|it| it.kind == "not_null" || (it.kind == "check" && checks))
            .map(|it| Constraint {
                table: table.to_owned(),
                unvalidated: None,
                ..it.clone()
            })
            .collect();
        self.constraints.extend(copied);
    }

    /// Runs the actions of an `ALTER TABLE`, in Postgres's order: what they
    /// drop, the columns they add, those columns' constraints, the other
    /// constraints they add, and the rest. `statement` is where it stands.
    fn alter(&mut self, table: &str, actions: &[Words], statement: &(PathBuf, usize)) {
        for action in actions {
            self.drop(table, action);
        }
        let mut added: Vec<Words> = Vec::new();
        for action in actions.iter().filter(|action| action.is(0, "ADD")) {
            let mut at = if action.is(1, "COLUMN") { 2 } else { 1 };
            let conditional = action.is(at, "IF");
            if conditional {
                at += 3;
            }
            let element = Words::new(&action.tokens[at.min(action.tokens.len())..]);
            if let Some(columns) = self.columns.get_mut(table)
                && let Some(column) = new_column(&element)
            {
                if conditional && columns.iter().any(|it| it == column) {
                    continue;
                }
                columns.push(column.to_owned());
            }
            added.push(element);
        }
        added.sort_by_key(|element| new_column(element).is_none());
        for element in &added {
            let unvalidated = element.is_not("VALID") && !element.is_not("ENFORCED");
            let unvalidated = unvalidated.then(|| statement.clone());
            self.add(table, element, unvalidated);
        }
        for action in actions {
            self.change(table, action);
        }
    }

    /// Adds the constraints of `element`, a column with its own or one of
    /// the table's, as `CREATE TABLE` lists them and `ALTER TABLE` adds them.
    fn add(&mut self, table: &str, element: &Words, unvalidated: Option<(PathBuf, usize)>) {
        let column = new_column(element);
        let mut depth = 0usize;
        for (at, word) in element.tokens.iter().enumerate() {
            match word.as_str() {
                "(" => depth += 1,
                ")" => depth = depth.saturating_sub(1),
                _ => {}
            }
            if depth > 0 {
                continue;
            }
            let (kind, columns) = match (word.as_str(), column) {
                // Without a `(`, it is a name in quotes.
                ("check", _) if element.is(at + 1, "(") => {
                    let known = self.columns.get(table);
                    ("check", columns_read(element, at + 1, known))
                }
                ("references", Some(column)) => ("fkey", vec![column.to_owned()]),
                ("foreign", None) => {
                    let columns = element.items(at + 2);
                    let names = columns.iter().filter_map(|item| item.tokens.last());
                    ("fkey", names.cloned().collect())
                }
                ("not", _) if element.is(at + 1, "NULL") => {
                    let column = column.or_else(|| element.get(at + 2)).unwrap_or_default();
                    if self.not_null(table, column).is_some() {
                        continue;
                    }
                    ("not_null", vec![column.to_owned()])
                }
                _ => continue,
            };
            let own = at > 1 && element.is(at - 2, "CONSTRAINT");
            let name = if own {
                element.tokens[at - 1].clone()
            } else {
                self.name(table, kind, &columns)
            };
            let references = element.tokens[at..]
                .iter()
                .position(|word| kind == "fkey" && word == "references")
                .and_then(|references| element.get(at + references + 1));
            self.constraints.push(Constraint {
                table: table.to_owned(),
                name,
                named: own,
                kind,
                columns,
                references: references.map(str::to_owned),
                unvalidated: unvalidated.clone(),
            });
        }
    }

    /// Drops a constraint, or a column with the constraints that read it, if
    /// the action does.
    fn drop(&mut self, table: &str, action: &Words) {
        let word = |at: usize| action.get(at).unwrap_or_default();
        let mut at = match word(1) {
            "column" | "constraint" => 2,
            _ => 1,
        };
        if word(0) == "alter" && word(at + 1) == "drop" && word(at + 2) == "not" {
            self.constraints.retain(|it| {
                it.table != table || it.kind != "not_null" || it.columns != [word(at)]
            });
        }
        if word(0) != "drop" {
            return;
        }
        if word(at) == "if" {
            at += 2;
        }
        let name = word(at);
        if word(1) == "constraint" {
            self.constraints
                .retain(|it| it.table != table || it.name != name);
            return;
        }
        if let Some(columns) = self.columns.get_mut(table) {
            columns.retain(|it| it != name);
        }
        self.constraints
            .retain(|it| it.table != table || it.columns.iter().all(|column| column != name));
    }

    /// Runs an action that neither adds nor drops.
    fn change(&mut self, table: &str, action: &Words) {
        let word = |at: usize| action.get(at).unwrap_or_default();
        // A column's name, after `COLUMN` or without it.
        let at = if word(1) == "column" { 2 } else { 1 };
        match (word(0), word(1)) {
            ("validate", _) => {
                if let Some(it) = self.validated(table, word(2)) {
                    it.unvalidated = None;
                }
            }
            // No row is checked from then on, so there is none to validate.
            ("alter", "constraint") if action.has_sequence(&["NOT", "ENFORCED"]) => {
                if let Some(it) = self.called(table, word(2)) {
                    it.unvalidated = None;
                }
            }
            ("rename", "constraint") => {
                if let Some(it) = self.called(table, word(2)) {
                    word(4).clone_into(&mut it.name);
                    it.named = true;
                }
            }
            ("rename", "to") => self.rename(table, &format!("{}.{}", schema(table), word(2))),
            ("set", "schema") => self.rename(table, &format!("{}.{}", word(2), own_name(table))),
            ("rename", _) => {
                let constraints = self.constraints.iter_mut();
                let read = constraints
                    .filter(|it| it.table == table)
                    .flat_map(|it| &mut it.columns);
                let columns = self.columns.get_mut(table).into_iter().flatten();
                for column in columns.chain(read).filter(|column| *column == word(at)) {
                    word(at + 2).clone_into(column);
                }
            }
            // `SET NOT NULL` checks every row, whether the column has one or
            // not.
            ("alter", _) if word(at + 1) == "set" && word(at + 2) == "not" => {
                if let Some(it) = self.not_null(table, word(at)) {
                    it.unvalidated = None;
                } else {
                    let tokens = ["not", "null", word(at)].map(str::to_owned);
                    self.add(table, &Words::new(&tokens), None);
                }
            }
            _ => {}
        }
    }

    fn rename(&mut self, table: &str, new: &str) {
        if let Some(columns) = self.columns.remove(table) {
            self.columns.insert(new.to_owned(), columns);
        }
        for it in &mut self.constraints {
            if it.table == table {
                new.clone_into(&mut it.table);
            }
            if it.references.as_deref() == Some(table) {
                it.references = Some(new.to_owned());
            }
        }
    }

    fn called(&mut self, table: &str, name: &str) -> Option<&mut Constraint> {
        self.constraints
            .iter_mut()
            .find(|it| it.table == table && it.name == name)
    }

    /// The constraint that a migration validates as `name`. If none has that
    /// name, the name of one was worked out wrong: the only one, of those not
    /// validated, that has it if it reads just one of its columns.
    fn validated(&mut self, table: &str, name: &str) -> Option<&mut Constraint> {
        if self.called(table, name).is_some() {
            return self.called(table, name);
        }
        let bare = |name: &str| {
            let name = name.trim_end_matches(|c: char| c.is_ascii_digit());
            name.to_owned()
        };
        let mut fitting = self.constraints.iter_mut().filter(|it| {
            let named = bare(&it.name);
            let of = named.strip_suffix(it.kind).unwrap_or_default();
            let mut columns = it.columns.iter();
            it.table == table
                && !it.named
                && it.unvalidated.is_some()
                && columns.any(|column| bare(name) == format!("{of}{column}_{}", it.kind))
        });
        let only = fitting.next();
        only.filter(|_| fitting.next().is_none())
    }

    fn not_null(&mut self, table: &str, column: &str) -> Option<&mut Constraint> {
        self.constraints
            .iter_mut()
            .find(|it| it.table == table && it.kind == "not_null" && it.columns == [column])
    }

    /// The name that Postgres gives a constraint that has none, such as
    /// `users_phone_check` or `users_team_lead_fkey`. A check has its
    /// column's name only when it reads one: `users_check` reads two, or
    /// none. A number follows where a constraint of the schema has the name.
    fn name(&self, table: &str, kind: &str, columns: &[String]) -> String {
        let columns = if kind == "check" && columns.len() > 1 {
            String::new()
        } else {
            columns.join("_")
        };
        let mut name = object_name(table, &columns, kind);
        let mut number = 0;
        while self
            .constraints
            .iter()
            .any(|it| it.name == name && schema(&it.table) == schema(table))
        {
            number += 1;
            name = object_name(table, &columns, &format!("{kind}{number}"));
        }
        name
    }
}

/// The column that `element` of a `CREATE TABLE` or an `ALTER TABLE … ADD`
/// makes, unless it is a constraint: then a word of these follows its first,
/// where a column has its type, so that `"primary" BOOLEAN` is a column.
fn new_column<'a>(element: &Words<'a>) -> Option<&'a str> {
    const NEXT: [&str; 5] = ["(", "KEY", "NULL", "NULLS", "USING"];
    let constraint = element.is(0, "CONSTRAINT")
        || element.is(0, "LIKE")
        || NEXT.iter().any(|word| element.is(1, word));
    element.get(0).filter(|_| !constraint)
}

/// The columns that the check in the parentheses at `open` reads, among the
/// `known` ones of its table: if they are not known, every name that may be
/// one.
fn columns_read(check: &Words, open: usize, known: Option<&Vec<String>>) -> Vec<String> {
    // The words that go on with a type, as in `timestamp with time zone`,
    // and with `AT TIME ZONE`.
    const GO_ON: [&str; 6] = ["precision", "varying", "with", "without", "time", "zone"];
    let mut read: Vec<String> = Vec::new();
    for item in check.items(open) {
        let mut typed = false;
        for (at, word) in item.tokens.iter().enumerate() {
            let after = |words: &[&str]| at > 0 && words.iter().any(|word| item.is(at - 1, word));
            let before = |words: &[&str]| words.iter().any(|word| item.is(at + 1, word));
            // `phone::date`, `CAST(phone AS date)` and `timestamp with time
            // zone '2027-01-01'`, but not `tags[1:years]`.
            typed = (after(&[":"]) && at > 1 && item.is(at - 2, ":"))
                || after(&["AS", "AT"])
                || before(&["WITH", "WITHOUT"])
                || (typed && !after(&["ZONE"]) && GO_ON.contains(&word.as_str()));
            // `extract(year FROM …)`, `length(…)`, `date '2027-01-01'`,
            // `interval '1' day`, `make_interval(days => 1)`, and a field, as
            // in `(address).phone`.
            let other = (after(&["("]) && at > 1 && item.is(at - 2, "EXTRACT"))
                || before(&["(", "'"])
                || after(&["'"])
                || (before(&["="]) && item.is(at + 2, ">"))
                || word.starts_with('.');
            // `users.phone` is the column `phone`.
            let name = word.rsplit('.').next().unwrap_or(word);
            let column = known.map_or_else(
                || {
                    let word = reserved(name) || name == "between";
                    !word && name.starts_with(|c: char| in_name(c) && !c.is_ascii_digit())
                },
                |known| known.iter().any(|it| it == name),
            );
            if column && !typed && !other && !read.iter().any(|it| it == name) {
                read.push(name.to_owned());
            }
        }
    }
    read
}

/// `word` as Postgres keeps it: each name in it has 63 bytes at most. One
/// that keeps its quotes is left as it is.
fn cut(word: &str) -> String {
    if word.contains('"') {
        return word.to_owned();
    }
    let parts = word
        .split('.')
        .map(|name| &name[..name.floor_char_boundary(63)]);
    parts.collect::<Vec<_>>().join(".")
}

/// The schema of `table`.
fn schema(table: &str) -> &str {
    table.split_once('.').map_or("", |(schema, _)| schema)
}

/// The name of `table` in its schema.
fn own_name(table: &str) -> &str {
    table.split_once('.').map_or(table, |(_, name)| name)
}

/// `<table>_<columns>_<label>`, in the 63 bytes that a name has: Postgres
/// cuts the end of the table's name or the columns', whichever is longer.
fn object_name(table: &str, columns: &str, label: &str) -> String {
    let table = own_name(table).replace('"', "");
    let columns = columns.replace('"', "");
    let underscores = if columns.is_empty() { 1 } else { 2 };
    let room = 63 - underscores - label.len();
    let (mut first, mut second) = (table.len(), columns.len());
    while first + second > room {
        if first > second {
            first -= 1;
        } else {
            second -= 1;
        }
    }
    let table = &table[..table.floor_char_boundary(first)];
    let columns = &columns[..columns.floor_char_boundary(second)];
    let name = if columns.is_empty() {
        format!("{table}_{label}")
    } else {
        format!("{table}_{columns}_{label}")
    };
    // As a statement's words have it, which keep the quotes that it needs.
    if name.chars().all(in_name) {
        name
    } else {
        format!("\"{name}\"")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tables that the tests change.
    const TABLES: &str = "\
        CREATE TYPE users.address AS (phone TEXT);\n\
        CREATE TABLE users.teams (id UUID PRIMARY KEY, lead UUID, UNIQUE (id, lead));\n\
        CREATE TABLE users.users (\n\
            id UUID PRIMARY KEY,\n\
            name TEXT NOT NULL CHECK (name <> ''),\n\
            phone TEXT,\n\
            address users.address,\n\
            tags TEXT[] NOT NULL DEFAULT ARRAY['new', 'here'],\n\
            team UUID REFERENCES users.teams (id),\n\
            \"leadId\" UUID,\n\
            date DATE,\n\
            year INT,\n\
            years INT,\n\
            digits TEXT GENERATED ALWAYS AS (trim(zone)) STORED,\n\
            time TIME,\n\
            zone TEXT,\n\
            valid BOOLEAN,\n\
            enforced BOOLEAN,\n\
            CONSTRAINT dated CHECK (date > '2027-01-01' OR year > 2026)\n\
        );\n\
        CREATE TABLE users.notes (id UUID PRIMARY KEY, phone TEXT);";

    /// Adds `phone_set` to `users.users`, `NOT VALID`, on line 2.
    const PHONE_SET: &str = "SET LOCAL lock_timeout = '5s';\n\
         ALTER TABLE users.users ADD CONSTRAINT phone_set CHECK (phone <> '') NOT VALID;";

    /// What the report lists once `TABLES` exist and `migrations`, named
    /// `1.sql`, `2.sql` and so on, have run.
    fn left(migrations: &[&str]) -> Vec<String> {
        let migrations: Vec<(PathBuf, String)> = [TABLES]
            .iter()
            .chain(migrations)
            .zip(0..)
            .map(|(sql, number)| (format!("{number}.sql").into(), (*sql).to_owned()))
            .collect();
        left_unvalidated(&migrations)
            .iter()
            .map(|it| format!("{} {} {}:{}", it.table, it.name, it.path.display(), it.line))
            .collect()
    }

    #[test]
    fn a_constraint_is_listed_until_a_later_migration_validates_or_drops_it() {
        assert_eq!(left(&[PHONE_SET]), ["users.users phone_set 1.sql:2"]);
        for later in [
            "ALTER TABLE users.users VALIDATE CONSTRAINT phone_set;",
            "ALTER TABLE users.users DROP CONSTRAINT phone_set;",
            "ALTER TABLE ONLY \"users\".users DROP CONSTRAINT IF EXISTS \"phone_set\" CASCADE;",
            "ALTER TABLE users.users DROP COLUMN phone;",
            "ALTER TABLE users.users ADD COLUMN mobile TEXT, DROP IF EXISTS phone;",
            "ALTER TABLE users.users RENAME phone TO mobile;\n\
             ALTER TABLE users.users DROP mobile;",
            "DROP TABLE users.notes, users.users;",
        ] {
            assert_eq!(left(&[PHONE_SET, later]), [""; 0], "{later}");
        }
        for later in [
            "ALTER TABLE users.users VALIDATE CONSTRAINT dated;",
            "ALTER TABLE users.users DROP CONSTRAINT dated;",
            "ALTER TABLE users.users DROP COLUMN name;",
            "ALTER TABLE users.users DROP COLUMN IF EXISTS phone_set;",
            "ALTER TABLE users.users ALTER COLUMN phone DROP DEFAULT;",
            "ALTER TABLE users.users ALTER COLUMN phone SET NOT NULL;",
            "ALTER TABLE users.users RENAME COLUMN phone TO mobile;\n\
             ALTER TABLE users.users ADD COLUMN phone TEXT;\n\
             ALTER TABLE users.users DROP COLUMN phone;",
            "ALTER TABLE users.notes DROP COLUMN phone;",
            "DROP TABLE users.notes;",
            "-- ALTER TABLE users.users VALIDATE CONSTRAINT phone_set;",
        ] {
            assert_eq!(
                left(&[PHONE_SET, later]),
                ["users.users phone_set 1.sql:2"],
                "{later}"
            );
        }
        // Added again, or on another table under the same name.
        assert_eq!(
            left(&[
                PHONE_SET,
                "ALTER TABLE users.users DROP CONSTRAINT phone_set;",
                PHONE_SET,
                &PHONE_SET.replace("users.users", "users.notes"),
                "ALTER TABLE users.notes VALIDATE CONSTRAINT phone_set;",
            ]),
            ["users.users phone_set 3.sql:2"]
        );
        // Dropped and added in one statement, whichever comes first in it.
        let again = PHONE_SET.replace("NOT VALID;", "NOT VALID, DROP CONSTRAINT phone_set;");
        assert_eq!(
            left(&[PHONE_SET, &again]),
            ["users.users phone_set 2.sql:2"]
        );
    }

    /// Postgres drops a constraint with a column that it reads, or a table
    /// that it references.
    #[test]
    fn a_constraint_is_listed_while_what_it_reads_is_there() {
        let key = "ALTER TABLE users.users ADD CONSTRAINT team_known \
                   FOREIGN KEY (team) REFERENCES users.teams (id) NOT VALID;";
        let year = "ALTER TABLE users.users ADD CONSTRAINT recent \
                    CHECK (extract(year FROM users.name::date) > 2026) NOT VALID;";
        for (constraint, later, listed) in [
            (key, "ALTER TABLE users.users DROP COLUMN team;", false),
            (key, "ALTER TABLE users.users DROP COLUMN id;", true),
            (key, "DROP TABLE users.teams CASCADE;", false),
            (
                key,
                "ALTER TABLE users.teams RENAME TO groups;\nDROP TABLE users.groups CASCADE;",
                false,
            ),
            (year, "ALTER TABLE users.users DROP COLUMN name;", false),
            (year, "ALTER TABLE users.users DROP COLUMN year;", true),
            (year, "ALTER TABLE users.users DROP COLUMN date;", true),
        ] {
            assert_eq!(left(&[constraint, later]).len() == 1, listed, "{later}");
        }
    }

    /// From Postgres 18 on, a `NOT NULL` may be `NOT VALID` too. `SET NOT
    /// NULL` validates it.
    #[test]
    fn a_not_null_is_listed_until_its_column_is_set_not_null() {
        let not_null =
            "ALTER TABLE users.users ADD CONSTRAINT phone_there NOT NULL phone NOT VALID;";
        let replaced = "ALTER TABLE users.users ALTER name DROP NOT NULL, \
                        ADD CONSTRAINT name_there NOT NULL name NOT VALID;";
        assert_eq!(left(&[replaced]), ["users.users name_there 1.sql:1"]);
        for (later, listed) in [
            ("ALTER COLUMN phone SET NOT NULL", false),
            ("ALTER phone DROP NOT NULL", false),
            ("VALIDATE CONSTRAINT phone_there", false),
            ("ALTER COLUMN team SET NOT NULL", true),
            ("ALTER COLUMN phone SET DEFAULT ''", true),
            (
                "ALTER phone TYPE INT USING CASE WHEN phone IS NOT NULL THEN 1 END",
                true,
            ),
        ] {
            let later = format!("ALTER TABLE users.users {later};");
            assert_eq!(left(&[not_null, &later]).len() == 1, listed, "{later}");
        }
    }

    #[test]
    fn a_renamed_constraint_or_table_is_listed_by_its_new_name() {
        let constraint = "ALTER TABLE users.users RENAME CONSTRAINT phone_set TO phone_present;";
        let table = "ALTER TABLE users.users RENAME TO people;";
        assert_eq!(
            left(&[PHONE_SET, constraint, table]),
            ["users.people phone_present 1.sql:2"]
        );
        let validated = "ALTER TABLE users.people VALIDATE CONSTRAINT phone_present;";
        assert_eq!(left(&[PHONE_SET, constraint, table, validated]), [""; 0]);
        let moved = "ALTER TABLE users.users SET SCHEMA audit;";
        assert_eq!(left(&[PHONE_SET, moved]), ["audit.users phone_set 1.sql:2"]);
        let validated = "ALTER TABLE audit.users VALIDATE CONSTRAINT phone_set;";
        assert_eq!(left(&[PHONE_SET, moved, validated]), [""; 0]);
    }

    /// A later migration that validates, drops or renames it says the name
    /// that Postgres gave it: each name here is Postgres 18's.
    #[test]
    fn a_constraint_without_a_name_has_the_one_that_postgres_gives_it() {
        for (added, name) in [
            // After the one column that it reads, or none.
            ("CHECK (phone <> '')", "users_phone_check"),
            (
                "CHECK (length(phone) > 0 AND phone <> '0')",
                "users_phone_check",
            ),
            ("CHECK (phone <> name)", "users_check"),
            ("CHECK (NOT valid OR NOT enforced)", "users_check"),
            ("CHECK (phone <> '' OR zone <> '')", "users_check"),
            ("CHECK ((ARRAY[year])[1:years] IS NOT NULL)", "users_check"),
            ("CHECK (now() > '2027-01-01')", "users_check"),
            ("CHECK (tags <> ARRAY[name, 'new'])", "users_check"),
            ("CHECK ((address).phone <> '')", "users_address_check"),
            (
                "FOREIGN KEY (\"leadId\") REFERENCES users.teams (id)",
                "users_leadId_fkey",
            ),
            (
                "FOREIGN KEY (team, \"leadId\") REFERENCES users.teams (id, lead)",
                "users_team_leadId_fkey",
            ),
            ("NOT NULL phone", "users_phone_not_null"),
            // The type or the function that a column is named like is none.
            (
                "CHECK (CAST(phone AS date) > '2027-01-01')",
                "users_phone_check",
            ),
            (
                "CHECK (phone::date > date '2027-01-01')",
                "users_phone_check",
            ),
            (
                "CHECK (extract(year FROM phone::timestamp with time zone) > 2026)",
                "users_phone_check",
            ),
            (
                "CHECK (users.phone::timestamp AT TIME ZONE zone > now())",
                "users_check",
            ),
            (
                "CHECK (phone::date > now() - interval '1' year - make_interval(years => 1))",
                "users_phone_check",
            ),
            (
                "CHECK (phone::date > timestamp with time zone '2027-01-01')",
                "users_phone_check",
            ),
            // With a number, after one of the table's own.
            ("CHECK (name <> ' ')", "users_name_check1"),
            (
                "FOREIGN KEY (team) REFERENCES users.teams (id)",
                "users_team_fkey1",
            ),
        ] {
            let added = format!("ALTER TABLE users.users ADD {added} NOT VALID;");
            assert_eq!(
                left(&[&added]),
                [format!("users.users {name} 1.sql:1")],
                "{added}"
            );
        }
    }

    /// Postgres counts the constraints that the schema has when it names
    /// one, so the name follows from what the migrations did before.
    #[test]
    fn a_number_follows_a_name_that_the_schema_has() {
        let phone = "ALTER TABLE users.users ADD CHECK (phone <> '') NOT VALID;";
        let listed = |name: &str, migration: usize| vec![format!("{name} {migration}.sql:1")];
        for (before, name) in [
            (
                "ALTER TABLE users.users ADD CHECK (phone <> '0');",
                "users_phone_check1",
            ),
            (
                "ALTER TABLE users.users ADD CHECK (phone <> '0'), ADD CHECK (phone <> '1');",
                "users_phone_check2",
            ),
            (
                "ALTER TABLE users.users ADD CHECK (phone <> '0');\n\
                 ALTER TABLE users.users DROP CONSTRAINT users_phone_check;",
                "users_phone_check",
            ),
            (
                "ALTER TABLE users.users ADD CHECK (phone <> '0');\n\
                 ALTER TABLE users.users DROP phone, ADD phone TEXT;",
                "users_phone_check",
            ),
            (
                "ALTER TABLE users.users ADD CHECK (phone <> '0');\n\
                 ALTER TABLE users.users RENAME CONSTRAINT users_phone_check TO phone_real;",
                "users_phone_check",
            ),
            // Another table's, in this schema and in another.
            (
                "CREATE TABLE users.old (CONSTRAINT users_phone_check CHECK (true));",
                "users_phone_check1",
            ),
            (
                "CREATE TABLE users.old (CONSTRAINT users_phone_check CHECK (true));\n\
                 DROP TABLE users.old;",
                "users_phone_check",
            ),
            (
                "CREATE TABLE audit.users (id UUID, phone TEXT CHECK (phone <> ''));",
                "users_phone_check",
            ),
            // A table and a column that are there already are not made again.
            (
                "CREATE TABLE IF NOT EXISTS users.users (phone TEXT CHECK (phone <> '0'));\n\
                 ALTER TABLE users.users ADD COLUMN IF NOT EXISTS phone TEXT CHECK (phone <> '0');",
                "users_phone_check",
            ),
            // A new column's come first, wherever its action stands.
            (
                "ALTER TABLE users.users DROP phone;\n\
                 ALTER TABLE users.users ADD CHECK (name <> phone), ADD phone TEXT CHECK (phone <> '0');",
                "users_phone_check1",
            ),
        ] {
            assert_eq!(
                left(&[before, phone]),
                listed(&format!("users.users {name}"), 2),
                "{before}"
            );
        }
        // So dropping the constraint that it replaces leaves it listed.
        let name = "ALTER TABLE users.users ADD CHECK (name <> ' ') NOT VALID;";
        let replaced = "ALTER TABLE users.users DROP CONSTRAINT users_name_check;";
        assert_eq!(
            left(&[name, replaced]),
            listed("users.users users_name_check1", 1)
        );
        let validated = "ALTER TABLE users.users VALIDATE CONSTRAINT users_name_check1;";
        assert_eq!(left(&[name, replaced, validated]), [""; 0]);
    }

    /// Postgres cuts the longer of the table's name and the columns', and the
    /// end of a name that a migration gives.
    #[test]
    fn a_name_has_63_bytes_at_most() {
        let table = "notifications.delivery_attempt_failures_of_the_provider";
        let made = format!("CREATE TABLE {table} (notification_account_id UUID, provider UUID);");
        let check = format!(
            "ALTER TABLE {table} ADD CHECK (notification_account_id IS NOT NULL) NOT VALID;"
        );
        let key = format!(
            "ALTER TABLE {table} ADD FOREIGN KEY (provider) REFERENCES notifications.providers (id) \
             NOT VALID;"
        );
        assert_eq!(
            left(&[&made, &check, &check, &key]),
            [
                format!(
                    "{table} delivery_attempt_failures_of_the__notification_account_id_check 2.sql:1"
                ),
                format!(
                    "{table} delivery_attempt_failures_of_the_notification_account_id_check1 3.sql:1"
                ),
                format!("{table} delivery_attempt_failures_of_the_provider_provider_fkey 4.sql:1"),
            ]
        );
        let name = "a_name_that_a_migration_gives_and_that_postgres_cuts_to_63_bytes_too";
        let added =
            format!("ALTER TABLE users.users ADD CONSTRAINT {name} CHECK (phone <> '') NOT VALID;");
        let name = &name[..63];
        assert_eq!(left(&[&added]), [format!("users.users {name} 1.sql:1")]);
        let validated = format!("ALTER TABLE users.users VALIDATE CONSTRAINT {name};");
        assert_eq!(left(&[&added, &validated]), [""; 0]);
    }

    /// Postgres has checked every row of the others, or there is none.
    #[test]
    fn a_constraint_that_checks_every_row_is_not_listed() {
        for sql in [
            "ALTER TABLE users.users ADD CONSTRAINT phone_set CHECK (phone <> '');",
            "ALTER TABLE users.users ADD COLUMN mobile TEXT CONSTRAINT mobile_set CHECK (mobile <> '');",
            "ALTER TABLE users.users ADD CONSTRAINT checked CHECK (NOT valid OR phone <> '');",
            // Postgres 18 checks no row of these, old or new.
            "ALTER TABLE users.users ADD CONSTRAINT phone_set CHECK (phone <> '') NOT VALID NOT ENFORCED;",
            "ALTER TABLE users.users ADD CONSTRAINT team_known FOREIGN KEY (team) \
             REFERENCES users.teams (id) NOT VALID;\n\
             ALTER TABLE users.users ALTER CONSTRAINT team_known NOT ENFORCED;",
            "CREATE TABLE users.old (id UUID PRIMARY KEY, CONSTRAINT id_set CHECK (id <> NULL) NOT VALID);",
        ] {
            assert_eq!(left(&[sql]), [""; 0], "{sql}");
        }
    }

    /// A query and a type give a table columns that are not known here, so
    /// every name in a check may be one.
    #[test]
    fn a_table_made_from_another_has_its_columns() {
        for (made, column) in [
            ("(LIKE users.users)", "phone"),
            ("() INHERITS (users.teams, users.users)", "phone"),
            ("AS SELECT * FROM users.users", "phone"),
            ("AS SELECT id, name AS mobile FROM users.users", "mobile"),
            (
                "AS SELECT id, lower(name) mobile FROM users.users",
                "mobile",
            ),
            ("(id, mobile) AS SELECT id, name FROM users.users", "mobile"),
            ("OF users.address (phone NOT NULL)", "phone"),
        ] {
            let made = format!("CREATE UNLOGGED TABLE users.old {made};");
            for (check, columns) in [
                (format!("{column} IS NOT NULL AND {column} <> ''"), column),
                (format!("length({column}) BETWEEN 1 AND 9"), column),
                (format!("{column} <> '' OR lower({column}) = 'x'"), column),
            ] {
                let check = format!("ALTER TABLE users.old ADD CHECK ({check}) NOT VALID;");
                assert_eq!(
                    left(&[&made, &check]),
                    [format!("users.old old_{columns}_check 2.sql:1")],
                    "{made} {check}"
                );
            }
        }
        let made = "CREATE TABLE users.old AS SELECT id, lower(phone) mobile FROM users.users;\n\
             CREATE TABLE users.older (LIKE users.old, name TEXT);";
        let check = "ALTER TABLE users.older ADD CHECK (mobile <> '' OR name <> '') NOT VALID;";
        assert_eq!(left(&[made, check]), ["users.older older_check 2.sql:1"]);
    }

    /// `LIKE` copies a check under the name that it has, so a number follows
    /// the next one's, though the table that it was copied from is gone.
    #[test]
    fn a_copied_constraint_keeps_its_name() {
        let moved = "DROP TABLE users.users;\nALTER TABLE users.people RENAME TO users;";
        let name = "ALTER TABLE users.users ADD CHECK (name <> ' ') NOT VALID;";
        for (including, listed) in [
            ("INCLUDING ALL", "users_name_check1"),
            ("INCLUDING CONSTRAINTS", "users_name_check1"),
            ("INCLUDING ALL EXCLUDING CONSTRAINTS", "users_name_check"),
            ("", "users_name_check"),
        ] {
            let copy = format!("CREATE TABLE users.people (LIKE users.users {including});");
            assert_eq!(
                left(&[&copy, moved, name]),
                [format!("users.users {listed} 3.sql:1")],
                "{including}"
            );
        }
    }

    /// A partition lists constraints of its own after its parent.
    #[test]
    fn a_partition_has_its_parents_columns_and_its_own_constraints() {
        let made = "CREATE TABLE users.logins (id UUID, year INT) PARTITION BY RANGE (year);\n\
             CREATE TABLE users.old_logins PARTITION OF users.logins (CHECK (year > 0))\n\
             FOR VALUES FROM (0) TO (2026);";
        let year = "ALTER TABLE users.old_logins ADD CHECK (year > 2000) NOT VALID;";
        assert_eq!(
            left(&[made, year]),
            ["users.old_logins old_logins_year_check1 2.sql:1"]
        );
    }

    /// The columns of a table that a `DO` block makes are not known, so
    /// `normalized` may be one: the migration that validates the constraint
    /// has the name that Postgres gave it.
    #[test]
    fn a_name_worked_out_wrong_is_validated_by_the_right_one() {
        let made = "DO $$ BEGIN CREATE TABLE users.old (phone TEXT, name TEXT, team UUID); END $$;";
        let added = "ALTER TABLE users.old ADD CONSTRAINT named CHECK (name <> '') NOT VALID;\n\
             ALTER TABLE users.old ADD CHECK (phone IS NORMALIZED) NOT VALID;\n\
             ALTER TABLE users.old ADD CHECK (name IS NORMALIZED) NOT VALID;";
        let named = "users.old named 2.sql:1";
        let phone = "users.old old_check 2.sql:2";
        let name = "users.old old_check1 2.sql:3";
        assert_eq!(left(&[made, added]), [named, phone, name]);
        for (validated, listed) in [
            ("old_phone_check", [named, name]),
            ("old_name_check", [named, phone]),
        ] {
            let later = format!("ALTER TABLE users.old VALIDATE CONSTRAINT {validated};");
            assert_eq!(left(&[made, added, &later]), listed, "{validated}");
        }
        // The other constraints of the table may not be known here at all.
        for unknown in [
            "DROP CONSTRAINT old_phone_check",
            "VALIDATE CONSTRAINT phone_there",
            "VALIDATE CONSTRAINT phone_check",
            "VALIDATE CONSTRAINT old_team_check",
            "VALIDATE CONSTRAINT old_phone_fkey",
            "VALIDATE CONSTRAINT old_phone_name_check",
            "VALIDATE CONSTRAINT old_team_name_check",
            "VALIDATE CONSTRAINT old_surname_check",
        ] {
            let unknown = format!("ALTER TABLE users.old {unknown};");
            assert_eq!(
                left(&[made, added, &unknown]),
                [named, phone, name],
                "{unknown}"
            );
        }
    }

    /// A name in quotes may be any other: a keyword's, or one with a space.
    #[test]
    fn a_name_in_quotes_is_read_as_postgres_reads_it() {
        let made = "CREATE TABLE users.old (\"check\" BOOLEAN, \"2fa\" TEXT, \"lead id\" UUID);";
        for (added, name) in [
            ("CHECK (\"check\" IS NOT NULL)", "old_check_check"),
            ("CHECK (\"2fa\" <> '')", "old_2fa_check"),
            ("CHECK (\"lead id\" IS NOT NULL)", "\"old_lead id_check\""),
            ("CHECK (\"check\" OR \"2fa\" <> '')", "old_check"),
            ("CONSTRAINT \"check\" CHECK (\"2fa\" <> '')", "check"),
        ] {
            let added = format!("ALTER TABLE users.old ADD {added} NOT VALID;");
            assert_eq!(
                left(&[made, &added]),
                [format!("users.old {name} 2.sql:1")],
                "{added}"
            );
        }
        let validated = "ALTER TABLE users.old ADD CHECK (\"lead id\" IS NOT NULL) NOT VALID;\n\
             ALTER TABLE users.old VALIDATE CONSTRAINT \"old_lead id_check\";";
        assert_eq!(left(&[made, validated]), [""; 0]);
    }

    #[test]
    fn a_printed_name_has_the_quotes_that_it_needs() {
        for (name, printed) in [
            ("users.users", "users.users"),
            ("users_leadId_check", "\"users_leadId_check\""),
            ("users.2fa", "users.\"2fa\""),
            ("\"users_lead id_check\"", "\"users_lead id_check\""),
            ("check", "\"check\""),
            ("user.users", "\"user\".users"),
        ] {
            assert_eq!(quoted(name), printed);
        }
    }

    #[test]
    fn the_report_says_how_to_validate() {
        let path = PathBuf::from("modules/users/infrastructure/migrations/1_phone.sql");
        let sql = format!(
            "{PHONE_SET}\n\
             CREATE TABLE users.order (\"leadId\" UUID);\n\
             ALTER TABLE users.order ADD CHECK (\"leadId\" IS NOT NULL) NOT VALID;"
        );
        let notes: Vec<String> = left_unvalidated(&[(path, sql)])
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(
            notes,
            [
                "users.users phone_set (modules/users/infrastructure/migrations/1_phone.sql:2) \
                 checks new rows only. Once no row breaks it, validate it in a new migration: \
                 ALTER TABLE users.users VALIDATE CONSTRAINT phone_set;",
                "users.order \"order_leadId_check\" \
                 (modules/users/infrastructure/migrations/1_phone.sql:4) checks new rows only. \
                 Once no row breaks it, validate it in a new migration: ALTER TABLE users.order \
                 VALIDATE CONSTRAINT \"order_leadId_check\";",
            ]
        );
    }
}
