//! What a project is made of, as Bento's repository describes it in
//! `cargo-bento/template/recipe.toml`. Each release has a recipe of its own,
//! which any later command reads, so `format` says how it is written.

use toml_edit::{Document, Item, Table};

/// How the recipes that this command reads are written.
pub const FORMAT: i64 = 1;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Recipe {
    /// Files of the repository that a project gets, and folders, with every
    /// file in them.
    pub taken: Vec<String>,
    /// Files and folders of the project that come with the example alone.
    pub example: Vec<String>,
    /// Files that a project has once its tools ran, whoever wrote them first:
    /// what names one means the project's.
    pub later: Vec<String>,
    /// The other files of the repository that the placeholders read.
    pub read: Vec<String>,
    /// Sections of Markdown files that say nothing to a project.
    pub leave_out: Vec<Section>,
    /// What is different in a project.
    pub replace: Vec<Replacement>,
}

/// A section of a Markdown file, with those below it, by its heading's text.
#[derive(Debug, PartialEq, Eq)]
pub struct Section {
    pub file: String,
    pub heading: String,
}

/// What takes the place of `text`, which `file` holds once.
#[derive(Debug, PartialEq, Eq)]
pub struct Replacement {
    pub file: String,
    pub text: String,
    pub with: String,
}

/// Why a recipe cannot be used.
#[derive(Debug, PartialEq, Eq)]
pub enum Unusable {
    /// It is written in a way that a newer command reads, or an older one.
    Format(i64),
    /// It is not right.
    Wrong(String),
}

impl Recipe {
    pub fn parse(text: &str) -> Result<Self, Unusable> {
        let document = Document::parse(text).map_err(|err| Unusable::Wrong(err.to_string()))?;
        // First, since a recipe of another format may hold what this one does
        // not, in any other place.
        match document.as_table().get("format").and_then(Item::as_integer) {
            Some(FORMAT) => {}
            Some(other) => return Err(Unusable::Format(other)),
            None => return Err(Unusable::Wrong("it has no `format`".to_owned())),
        }

        let mut recipe = Self::default();
        for (key, value) in document.as_table() {
            let wrong = |what: &str| Unusable::Wrong(format!("`{key}` is not {what}"));
            let list = || strings(value).ok_or_else(|| wrong("a list of texts"));
            match key {
                "format" => {}
                "taken" => recipe.taken = list()?,
                "example" => recipe.example = list()?,
                "later" => recipe.later = list()?,
                "read" => recipe.read = list()?,
                "leave-out" => {
                    recipe.leave_out = tables(value, ["file", "heading"])
                        .ok_or_else(|| wrong("a list of a `file` and a `heading` each"))?
                        .into_iter()
                        .map(|[file, heading]| Section { file, heading })
                        .collect();
                }
                "replace" => {
                    recipe.replace = tables(value, ["file", "text", "with"])
                        .ok_or_else(|| wrong("a list of a `file`, a `text` and a `with` each"))?
                        .into_iter()
                        .map(|[file, text, with]| Replacement { file, text, with })
                        .collect();
                }
                _ => return Err(Unusable::Wrong(format!("it has an unknown key, `{key}`"))),
            }
        }
        Ok(recipe)
    }
}

/// Whether `path` is one of `listed`, or in a folder that is.
pub fn holds(listed: &[String], path: &str) -> bool {
    listed.iter().any(|listed| {
        path.strip_prefix(listed.as_str())
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    })
}

fn strings(item: &Item) -> Option<Vec<String>> {
    item.as_array()?
        .iter()
        .map(|value| value.as_str().map(str::to_owned))
        .collect()
}

/// The texts of `keys`, and of no other key, in each of a list of tables.
fn tables<const N: usize>(item: &Item, keys: [&str; N]) -> Option<Vec<[String; N]>> {
    let of_table = |table: &Table| {
        let texts: Vec<String> = keys
            .iter()
            .map(|key| table.get(key)?.as_str().map(str::to_owned))
            .collect::<Option<_>>()?;
        (table.len() == N).then_some(())?;
        texts.try_into().ok()
    };
    item.as_array_of_tables()?.iter().map(of_table).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(texts: &[&str]) -> Vec<String> {
        texts.iter().map(|&text| text.to_owned()).collect()
    }

    #[test]
    fn reads_every_key() {
        let recipe = Recipe::parse(
            r#"
format = 1
taken = ["Dockerfile", "modules/orders"]
example = ["modules/orders"]
later = ["Cargo.lock"]
read = ["Cargo.toml"]

[[leave-out]]
file = "server/AGENTS.md"
heading = "Only here"

[[replace]]
file = "deny.toml"
text = "allow-git = []"
with = "allow-git = [{{git}}]"
"#,
        );
        assert_eq!(
            recipe,
            Ok(Recipe {
                taken: texts(&["Dockerfile", "modules/orders"]),
                example: texts(&["modules/orders"]),
                later: texts(&["Cargo.lock"]),
                read: texts(&["Cargo.toml"]),
                leave_out: vec![Section {
                    file: "server/AGENTS.md".to_owned(),
                    heading: "Only here".to_owned(),
                }],
                replace: vec![Replacement {
                    file: "deny.toml".to_owned(),
                    text: "allow-git = []".to_owned(),
                    with: "allow-git = [{{git}}]".to_owned(),
                }],
            })
        );
    }

    #[test]
    fn a_recipe_of_another_format_is_not_read_any_further() {
        let newer = "format = 2\ntaken = { from = \"elsewhere\" }\nnew = true\n";
        assert_eq!(Recipe::parse(newer), Err(Unusable::Format(2)));
    }

    #[test]
    fn says_what_is_wrong() {
        for (text, why) in [
            ("taken = []", "it has no `format`"),
            ("format = \"1\"", "it has no `format`"),
            ("format = 1\ntakes = []", "it has an unknown key, `takes`"),
            ("format = 1\ntaken = [1]", "`taken` is not a list of texts"),
            (
                "format = 1\n[[replace]]\nfile = \"a\"\ntext = \"b\"\nwtih = \"c\"",
                "`replace` is not a list of a `file`, a `text` and a `with` each",
            ),
            (
                "format = 1\n[[leave-out]]\nfile = \"a\"\nheading = \"b\"\nwhy = \"c\"",
                "`leave-out` is not a list of a `file` and a `heading` each",
            ),
        ] {
            assert_eq!(
                Recipe::parse(text),
                Err(Unusable::Wrong(why.to_owned())),
                "{text}"
            );
        }
    }

    #[test]
    fn a_folder_holds_its_files_and_no_others() {
        let listed = texts(&["modules/orders", "Dockerfile"]);
        assert!(holds(&listed, "modules/orders/api/src/lib.rs"));
        assert!(holds(&listed, "Dockerfile"));
        assert!(!holds(&listed, "modules/orders-api/src/lib.rs"));
        assert!(!holds(&listed, "modules"));
    }
}
