//! The rules of `docs/guides/change-the-database-schema.md`, as a check:
//! `cargo xtask migrations`.
//!
//! A migration runs while the previous release is still serving. It must
//! leave that release working, and must not hold a lock that stops it. The
//! check reads each new migration statement by statement. It is a lint,
//! not a parser: it knows the statements that break or block a running
//! release. A person who has judged one of them safe says why in a
//! `-- safe: <reason>` comment above it, and the check accepts it. A lock on
//! a second table takes a `-- safe to wait: <reason>` instead. Some rules
//! take no such comment, because following them always costs little.
//!
//! It also holds new tables to the schema's own rule: every primary key is
//! made of UUIDs (ADR 0028).

mod constraints;

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

use crate::{
    affected::{changed_files, git},
    architecture::{file_name, modules_in},
};

pub use constraints::{Unvalidated, unvalidated};

/// A rule that a migration breaks, with how to fix it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    /// The line where the statement starts, counted from 1.
    pub line: usize,
    pub message: String,
}

/// A migration file and the module it belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Migration {
    /// From the workspace root, such as
    /// `modules/users/infrastructure/migrations/20270101120000_add_phone.sql`.
    pub path: PathBuf,
    pub module: String,
}

/// What a change does to the migrations.
#[derive(Debug, Default)]
pub struct Changes {
    /// New migrations, which the rules apply to.
    pub added: Vec<Migration>,
    /// Migrations that the base already had where the change left it, and
    /// that the change edits, deletes or renames while their module stays:
    /// never allowed. The base is the branch releases are built from, so a
    /// migration that only another pull request adds can still change (ADR
    /// 0027).
    pub edited: Vec<PathBuf>,
    /// Modules that the change removes whole, each with the migrations that
    /// the base had of it (ADR 0126).
    pub removed: BTreeMap<String, Vec<PathBuf>>,
}

/// The modules: the directories under `modules/`, of which there is none in
/// a project that has yet to write its first.
pub fn modules(root: &Path) -> Result<Vec<String>, String> {
    let mut modules = Vec::new();
    for entry in modules_in(root)? {
        if entry.is_dir() {
            modules.push(file_name(&entry));
        }
    }
    Ok(modules)
}

/// That there is no module `module`, which are there, `known`, and what makes
/// one: what the generators say of a name that no module has.
pub(crate) fn no_module(module: &str, known: &[String]) -> String {
    let known = match known {
        [] => "There is none yet".to_owned(),
        known => format!("The modules are {}", known.join(", ")),
    };
    format!(
        "there is no module `{module}`. {known}. To add one, run `cargo xtask new-module`, or \
         follow docs/guides/add-a-module.md."
    )
}

/// Every migration of every module.
pub fn all(root: &Path) -> Result<Vec<Migration>, String> {
    let mut migrations = Vec::new();
    for module in modules(root)? {
        let dir = Path::new("modules")
            .join(&module)
            .join("infrastructure/migrations");
        let entries = match fs::read_dir(root.join(&dir)) {
            Ok(entries) => entries,
            // A module that keeps no data has no migrations.
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            // Skipping it would pass the migrations that could not be read.
            Err(err) => return Err(format!("{}: {err}", dir.display())),
        };
        let mut files = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|err| format!("{}: {err}", dir.display()))?;
            let path = dir.join(entry.file_name());
            if path.extension().is_some_and(|ext| ext == "sql") {
                files.push(path);
            }
        }
        files.sort();
        migrations.extend(files.into_iter().map(|path| Migration {
            path,
            module: module.clone(),
        }));
    }
    Ok(migrations)
}

/// The migrations a change adds, those it edits, and the modules it removes
/// with theirs, compared with where it left `base`. Uncommitted and new files
/// count.
///
/// Nothing runs the migrations of a module that is gone, so no server refuses
/// to start over them. While anything is left of its folder, the module stays.
///
/// A migration that `base` has now, though it did not when the change left
/// it, is merged too: a pull request below this one, squashed or rebased
/// onto `base` since. A copy of it that differs is an edit, and the same
/// copy is no change.
pub fn changes(root: &Path, base: &str) -> Result<Changes, String> {
    let fork = git(root, &["merge-base", base, "HEAD"])?;
    let fork = fork.trim();
    let prefix = git(root, &["rev-parse", "--show-prefix"])?;
    let prefix = prefix.trim_end_matches('\n');
    let mut changes = Changes::default();
    for path in changed_files(root, base)? {
        let Some(module) = module_of(&path) else {
            continue;
        };
        let at = |commit: &str| format!("{commit}:{prefix}{}", path.display());
        if git(root, &["cat-file", "-e", &at(fork)]).is_ok() {
            if is_gone(root, &module) {
                changes.removed.entry(module).or_default().push(path);
            } else {
                changes.edited.push(path);
            }
            continue;
        }
        if !root.join(&path).exists() {
            continue;
        }
        match git(root, &["rev-parse", "--verify", "--quiet", &at(base)]) {
            Ok(merged) => {
                let file = path.to_string_lossy();
                let here = git(root, &["hash-object", "--", &file])?;
                if merged.trim() != here.trim() {
                    changes.edited.push(path);
                }
            }
            Err(_) => changes.added.push(Migration { path, module }),
        }
    }
    Ok(changes)
}

/// Whether nothing is left of `module`, not even a file or a link in its
/// place.
fn is_gone(root: &Path, module: &str) -> bool {
    fs::symlink_metadata(root.join("modules").join(module))
        .is_err_and(|err| err.kind() == std::io::ErrorKind::NotFound)
}

/// The module whose migration this is, if it is one.
pub fn module_of(path: &Path) -> Option<String> {
    let parts: Vec<&str> = path.iter().filter_map(|part| part.to_str()).collect();
    match parts.as_slice() {
        ["modules", module, "infrastructure", "migrations", file] if file.ends_with(".sql") => {
            Some((*module).to_owned())
        }
        _ => None,
    }
}

/// A finding on a merged migration, which cannot change to follow a rule
/// that is newer than it, nor take a comment that says why it is safe.
#[derive(Debug)]
pub struct Exception {
    /// The migration, as the check prints it.
    pub path: &'static str,
    /// How the finding starts.
    pub finding: &'static str,
    /// Why the migration may stay as it is.
    pub reason: &'static str,
}

/// The findings that [`lint_merged`] leaves out: what a rule finds in one of
/// Bento's own migrations that was merged before the rule was made. Listing
/// a new migration changes nothing: [`lint`] checks it, so it is fixed, or
/// says why it is safe.
pub const EXCEPTIONS: &[Exception] = &[Exception {
    path: "modules/access/infrastructure/migrations/\
           20261205234439_record_which_revision_wrote_a_built_in.sql",
    finding: "this locks `access.roles` while `access.policies` (line 12) stays locked",
    reason: "Each statement adds a nullable column to a small table, which takes no time once it \
             has the lock. The review of the migrations accepted it (#135, its M-3).",
}];

/// What [`lint`] finds in a migration that may be merged already, without
/// its [`EXCEPTIONS`]. In a project, a new one may be too: a package that it
/// takes over from Bento brings its own.
pub fn lint_merged(migration: &Migration, modules: &[String], sql: &str) -> Vec<Finding> {
    let findings = lint(&migration.module, modules, sql);
    without(EXCEPTIONS, &migration.path, findings)
}

fn without(exceptions: &[Exception], path: &Path, mut findings: Vec<Finding>) -> Vec<Finding> {
    findings.retain(|finding| {
        !exceptions.iter().any(|exception| {
            path == Path::new(exception.path) && finding.message.starts_with(exception.finding)
        })
    });
    findings
}

/// The rules each new migration of `module` must follow. `modules` names
/// every module, so that a reference to another's schema is caught.
pub fn lint(module: &str, modules: &[String], sql: &str) -> Vec<Finding> {
    let mut file = File {
        module,
        others: modules
            .iter()
            .filter(|other| *other != module)
            .map(String::as_str)
            .collect(),
        // sqlx's own test, to the byte.
        no_transaction: sql.starts_with("-- no-transaction"),
        created: BTreeSet::new(),
        views: BTreeSet::new(),
        constraints: BTreeSet::new(),
        blocked: Vec::new(),
        lock_timeout: false,
        asked_for_lock_timeout: false,
        findings: Vec::new(),
    };
    let statements = statements(sql);
    // sqlx sends a migration to Postgres as one message, and Postgres runs
    // the statements of one message in one transaction.
    if file.no_transaction
        && let Some(second) = statements.get(1)
    {
        file.report(
            second.line,
            "a `-- no-transaction` migration holds one statement. sqlx sends a migration as \
             one message, and Postgres runs the statements of one message in a transaction \
             all the same, where `CONCURRENTLY` fails. Put the statement that cannot run in a \
             transaction alone in a migration of its own.",
        );
    }
    for statement in &statements {
        file.check(statement);
    }
    file.findings
}

/// What the check knows about one migration as it reads it.
struct File<'a> {
    module: &'a str,
    others: Vec<&'a str>,
    no_transaction: bool,
    /// Tables and materialized views this migration creates: changing them
    /// blocks no one.
    created: BTreeSet<String>,
    /// Views this migration creates: locking them blocks no one, but a
    /// change made through one changes the table that it reads.
    views: BTreeSet<String>,
    /// Constraints this migration adds, by name.
    constraints: BTreeSet<String>,
    /// The existing tables that this migration locks against reads, each
    /// from the line beside it until the migration ends.
    blocked: Vec<(String, usize)>,
    lock_timeout: bool,
    asked_for_lock_timeout: bool,
    findings: Vec<Finding>,
}

impl File<'_> {
    fn check(&mut self, statement: &Statement) {
        if statement.safe.as_deref() == Some("") {
            self.report(
                statement.line,
                "`-- safe:` needs a reason after it: why this statement cannot break or block \
                 the release that is running.",
            );
        }
        let words = Words::new(&statement.tokens);
        self.check_schemas(statement, &words);
        if words.starts_with(&["SET"]) {
            self.set(statement, &words);
        } else if words.starts_with(&["CREATE"]) {
            self.create(statement, &words);
        } else if words.starts_with(&["ALTER", "TABLE"]) {
            self.alter_table(statement, &words);
        } else if words.starts_with(&["ALTER"]) && words.is_on_table() {
            self.change_on_table(statement, &words);
        } else if words.starts_with(&["DROP", "INDEX"]) {
            self.drop_index(statement, &words);
        } else if words.starts_with(&["DROP"]) || words.starts_with(&["TRUNCATE"]) {
            self.drop(statement, &words);
        } else if words.starts_with(&["RESET"]) {
            // `RESET lock_timeout` or `RESET ALL`: back to the server's
            // setting, which is no timeout unless someone configured one.
            if words.is(1, "LOCK_TIMEOUT") || words.is(1, "ALL") {
                self.lock_timeout = false;
            }
        } else if words.starts_with(&["UPDATE"]) || words.starts_with(&["DELETE"]) {
            self.backfill(statement, &words);
        } else if words.starts_with(&["WITH"]) {
            self.with(statement, &words);
        } else if words.starts_with(&["INSERT", "INTO"])
            && let Some(table) = words.get(2)
        {
            self.qualified(statement.line, table);
        }
        if words.starts_with(&["CREATE"]) || words.starts_with(&["ALTER"]) {
            self.references(statement, &words);
        }
    }

    /// A foreign key locks the table it references against writes until
    /// the migration ends, even when the table that holds the key is new.
    fn references(&mut self, statement: &Statement, words: &Words) {
        for at in 0..words.tokens.len() {
            if words.is(at, "REFERENCES")
                && let Some(table) = words.get(at + 1)
                && self.exists(table)
            {
                self.ask_for_lock_timeout(
                    statement.line,
                    &format!(
                        "a foreign key locks `{table}`, the table it references, against writes \
                         until the migration ends, even when the table that holds the key is new"
                    ),
                );
            }
        }
    }

    /// `SET LOCAL lock_timeout`, which ends with the migration's transaction.
    /// The timeout counts only while it is finite: zero, or `DEFAULT`, turns
    /// it off for the statements that follow.
    fn set(&mut self, statement: &Statement, words: &Words) {
        if !words.has("LOCK_TIMEOUT") {
            return;
        }
        if self.no_transaction {
            // Alone in its migration, or with the second statement that
            // `lint` reports: neither `SET LOCAL` nor a `RESET` can help.
            if !words.is(1, "LOCAL") {
                self.report(
                    statement.line,
                    "a plain `SET` lasts for the session, on a pooled connection that the \
                     server goes on using, and a `-- no-transaction` migration holds one \
                     statement, so nothing can reset it. `SET LOCAL` does nothing outside a \
                     transaction. Leave the lock timeout out: `CONCURRENTLY` takes a lock that \
                     reads and writes do not wait for, and needs none.",
                );
            }
            return;
        }
        if words.is(1, "LOCAL") {
            self.lock_timeout = bounded_timeout(statement, words);
        } else {
            self.report(
                statement.line,
                "a plain `SET` lasts after the migration's transaction, on a pooled connection \
                 that the server goes on using. Write `SET LOCAL lock_timeout = '5s';`.",
            );
        }
    }

    fn create(&mut self, statement: &Statement, words: &Words) {
        // What may come between `CREATE` and the kind of thing it creates.
        // Not `TEMP`: a temporary table, sequence or view lives in a schema
        // of the session's own, and Postgres refuses to name another.
        const MODIFIERS: [&str; 7] = [
            "OR",
            "REPLACE",
            "UNLOGGED",
            "UNIQUE",
            "CONSTRAINT",
            "RECURSIVE",
            "MATERIALIZED",
        ];
        // What else a migration may create, which lives in the module's
        // schema as its tables do.
        const KINDS: [&str; 6] = [
            "FUNCTION",
            "PROCEDURE",
            "TYPE",
            "DOMAIN",
            "SEQUENCE",
            "VIEW",
        ];
        let mut at = 1;
        while MODIFIERS.iter().any(|word| words.is(at, word)) {
            at += 1;
        }
        if words.is(at, "POLICY") {
            self.change_on_table(statement, words);
        } else if words.is(at, "TABLE") {
            at += 1;
            // `IF NOT EXISTS` skips a table that exists, so the table may
            // be an old one that the running release uses.
            let conditional = words.is(at, "IF");
            if conditional {
                at += 3;
            }
            if let Some(table) = words.get(at) {
                self.qualified(statement.line, table);
                if !conditional {
                    self.created.insert(table.to_owned());
                }
                self.primary_key(statement, words, table, at + 1);
            }
        } else if words.is(at, "INDEX") {
            self.create_index(statement, words, at);
        } else if words.is(at, "TRIGGER") {
            // Blocks writes to its table while it is created.
            let Some(table) = words.position("ON").and_then(|on| words.get(on + 1)) else {
                return;
            };
            self.qualified(statement.line, table);
            if self.exists(table) {
                self.needs_lock_timeout(statement.line, table);
            }
        } else if words.is(at, "RULE") {
            // `RULE <name> AS ON <event> TO <table>`, read by position, since
            // a quoted name may read as `ON` or `TO`. It blocks every read
            // and write of its table until the migration ends.
            if !(words.is(at + 2, "AS") && words.is(at + 3, "ON") && words.is(at + 5, "TO")) {
                return;
            }
            let Some(table) = words.get(at + 6) else {
                return;
            };
            self.qualified(statement.line, table);
            if self.exists(table) {
                self.blocks_reads(statement, table);
            }
        } else if KINDS.iter().any(|kind| words.is(at, kind)) {
            let view = words.is(at, "VIEW");
            let materialized = words.is(at - 1, "MATERIALIZED");
            at += 1;
            // With either, the view may be an old one, as a table may.
            let conditional = words.is(at, "IF") || words.is(1, "OR");
            if words.is(at, "IF") {
                at += 3;
            }
            if let Some(name) = words.get(at) {
                self.created_in_own_schema(statement.line, name);
                if materialized && !conditional {
                    self.created.insert(name.to_owned());
                } else if view && !conditional {
                    self.views.insert(name.to_owned());
                }
            }
        }
    }

    /// Every table's primary key is made of UUIDs (ADR 0028): its own `id`,
    /// or, for a table that links two others, the pair of their ids. `open`
    /// is where the table's columns start.
    fn primary_key(&mut self, statement: &Statement, words: &Words, table: &str, open: usize) {
        // `AS SELECT`, `OF <type>` and `PARTITION OF` list no columns.
        if !words.is(open, "(") {
            return;
        }
        let mut types = BTreeMap::new();
        let mut key = None;
        for item in words.items(open) {
            let at = if item.is(0, "CONSTRAINT") { 2 } else { 0 };
            if item.is(at, "PRIMARY") && item.is(at + 1, "KEY") {
                key = Some(item.names(at + 2));
            } else if item.is(at, "LIKE") {
                // The columns are another table's. So is its key, checked
                // where that table was made, with `INCLUDING INDEXES` or
                // `INCLUDING ALL`; a plain `LIKE` copies none.
                let mut option = at + 2;
                let mut copies_key = false;
                while item.is(option, "INCLUDING") || item.is(option, "EXCLUDING") {
                    if item.is(option + 1, "INDEXES") || item.is(option + 1, "ALL") {
                        copies_key = item.is(option, "INCLUDING");
                    }
                    option += 2;
                }
                if copies_key {
                    return;
                }
            } else if at == 0
                && !["UNIQUE", "CHECK", "FOREIGN", "EXCLUDE"]
                    .iter()
                    .any(|word| item.is(0, word))
                && let (Some(column), Some(kind)) = (item.get(0), item.get(1))
            {
                let column = column.to_lowercase();
                if item.has_sequence(&["PRIMARY", "KEY"]) {
                    key = Some(vec![column.clone()]);
                }
                types.insert(column, kind.to_lowercase());
            }
        }
        let advice = "Give it `id UUID PRIMARY KEY`, a version 7 UUID from `Uuid::now_v7()`, \
                      and make what callers look a row up by, such as a name or a hash, \
                      `NOT NULL UNIQUE` beside it. A table that links two others is keyed by \
                      the pair of their ids (ADR 0028).";
        let Some(key) = key else {
            self.report(
                statement.line,
                &format!("`{table}` has no primary key. {advice}"),
            );
            return;
        };
        for column in key {
            if let Some(kind) = types.get(&column)
                && kind != "uuid"
            {
                self.report(
                    statement.line,
                    &format!(
                        "the primary key of `{table}` holds `{column}`, a `{kind}`, and every \
                         primary key is made of UUIDs. {advice}"
                    ),
                );
            }
        }
    }

    fn create_index(&mut self, statement: &Statement, words: &Words, at: usize) {
        let concurrently = words.is(at + 1, "CONCURRENTLY");
        let Some(on) = words.position("ON") else {
            return;
        };
        let table = if words.is(on + 1, "ONLY") {
            words.get(on + 2)
        } else {
            words.get(on + 1)
        };
        let Some(table) = table else {
            return;
        };
        self.qualified(statement.line, table);
        if !concurrently {
            if self.exists(table) {
                self.needs_lock_timeout(statement.line, table);
                self.unless_safe(
                    statement,
                    &format!(
                        "`CREATE INDEX` on `{table}`, a table that exists already, blocks every \
                         write to it until the index is built. Use `CREATE INDEX CONCURRENTLY`, \
                         alone in a migration whose first line is `-- no-transaction`."
                    ),
                );
            }
            return;
        }
        // CONCURRENTLY takes a lock that reads and writes do not wait for,
        // so it needs no lock timeout.
        if !self.no_transaction {
            self.not_in_a_transaction(statement.line);
        }
        if words.has_sequence(&["IF", "NOT", "EXISTS"]) {
            self.unless_safe(
                statement,
                "a `CREATE INDEX CONCURRENTLY` that fails leaves an invalid index behind, and \
                 `IF NOT EXISTS` would skip it when the migration runs again: the migration \
                 would succeed with an index that Postgres never uses. Leave `IF NOT EXISTS` \
                 out, so that the next run fails until someone drops the invalid index.",
            );
        }
    }

    fn drop_index(&mut self, statement: &Statement, words: &Words) {
        let concurrently = words.is(2, "CONCURRENTLY");
        let mut at = if concurrently { 3 } else { 2 };
        if words.is(at, "IF") {
            at += 2;
        }
        if let Some(index) = words.get(at) {
            self.qualified(statement.line, index);
            if !concurrently {
                self.needs_lock_timeout(statement.line, index);
            }
        }
        if concurrently {
            if !self.no_transaction {
                self.not_in_a_transaction(statement.line);
            }
        } else {
            self.unless_safe(
                statement,
                "`DROP INDEX` blocks every query on its table until it ends. Use `DROP INDEX \
                 CONCURRENTLY`, alone in a migration whose first line is `-- no-transaction`.",
            );
        }
    }

    /// `DROP TABLE`, `DROP SCHEMA`, `TRUNCATE` and the like: the running
    /// release may still use what they remove.
    fn drop(&mut self, statement: &Statement, words: &Words) {
        let kind = if words.starts_with(&["TRUNCATE"]) {
            "TRUNCATE"
        } else {
            "DROP"
        };
        let mut at = 1;
        if words.is(at, "TABLE") {
            at += 1;
        } else if kind == "DROP" {
            // DROP SCHEMA, TYPE, VIEW, FUNCTION, SEQUENCE...
            let what = words.get(1).unwrap_or_default().to_uppercase();
            if words.is_on_table() {
                self.change_on_table(statement, words);
            }
            self.unless_safe(
                statement,
                &format!(
                    "`DROP {what}` removes something that the running release may still use. \
                     Drop it only in a release after the one whose code stopped using it, and \
                     say so above the statement: `-- safe: <that release> stopped using it`."
                ),
            );
            return;
        }
        // `DROP TABLE a, b` and `TRUNCATE a, ONLY b *` lock and empty them all.
        for table in words.tables(at) {
            self.qualified(statement.line, table);
            if !self.exists(table) {
                continue;
            }
            self.blocks_reads(statement, table);
            self.unless_safe(
                statement,
                &format!(
                    "`{kind}` of `{table}` removes data that the running release may still read \
                     or write. Do it only in a release after the one whose code stopped using \
                     the table, and say so above the statement: `-- safe: <that release> \
                     stopped using it`."
                ),
            );
        }
    }

    /// `ALTER` and `DROP` of a trigger, a rule or a policy, and `CREATE
    /// POLICY`, each `[IF EXISTS] <name> ON <table>`, read by position, since
    /// a quoted name may read as `ON`, or as `IF`. Each blocks every read and
    /// write of its table until the migration ends, as creating a rule does.
    fn change_on_table(&mut self, statement: &Statement, words: &Words) {
        let mut at = 2;
        if words.is(at, "IF") && words.is(at + 1, "EXISTS") {
            at += 2;
        }
        if !words.is(at + 1, "ON") {
            return;
        }
        let Some(table) = words.get(at + 2) else {
            return;
        };
        self.qualified(statement.line, table);
        if self.exists(table) {
            self.blocks_reads(statement, table);
        }
    }

    /// `UPDATE` and `DELETE`: a backfill in the migration's transaction.
    fn backfill(&mut self, statement: &Statement, words: &Words) {
        let mut at = if words.starts_with(&["DELETE"]) { 2 } else { 1 };
        if words.is(at, "ONLY") {
            at += 1;
        }
        let Some(table) = words.get(at) else {
            return;
        };
        self.qualified(statement.line, table);
        if self.exists(table) {
            let verb = words.get(0).unwrap_or_default().to_uppercase();
            self.unless_safe(
                statement,
                &format!(
                    "`{verb}` of `{table}`, a table that exists already, locks every row it \
                     touches until the migration ends, while the release serves. Change many \
                     rows in batches, from a job or a command, not in a migration. For a few \
                     rows, say so above the statement: `-- safe: <why there are few>`."
                ),
            );
        }
    }

    /// A `WITH` statement changes data when its main statement, or one of
    /// its queries, is an `UPDATE`, `DELETE` or `INSERT`. `SELECT … FOR
    /// UPDATE` and `ON DELETE` change nothing, and `ON CONFLICT DO UPDATE`
    /// belongs to its `INSERT`.
    fn with(&mut self, statement: &Statement, words: &Words) {
        for at in 0..words.tokens.len() {
            let after_lock_or_conflict = at > 0
                && ["FOR", "KEY", "DO", "ON"]
                    .iter()
                    .any(|k| words.is(at - 1, k));
            let update = words.is(at, "UPDATE") && !after_lock_or_conflict;
            let delete = words.is(at, "DELETE") && words.is(at + 1, "FROM");
            if update || delete {
                self.backfill(statement, &Words::new(&words.tokens[at..]));
            } else if words.is(at, "INSERT")
                && words.is(at + 1, "INTO")
                && let Some(table) = words.get(at + 2)
            {
                self.qualified(statement.line, table);
            }
        }
    }

    fn alter_table(&mut self, statement: &Statement, words: &Words) {
        let Some((table, actions)) = words.altered_table() else {
            return;
        };
        self.qualified(statement.line, table);
        let existing = self.exists(table);
        if existing && actions.iter().any(Words::blocks_reads) {
            self.blocks_reads(statement, table);
        } else if existing {
            self.needs_lock_timeout(statement.line, table);
        }
        for action in actions {
            self.alter_action(statement, table, existing, &action);
        }
    }

    fn alter_action(&mut self, statement: &Statement, table: &str, existing: bool, action: &Words) {
        if action.starts_with(&["ADD"]) {
            let mut at = 1;
            let constraint = if action.is(1, "CONSTRAINT") {
                if let Some(name) = action.get(2) {
                    self.constraints.insert(name.to_owned());
                }
                at = 3;
                true
            } else {
                ["CHECK", "FOREIGN", "UNIQUE", "PRIMARY", "EXCLUDE"]
                    .iter()
                    .any(|kind| action.is(1, kind))
            };
            if !existing {
                return;
            }
            if constraint {
                self.add_constraint(statement, table, action, at);
            } else {
                self.add_column(statement, table, action);
            }
            return;
        }
        // A constraint this migration added keeps its rule under a new name:
        // validating it still waits for a later migration.
        if action.starts_with(&["RENAME", "CONSTRAINT"])
            && let (Some(old), Some(new)) = (action.get(2), action.get(4))
            && self.constraints.remove(old)
        {
            self.constraints.insert(new.to_owned());
        }
        if action.starts_with(&["RENAME", "TO"])
            && let Some(new) = action.get(2)
        {
            self.renamed(table, new);
        }
        if !existing {
            return;
        }
        if action.starts_with(&["DROP"]) {
            if action.is(1, "CONSTRAINT") {
                let name = if action.is(2, "IF") {
                    action.get(4)
                } else {
                    action.get(2)
                };
                if name.is_some_and(|name| !self.constraints.contains(name)) {
                    self.unless_safe(
                        statement,
                        &format!(
                            "dropping a constraint of `{table}` may break the running release: \
                             a primary key or unique constraint is the index that its lookups \
                             and `ON CONFLICT` need, and a check or foreign key keeps out the \
                             rows its code does not expect. Drop it only when no release that \
                             runs relies on it, such as a `CHECK (… IS NOT NULL)` that `SET NOT \
                             NULL` replaced, and say so above the statement."
                        ),
                    );
                }
            } else {
                self.contract(statement, table, "dropping a column");
            }
        } else if action.starts_with(&["RENAME"]) {
            if !action.is(1, "CONSTRAINT") {
                self.unless_safe(
                    statement,
                    &format!(
                        "renaming `{table}` or one of its columns breaks the running release, \
                         which still uses the old name. Add the new column, write to both, \
                         backfill, read the new one, and drop the old one in a later release."
                    ),
                );
            }
        } else if action.starts_with(&["ALTER"]) {
            if action.has("TYPE") {
                self.unless_safe(
                    statement,
                    &format!(
                        "changing a column's type rewrites `{table}` while it blocks every \
                         query on it, unless Postgres can keep the stored values as they are \
                         (`varchar(n)` to `text`, for one), and the running release may not \
                         handle the new type. Add a column of the new type, write to both, \
                         backfill, read the new one, and drop the old one in a later release."
                    ),
                );
            } else if action.has_sequence(&["SET", "NOT", "NULL"]) {
                self.unless_safe(
                    statement,
                    &format!(
                        "`SET NOT NULL` reads every row of `{table}` while it blocks every \
                         query on it, and fails the running release's inserts that leave the \
                         column out. Once the release that runs always sets it: add `CHECK \
                         (<column> IS NOT NULL) NOT VALID`, validate it in a later migration, \
                         and then `SET NOT NULL`, which trusts the valid constraint instead of \
                         reading the rows."
                    ),
                );
            } else if action.has_sequence(&["DROP", "DEFAULT"]) {
                self.contract(statement, table, "dropping a column's default");
            }
        } else if action.starts_with(&["SET"]) {
            if ["SCHEMA", "TABLESPACE", "LOGGED", "UNLOGGED", "WITHOUT"]
                .iter()
                .any(|what| action.is(1, what))
            {
                let what = action.get(1).unwrap_or_default().to_uppercase();
                self.unless_safe(
                    statement,
                    &format!(
                        "`SET {what}` rewrites or moves `{table}`, and blocks every query on it \
                         meanwhile."
                    ),
                );
            }
        } else if action.starts_with(&["VALIDATE"]) {
            let name = action.get(2).unwrap_or_default();
            if self.constraints.contains(name) {
                self.report(
                    statement.line,
                    &format!(
                        "`VALIDATE CONSTRAINT {name}` runs in the transaction that added the \
                         constraint, so the lock taken to add it is held while every row is \
                         checked. Validate it in a later migration."
                    ),
                );
            }
        }
    }

    fn add_constraint(
        &mut self,
        statement: &Statement,
        table: &str,
        action: &Words,
        kind_at: usize,
    ) {
        let kind = action.get(kind_at).unwrap_or_default().to_uppercase();
        match kind.as_str() {
            "CHECK" | "FOREIGN" if !action.is_not("VALID") => {
                let kind = if kind == "CHECK" {
                    "CHECK"
                } else {
                    "FOREIGN KEY"
                };
                self.unless_safe(
                    statement,
                    &format!(
                        "adding a `{kind}` constraint to `{table}` checks every row while it \
                         blocks writes. Add it `NOT VALID`, then `VALIDATE CONSTRAINT` in a \
                         later migration."
                    ),
                );
            }
            "UNIQUE" | "PRIMARY" if !action.has_sequence(&["USING", "INDEX"]) => {
                let kind = if kind == "UNIQUE" {
                    "UNIQUE"
                } else {
                    "PRIMARY KEY"
                };
                let not_null = if kind == "PRIMARY KEY" {
                    " Make its columns `NOT NULL` first, as for `SET NOT NULL`."
                } else {
                    ""
                };
                self.unless_safe(
                    statement,
                    &format!(
                        "a `{kind}` constraint builds its index while it blocks writes to \
                         `{table}`. Build the index first with `CREATE UNIQUE INDEX \
                         CONCURRENTLY`, in a migration of its own, then `ADD CONSTRAINT … {kind} \
                         USING INDEX`.{not_null}"
                    ),
                );
            }
            "PRIMARY" => {
                self.unless_safe(
                    statement,
                    &format!(
                        "`PRIMARY KEY USING INDEX` sets each of its columns `NOT NULL`, and for \
                         a column that is not `NOT NULL` already, that reads every row of \
                         `{table}` while it blocks every query on it. Make the columns `NOT \
                         NULL` first: `CHECK (<column> IS NOT NULL) NOT VALID`, validated in a \
                         later migration, then `SET NOT NULL`. Then say so above this \
                         statement: `-- safe: <columns> are NOT NULL already`."
                    ),
                );
            }
            "EXCLUDE" => {
                self.unless_safe(
                    statement,
                    &format!(
                        "an `EXCLUDE` constraint builds its index while it blocks writes to \
                         `{table}`."
                    ),
                );
            }
            _ => {}
        }
    }

    fn add_column(&mut self, statement: &Statement, table: &str, action: &Words) {
        if action.has("CHECK") {
            self.unless_safe(
                statement,
                &format!(
                    "a column added with a `CHECK` is checked against every row while it \
                     blocks every query on `{table}`. Add the column, then the constraint \
                     `NOT VALID`, and validate it in a later migration."
                ),
            );
        }
        if action.has_sequence(&["NOT", "NULL"]) && !action.has_value_default() {
            self.unless_safe(
                statement,
                &format!(
                    "a `NOT NULL` column without a `DEFAULT`, or with `DEFAULT NULL`, cannot be \
                     added to `{table}` once it has rows, and the running release's inserts do not set it. Add it \
                     nullable, or with a constant `DEFAULT`, and make it `NOT NULL` in a later \
                     release."
                ),
            );
        }
        if action.has("UNIQUE") || action.has_sequence(&["PRIMARY", "KEY"]) {
            self.unless_safe(
                statement,
                &format!(
                    "a column added with `UNIQUE` or `PRIMARY KEY` builds its index while it \
                     blocks writes to `{table}`. Add the column, then build a unique index \
                     concurrently in a migration of its own."
                ),
            );
        }
        if action.has("REFERENCES") {
            self.unless_safe(
                statement,
                &format!(
                    "a column added with `REFERENCES` is checked against every row while it \
                     blocks writes to `{table}`. Add the column, then the constraint `NOT \
                     VALID`, and validate it in a later migration."
                ),
            );
        }
        let rewrites = action.default_calls().iter().any(|call| {
            [
                "gen_random_uuid",
                "uuidv4",
                "uuidv7",
                "random",
                "clock_timestamp",
                "timeofday",
                "nextval",
            ]
            .contains(&call.as_str())
        }) || ["SERIAL", "BIGSERIAL", "SMALLSERIAL", "IDENTITY", "STORED"]
            .iter()
            .any(|word| action.has(word));
        if rewrites {
            self.unless_safe(
                statement,
                &format!(
                    "this column's value is computed for every existing row, so adding it \
                     rewrites `{table}` while it blocks every query. Add the column without the \
                     default, set the default in a statement of its own, and backfill in \
                     batches."
                ),
            );
        }
    }

    fn contract(&mut self, statement: &Statement, table: &str, what: &str) {
        self.unless_safe(
            statement,
            &format!(
                "{what} on `{table}` breaks the running release, which may still use it. Do it \
                 only in a release after the one whose code stopped needing it, and say so above \
                 the statement: `-- safe: <that release> stopped using it`."
            ),
        );
    }

    fn not_in_a_transaction(&mut self, line: usize) {
        self.report(
            line,
            "`CONCURRENTLY` cannot run in a transaction. Make `-- no-transaction` the \
             migration's first line, and keep the statement alone in it.",
        );
    }

    fn needs_lock_timeout(&mut self, line: usize, table: &str) {
        if !self.views.contains(table) {
            self.ask_for_lock_timeout(line, &format!("this locks `{table}`, which exists already"));
        }
    }

    /// The statement takes `ACCESS EXCLUSIVE` on `table`, which exists
    /// already: no query reads the table until the migration ends. So it
    /// needs a lock timeout, and a migration takes that lock on one table:
    /// while it waits for a second, the first stays locked, for longer than
    /// the timeout allows (ADR 0119).
    fn blocks_reads(&mut self, statement: &Statement, table: &str) {
        self.needs_lock_timeout(statement.line, table);
        if self.views.contains(table) || self.blocked.iter().any(|(it, _)| it == table) {
            return;
        }
        // A drop has a `-- safe:` of its own, which says nothing of the wait.
        if !self.blocked.is_empty() && !statement.safe_to_wait {
            let locked = self.blocked.iter();
            let locked: Vec<String> = locked
                .map(|(table, line)| format!("`{table}` (line {line})"))
                .collect();
            let (stay, them, both) = if locked.len() == 1 {
                ("stays", "it", "both")
            } else {
                ("stay", "them", "all")
            };
            let message = format!(
                "this locks `{table}` while {} {stay} locked until the migration commits, so \
                 queries on {them} can wait out {both} lock timeouts. Change each table in a \
                 migration of its own, each with `SET LOCAL lock_timeout = '5s';`. If a person \
                 has judged that those queries may wait, say why above the statement: `-- safe \
                 to wait: <reason>`.",
                locked.join(" and ")
            );
            self.report(statement.line, &message);
        }
        self.blocked.push((table.to_owned(), statement.line));
    }

    /// `table` is the same one under its `new` name: this migration made it,
    /// or locks it, already.
    fn renamed(&mut self, table: &str, new: &str) {
        let new = match table.rsplit_once('.') {
            Some((schema, _)) => format!("{schema}.{new}"),
            None => new.to_owned(),
        };
        if self.created.remove(table) {
            self.created.insert(new.clone());
        }
        for (blocked, _) in &mut self.blocked {
            if blocked == table {
                blocked.clone_from(&new);
            }
        }
    }

    /// Reports, once, that `lock` needs a lock timeout before it.
    fn ask_for_lock_timeout(&mut self, line: usize, lock: &str) {
        if self.lock_timeout || self.asked_for_lock_timeout {
            return;
        }
        self.asked_for_lock_timeout = true;
        let fix = if self.no_transaction {
            "A `-- no-transaction` migration holds one statement, so it cannot set one: take \
             `-- no-transaction` away, since only statements that cannot run in a transaction \
             need it, and start the migration with `SET LOCAL lock_timeout = '5s';`."
        } else {
            "Start the migration with `SET LOCAL lock_timeout = '5s';`."
        };
        self.report(
            line,
            &format!(
                "{lock}. No lock timeout is set: while it waits for a long transaction to \
                 release the table, every query that its lock would block waits behind it. {fix}"
            ),
        );
    }

    /// A table this migration did not create.
    fn exists(&self, table: &str) -> bool {
        !self.created.contains(table)
    }

    /// Names a table or index as `<module>.<name>`.
    fn qualified(&mut self, line: usize, name: &str) {
        self.in_own_schema(line, name, "each module's tables live in its own schema.");
    }

    /// Names a function, procedure, type, domain, sequence or view that the
    /// migration creates as `<module>.<name>`. Without a schema, Postgres
    /// puts it in the first schema of `search_path` that exists: `public`,
    /// by default, which every module on the database shares.
    fn created_in_own_schema(&mut self, line: usize, name: &str) {
        self.in_own_schema(
            line,
            name,
            "what a module creates lives in its own schema, never in `public`, which every \
             module shares.",
        );
    }

    /// Reports `name` unless it is `<module>.<name>`, saying `why` it must be.
    fn in_own_schema(&mut self, line: usize, name: &str, why: &str) {
        match name.split_once('.') {
            Some((schema, _)) if schema == self.module => {}
            // Reported by check_schemas.
            Some((schema, _)) if self.others.contains(&schema) => {}
            _ => {
                let module = self.module;
                let mut short = name.rsplit('.').next().unwrap_or_default();
                // `"users.touch"` in quotes is one name, and `touch"` its end.
                if !short.starts_with('"') {
                    short = short.trim_end_matches('"');
                }
                self.report(
                    line,
                    &format!(
                        "`{name}` is not in the {module} schema. Name it `{module}.{short}`: {why}"
                    ),
                );
            }
        }
    }

    /// No statement may name another module's schema, and neither may the
    /// body of a function, a procedure or a `DO` block, which Postgres runs
    /// as SQL ([`bodies`]). A body is read as statements are, for its words:
    /// its comments and strings are text, and a name built at run time goes
    /// unseen. Its lines count from its own start, so a finding names the
    /// statement's.
    fn check_schemas(&mut self, statement: &Statement, words: &Words) {
        let bodies: Vec<Statement> = bodies(statement, words)
            .into_iter()
            .flat_map(statements)
            .collect();
        let other = std::iter::once(statement)
            .chain(&bodies)
            .flat_map(|statement| &statement.tokens)
            .find_map(|token| {
                let (schema, rest) = token.split_once('.')?;
                (!rest.is_empty() && self.others.contains(&schema)).then_some(schema)
            });
        if let Some(schema) = other {
            self.report(
                statement.line,
                &format!(
                    "`{schema}` is the {schema} module's schema. A module's migrations change \
                     only its own schema: another module's data is reached through its \
                     contracts, never in SQL."
                ),
            );
        }
    }

    /// A finding, unless a `-- safe:` comment with a reason vouches for
    /// the statement.
    fn unless_safe(&mut self, statement: &Statement, message: &str) {
        if statement
            .safe
            .as_deref()
            .is_some_and(|reason| !reason.is_empty())
        {
            return;
        }
        self.report(
            statement.line,
            &format!(
                "{message} If a person has judged it safe, say why above the statement: \
                 `-- safe: <reason>`."
            ),
        );
    }

    fn report(&mut self, line: usize, message: &str) {
        self.findings.push(Finding {
            line,
            message: message.to_owned(),
        });
    }
}

/// One SQL statement, without its comments.
#[derive(Debug)]
struct Statement {
    /// The line its first word is on, counted from 1.
    line: usize,
    /// Its words and punctuation. Words are in lower case, as Postgres folds
    /// them, but a quoted name keeps its case, and its quotes too when it
    /// holds what no other name may, such as the dot of `"users.touch"`,
    /// which names no schema. Schema-qualified names are one word, spaces
    /// around the dot or not, and each quoted string is a single `'`.
    tokens: Vec<String>,
    /// What each quoted string holds, in order.
    literals: Vec<String>,
    /// Whether it creates a function or a procedure whose body is in SQL's
    /// own form, `BEGIN ATOMIC … END`, which its tokens hold.
    atomic: bool,
    /// The reason in a `-- safe: <reason>` comment above or inside it.
    safe: Option<String>,
    /// Whether a `-- safe to wait: <reason>` comment there gives one.
    safe_to_wait: bool,
}

/// Splits a migration into statements, skipping comments and the inside of
/// quoted strings, where a `;` ends nothing. In a body in SQL's own form,
/// `BEGIN ATOMIC … END`, a `;` ends one of the body's statements: Postgres
/// reads the body as part of the statement that creates the function or
/// procedure. In parentheses, as psql reads them, a `;` ends nothing either:
/// it separates a rule's actions, `DO ALSO (…; …)`, which Postgres reads as
/// part of the `CREATE RULE`. A `)` that closes no `(` is ignored, as psql
/// ignores it, so that it hides no statement after it.
fn statements(sql: &str) -> Vec<Statement> {
    let chars: Vec<char> = sql.chars().collect();
    let mut statements = Vec::new();
    let mut tokens: Vec<String> = Vec::new();
    let mut literals: Vec<String> = Vec::new();
    let mut word = String::new();
    let mut body = Body::default();
    let mut safe = None;
    let mut safe_to_wait = false;
    let mut first_line = None;
    let mut line = 1;
    let mut at = 0;

    let end_word = |word: &mut String, tokens: &mut Vec<String>, body: &mut Body| {
        if !word.is_empty() {
            body.read(word, tokens);
            tokens.push(std::mem::take(word));
        }
        body.quoted = false;
    };

    while at < chars.len() {
        let c = chars[at];
        let next = chars.get(at + 1).copied();
        if c == '-' && next == Some('-') {
            end_word(&mut word, &mut tokens, &mut body);
            let end = chars[at..]
                .iter()
                .position(|c| matches!(c, '\n' | '\r'))
                .map_or(chars.len(), |offset| at + offset);
            let comment: String = chars[at + 2..end].iter().collect();
            let comment = comment.trim();
            if let Some(reason) = comment.strip_prefix("safe:") {
                safe = Some(reason.trim().to_owned());
            } else if let Some(reason) = comment.strip_prefix("safe to wait:") {
                safe_to_wait = !reason.trim().is_empty();
            }
            at = end;
        } else if c == '/' && next == Some('*') {
            end_word(&mut word, &mut tokens, &mut body);
            let mut depth = 0;
            while at < chars.len() {
                if chars[at] == '/' && chars.get(at + 1) == Some(&'*') {
                    depth += 1;
                    at += 2;
                } else if chars[at] == '*' && chars.get(at + 1) == Some(&'/') {
                    depth -= 1;
                    at += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    if chars[at] == '\n' {
                        line += 1;
                    }
                    at += 1;
                }
            }
        } else if c == '\'' {
            let escapes = !body.quoted && word.eq_ignore_ascii_case("E");
            if escapes {
                word.clear();
            }
            end_word(&mut word, &mut tokens, &mut body);
            first_line.get_or_insert(line);
            at += 1;
            let mut literal = String::new();
            while at < chars.len() {
                let rest = &chars[at + 1..];
                let read = match chars[at] {
                    '\\' if escapes => {
                        let (c, length) = escaped(rest);
                        literal.extend(c);
                        1 + length
                    }
                    '\'' if rest.first() == Some(&'\'') => {
                        literal.push('\'');
                        2
                    }
                    '\'' => match goes_on(rest) {
                        Some(length) => 1 + length,
                        None => break,
                    },
                    c => {
                        literal.push(c);
                        1
                    }
                };
                line += chars[at..]
                    .iter()
                    .take(read)
                    .filter(|&&c| c == '\n')
                    .count();
                at += read;
            }
            at += 1;
            tokens.push("'".to_owned());
            literals.push(literal);
        } else if c == '"' {
            // A quoted name is a word of its own, without its quotes, but
            // for the names that a dot joins to it.
            if !word.ends_with('.') {
                end_word(&mut word, &mut tokens, &mut body);
            }
            body.quoted = true;
            first_line.get_or_insert(line);
            let mut end = at + 1;
            while end < chars.len() && (chars[end] != '"' || chars.get(end + 1) == Some(&'"')) {
                end += if chars[end] == '"' { 2 } else { 1 };
            }
            let name: String = chars[at + 1..end.min(chars.len())].iter().collect();
            line += name.matches('\n').count();
            if name.chars().all(in_name) {
                word.push_str(&name);
            } else {
                word.push('"');
                word.push_str(&name);
                word.push('"');
            }
            at = end + 1;
            if chars.get(at) != Some(&'.') {
                end_word(&mut word, &mut tokens, &mut body);
            }
        } else if c == '$' && word.is_empty() && dollar_tag(&chars[at..]).is_some() {
            let tag = dollar_tag(&chars[at..]).unwrap_or_default();
            first_line.get_or_insert(line);
            at += tag.len();
            let closing: Vec<char> = tag.chars().collect();
            let mut literal = String::new();
            while at < chars.len() && !chars[at..].starts_with(&closing) {
                if chars[at] == '\n' {
                    line += 1;
                }
                literal.push(chars[at]);
                at += 1;
            }
            at += closing.len();
            tokens.push("'".to_owned());
            literals.push(literal);
        } else if c == ';' {
            end_word(&mut word, &mut tokens, &mut body);
            if body.open || body.depth > 0 {
                // It ends one of the body's statements, or one of a rule's
                // actions.
                tokens.push(";".to_owned());
            } else {
                if let Some(first) = first_line.take() {
                    statements.push(Statement {
                        line: first,
                        tokens: join_qualified(std::mem::take(&mut tokens)),
                        literals: std::mem::take(&mut literals),
                        atomic: body.atomic,
                        safe: safe.take(),
                        safe_to_wait,
                    });
                }
                tokens.clear();
                literals.clear();
                body = Body::default();
                safe = None;
                safe_to_wait = false;
            }
            at += 1;
        } else if c.is_whitespace() {
            end_word(&mut word, &mut tokens, &mut body);
            if c == '\n' {
                line += 1;
            }
            at += 1;
        } else if in_name(c) || c == '.' {
            first_line.get_or_insert(line);
            // Postgres folds unquoted names to lower case, ASCII only.
            word.push(c.to_ascii_lowercase());
            at += 1;
        } else {
            end_word(&mut word, &mut tokens, &mut body);
            first_line.get_or_insert(line);
            match c {
                '(' => body.depth += 1,
                ')' => body.depth = body.depth.saturating_sub(1),
                _ => {}
            }
            tokens.push(c.to_string());
            at += 1;
        }
    }
    end_word(&mut word, &mut tokens, &mut body);
    if let Some(first) = first_line {
        statements.push(Statement {
            line: first,
            tokens: join_qualified(tokens),
            literals,
            atomic: body.atomic,
            safe,
            safe_to_wait,
        });
    }
    statements
}

/// Whether a name may hold `c` without quotes.
fn in_name(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

/// What `statements` knows, as it reads a statement, of the body in SQL's
/// own form that a function or a procedure may have: `BEGIN ATOMIC`,
/// statements that each end with `;`, and `END`.
#[derive(Default)]
struct Body {
    /// The parentheses open where `statements` reads.
    depth: usize,
    /// Whether the word being read is, or holds, a quoted name, such as
    /// `"end"`: a name, never a keyword.
    quoted: bool,
    /// Whether the last word read was the keyword `BEGIN`.
    begin: bool,
    /// Whether the last word read opened the body.
    opened: bool,
    /// Whether the statement has such a body.
    atomic: bool,
    /// Whether the body is open, so that a `;` ends one of its statements.
    open: bool,
}

impl Body {
    /// Reads `word`, which comes after `tokens` in the statement.
    fn read(&mut self, word: &str, tokens: &[String]) {
        // A word after a name's dot, such as `end` in `r . end`, is a
        // column's name. The dot of a number, such as `1.`, is not a name's.
        let after_dot = tokens.last().is_some_and(|last| {
            last.ends_with('.') && !last.starts_with(|c: char| c.is_ascii_digit())
        });
        let keyword = !self.quoted && !after_dot;
        let after_begin = std::mem::replace(&mut self.begin, keyword && word == "begin");
        let after_opening = std::mem::replace(&mut self.opened, false);
        if !keyword {
            return;
        }
        // Punctuation or a string between the two, as in `begin + atomic`,
        // or parentheses around them, as a parameter `begin` of a type
        // `atomic` has, make them names.
        let after_begin =
            after_begin && self.depth == 0 && tokens.last().is_some_and(|last| last == "begin");
        match word {
            // Postgres refuses to create a function or a procedure in such a
            // body, so a `begin atomic` in it is a column, `begin`, with its
            // alias: it opens nothing.
            "atomic" if after_begin && !self.open && Words::new(tokens).creates_routine() => {
                self.atomic = true;
                self.open = true;
                self.opened = true;
            }
            // The body's own `END` follows the `;` of its last statement, or
            // closes it as soon as it opens. Any other `end` in it closes a
            // `CASE`, or is a column's label, `AS end` or bare, as `case` may
            // be one too: counting `CASE`s would miss a label.
            "end"
                if self.open
                    && (after_opening || tokens.last().is_some_and(|last| last == ";")) =>
            {
                self.open = false;
            }
            _ => {}
        }
    }
}

/// The quoted strings of `statement` that Postgres runs as SQL: the body of
/// a function or a procedure, the string after `AS`, wherever `AS` stands,
/// and a `DO` block's, the one that names no language. A default, a setting
/// or a language in quotes is a value. A body in SQL's own form, `RETURN …`
/// or `BEGIN ATOMIC … END`, is the statement's words already, and its
/// strings are text.
fn bodies<'s>(statement: &'s Statement, words: &Words) -> Vec<&'s str> {
    let routine = words.creates_routine() && !statement.atomic;
    if !routine && !words.starts_with(&["DO"]) {
        return Vec::new();
    }
    // Each quoted string is a `'` among the tokens, in the same order.
    let quotes = (0..words.tokens.len()).filter(|&at| words.is(at, "'"));
    statement
        .literals
        .iter()
        .zip(quotes)
        .filter(|&(_, at)| {
            // A string with Unicode escapes, `U&'…'`, starts at its `U`.
            let start = match at.checked_sub(2) {
                Some(u) if words.is(u, "U") && words.is(at - 1, "&") => u,
                _ => at,
            };
            let after = |keyword: &str| {
                start
                    .checked_sub(1)
                    .is_some_and(|before| words.is(before, keyword))
            };
            if routine {
                after("AS")
            } else {
                !after("LANGUAGE")
            }
        })
        .map(|(literal, _)| literal.as_str())
        .collect()
}

/// Joins `schema . name`, with spaces around the dot, into `schema.name`,
/// as Postgres reads it.
fn join_qualified(tokens: Vec<String>) -> Vec<String> {
    let name = |token: &str| {
        token
            .chars()
            .next()
            .is_some_and(|c| in_name(c) || c == '.' || c == '"')
    };
    let mut joined: Vec<String> = Vec::new();
    for token in tokens {
        if let Some(last) = joined.last_mut()
            && name(last)
            && name(&token)
            && (last.ends_with('.')
                || token == "."
                || (token.starts_with('.')
                    && !token[1..].starts_with(|c: char| c.is_ascii_digit())))
        {
            last.push_str(&token);
        } else {
            joined.push(token);
        }
    }
    joined
}

/// Whether `SET LOCAL lock_timeout …` sets a finite timeout: a number above
/// zero, of milliseconds or with a unit. Zero turns the timeout off, and
/// `DEFAULT` restores the server's setting, which is off unless configured.
fn bounded_timeout(statement: &Statement, words: &Words) -> bool {
    let Some(at) = words.position("=").or_else(|| words.position("TO")) else {
        return false;
    };
    let value = match words.get(at + 1) {
        // The only string of a `SET`.
        Some("'") => statement.literals.first().map(String::as_str),
        other => other,
    };
    let Some(value) = value.map(str::trim) else {
        return false;
    };
    let number: String = value
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    let unit = value[number.len()..].trim().to_ascii_lowercase();
    number.parse::<f64>().is_ok_and(|number| number > 0.0)
        && ["", "us", "ms", "s", "min", "h", "d"].contains(&unit.as_str())
}

/// The character that an escape in an `E'…'` string stands for, and how many
/// characters it takes, from the one after its backslash.
fn escaped(chars: &[char]) -> (Option<char>, usize) {
    let number = |start: usize, most: usize, radix: u32| {
        let digits: String = chars
            .iter()
            .skip(start)
            .take(most)
            .take_while(|c| c.is_digit(radix))
            .collect();
        let number = u32::from_str_radix(&digits, radix).ok()?;
        Some((char::from_u32(number), start + digits.len()))
    };
    let read = match chars.first() {
        Some('b') => Some((Some('\u{8}'), 1)),
        Some('f') => Some((Some('\u{c}'), 1)),
        Some('n') => Some((Some('\n'), 1)),
        Some('r') => Some((Some('\r'), 1)),
        Some('t') => Some((Some('\t'), 1)),
        Some('0'..='7') => number(0, 3, 8),
        Some('x') => number(1, 2, 16),
        Some('u') => number(1, 4, 16),
        Some('U') => number(1, 8, 16),
        _ => None,
    };
    // Any other character stands for itself.
    read.unwrap_or((chars.first().copied(), 1))
}

/// How many characters separate a quoted string that ends before `chars`
/// from the quote where it goes on, that quote included, if it does.
/// Postgres joins two strings into one when a line break is all that
/// separates them, with other white space and `--` comments or without.
fn goes_on(chars: &[char]) -> Option<usize> {
    let mut at = 0;
    let mut line_break = false;
    loop {
        match chars.get(at)? {
            '\'' => return line_break.then_some(at + 1),
            '\n' | '\r' => {
                line_break = true;
                at += 1;
            }
            '-' if chars.get(at + 1) == Some(&'-') => {
                at += chars[at..].iter().position(|c| matches!(c, '\n' | '\r'))?;
            }
            c if c.is_whitespace() => at += 1,
            _ => return None,
        }
    }
}

/// The `$tag$` that opens a dollar-quoted string here, if one does.
fn dollar_tag(chars: &[char]) -> Option<String> {
    let close = chars.iter().skip(1).position(|&c| c == '$')? + 1;
    let tag = &chars[1..close];
    let valid = tag
        .first()
        .is_none_or(|first| first.is_alphabetic() || *first == '_')
        && tag.iter().all(|c| c.is_alphanumeric() || *c == '_');
    valid.then(|| chars[..=close].iter().collect())
}

/// A statement's tokens, read without regard to case.
struct Words<'a> {
    tokens: &'a [String],
}

impl<'a> Words<'a> {
    fn new(tokens: &'a [String]) -> Self {
        Self { tokens }
    }

    fn get(&self, at: usize) -> Option<&'a str> {
        self.tokens.get(at).map(String::as_str)
    }

    fn is(&self, at: usize, keyword: &str) -> bool {
        self.get(at)
            .is_some_and(|word| word.eq_ignore_ascii_case(keyword))
    }

    fn starts_with(&self, keywords: &[&str]) -> bool {
        keywords
            .iter()
            .enumerate()
            .all(|(at, keyword)| self.is(at, keyword))
    }

    fn has(&self, keyword: &str) -> bool {
        self.position(keyword).is_some()
    }

    fn position(&self, keyword: &str) -> Option<usize> {
        self.tokens
            .iter()
            .position(|word| word.eq_ignore_ascii_case(keyword))
    }

    fn has_sequence(&self, keywords: &[&str]) -> bool {
        (0..self.tokens.len()).any(|at| {
            keywords
                .iter()
                .enumerate()
                .all(|(offset, keyword)| self.is(at + offset, keyword))
        })
    }

    /// Whether the statement creates a function or a procedure, with `OR
    /// REPLACE` or without.
    fn creates_routine(&self) -> bool {
        let at = if self.starts_with(&["CREATE", "OR", "REPLACE"]) {
            3
        } else {
            1
        };
        self.is(0, "CREATE") && (self.is(at, "FUNCTION") || self.is(at, "PROCEDURE"))
    }

    /// Whether the statement alters or drops a trigger, a rule or a policy,
    /// which is `ON` a table.
    fn is_on_table(&self) -> bool {
        ["TRIGGER", "RULE", "POLICY"]
            .iter()
            .any(|kind| self.is(1, kind))
    }

    /// Whether this action of an `ALTER TABLE` takes an `ACCESS EXCLUSIVE`
    /// lock, which blocks reads too. All do, but these: Postgres 18.7 took a
    /// weaker one for each (ADR 0119).
    fn blocks_reads(&self) -> bool {
        let action = self.get(0).unwrap_or_default().to_uppercase();
        let weaker = match action.as_str() {
            "ADD" => {
                let kind = if self.is(1, "CONSTRAINT") { 3 } else { 1 };
                self.is(kind, "FOREIGN") && self.is(kind + 1, "KEY")
            }
            "ENABLE" | "DISABLE" => {
                let always = self.is(1, "ALWAYS") || self.is(1, "REPLICA");
                self.is(if always { 2 } else { 1 }, "TRIGGER")
            }
            // How the table is stored and planned, not what a query reads.
            "SET" | "RESET" => {
                (self.is(1, "(") && !self.has("USER_CATALOG_TABLE"))
                    || (self.is(1, "WITHOUT") && self.is(2, "CLUSTER"))
            }
            "ALTER" => {
                let change = if self.is(1, "COLUMN") { 3 } else { 2 };
                (self.is(change, "SET") || self.is(change, "RESET"))
                    && (self.is(change + 1, "(") || self.is(change + 1, "STATISTICS"))
            }
            "ATTACH" | "CLUSTER" | "VALIDATE" => true,
            _ => false,
        };
        !weaker
    }

    /// The functions called in a `DEFAULT`'s expression, parentheses or
    /// not, in lower case.
    fn default_calls(&self) -> Vec<String> {
        // The words that end a column's default and start its next clause.
        const ENDS: [&str; 9] = [
            "NOT",
            "NULL",
            "CONSTRAINT",
            "CHECK",
            "UNIQUE",
            "PRIMARY",
            "REFERENCES",
            "GENERATED",
            "COLLATE",
        ];
        let mut calls = Vec::new();
        for start in (0..self.tokens.len()).filter(|&at| self.is(at, "DEFAULT")) {
            let mut depth = 0usize;
            for at in start + 1..self.tokens.len() {
                match self.tokens[at].as_str() {
                    "(" => depth += 1,
                    ")" => depth = depth.saturating_sub(1),
                    _ if depth == 0 && ENDS.iter().any(|end| self.is(at, end)) => break,
                    call if self.is(at + 1, "(") => {
                        calls.push(call.rsplit('.').next().unwrap_or(call).to_lowercase());
                    }
                    _ => {}
                }
            }
        }
        calls
    }

    /// Whether a `DEFAULT` gives a value: `DEFAULT NULL`, parentheses or
    /// not, gives none.
    fn has_value_default(&self) -> bool {
        let Some(mut at) = self.position("DEFAULT") else {
            return false;
        };
        at += 1;
        while self.is(at, "(") {
            at += 1;
        }
        !self.is(at, "NULL")
    }

    /// Whether the constraint that this action adds is `NOT <what>`, such as
    /// `NOT VALID`, which follows its definition. In a check's parentheses,
    /// `valid` is a column.
    fn is_not(&self, what: &str) -> bool {
        let end = self.tokens.iter().rposition(|token| token == ")");
        Words::new(&self.tokens[end.unwrap_or(0)..]).has_sequence(&["NOT", what])
    }

    /// The comma-separated items between the `(` at `open` and the `)`
    /// that closes it, such as the columns and constraints of a table.
    fn items(&self, open: usize) -> Vec<Words<'a>> {
        let mut items = Vec::new();
        let mut depth = 0usize;
        let mut start = open + 1;
        for at in open + 1..self.tokens.len() {
            match self.tokens[at].as_str() {
                "(" | "[" => depth += 1,
                ")" if depth == 0 => {
                    if start < at {
                        items.push(Words::new(&self.tokens[start..at]));
                    }
                    return items;
                }
                ")" | "]" => depth = depth.saturating_sub(1),
                "," if depth == 0 => {
                    items.push(Words::new(&self.tokens[start..at]));
                    start = at + 1;
                }
                _ => {}
            }
        }
        items
    }

    /// The names listed in the parentheses at `open`, in lower case, as in
    /// `PRIMARY KEY (role_id, policy_id)`.
    fn names(&self, open: usize) -> Vec<String> {
        self.items(open)
            .iter()
            .filter_map(|item| item.get(0))
            .map(str::to_lowercase)
            .collect()
    }

    /// The tables that a `DROP TABLE` or a `TRUNCATE` lists from `at` on.
    fn tables(&self, mut at: usize) -> Vec<&'a str> {
        let mut tables = Vec::new();
        if self.is(at, "IF") {
            at += 2;
        }
        loop {
            if self.is(at, "ONLY") {
                at += 1;
            }
            let Some(table) = self.get(at) else {
                break;
            };
            tables.push(table);
            at += 1;
            if self.is(at, "*") {
                at += 1;
            }
            if !self.is(at, ",") {
                break;
            }
            at += 1;
        }
        tables
    }

    /// The table that a `CREATE TABLE` makes, and where its columns start.
    fn created_table(&self) -> Option<(&'a str, usize)> {
        // After `CREATE`, or `CREATE UNLOGGED`.
        let mut at = self.position("TABLE").filter(|at| (1..3).contains(at))? + 1;
        if self.is(at, "IF") {
            at += 3;
        }
        self.get(at)
            .filter(|_| self.is(0, "CREATE"))
            .map(|table| (table, at + 1))
    }

    /// The table that an `ALTER TABLE` changes, and its actions.
    fn altered_table(&self) -> Option<(&'a str, Vec<Words<'a>>)> {
        if !self.starts_with(&["ALTER", "TABLE"]) {
            return None;
        }
        let mut at = 2;
        if self.is(at, "IF") {
            at += 2;
        }
        if self.is(at, "ONLY") {
            at += 1;
        }
        let table = self.get(at)?;
        // `users.users *` is the table with those that inherit from it, as
        // it is without the `*`.
        let actions = if self.is(at + 1, "*") { at + 2 } else { at + 1 };
        Some((table, self.actions(actions)))
    }

    /// The comma-separated actions of an `ALTER TABLE`, from `from` on.
    fn actions(&self, from: usize) -> Vec<Words<'a>> {
        let mut actions = Vec::new();
        let mut depth = 0usize;
        let mut start = from;
        let end = self.tokens.len();
        for at in from..end {
            match self.tokens[at].as_str() {
                "(" | "[" => depth += 1,
                ")" | "]" => depth = depth.saturating_sub(1),
                "," if depth == 0 => {
                    actions.push(Words::new(&self.tokens[start..at]));
                    start = at + 1;
                }
                _ => {}
            }
        }
        if start < end {
            actions.push(Words::new(&self.tokens[start..end]));
        }
        actions
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn modules() -> Vec<String> {
        ["orders", "users"].map(str::to_owned).to_vec()
    }

    fn findings(sql: &str) -> Vec<String> {
        lint("users", &modules(), sql)
            .into_iter()
            .map(|finding| format!("{}: {}", finding.line, finding.message))
            .collect()
    }

    fn passes(sql: &str) {
        let found = findings(sql);
        assert!(found.is_empty(), "{found:#?}");
    }

    fn fails(sql: &str, expected: &str) {
        let found = findings(sql);
        assert!(
            found.iter().any(|finding| finding.contains(expected)),
            "expected {expected:?} in {found:#?}"
        );
    }

    #[test]
    fn new_tables_and_their_indexes_need_nothing() {
        passes(
            "-- The users.\n\
             CREATE TABLE users.users (\n  id UUID PRIMARY KEY,\n  email TEXT NOT NULL UNIQUE\n);\n\
             CREATE INDEX users_email_idx ON users.users (email);\n\
             ALTER TABLE users.users ADD COLUMN name TEXT NOT NULL;",
        );
    }

    #[test]
    fn an_existing_table_needs_a_lock_timeout() {
        fails(
            "ALTER TABLE users.users ADD COLUMN phone TEXT;",
            "SET LOCAL lock_timeout = '5s';",
        );
        passes("SET LOCAL lock_timeout = '5s';\nALTER TABLE users.users ADD COLUMN phone TEXT;");
    }

    #[test]
    fn a_plain_set_would_outlive_the_transaction() {
        fails(
            "SET lock_timeout = '5s';\nALTER TABLE users.users ADD COLUMN phone TEXT;",
            "lasts after the migration's transaction",
        );
    }

    #[test]
    fn indexes_on_existing_tables_are_built_concurrently_outside_a_transaction() {
        fails(
            "SET LOCAL lock_timeout = '5s';\nCREATE INDEX users_phone_idx ON users.users (phone);",
            "CREATE INDEX CONCURRENTLY",
        );
        fails(
            "SET LOCAL lock_timeout = '5s';\n\
             CREATE INDEX CONCURRENTLY users_phone_idx ON users.users (phone);",
            "cannot run in a transaction",
        );
        passes(
            "-- no-transaction\n\
             -- Phone numbers are looked up at sign-in.\n\
             CREATE INDEX CONCURRENTLY users_phone_idx ON users.users (phone);",
        );
        passes("-- no-transaction\nDROP INDEX CONCURRENTLY users.users_phone_idx;");
        fails(
            "-- no-transaction\n\
             CREATE INDEX CONCURRENTLY IF NOT EXISTS users_phone_idx ON users.users (phone);",
            "invalid index",
        );
    }

    /// Postgres runs the statements of one message in one transaction, as
    /// a local Postgres 18 showed: `ERROR: CREATE INDEX CONCURRENTLY cannot
    /// run inside a transaction block`.
    #[test]
    fn a_migration_without_a_transaction_holds_one_statement() {
        fails(
            "-- no-transaction\nSET lock_timeout = '5s';\n\
             CREATE INDEX CONCURRENTLY users_phone_idx ON users.users (phone);\n\
             RESET lock_timeout;",
            "holds one statement",
        );
        fails(
            "-- no-transaction\nALTER TABLE users.users ADD COLUMN phone TEXT;",
            "take `-- no-transaction` away",
        );
    }

    /// A foreign key takes a `SHARE ROW EXCLUSIVE` lock on the table it
    /// references, as a local Postgres 18 showed: while a transaction wrote
    /// to that table, `CREATE TABLE … REFERENCES` waited for its lock until
    /// the lock timeout canceled it.
    #[test]
    fn a_foreign_key_to_an_existing_table_needs_a_lock_timeout() {
        for sql in [
            "CREATE TABLE users.sessions (user_id UUID NOT NULL REFERENCES users.users (id));",
            "CREATE TABLE users.sessions (\n  user_id UUID,\n  \
             FOREIGN KEY (user_id) REFERENCES users.users (id)\n);",
            "CREATE TABLE users.sessions (user_id UUID);\n\
             ALTER TABLE users.sessions ADD FOREIGN KEY (user_id) REFERENCES users.users (id);",
        ] {
            fails(sql, "a foreign key locks `users.users`");
        }
        passes(
            "SET LOCAL lock_timeout = '5s';\n\
             CREATE TABLE users.sessions (\n  id UUID PRIMARY KEY,\n  \
             user_id UUID NOT NULL REFERENCES users.users (id)\n);",
        );
        passes(
            "CREATE TABLE users.teams (id UUID PRIMARY KEY);\n\
             CREATE TABLE users.members (\n  id UUID PRIMARY KEY,\n  \
             team_id UUID REFERENCES users.teams (id),\n  \
             mentor_id UUID REFERENCES users.members (id)\n);",
        );
    }

    #[test]
    fn a_trigger_on_an_existing_table_needs_a_lock_timeout() {
        fails(
            "CREATE TRIGGER users_touch BEFORE UPDATE ON users.users \
             FOR EACH ROW EXECUTE FUNCTION users.touch();",
            "SET LOCAL lock_timeout",
        );
        passes(
            "CREATE TABLE users.notes (id UUID PRIMARY KEY);\n\
             CREATE OR REPLACE TRIGGER notes_touch BEFORE UPDATE ON users.notes \
             FOR EACH ROW EXECUTE FUNCTION users.touch();",
        );
    }

    /// A rule takes an `ACCESS EXCLUSIVE` lock on its table, which blocks
    /// every read and write of it, until the migration ends, as a local
    /// Postgres 16.15 showed. So it needs a lock timeout as a trigger does,
    /// and gets the trigger's message.
    #[test]
    fn a_rule_on_an_existing_table_needs_a_lock_timeout() {
        let trigger = findings(
            "CREATE TRIGGER users_touch BEFORE UPDATE ON users.users \
             FOR EACH ROW EXECUTE FUNCTION users.touch();",
        );
        assert_eq!(
            trigger,
            [
                "1: this locks `users.users`, which exists already. No lock timeout is set: \
                 while it waits for a long transaction to release the table, every query that \
                 its lock would block waits behind it. Start the migration with `SET LOCAL \
                 lock_timeout = '5s';`."
            ]
        );
        for rule in [
            ARCHIVE,
            "CREATE OR REPLACE RULE users_keep AS ON DELETE TO users.users DO INSTEAD NOTHING;",
            "CREATE RULE users_touch AS ON UPDATE TO users.users WHERE NEW.email <> OLD.email \
             DO ALSO UPDATE users.archive SET email = NEW.email WHERE id = NEW.id;",
        ] {
            assert_eq!(findings(rule), trigger, "{rule}");
            passes(&format!("SET LOCAL lock_timeout = '5s';\n{rule}"));
        }
        passes(
            "CREATE TABLE users.notes (id UUID PRIMARY KEY);\n\
             CREATE OR REPLACE RULE notes_keep AS ON DELETE TO users.notes DO INSTEAD NOTHING;",
        );
        // So is a view that the migration creates, but not one that it may
        // only replace.
        let rule = "CREATE RULE recent_add AS ON INSERT TO users.recent DO INSTEAD NOTHING;";
        let view = "CREATE VIEW users.recent AS SELECT id FROM users.users;";
        passes(&format!("{view}\n{rule}"));
        // A change made through it changes the table that it reads.
        for change in [
            "UPDATE users.recent SET id = NULL;",
            "DELETE FROM users.recent;",
            "WITH gone AS (DELETE FROM users.recent RETURNING id) SELECT count(*) FROM gone;",
        ] {
            fails(
                &format!("{view}\n{change}"),
                "of `users.recent`, a table that exists already, locks every row",
            );
        }
        fails(
            &format!("CREATE OR REPLACE VIEW users.recent AS SELECT id FROM users.users;\n{rule}"),
            "2: this locks `users.recent`, which exists already",
        );
        let index = "CREATE UNIQUE INDEX totals_id ON users.totals (id);";
        passes(&format!(
            "CREATE MATERIALIZED VIEW users.totals AS SELECT id FROM users.users;\n{index}"
        ));
        fails(
            &format!(
                "CREATE MATERIALIZED VIEW IF NOT EXISTS users.totals AS SELECT id FROM \
                 users.users;\n{index}"
            ),
            "2: this locks `users.totals`, which exists already",
        );
    }

    /// `DROP TRIGGER`, `DROP RULE` and `DROP POLICY`, each
    /// `[IF EXISTS] <name> ON <table>`, with `CASCADE`, `RESTRICT` or
    /// neither after it.
    const DROPS: [&str; 6] = [
        "DROP TRIGGER users_touch ON {table}",
        "DROP TRIGGER IF EXISTS users_touch ON {table} CASCADE",
        "DROP RULE users_keep ON {table} RESTRICT",
        "DROP RULE IF EXISTS users_keep ON {table}",
        "DROP POLICY users_own ON {table} CASCADE",
        "DROP POLICY IF EXISTS users_own ON {table} RESTRICT",
    ];

    /// Dropping a trigger, a rule or a policy takes an `ACCESS EXCLUSIVE`
    /// lock on its table, which blocks every read and write of it, until the
    /// migration ends, as a local Postgres 16.15 showed. So each needs a lock
    /// timeout as a trigger does, and gets the trigger's message: its
    /// `-- safe:` vouches for the drop, never for the wait.
    #[test]
    fn a_drop_on_an_existing_table_needs_a_lock_timeout() {
        let safe = "-- safe: 0.4.0 stopped relying on it.\n";
        let trigger = findings(&format!(
            "{safe}CREATE TRIGGER users_touch BEFORE UPDATE ON users.users \
             FOR EACH ROW EXECUTE FUNCTION users.touch();"
        ));
        assert_eq!(trigger.len(), 1, "{trigger:#?}");
        assert!(
            trigger[0].starts_with("2: this locks `users.users`, which exists already."),
            "{trigger:#?}"
        );
        for drop in DROPS {
            let drop = drop.replace("{table}", "users.users");
            assert_eq!(findings(&format!("{safe}{drop};")), trigger, "{drop}");
            passes(&format!("SET LOCAL lock_timeout = '5s';\n{safe}{drop};"));
            // The drop still needs its reason.
            fails(
                &format!("SET LOCAL lock_timeout = '5s';\n{drop};"),
                "removes something that the running release may still use",
            );
        }
        // A table that the migration created blocks no one.
        passes(&format!(
            "CREATE TABLE users.notes (id UUID PRIMARY KEY);\n\
             CREATE TRIGGER notes_touch BEFORE UPDATE ON users.notes \
             FOR EACH ROW EXECUTE FUNCTION users.touch();\n\
             CREATE RULE notes_keep AS ON DELETE TO users.notes DO INSTEAD NOTHING;\n\
             CREATE POLICY notes_own ON users.notes USING (true);\n\
             {safe}DROP TRIGGER notes_touch ON users.notes;\n\
             {safe}DROP RULE IF EXISTS notes_keep ON users.notes CASCADE;\n\
             {safe}DROP POLICY notes_own ON users.notes RESTRICT;"
        ));
    }

    /// Making a policy, or changing one, a trigger or a rule, takes the lock
    /// that dropping one does.
    const CHANGES: [&str; 4] = [
        "CREATE POLICY users_own ON {table} USING (true)",
        "ALTER POLICY users_own ON {table} USING (false)",
        "ALTER TRIGGER users_touch ON {table} RENAME TO users_touched",
        "ALTER RULE users_keep ON {table} RENAME TO users_kept",
    ];

    #[test]
    fn a_change_on_an_existing_table_needs_a_lock_timeout() {
        for change in CHANGES {
            let on = |table: &str| format!("{};", change.replace("{table}", table));
            fails(
                &on("users.users"),
                "1: this locks `users.users`, which exists already. No lock timeout is set",
            );
            passes(&format!(
                "SET LOCAL lock_timeout = '5s';\n{}",
                on("users.users")
            ));
            passes(&format!(
                "CREATE TABLE users.notes (id UUID PRIMARY KEY);\n{}",
                on("users.notes")
            ));
            fails(&on("users"), "Name it `users.users`");
        }
    }

    /// Locks `users.users` against reads, on line 2.
    const FIRST: &str = "SET LOCAL lock_timeout = '5s';\n\
                         ALTER TABLE users.users ADD COLUMN nickname TEXT;\n";

    /// Whether `statement`, after [`FIRST`], is refused for a second lock.
    fn locks_a_second(statement: &str) -> bool {
        findings(&format!("{FIRST}{statement};"))
            .iter()
            .any(|finding| finding.contains("locked until the migration commits"))
    }

    #[test]
    fn a_migration_locks_one_existing_table_against_reads() {
        assert_eq!(
            findings(&format!(
                "{FIRST}ALTER TABLE users.changes ADD COLUMN note TEXT;"
            )),
            [
                "3: this locks `users.changes` while `users.users` (line 2) stays locked until \
                 the migration commits, so queries on it can wait out both lock timeouts. Change \
                 each table in a migration of its own, each with `SET LOCAL lock_timeout = \
                 '5s';`. If a person has judged that those queries may wait, say why above the \
                 statement: `-- safe to wait: <reason>`."
            ]
        );
        for statement in ["DROP TABLE {table}", "TRUNCATE {table}"]
            .iter()
            .chain(&["CREATE RULE keep AS ON DELETE TO {table} DO INSTEAD NOTHING"])
            .chain(&DROPS)
            .chain(&CHANGES)
        {
            assert!(
                locks_a_second(&statement.replace("{table}", "users.changes")),
                "{statement}"
            );
            assert!(
                !locks_a_second(&statement.replace("{table}", "users.users")),
                "{statement}"
            );
        }
        // Each further table is refused, as is a statement that locks two.
        for sql in [
            format!(
                "{FIRST}ALTER TABLE users.changes ADD COLUMN note TEXT;\n\
                 ALTER TABLE users.teams ADD COLUMN note TEXT;"
            ),
            "SET LOCAL lock_timeout = '5s';\nTRUNCATE users.users, users.changes, users.teams;"
                .to_owned(),
        ] {
            fails(
                &sql,
                "this locks `users.changes` while `users.users` (line 2) stays locked",
            );
            fails(
                &sql,
                "this locks `users.teams` while `users.users` (line 2) and `users.changes`",
            );
            fails(&sql, "queries on them can wait out all lock timeouts");
        }
    }

    #[test]
    fn a_second_table_may_be_new_or_locked_against_writes_only() {
        for second in [
            "-- safe to wait: users.users holds a few rows.\n\
             ALTER TABLE users.changes ADD COLUMN note TEXT;",
            "ALTER TABLE users.users ADD COLUMN locale TEXT;",
            "CREATE TABLE users.notes (id UUID PRIMARY KEY);\n\
             ALTER TABLE users.notes ADD COLUMN body TEXT;",
            "CREATE TABLE users.members (\n  user_id UUID REFERENCES users.users (id),\n  \
             team_id UUID REFERENCES users.teams (id),\n  PRIMARY KEY (user_id, team_id)\n);",
            "CREATE VIEW users.recent AS SELECT id FROM users.users;\n\
             CREATE RULE recent_add AS ON INSERT TO users.recent DO INSTEAD NOTHING;",
            "CREATE TRIGGER changes_touch BEFORE UPDATE ON users.changes \
             FOR EACH ROW EXECUTE FUNCTION users.touch();",
        ] {
            passes(&format!("{FIRST}{second}"));
        }
        // The table that is locked first may be the one locked less.
        passes(
            "SET LOCAL lock_timeout = '5s';\n\
             ALTER TABLE users.changes VALIDATE CONSTRAINT note_set;\n\
             ALTER TABLE users.users ADD COLUMN nickname TEXT;",
        );
    }

    /// A drop needs a reason of its own, which says nothing of the wait, and
    /// the reason to wait says nothing of the drop.
    #[test]
    fn a_wait_and_a_change_each_need_a_reason() {
        let stopped = "-- safe: 0.4.0 stopped using it.\n";
        let wait = "-- safe to wait: users.users holds a few rows.\n";
        for statement in [
            "DROP TABLE users.changes;",
            "TRUNCATE users.changes;",
            "DROP TRIGGER changes_touch ON users.changes;",
            "ALTER TABLE users.changes DROP COLUMN note;",
        ] {
            let found = |reasons: &str| findings(&format!("{FIRST}{reasons}{statement}"));
            assert_eq!(found("").len(), 2, "{statement}");
            assert_eq!(found(wait).len(), 1, "{statement}");
            assert!(
                found(stopped).concat().contains("stays locked"),
                "{statement}"
            );
            passes(&format!("{FIRST}{stopped}{wait}{statement}"));
            passes(&format!("{FIRST}{wait}{stopped}{statement}"));
        }
        // It needs a reason after it, and holds for one statement.
        let change = "ALTER TABLE users.changes ADD COLUMN note TEXT";
        assert!(locks_a_second(&format!("-- safe to wait:\n{change}")));
        assert!(locks_a_second(&format!(
            "{wait}{change};\nALTER TABLE users.teams ADD COLUMN note TEXT"
        )));
    }

    /// Under a new name, a table is still the one that the migration made, or
    /// locked first.
    #[test]
    fn a_renamed_table_is_the_same_one() {
        let renamed = format!(
            "{FIRST}-- safe: nothing reads it.\nALTER TABLE users.users RENAME TO members;\n"
        );
        passes(&format!(
            "{renamed}ALTER TABLE users.members ADD COLUMN locale TEXT;"
        ));
        fails(
            &format!("{renamed}ALTER TABLE users.changes ADD COLUMN note TEXT;"),
            "5: this locks `users.changes` while `users.members` (line 2) stays locked",
        );
        passes(
            "CREATE TABLE users.notes (id UUID PRIMARY KEY);\n\
             ALTER TABLE users.notes RENAME TO remarks;\n\
             ALTER TABLE users.remarks ADD COLUMN body TEXT;",
        );
        // Its old name is another table's from then on.
        fails(
            "CREATE TABLE users.notes (id UUID PRIMARY KEY);\n\
             ALTER TABLE users.notes RENAME TO remarks;\n\
             ALTER TABLE users.notes ADD COLUMN body TEXT;",
            "3: this locks `users.notes`, which exists already",
        );
    }

    /// Postgres 18.7 took a weaker lock than `ACCESS EXCLUSIVE` for the
    /// second list, and that lock for the first (ADR 0119).
    #[test]
    fn most_actions_of_alter_table_block_reads() {
        for action in [
            "ADD COLUMN note TEXT",
            "ADD trigger TEXT",
            "ADD \"foreign\" TEXT",
            "ADD COLUMN team_id UUID REFERENCES users.teams (id)",
            "ADD CONSTRAINT note_set CHECK (note <> '') NOT VALID",
            "ADD CONSTRAINT note_key UNIQUE USING INDEX changes_note_idx",
            "DROP COLUMN note",
            "DROP CONSTRAINT note_set",
            "ALTER note SET DEFAULT ''",
            "ALTER COLUMN note DROP NOT NULL",
            "ALTER COLUMN note SET STORAGE EXTERNAL",
            "RENAME COLUMN note TO body",
            "ENABLE ROW LEVEL SECURITY",
            "DISABLE RULE trigger",
            "ENABLE ALWAYS RULE keep",
            "SET (user_catalog_table = true)",
            "SET LOGGED",
            "SET WITHOUT OIDS",
            "REPLICA IDENTITY FULL",
            "DETACH PARTITION users.old_changes",
            "VALIDATE CONSTRAINT note_set, ADD COLUMN body TEXT",
        ] {
            assert!(
                locks_a_second(&format!("ALTER TABLE users.changes {action}")),
                "{action}"
            );
        }
        for action in [
            "ADD FOREIGN KEY (user_id) REFERENCES users.users (id) NOT VALID",
            "ADD CONSTRAINT user_exists FOREIGN KEY (user_id) REFERENCES users.users (id) NOT VALID",
            "VALIDATE CONSTRAINT note_set",
            "ENABLE TRIGGER touch",
            "DISABLE TRIGGER ALL",
            "ENABLE ALWAYS TRIGGER touch",
            "ENABLE REPLICA TRIGGER touch",
            "ALTER note SET STATISTICS 500",
            "ALTER COLUMN note SET STATISTICS 500",
            "ALTER note SET (n_distinct = 5)",
            "ALTER COLUMN note RESET (n_distinct)",
            "SET (fillfactor = 70)",
            "RESET (fillfactor)",
            "CLUSTER ON changes_note_idx",
            "SET WITHOUT CLUSTER",
            "ATTACH PARTITION users.new_changes DEFAULT",
            "SET (fillfactor = 70), VALIDATE CONSTRAINT note_set",
        ] {
            assert!(
                !locks_a_second(&format!("ALTER TABLE users.changes {action}")),
                "{action}"
            );
        }
    }

    /// Any other finding of the migration, and the same one of another
    /// migration, still fails the check.
    #[test]
    fn an_exception_leaves_out_one_finding_of_one_migration() {
        let listed = "modules/users/infrastructure/migrations/20270101120000_notes.sql";
        let exceptions = [Exception {
            path: listed,
            finding: "this locks `users.changes` while `users.users` (line 1) stays locked",
            reason: "Both tables hold a few rows.",
        }];
        let left = |path: &str| -> Vec<usize> {
            let found = lint(
                "users",
                &modules(),
                "ALTER TABLE users.users ADD COLUMN note TEXT;\n\
                 ALTER TABLE users.changes ADD COLUMN note TEXT;\n\
                 ALTER TABLE users.teams ADD COLUMN note TEXT;",
            );
            without(&exceptions, Path::new(path), found)
                .iter()
                .map(|finding| finding.line)
                .collect()
        };
        assert_eq!(left(listed), [1, 3]);
        assert_eq!(
            left("modules/users/infrastructure/migrations/20270101120001_notes.sql"),
            [1, 2, 3]
        );
    }

    #[test]
    fn contracting_needs_a_reason() {
        for statement in [
            "ALTER TABLE users.users DROP COLUMN legacy_name",
            "ALTER TABLE users.users DROP legacy_name",
            "ALTER TABLE users.users ALTER COLUMN phone DROP DEFAULT",
        ] {
            fails(
                &format!("SET LOCAL lock_timeout = '5s';\n{statement};"),
                "breaks the running release",
            );
            passes(&format!(
                "SET LOCAL lock_timeout = '5s';\n\
                 -- safe: 0.4.0 stopped using the column, and every row has a value.\n\
                 {statement};"
            ));
        }
        fails(
            "SET LOCAL lock_timeout = '5s';\nDROP TABLE users.legacy;",
            "removes data",
        );
        fails(
            "SET LOCAL lock_timeout = '5s';\n-- safe:\nDROP TABLE users.legacy;",
            "needs a reason",
        );
    }

    #[test]
    fn renaming_is_never_one_step() {
        fails(
            "SET LOCAL lock_timeout = '5s';\nALTER TABLE users.users RENAME COLUMN name TO full_name;",
            "Add the new column, write to both",
        );
        passes(
            "SET LOCAL lock_timeout = '5s';\n\
             ALTER TABLE users.users RENAME CONSTRAINT users_pkey TO users_id_pkey;",
        );
    }

    #[test]
    fn a_type_or_not_null_change_has_its_own_recipe() {
        for (statement, expected) in [
            (
                "ALTER TABLE users.users ALTER COLUMN name TYPE VARCHAR(100)",
                "Add a column of the new type",
            ),
            (
                "ALTER TABLE users.users ALTER COLUMN name SET DATA TYPE VARCHAR(100)",
                "Add a column of the new type",
            ),
            (
                "ALTER TABLE users.users ALTER COLUMN phone SET NOT NULL",
                "IS NOT NULL) NOT VALID",
            ),
        ] {
            fails(
                &format!("SET LOCAL lock_timeout = '5s';\n{statement};"),
                expected,
            );
            passes(&format!(
                "SET LOCAL lock_timeout = '5s';\n\
                 -- safe: users_phone_not_null was validated in 20270102000000.\n\
                 {statement};"
            ));
        }
    }

    #[test]
    fn expanding_is_safe() {
        passes(
            "SET LOCAL lock_timeout = '5s';\n\
             ALTER TABLE users.users ADD COLUMN phone TEXT,\n\
                 ADD COLUMN locale TEXT NOT NULL DEFAULT 'en',\n\
                 ALTER COLUMN name DROP NOT NULL,\n\
                 ALTER COLUMN locale SET DEFAULT 'en-GB';",
        );
    }

    #[test]
    fn new_columns_on_existing_tables() {
        fails(
            "SET LOCAL lock_timeout = '5s';\nALTER TABLE users.users ADD COLUMN locale TEXT NOT NULL;",
            "without a `DEFAULT`",
        );
        fails(
            "SET LOCAL lock_timeout = '5s';\n\
             ALTER TABLE users.users ADD COLUMN token UUID DEFAULT gen_random_uuid();",
            "rewrites `users.users`",
        );
        fails(
            "SET LOCAL lock_timeout = '5s';\nALTER TABLE users.users ADD COLUMN number BIGSERIAL;",
            "rewrites `users.users`",
        );
        fails(
            "SET LOCAL lock_timeout = '5s';\n\
             ALTER TABLE users.users ADD COLUMN number BIGINT GENERATED ALWAYS AS IDENTITY;",
            "rewrites `users.users`",
        );
        fails(
            "SET LOCAL lock_timeout = '5s';\n\
             ALTER TABLE users.users ADD COLUMN age INT CHECK (age > 0);",
            "checked against every row",
        );
        fails(
            "SET LOCAL lock_timeout = '5s';\nALTER TABLE users.users ADD COLUMN handle TEXT UNIQUE;",
            "builds its index",
        );
        passes(
            "SET LOCAL lock_timeout = '5s';\n\
             ALTER TABLE users.users ADD COLUMN created_on DATE NOT NULL DEFAULT now();",
        );
    }

    #[test]
    fn constraints_on_existing_tables_are_validated_later() {
        fails(
            "SET LOCAL lock_timeout = '5s';\n\
             ALTER TABLE users.users ADD CONSTRAINT phone_e164 CHECK (phone ~ '^\\+[0-9]+$');",
            "Add it `NOT VALID`",
        );
        passes(
            "SET LOCAL lock_timeout = '5s';\n\
             ALTER TABLE users.users ADD CONSTRAINT phone_e164 CHECK (phone ~ '^\\+[0-9]+$') NOT VALID;",
        );
        fails(
            "SET LOCAL lock_timeout = '5s';\n\
             ALTER TABLE users.users * ADD CONSTRAINT phone_set CHECK (phone <> '');",
            "Add it `NOT VALID`",
        );
        // Here `valid` is a column, and every row is checked.
        fails(
            "SET LOCAL lock_timeout = '5s';\n\
             ALTER TABLE users.users ADD CONSTRAINT checked CHECK (NOT valid OR phone <> '');",
            "Add it `NOT VALID`",
        );
        fails(
            "SET LOCAL lock_timeout = '5s';\n\
             ALTER TABLE users.users ADD CONSTRAINT phone_e164 CHECK (phone <> '') NOT VALID;\n\
             ALTER TABLE users.users VALIDATE CONSTRAINT phone_e164;",
            "Validate it in a later migration",
        );
        passes(
            "SET LOCAL lock_timeout = '5s';\nALTER TABLE users.users VALIDATE CONSTRAINT phone_e164;",
        );
        fails(
            "SET LOCAL lock_timeout = '5s';\nALTER TABLE users.users ADD UNIQUE (phone);",
            "USING INDEX",
        );
        passes(
            "SET LOCAL lock_timeout = '5s';\n\
             ALTER TABLE users.users ADD CONSTRAINT users_phone_key UNIQUE USING INDEX users_phone_idx;",
        );
    }

    #[test]
    fn backfills_belong_in_batches() {
        fails(
            "UPDATE users.users SET locale = 'en' WHERE locale IS NULL;",
            "in batches",
        );
        passes(
            "-- safe: the table holds one row per role, a handful.\n\
             UPDATE users.roles SET description = '' WHERE description IS NULL;",
        );
        passes(
            "CREATE TABLE users.settings (id UUID PRIMARY KEY, value INT);\n\
             UPDATE users.settings SET value = 1;",
        );
    }

    #[test]
    fn a_module_stays_in_its_own_schema() {
        fails(
            "CREATE TABLE users.addresses (order_id UUID REFERENCES orders.orders (id));",
            "the orders module's schema",
        );
        fails(
            "CREATE TABLE addresses (id UUID);",
            "Name it `users.addresses`",
        );
        fails(
            "CREATE TABLE public.addresses (id UUID);",
            "Name it `users.addresses`",
        );
        // In one pair of quotes, a dot is part of the name: Postgres puts
        // this table in `public`, and this column is the users table's.
        assert_eq!(
            findings("CREATE TABLE \"users.addresses\" (id UUID PRIMARY KEY);"),
            [
                "1: `\"users.addresses\"` is not in the users schema. Name it \
                 `users.addresses`: each module's tables live in its own schema."
            ]
        );
        fails(
            "CREATE TABLE \"home addresses\" (id UUID PRIMARY KEY);",
            "Name it `users.\"home addresses\"`",
        );
        passes("CREATE TABLE \"users\" . \"home addresses\" (id UUID PRIMARY KEY);");
        passes("SELECT \"orders.total\" FROM users.users;");
    }

    /// A rule's table, after `ON <event> TO`, is named in the module's
    /// schema, as a trigger's is.
    #[test]
    fn a_rule_is_on_a_table_in_its_modules_schema() {
        let rule = "SET LOCAL lock_timeout = '5s';\n\
                    CREATE RULE users_keep AS ON DELETE TO {table} DO INSTEAD NOTHING;";
        passes(&rule.replace("{table}", "users.users"));
        for table in ["users", "public.users"] {
            assert_eq!(
                findings(&rule.replace("{table}", table)),
                [format!(
                    "2: `{table}` is not in the users schema. Name it `users.users`: each \
                     module's tables live in its own schema."
                )]
            );
        }
        assert_eq!(
            findings(&rule.replace("{table}", "orders.orders")),
            [
                "2: `orders` is the orders module's schema. A module's migrations change only \
                 its own schema: another module's data is reached through its contracts, never \
                 in SQL."
            ]
        );
        // With `OR REPLACE`, a name that reads as a keyword, and a quoted
        // table, its schema too.
        passes(
            "SET LOCAL lock_timeout = '5s';\n\
             CREATE OR REPLACE RULE \"to\" AS ON UPDATE TO \"users\" . \"users\" \
             DO INSTEAD NOTHING;",
        );
        fails(
            "SET LOCAL lock_timeout = '5s';\n\
             CREATE OR REPLACE RULE \"on\" AS ON INSERT TO \"users\" DO INSTEAD NOTHING;",
            "Name it `users.users`",
        );
    }

    /// The table of a dropped trigger, rule or policy, after `ON`, is named
    /// in the module's schema, as a created one's is.
    #[test]
    fn a_drop_is_on_a_table_in_its_modules_schema() {
        let before = "SET LOCAL lock_timeout = '5s';\n-- safe: 0.4.0 stopped relying on it.\n";
        for drop in DROPS {
            let sql = format!("{before}{drop};");
            passes(&sql.replace("{table}", "users.users"));
            for table in ["users", "public.users"] {
                assert_eq!(
                    findings(&sql.replace("{table}", table)),
                    [format!(
                        "3: `{table}` is not in the users schema. Name it `users.users`: each \
                         module's tables live in its own schema."
                    )],
                    "{drop}"
                );
            }
            assert_eq!(
                findings(&sql.replace("{table}", "orders.orders")),
                [
                    "3: `orders` is the orders module's schema. A module's migrations change only \
                     its own schema: another module's data is reached through its contracts, never \
                     in SQL."
                ],
                "{drop}"
            );
        }
        // Read by position: a quoted name that reads as `ON`, or as `IF`
        // without `EXISTS`, and a quoted table, its schema too.
        passes(&format!(
            "{before}DROP TRIGGER \"on\" ON \"users\" . \"users\";"
        ));
        for drop in [
            "DROP RULE \"if\" ON \"users\";",
            "DROP POLICY IF EXISTS \"on\" ON users CASCADE;",
        ] {
            fails(&format!("{before}{drop}"), "Name it `users.users`");
        }
    }

    /// Without a schema, Postgres puts what a statement creates in the first
    /// schema of `search_path` that exists: `public`, by default, which every
    /// module on the database shares.
    #[test]
    fn what_a_migration_creates_is_in_its_modules_schema() {
        for create in [
            "CREATE FUNCTION {name}() RETURNS trigger LANGUAGE plpgsql \
             AS $$ BEGIN RETURN NEW; END; $$;",
            "CREATE OR REPLACE FUNCTION {name}(n INT) RETURNS INT LANGUAGE sql AS 'SELECT n + 1';",
            "CREATE PROCEDURE {name}() LANGUAGE sql AS $$ SELECT 1 $$;",
            "CREATE OR REPLACE PROCEDURE {name}() LANGUAGE sql AS $$ SELECT 1 $$;",
            "CREATE TYPE {name} AS ENUM ('calm', 'busy');",
            "CREATE DOMAIN {name} AS TEXT CHECK (VALUE <> '');",
            "CREATE SEQUENCE {name};",
            "CREATE UNLOGGED SEQUENCE IF NOT EXISTS {name};",
            "CREATE VIEW {name} AS SELECT id FROM users.users;",
            "CREATE OR REPLACE RECURSIVE VIEW {name} (n) AS \
             VALUES (1) UNION ALL SELECT n + 1 FROM touch WHERE n < 3;",
            "CREATE MATERIALIZED VIEW {name} AS SELECT id FROM users.users;",
            "CREATE MATERIALIZED VIEW IF NOT EXISTS {name} AS SELECT id FROM users.users \
             WITH NO DATA;",
        ] {
            // In one pair of quotes, a dot is part of the name.
            for name in ["touch", "public.touch", "\"users.touch\""] {
                fails(
                    &create.replace("{name}", name),
                    "Name it `users.touch`: what a module creates lives in its own schema",
                );
            }
            fails(
                &create.replace("{name}", "orders.touch"),
                "the orders module's schema",
            );
            passes(&create.replace("{name}", "users.touch"));
        }
        assert_eq!(
            findings("CREATE TYPE mood AS ENUM ('calm', 'busy');"),
            [
                "1: `mood` is not in the users schema. Name it `users.mood`: what a module \
                 creates lives in its own schema, never in `public`, which every module shares."
            ]
        );
        // The module's own schema takes no `-- safe:`.
        fails(
            "-- safe: only this module uses it.\nCREATE TYPE mood AS ENUM ('calm', 'busy');",
            "Name it `users.mood`",
        );
        // A temporary sequence or view lives in a schema of the session's
        // own, and Postgres refuses to name another.
        passes("CREATE TEMP SEQUENCE scratch;");
        passes("CREATE TEMPORARY VIEW recent AS SELECT id FROM users.users;");
        passes("CREATE OR REPLACE TEMP RECURSIVE VIEW countdown (n) AS VALUES (1);");
    }

    /// Postgres runs the body of a function, a procedure or a `DO` block as
    /// SQL, so its words keep to the module's schema too.
    #[test]
    fn a_body_stays_in_its_own_schema() {
        for sql in [
            "CREATE FUNCTION users.order_count(customer UUID) RETURNS BIGINT LANGUAGE sql\n    \
             AS $$ SELECT count(*) FROM orders.orders WHERE customer_id = customer $$;",
            "CREATE OR REPLACE FUNCTION users.cancel_all() RETURNS void\n    \
             AS 'UPDATE orders.orders SET status = ''cancelled''' LANGUAGE sql;",
            "CREATE FUNCTION users.cancel_all() RETURNS void AS $body$\nBEGIN\n  \
             UPDATE \"orders\".orders SET status = 'cancelled';\nEND;\n$body$ LANGUAGE plpgsql;",
            "CREATE PROCEDURE users.cancel_all() LANGUAGE sql \
             AS $$ UPDATE orders.orders SET status = 'cancelled' $$;",
            "DO $$ BEGIN UPDATE orders.orders SET status = 'cancelled'; END $$;",
            "DO LANGUAGE plpgsql 'BEGIN DELETE FROM orders.orders; END';",
            // A body in SQL's own form is the statement's words already.
            "CREATE FUNCTION users.order_count() RETURNS BIGINT LANGUAGE sql \
             RETURN (SELECT count(*) FROM orders.orders);",
        ] {
            fails(sql, "`orders` is the orders module's schema");
        }
        // A body counts its lines from its own start: the finding names the
        // statement's, once, as it does for the statement's own words.
        for sql in [
            "-- How many orders each user has.\n\
             CREATE FUNCTION users.order_count() RETURNS BIGINT\n    LANGUAGE sql\nAS $$\n    \
             SELECT count(*)\n    FROM orders.orders\n$$;",
            "-- How many orders each user has.\n\
             CREATE FUNCTION users.order_count(status orders.status) RETURNS BIGINT\n    \
             LANGUAGE sql\nAS $$ SELECT count(*) FROM orders.orders $$;",
        ] {
            let lines: Vec<usize> = lint("users", &modules(), sql)
                .iter()
                .map(|finding| finding.line)
                .collect();
            assert_eq!(lines, [2], "{sql}");
        }
        // Its own schema is fine, and its comments and strings are text, as
        // a statement's are. So are the strings of other statements.
        passes(
            "CREATE FUNCTION users.touch() RETURNS trigger LANGUAGE plpgsql AS $$\n\
             BEGIN\n  -- Unlike orders.orders, users.users is ours.\n  \
             RAISE NOTICE 'orders.orders is not ours';\n  RETURN NEW;\nEND;\n$$;\n\
             COMMENT ON FUNCTION users.touch() IS 'Unlike orders.orders, it is ours.';",
        );
        // A `-- safe:` lets no body through.
        fails(
            "-- safe: a few rows.\n\
             DO $$ BEGIN UPDATE orders.orders SET status = 'cancelled'; END $$;",
            "`orders` is the orders module's schema",
        );
    }

    /// Only a body is read as SQL: the string after `AS` in `CREATE
    /// FUNCTION` or `CREATE PROCEDURE`, wherever `AS` stands, and a `DO`
    /// block's. A default, a setting or a language in quotes is a value, and
    /// so is a string in a body in SQL's own form, `RETURN …`, as one in a
    /// quoted body is.
    #[test]
    fn a_value_in_quotes_is_no_body() {
        for sql in [
            "CREATE FUNCTION users.archive(name TEXT DEFAULT 'orders.csv') RETURNS TEXT \
             LANGUAGE sql AS $$ SELECT name $$;",
            "CREATE OR REPLACE PROCEDURE users.archive(name TEXT = 'files.zip') \
             LANGUAGE sql AS $$ SELECT name $$;",
            "CREATE FUNCTION users.archive() RETURNS TEXT LANGUAGE sql \
             SET application_name = 'orders.export' AS $$ SELECT 'done' $$;",
            "CREATE FUNCTION users.archive() RETURNS TEXT LANGUAGE sql RETURN 'orders.csv';",
        ] {
            passes(sql);
        }
        for sql in [
            "CREATE FUNCTION users.order_count() RETURNS BIGINT \
             AS $$ SELECT count(*) FROM orders.orders $$ LANGUAGE sql;",
            "CREATE FUNCTION users.order_count(status TEXT DEFAULT 'open') RETURNS BIGINT \
             LANGUAGE sql AS U&'SELECT count(*) FROM orders.orders';",
            "DO $$ BEGIN DELETE FROM orders.orders; END $$ LANGUAGE plpgsql;",
            "DO LANGUAGE 'plpgsql' $$ BEGIN DELETE FROM orders.orders; END $$;",
        ] {
            fails(sql, "`orders` is the orders module's schema");
        }
    }

    /// A body is what Postgres makes of its string. An escape in `E'…'`
    /// stands for a character, such as a line break, which ends a comment.
    /// A string goes on in the next one when a line break separates them.
    #[test]
    fn a_body_is_what_postgres_makes_of_its_string() {
        for body in [
            r"E'SELECT count(*) FROM\norders.orders'",
            r"E'-- How many orders.\nSELECT count(*) FROM orders.orders'",
            r"E'SELECT \'\', count(*) FROM\torders.orders'",
            r"e'SELECT count(*) FROM \157rders.\x6frders'",
            r"E'SELECT count(*) FROM \u006frders.\U0000006Frders'",
            "'SELECT count(*) '\n'FROM orders.orders'",
            "'SELECT count(*) FROM ord'  -- in two\n  -- parts\n  'ers.orders'",
            "E'SELECT count(*)'\r\n'\\nFROM orders.orders'",
        ] {
            for sql in [
                format!(
                    "CREATE FUNCTION users.order_count() RETURNS BIGINT LANGUAGE sql\nAS {body};"
                ),
                format!("DO {body};"),
            ] {
                fails(&sql, "`orders` is the orders module's schema");
            }
        }
        // A line break in a string, escaped or not, or between two parts of
        // it, counts: the statement after it is on its own line.
        for sql in [
            "COMMENT ON TABLE users.users IS 'In\ntwo'\n'parts';\nDROP TABLE users.legacy;",
            "COMMENT ON TABLE users.users IS E'In\\\n'\r\n -- two\n'parts';\
             DROP TABLE users.legacy;",
        ] {
            let lines: Vec<usize> = lint("users", &modules(), sql)
                .iter()
                .map(|finding| finding.line)
                .collect();
            assert_eq!(lines, [4, 4], "{sql}");
        }
        // Elsewhere, a backslash is a character of the string.
        passes(
            r"CREATE FUNCTION users.home() RETURNS TEXT LANGUAGE sql AS 'SELECT ''C:\orders''';",
        );
    }

    /// As in Postgres, a quoted name ends at its closing quote, but for the
    /// names that a dot joins to it, and either line break ends a comment.
    #[test]
    fn a_quoted_name_ends_at_its_quote() {
        for (sql, expected) in [
            (
                "ALTER TABLE users.\"users\"DROP COLUMN name;",
                "dropping a column on `users.users`",
            ),
            (
                "ALTER TABLE\"users\".\"users\"RENAME\"name\"TO\"label\";",
                "renaming `users.users` or one of its columns",
            ),
            (
                "TRUNCATE\"users\".users;",
                "`TRUNCATE` of `users.users` removes data",
            ),
            (
                "UPDATE\"users\" . \"users\"SET name = '';",
                "`UPDATE` of `users.users`",
            ),
            (
                "DO LANGUAGE \"plpgsql\"$$ BEGIN DELETE FROM orders.orders; END $$;",
                "`orders` is the orders module's schema",
            ),
            (
                "-- Nobody reads it.\rDELETE FROM users.users;",
                "`DELETE` of `users.users`",
            ),
        ] {
            assert_eq!(statements(sql).len(), 1, "{sql}");
            fails(&format!("SET LOCAL lock_timeout = '5s';\n{sql}"), expected);
        }
    }

    /// A function whose body is in SQL's own form, `BEGIN ATOMIC … END`,
    /// with two statements in it. Postgres 16 accepts it, sent as one
    /// message, as sqlx sends a migration.
    const FORGET: &str = "CREATE FUNCTION users.forget(who UUID) RETURNS void LANGUAGE sql\n\
                          BEGIN ATOMIC\n  \
                          UPDATE users.users SET name = NULL, email = NULL WHERE id = who;\n  \
                          DELETE FROM users.users WHERE id = who;\n\
                          END;";

    /// Postgres reads a `;` in such a body as the end of one of the body's
    /// statements, not of the statement that creates it.
    #[test]
    fn a_begin_atomic_body_is_part_of_its_statement() {
        assert_eq!(statements(FORGET).len(), 1);
        passes(FORGET);
        // In a procedure, in lower case, with a comment in it: the body ends
        // at its `END`, and the statement after it is read on its own.
        let sql = "CREATE OR REPLACE PROCEDURE users.forget(who UUID) LANGUAGE sql\n\
                   begin /* in lower case */ atomic\n  \
                   DELETE FROM users.users WHERE id = who;\nend;\n\
                   DELETE FROM users.users;";
        assert_eq!(statements(sql).len(), 2);
        let found = findings(sql);
        assert_eq!(found.len(), 1, "{found:#?}");
        assert!(
            found[0].starts_with("5: `DELETE` of `users.users`"),
            "{found:#?}"
        );
        // Elsewhere, `begin` and `atomic` may be names, which open no body: a
        // column `begin` with its alias, or parameters, one of a type
        // `atomic` too.
        for sql in [
            "SELECT begin atomic FROM users.ranges;",
            "CREATE FUNCTION users.twice(atomic INT) RETURNS INT LANGUAGE sql \
             RETURN atomic * 2;",
            "CREATE FUNCTION users.sum(begin INT, atomic INT) RETURNS INT LANGUAGE sql \
             RETURN begin + atomic;",
            "CREATE FUNCTION users.first(begin INT, atomic INT) RETURNS INT LANGUAGE sql \
             RETURN coalesce(begin, atomic);",
            "CREATE FUNCTION users.keep(begin atomic) RETURNS INT LANGUAGE sql RETURN 1;",
        ] {
            assert_eq!(statements(&format!("{sql}\nSELECT 1;")).len(), 2, "{sql}");
        }
    }

    /// The words of a body in SQL's own form are its statement's: one that
    /// names another module's schema is refused at the statement's line,
    /// once. Its comments and strings are text, as a quoted body's are.
    #[test]
    fn a_begin_atomic_body_stays_in_its_own_schema() {
        for sql in [
            "-- How many orders a user has.\n\
             CREATE FUNCTION users.order_count(who UUID) RETURNS BIGINT LANGUAGE sql\n\
             BEGIN ATOMIC\n  \
             SELECT count(*) FROM users.users WHERE id = who;\n  \
             SELECT count(*) FROM orders.orders WHERE customer_id = who;\n\
             END;",
            "-- Cancel a user's orders.\n\
             CREATE OR REPLACE PROCEDURE users.cancel(who UUID) LANGUAGE sql\n\
             BEGIN ATOMIC\n  \
             UPDATE users.users SET name = NULL WHERE id = who;\n  \
             UPDATE orders.orders SET status = 'cancelled' WHERE customer_id = who;\n\
             END;",
        ] {
            assert_eq!(
                findings(sql),
                [
                    "2: `orders` is the orders module's schema. A module's migrations change \
                     only its own schema: another module's data is reached through its \
                     contracts, never in SQL."
                ],
                "{sql}"
            );
        }
        passes(
            "CREATE FUNCTION users.note() RETURNS TEXT LANGUAGE sql\n\
             BEGIN ATOMIC\n  \
             -- Unlike orders.orders, users.users is ours.\n  \
             SELECT 'orders.orders is not ours';\n\
             END;",
        );
    }

    /// In such a body, an `END` closes a `CASE` too. A quoted name, such as
    /// `"end"`, a word after a name's dot, such as `end` in `r . end`, and
    /// `begin atomic`, a column with an alias, are names: Postgres 16 read
    /// each so in such a body.
    #[test]
    fn a_case_in_a_begin_atomic_body_does_not_end_it() {
        for sql in [
            "CREATE FUNCTION users.forget(who UUID) RETURNS TEXT LANGUAGE sql\n\
             BEGIN ATOMIC\n  \
             SELECT CASE WHEN name IS NULL THEN 'none'\n    \
             ELSE (CASE WHEN email IS NULL THEN 'name' ELSE 'both' END) END\n    \
             FROM users.users WHERE id = who;\n  \
             DELETE FROM users.users WHERE id = who RETURNING name;\n\
             END;",
            "CREATE FUNCTION users.forget() RETURNS INT LANGUAGE sql\n\
             BEGIN ATOMIC\n  \
             -- END; in a comment ends nothing,\n  \
             /* nor END; in this one, */\n  \
             SELECT \"end\" FROM users.ranges WHERE 'nor END; in a string' <> '';\n  \
             SELECT CASE WHEN r.end > 0 THEN 1. END + r . end FROM users.ranges AS r;\n  \
             SELECT begin atomic FROM users.ranges;\n  \
             DELETE FROM users.ranges RETURNING \"end\";\n\
             END;",
        ] {
            assert_eq!(statements(sql).len(), 1, "{sql}");
            passes(sql);
            // Nor does the body go on past its own `END`.
            assert_eq!(statements(&format!("{sql}\nSELECT 1;")).len(), 2, "{sql}");
        }
        // Outside such a body, a `;` ends the statement as it always did,
        // even after a `CASE` that lacks its `END`, which Postgres refuses.
        assert_eq!(
            statements("SELECT CASE WHEN true THEN 1;\nSELECT 1;").len(),
            2
        );
    }

    /// In such a body, a column's label may be `case` or `end`, after `AS`
    /// or bare, as Postgres 16 accepts. Only the `END` after the body's last
    /// `;` closes it, so such a label neither ends the body early nor keeps
    /// it open past its own `END`, where it would hide the statements after
    /// it from the check.
    #[test]
    fn a_label_named_case_or_end_ends_no_begin_atomic_body() {
        for label in ["AS case", "case", "AS end", "end"] {
            let procedure = format!(
                "CREATE PROCEDURE users.forget(who UUID) LANGUAGE sql\n\
                 BEGIN ATOMIC\n  \
                 SELECT count(*) {label} FROM users.users WHERE id = who;\n  \
                 DELETE FROM users.users WHERE id = who;\n\
                 END;"
            );
            assert_eq!(statements(&procedure).len(), 1, "{procedure}");
            passes(&procedure);
            let sql = format!("{procedure}\nDROP TABLE users.legacy;");
            assert_eq!(statements(&sql).len(), 2, "{sql}");
            fails(&sql, "of `users.legacy` removes data");
        }
        // An empty body ends at its `END` too.
        let sql = "CREATE PROCEDURE users.nothing() LANGUAGE sql BEGIN ATOMIC END;\n\
                   DROP TABLE users.legacy;";
        assert_eq!(statements(sql).len(), 2);
        fails(sql, "of `users.legacy` removes data");
    }

    /// So a `-- no-transaction` migration that creates such a function holds
    /// one statement.
    #[test]
    fn a_begin_atomic_body_is_one_statement_without_a_transaction() {
        passes(&format!("-- no-transaction\n{FORGET}"));
    }

    /// A rule whose actions are a list in parentheses, separated by `;`.
    /// Postgres 16 accepts it, sent as one message, as sqlx sends a
    /// migration, and psql sends it as one statement.
    const ARCHIVE: &str = "CREATE RULE users_forget AS ON DELETE TO users.users DO ALSO (\n  \
                           INSERT INTO users.archive (id, email) VALUES (OLD.id, OLD.email);\n  \
                           DELETE FROM users.ranges WHERE id = OLD.id\n\
                           );";

    /// A `;` in parentheses ends one of the rule's actions, not the
    /// statement: the `DELETE` runs when a user is deleted, never in the
    /// migration, so it is no backfill. The rule locks `users.users`, so the
    /// migration sets a lock timeout first.
    #[test]
    fn a_semicolon_in_parentheses_ends_no_statement() {
        passes(&format!("SET LOCAL lock_timeout = '5s';\n{ARCHIVE}"));
        assert_eq!(statements(ARCHIVE).len(), 1);
        // The statement after the parentheses is read on its own.
        let found = findings(&format!(
            "SET LOCAL lock_timeout = '5s';\n{ARCHIVE}\nDELETE FROM users.ranges;"
        ));
        assert_eq!(found.len(), 1, "{found:#?}");
        assert!(
            found[0].starts_with("6: `DELETE` of `users.ranges`"),
            "{found:#?}"
        );
    }

    /// So a `-- no-transaction` migration that creates such a rule holds one
    /// statement. Its one finding is the lock timeout, which such a
    /// migration cannot set.
    #[test]
    fn a_rule_is_one_statement_without_a_transaction() {
        assert_eq!(
            findings(&format!("-- no-transaction\n{ARCHIVE}")),
            [
                "2: this locks `users.users`, which exists already. No lock timeout is set: \
                 while it waits for a long transaction to release the table, every query that \
                 its lock would block waits behind it. A `-- no-transaction` migration holds \
                 one statement, so it cannot set one: take `-- no-transaction` away, since \
                 only statements that cannot run in a transaction need it, and start the \
                 migration with `SET LOCAL lock_timeout = '5s';`."
            ]
        );
    }

    /// A `)` that closes no `(` is ignored, as psql ignores it: the next
    /// `;` still ends the statement, which Postgres refuses, and the
    /// statement after it is read, and checked, on its own.
    #[test]
    fn a_parenthesis_that_closes_none_hides_no_statement() {
        for sql in [
            "SELECT 1);\nDELETE FROM users.ranges;",
            "CREATE RULE users_forget AS ON DELETE TO users.users DO ALSO (\n  \
             DELETE FROM users.archive WHERE id = OLD.id));\nDELETE FROM users.ranges;",
        ] {
            assert_eq!(statements(sql).len(), 2, "{sql}");
            fails(sql, "`DELETE` of `users.ranges`");
            fails(&format!("-- no-transaction\n{sql}"), "holds one statement");
        }
    }

    /// Nor does a parenthesis in a string, a quoted name, a comment or a
    /// body in dollar quotes count: the splitter skips them.
    #[test]
    fn a_parenthesis_in_text_opens_nothing() {
        for sql in [
            "SELECT '(';\nDELETE FROM users.ranges;",
            "SELECT E'\\'(';\nDELETE FROM users.ranges;",
            "SELECT 1 AS \"(\";\nDELETE FROM users.ranges;",
            "SELECT 1 /* ( /* ( */ */;\nDELETE FROM users.ranges;",
            "SELECT 1 -- (\n;\nDELETE FROM users.ranges;",
            "SELECT $q$($q$;\nDELETE FROM users.ranges;",
        ] {
            assert_eq!(statements(sql).len(), 2, "{sql}");
            fails(sql, "`DELETE` of `users.ranges`");
        }
    }

    #[test]
    fn quoted_text_and_comments_hide_nothing_and_add_nothing() {
        passes(
            "/* DROP TABLE users.users; */\n\
             -- ALTER TABLE users.users DROP COLUMN name;\n\
             CREATE TABLE users.notes (\n  id UUID PRIMARY KEY,\n  \
             body TEXT DEFAULT 'DROP TABLE users.users; it''s fine'\n);\n\
             CREATE FUNCTION users.touch() RETURNS trigger AS $body$\n\
             BEGIN UPDATE users.users SET name = 'x'; RETURN NEW; END;\n\
             $body$ LANGUAGE plpgsql;",
        );
    }

    #[test]
    fn every_primary_key_is_made_of_uuids() {
        passes("CREATE TABLE users.teams (id UUID PRIMARY KEY, name TEXT NOT NULL UNIQUE);");
        passes("CREATE TABLE IF NOT EXISTS users.teams (id uuid NOT NULL PRIMARY KEY);");
        passes(
            "CREATE TABLE users.teams (id UUID PRIMARY KEY);\n\
             CREATE TABLE users.team_members (\n  \
             team_id UUID NOT NULL REFERENCES users.teams (id),\n  \
             user_id UUID NOT NULL,\n  \
             CONSTRAINT team_members_pkey PRIMARY KEY (team_id, user_id)\n);",
        );
        // Their columns are another table's, or a query's, and so is the
        // key when `LIKE` copies the indexes.
        passes("CREATE TABLE users.teams_copy (LIKE users.users INCLUDING ALL);");
        passes("CREATE TABLE users.teams_copy (LIKE users.users INCLUDING INDEXES);");
        passes("CREATE TABLE users.archive (LIKE users.users, PRIMARY KEY (id));");
        for like in [
            "LIKE users.users",
            "LIKE users.users INCLUDING DEFAULTS INCLUDING CONSTRAINTS",
            "LIKE users.users INCLUDING ALL EXCLUDING INDEXES",
        ] {
            fails(
                &format!("CREATE TABLE users.teams_copy ({like});"),
                "`users.teams_copy` has no primary key",
            );
        }
        fails(
            "CREATE TABLE users.teams (name TEXT PRIMARY KEY);",
            "the primary key of `users.teams` holds `name`, a `text`",
        );
        fails(
            "CREATE TABLE users.teams (id BIGSERIAL PRIMARY KEY);",
            "holds `id`, a `bigserial`",
        );
        fails(
            "CREATE TABLE users.team_members (\n  team_id UUID NOT NULL,\n  \
             role TEXT NOT NULL,\n  PRIMARY KEY (team_id, role)\n);",
            "holds `role`, a `text`",
        );
        fails(
            "CREATE TABLE users.teams (id UUID, name TEXT UNIQUE);",
            "`users.teams` has no primary key",
        );
        fails(
            "CREATE TABLE users.teams (name TEXT PRIMARY KEY);",
            "`id UUID PRIMARY KEY`",
        );
    }

    #[test]
    fn a_timeout_of_zero_or_reset_bounds_nothing() {
        let alter = "ALTER TABLE users.users ADD COLUMN phone TEXT;";
        for set in [
            "SET LOCAL lock_timeout = '5s';\nSET LOCAL lock_timeout = '0';",
            "SET LOCAL lock_timeout = 0;",
            "SET LOCAL lock_timeout TO DEFAULT;",
            "SET LOCAL lock_timeout = '5s';\nRESET lock_timeout;",
            "SET LOCAL lock_timeout = '5s';\nRESET ALL;",
        ] {
            fails(&format!("{set}\n{alter}"), "No lock timeout is set");
        }
        for set in [
            "SET LOCAL lock_timeout = 5000;",
            "SET LOCAL lock_timeout TO '5s';",
            "SET LOCAL lock_timeout = '0';\nSET LOCAL lock_timeout = '2min';",
        ] {
            passes(&format!("{set}\n{alter}"));
        }
    }

    #[test]
    fn a_plain_set_outlives_a_migration_without_a_transaction() {
        let found = findings("-- no-transaction\nSET lock_timeout = '5s';");
        assert!(
            found
                .iter()
                .any(|finding| finding.contains("lasts for the session")),
            "{found:#?}"
        );
        assert!(
            found
                .iter()
                .all(|finding| !finding.contains("SET LOCAL lock_timeout = '5s'")),
            "SET LOCAL does nothing outside a transaction: {found:#?}"
        );
    }

    #[test]
    fn a_with_statement_that_changes_rows_is_a_backfill() {
        for sql in [
            "WITH batch AS (SELECT id FROM users.users) \
             DELETE FROM users.users WHERE id IN (SELECT id FROM batch);",
            "WITH gone AS (DELETE FROM users.users RETURNING id) SELECT count(*) FROM gone;",
            "WITH moved AS (UPDATE users.users SET locale = 'en' RETURNING id) \
             SELECT count(*) FROM moved;",
        ] {
            fails(sql, "in batches");
        }
        passes(
            "WITH picked AS (SELECT id FROM users.users FOR NO KEY UPDATE) \
             SELECT count(*) FROM picked;",
        );
    }

    #[test]
    fn a_table_created_if_not_exists_may_be_an_old_one() {
        fails(
            "CREATE TABLE IF NOT EXISTS users.users (id UUID);\n\
             CREATE INDEX users_email_idx ON users.users (email);",
            "CREATE INDEX CONCURRENTLY",
        );
    }

    #[test]
    fn every_table_dropped_or_emptied_is_checked() {
        for statement in [
            "TRUNCATE users.scratch, users.users",
            "TRUNCATE TABLE users.scratch, ONLY users.users * RESTART IDENTITY",
            "DROP TABLE users.scratch, users.users CASCADE",
        ] {
            fails(
                &format!(
                    "CREATE TABLE users.scratch (id UUID PRIMARY KEY);\nSET LOCAL lock_timeout = '5s';\n\
                     {statement};"
                ),
                "of `users.users` removes data",
            );
        }
        passes(
            "CREATE TABLE users.a (id UUID PRIMARY KEY);\nCREATE TABLE users.b (id UUID PRIMARY KEY);\n\
             TRUNCATE users.a, users.b;",
        );
    }

    #[test]
    fn dropping_a_constraint_needs_a_reason() {
        fails(
            "SET LOCAL lock_timeout = '5s';\n\
             ALTER TABLE users.users DROP CONSTRAINT users_pkey CASCADE;",
            "dropping a constraint of `users.users`",
        );
        fails(
            "SET LOCAL lock_timeout = '5s';\n\
             ALTER TABLE users.users DROP CONSTRAINT IF EXISTS users_email_key;",
            "dropping a constraint of `users.users`",
        );
        passes(
            "SET LOCAL lock_timeout = '5s';\n\
             -- safe: SET NOT NULL in 20270103000000 replaced it.\n\
             ALTER TABLE users.users DROP CONSTRAINT users_phone_not_null;",
        );
    }

    #[test]
    fn a_renamed_constraint_is_still_validated_later() {
        fails(
            "SET LOCAL lock_timeout = '5s';\n\
             ALTER TABLE users.users ADD CONSTRAINT phone_set CHECK (phone <> '') NOT VALID;\n\
             ALTER TABLE users.users RENAME CONSTRAINT phone_set TO phone_present;\n\
             ALTER TABLE users.users VALIDATE CONSTRAINT phone_present;",
            "Validate it in a later migration",
        );
    }

    #[test]
    fn a_primary_key_from_an_index_needs_columns_not_null_first() {
        let statement = "ALTER TABLE users.users ADD CONSTRAINT users_pkey PRIMARY KEY USING INDEX users_id_idx;";
        fails(
            &format!("SET LOCAL lock_timeout = '5s';\n{statement}"),
            "Make the columns `NOT NULL` first",
        );
        passes(&format!(
            "SET LOCAL lock_timeout = '5s';\n-- safe: id has been NOT NULL since 20270102000000.\n\
             {statement}"
        ));
    }

    #[test]
    fn a_null_default_fills_no_row() {
        for default in ["DEFAULT NULL", "DEFAULT (NULL)"] {
            fails(
                &format!(
                    "SET LOCAL lock_timeout = '5s';\n\
                     ALTER TABLE users.users ADD COLUMN locale TEXT NOT NULL {default};"
                ),
                "with `DEFAULT NULL`",
            );
        }
    }

    #[test]
    fn a_volatile_default_in_parentheses_still_rewrites_the_table() {
        fails(
            "SET LOCAL lock_timeout = '5s';\n\
             ALTER TABLE users.users ADD COLUMN token UUID DEFAULT (gen_random_uuid());",
            "rewrites `users.users`",
        );
        fails(
            "SET LOCAL lock_timeout = '5s';\n\
             ALTER TABLE users.users ADD COLUMN token INT NOT NULL DEFAULT (random() * 10)::int;",
            "rewrites `users.users`",
        );
        passes(
            "SET LOCAL lock_timeout = '5s';\n\
             ALTER TABLE users.users ADD COLUMN created_on DATE NOT NULL DEFAULT (now());",
        );
    }

    #[test]
    fn names_are_read_as_postgres_reads_them() {
        fails(
            "INSERT INTO users.notes SELECT * FROM orders . orders;",
            "the orders module's schema",
        );
        fails(
            "INSERT INTO users.notes SELECT * FROM \"orders\" . \"orders\";",
            "the orders module's schema",
        );
        // A quoted name keeps its case, so this table is not users.users.
        fails(
            "CREATE TABLE users.\"Users\" (id UUID PRIMARY KEY);\n\
             ALTER TABLE users.users ADD COLUMN phone TEXT;",
            "SET LOCAL lock_timeout",
        );
        passes(
            "CREATE TABLE users.\"Notes\" (id UUID PRIMARY KEY);\n\
             ALTER TABLE users.\"Notes\" ADD COLUMN body TEXT NOT NULL;",
        );
        passes(
            "CREATE TABLE Users.Notes (id UUID PRIMARY KEY);\n\
             ALTER TABLE USERS.notes ADD COLUMN body TEXT NOT NULL;",
        );
    }

    /// The pull request below this one was squashed onto `main` after this
    /// one left it, so the fork predates its migration.
    #[test]
    fn a_migration_squashed_onto_the_base_since_is_merged() {
        let root = std::env::temp_dir().join(format!("bento-squash-{}", std::process::id()));
        let migrations = "modules/users/infrastructure/migrations";
        fs::create_dir_all(root.join(migrations)).unwrap();
        let run = |args: &[&str]| {
            let mut all = vec![
                // None of the developer's hooks, which may run these tests.
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "user.name=test",
                "-c",
                "user.email=test@example.com",
                "-c",
                "commit.gpgsign=false",
            ];
            all.extend_from_slice(args);
            git(&root, &all).unwrap();
        };
        let write = |name: &str, sql: &str| {
            fs::write(root.join(migrations).join(name), sql).unwrap();
        };
        let first = "20270101000000_first.sql";
        let second = "20270102000000_second.sql";
        run(&["init", "-q", "-b", "main"]);
        fs::write(root.join("README"), "").unwrap();
        run(&["add", "."]);
        run(&["commit", "-q", "-m", "start"]);
        run(&["checkout", "-q", "-b", "lower"]);
        write(first, "CREATE TABLE users.a (id UUID PRIMARY KEY);\n");
        run(&["add", "."]);
        run(&["commit", "-q", "-m", "lower"]);
        run(&["checkout", "-q", "-b", "upper"]);
        write(
            first,
            "CREATE TABLE users.a (id UUID PRIMARY KEY, b TEXT);\n",
        );
        write(second, "CREATE TABLE users.c (id UUID PRIMARY KEY);\n");
        run(&["add", "."]);
        run(&["commit", "-q", "-m", "upper"]);
        // Squash the lower one onto main, as it was then.
        run(&["checkout", "-q", "main"]);
        run(&["checkout", "-q", "lower", "--", "."]);
        run(&["commit", "-q", "-m", "lower, squashed"]);
        run(&["checkout", "-q", "upper"]);

        let rewritten = changes(&root, "main").unwrap();
        // The upper one no longer rewrites it.
        run(&[
            "checkout",
            "-q",
            "main",
            "--",
            &format!("{migrations}/{first}"),
        ]);
        let kept = changes(&root, "main").unwrap();
        fs::remove_dir_all(&root).unwrap();

        let in_dir = |name: &str| Path::new(migrations).join(name);
        assert_eq!(rewritten.edited, vec![in_dir(first)]);
        let added = |changes: &Changes| -> Vec<PathBuf> {
            changes.added.iter().map(|m| m.path.clone()).collect()
        };
        assert_eq!(added(&rewritten), vec![in_dir(second)]);
        // The same copy as main's is no change.
        assert!(kept.edited.is_empty(), "{:?}", kept.edited);
        assert_eq!(added(&kept), vec![in_dir(second)]);
    }

    /// `release.yml` keeps the migrations of the same modules.
    #[test]
    fn a_module_is_gone_once_nothing_is_in_its_place() {
        let fixture = crate::Fixture::new();
        fixture.write("modules/users/README.md", "");
        fixture.write("modules/file", "");
        for (module, gone) in [("orders", true), ("users", false), ("file", false)] {
            assert_eq!(is_gone(&fixture.0, module), gone, "{module}");
        }
        #[cfg(unix)]
        {
            let link = fixture.0.join("modules/link");
            std::os::unix::fs::symlink("nowhere", link).unwrap();
            assert!(!is_gone(&fixture.0, "link"), "a link that leads nowhere");

            // What cannot be looked at may still be there.
            let unreadable = crate::Fixture::new();
            unreadable.write("modules", "a file");
            assert!(!is_gone(&unreadable.0, "orders"));
        }
    }

    #[test]
    fn migrations_that_cannot_be_listed_fail_the_check() {
        let root = std::env::temp_dir().join(format!("bento-xtask-{}", std::process::id()));
        let module = root.join("modules/users/infrastructure");
        fs::create_dir_all(&module).unwrap();
        // A file where the directory should be: read_dir fails, not with
        // NotFound.
        fs::write(module.join("migrations"), "").unwrap();
        fs::create_dir_all(root.join("modules/empty")).unwrap();

        let found = all(&root);
        fs::remove_dir_all(&root).unwrap();

        let err = found.unwrap_err();
        assert!(
            err.contains("modules/users/infrastructure/migrations"),
            "{err}"
        );
    }

    #[test]
    fn findings_name_the_statement_line() {
        let found = lint(
            "users",
            &modules(),
            "-- Phones.\n\nALTER TABLE users.users\n  ADD COLUMN phone TEXT;",
        );
        assert_eq!(found.first().map(|finding| finding.line), Some(3));
    }

    #[test]
    fn module_of_reads_migration_paths_only() {
        assert_eq!(
            module_of(Path::new(
                "modules/users/infrastructure/migrations/20270101120000_add_phone.sql"
            )),
            Some("users".to_owned())
        );
        assert_eq!(
            module_of(Path::new("modules/users/infrastructure/src/lib.rs")),
            None
        );
        assert_eq!(module_of(Path::new("docs/guides/migrations/x.sql")), None);
    }
}
