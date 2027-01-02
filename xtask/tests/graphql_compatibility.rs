//! What `cargo xtask graphql-compatibility` says of a change, in a repository
//! of its own (ADR 0238). Which changes break a client is tested beside the
//! comparison.

use std::{fs, path::PathBuf, process::Output};

const SCHEMA: &str = "server/schema.graphql";
const DECLARED: &str = "server/graphql-breaking.md";

/// A repository whose `main`, here and at its origin, has this schema, and the
/// folder in it that holds the project.
struct Repository(tempfile::TempDir, &'static str);

impl Repository {
    fn new(schema: Option<&str>) -> Self {
        Self::with_project_in("", schema)
    }

    fn with_project_in(folder: &'static str, schema: Option<&str>) -> Self {
        let repository = Self(tempfile::tempdir().expect("a folder"), folder);
        repository.write("README.md", "# A project\n");
        if let Some(schema) = schema {
            repository.write(SCHEMA, schema);
        }
        repository.git(&["init", "--quiet", "--initial-branch=main"]);
        repository.commit();
        repository.git(&["update-ref", "refs/remotes/origin/main", "main"]);
        repository.git(&["checkout", "--quiet", "-b", "change"]);
        repository
    }

    fn path(&self, path: &str) -> PathBuf {
        self.0.path().join(self.1).join(path)
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.path(path);
        fs::create_dir_all(path.parent().expect("a folder")).expect("the folder");
        fs::write(path, text).expect("the file");
    }

    fn git(&self, args: &[&str]) -> String {
        let git = checks::git_command(self.0.path())
            .args(["-c", "user.name=A", "-c", "user.email=a@example.com"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .output()
            .expect("git runs");
        assert!(git.status.success(), "git {args:?}: {git:?}");
        String::from_utf8(git.stdout).expect("UTF-8")
    }

    fn commit(&self) {
        self.git(&["add", "--all"]);
        self.git(&["commit", "--quiet", "--message", "As it is"]);
    }

    fn check(&self, options: &[&str]) -> Output {
        std::process::Command::new(env!("CARGO_BIN_EXE_xtask"))
            .arg("graphql-compatibility")
            .args(options)
            .current_dir(self.path(""))
            .env("CARGO_MANIFEST_DIR", self.path("xtask"))
            .output()
            .expect("xtask runs")
    }

    fn passes(&self, options: &[&str]) -> String {
        let checked = self.check(options);
        assert!(checked.status.success(), "{checked:?}");
        String::from_utf8(checked.stdout).expect("UTF-8")
    }

    fn refuses(&self, options: &[&str]) -> String {
        let checked = self.check(options);
        assert!(!checked.status.success(), "{checked:?}");
        String::from_utf8(checked.stderr).expect("UTF-8")
    }
}

/// A schema whose orders have these fields.
fn orders(fields: &str) -> String {
    format!("schema {{ query: Query }}\ntype Query {{ order: Order }}\ntype Order {{ {fields} }}\n")
}

#[test]
fn a_break_fails_until_its_own_line_declares_it() {
    let repository = Repository::new(Some(&orders("id: ID! note: String total: Int!")));
    repository.write(SCHEMA, &orders("id: ID! total: Int! remark: String"));

    let said = repository.refuses(&[]);

    assert!(said.contains("- `Order.note` is gone: a client"), "{said}");
    assert!(said.contains("1 change(s) to server/schema.graphql since origin/main"));
    assert!(said.contains("docs/adr/0037-what-the-api-promises-its-clients.md)"));
    let line = said.lines().last().expect("the line to declare it with");

    // As it is printed, it does not say why.
    repository.write(DECLARED, &format!("# Breaks\n\n{line}\n"));
    let again = repository.refuses(&[]);
    let (_, what) = line.split_once(": ").expect("a date"); // of today, or tomorrow
    assert!(again.trim_end().ends_with(what), "{again}");

    let (what, _) = line.split_once('<').expect("what to fill in");
    repository.write(DECLARED, &format!("# Breaks\n\n{what}use `remark`\n"));
    repository.commit();
    assert_eq!(repository.passes(&[]), "graphql: ok (1 declared)\n");

    // It lets no other break pass.
    repository.write(SCHEMA, &orders("id: ID! total: Int remark: String"));
    let said = repository.refuses(&[]);
    assert!(
        said.contains("- `Order.total` was `Int!`, and is `Int`: "),
        "{said}"
    );
    assert!(!said.contains("Order.note"), "{said}");
}

#[test]
fn a_change_is_compared_with_where_it_left_its_base() {
    let repository = Repository::new(Some(&orders("id: ID!")));
    repository.write(SCHEMA, &orders("id: ID! note: String"));
    repository.commit();
    assert_eq!(repository.passes(&[]), "graphql: ok (0 declared)\n");

    // What main has had since is not gone from the change.
    repository.git(&["checkout", "--quiet", "main"]);
    repository.write(SCHEMA, &orders("id: ID! total: Int!"));
    repository.commit();
    repository.git(&["checkout", "--quiet", "change"]);
    repository.passes(&["--base", "main"]);

    // A break is found whichever of the change's commits made it.
    repository.write(SCHEMA, &orders("note: String"));
    repository.commit();
    repository.write("README.md", "# Another\n");
    repository.commit();
    let said = repository.refuses(&["--base", "main"]);
    assert!(said.contains("`Order.id` is gone"), "{said}");

    let said = repository.refuses(&["--base", "elsewhere"]);
    assert!(said.contains("Pass --base <ref>"), "{said}");

    // The project may be one of several in its repository.
    let repository = Repository::with_project_in("apps/my api", Some(&orders("id: ID!")));
    assert_eq!(repository.passes(&[]), "graphql: ok (0 declared)\n");
    repository.write(SCHEMA, &orders("note: String"));
    let said = repository.refuses(&[]);
    assert!(said.contains("`Order.id` is gone"), "{said}");
}

#[test]
fn a_schema_may_come_and_not_go() {
    let repository = Repository::new(None);
    let none = "graphql: ok (no server/schema.graphql where the change left origin/main)\n";
    assert_eq!(repository.passes(&[]), none);
    repository.write(SCHEMA, &orders("id: ID!"));
    assert_eq!(repository.passes(&[]), none);

    let repository = Repository::new(Some(&orders("id: ID!")));
    fs::remove_file(repository.path(SCHEMA)).expect("the schema goes");
    let said = repository.refuses(&[]);
    assert!(said.contains("the operation `query` is gone"), "{said}");
}

#[test]
fn what_cannot_be_read_is_not_taken_for_nothing() {
    // async-graphql writes a reason's quotes as they are.
    let quoted = orders(r#"id: ID! note: String @deprecated(reason: "use "remark" instead")"#);
    let repository = Repository::new(Some(&orders("id: ID! note: String")));
    repository.write(SCHEMA, &quoted);
    let said = repository.refuses(&[]);
    assert!(said.starts_with("error: server/schema.graphql: "), "{said}");
    assert!(said.contains("write it without a `\"`"), "{said}");

    // Where the base has it, the change that repairs it can pass, and says so.
    let repository = Repository::new(Some(&quoted));
    repository.write(SCHEMA, &orders("id: ID! note: String"));
    let said = repository.refuses(&[]);
    let what = "`server/schema.graphql` could not be read before this change";
    assert!(said.contains(&format!("- {what}: ")), "{said}");
    repository.write(
        DECLARED,
        &format!("- 2027-01-01: {what}: only a quote went.\n"),
    );
    assert_eq!(repository.passes(&[]), "graphql: ok (1 declared)\n");

    // Nor is a folder in the place of a file,
    let repository = Repository::new(Some(&orders("id: ID!")));
    fs::create_dir(repository.path(DECLARED)).expect("a folder");
    let said = repository.refuses(&[]);
    assert!(
        said.starts_with("error: server/graphql-breaking.md: "),
        "{said}"
    );

    // or a base whose schema git cannot give, as in a clone without files.
    let repository = Repository::new(Some(&orders("id: ID!")));
    let id = repository.git(&["rev-parse", "main:server/schema.graphql"]);
    let (folder, file) = id.trim().split_at(2);
    let object = format!(".git/objects/{folder}/{file}");
    fs::remove_file(repository.path(&object)).expect("git held it");
    let said = repository.refuses(&[]);
    assert!(said.starts_with("error: `git cat-file "), "{said}");
}
