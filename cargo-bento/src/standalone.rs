//! The manifest of one of Bento's packages, as a project has it that took the
//! package over.
//!
//! In Bento's repository a package takes its version, its edition and its
//! dependencies from the workspace that it is in. In a project's, the same
//! words would mean the project's own: a version that is not Bento's, for
//! which Cargo passes the copy over, and dependencies that the project may
//! lack, or may ask for in another way one day. So each is written out where
//! it stands, as the release has it, on one line, and the rest of the file
//! stays as it is, to the byte.
//!
//! What comes out follows from the release alone, whatever the project's own
//! manifest says. So it can be made again for the release that a copy is of,
//! and for a newer one, to see what changed between the two.

use std::ops::Range;

use toml_edit::{Document, Item, TableLike, Value};

use crate::{
    manifest::{Manifest, at},
    source::{Source, quoted},
};

/// The tables of a manifest that hold dependencies, at its top and in each
/// `[target.…]`.
const DEPENDENCIES: [&str; 3] = ["dependencies", "dev-dependencies", "build-dependencies"];

/// `text`, the manifest of a package in the workspace whose root manifest is
/// `workspace`, with all that it takes from there written out, but for its
/// lints: those are the project's. Bento's own packages come from `source`.
pub fn manifest(text: &str, workspace: &Manifest, source: &Source) -> Result<String, String> {
    let document = Document::parse(text).map_err(|err| err.to_string())?;
    let root: &dyn TableLike = document.as_table();
    let mut edits: Vec<(Range<usize>, String)> = Vec::new();

    let package = at(root, &["package"]).ok_or("it has no [package]")?;
    for (key, _) in package.iter().filter(|(_, value)| inherits(value)) {
        let value = field(key, workspace)?;
        edits.push((place(package, key)?, format!("{key} = {value}")));
    }
    let targets = at(root, &["target"]);
    let targets = targets.into_iter().flat_map(TableLike::iter);
    let targets = targets.filter_map(|(_, target)| target.as_table_like());
    for parent in std::iter::once(root).chain(targets) {
        for table in DEPENDENCIES.iter().filter_map(|kind| at(parent, &[kind])) {
            for (name, entry) in table.iter() {
                if let Some(entry) = dependency(name, entry, workspace, source)? {
                    edits.push((place(table, name)?, format!("{name} = {entry}")));
                }
            }
        }
    }

    edits.sort_by_key(|(range, _)| range.start);
    let mut out = String::with_capacity(text.len());
    let mut done = 0;
    for (range, new) in edits {
        out.push_str(&text[done..range.start]);
        out.push_str(&new);
        done = range.end;
    }
    out.push_str(&text[done..]);
    Ok(out)
}

/// Whether a value is the workspace's: `version.workspace = true`.
fn inherits(value: &Item) -> bool {
    let said = value.as_table_like().and_then(|it| it.get("workspace"));
    said.and_then(Item::as_bool) == Some(true)
}

/// What the workspace gives its packages as `key` of their `[package]`.
fn field(key: &str, workspace: &Manifest) -> Result<String, String> {
    match key {
        // A project publishes no copy, whatever Bento does with its own.
        "publish" => return Ok("false".to_owned()),
        "readme" | "license-file" => {
            return Err(format!(
                "it takes its {key} from the workspace, a path that leads nowhere from its folder"
            ));
        }
        _ => {}
    }
    let fields = workspace.table("workspace.package");
    let value = fields.and_then(|fields| on_one_line(fields.get(key)?.as_value()?));
    value.ok_or_else(|| format!("the workspace gives its packages no {key}"))
}

/// Where `table` has `name` and its value.
fn place(table: &dyn TableLike, name: &str) -> Result<Range<usize>, String> {
    let place = || {
        let (key, value) = table.get_key_value(name)?;
        let end = match value {
            Item::Value(value) => value.span()?.end,
            // `name.workspace = true`, and no more of it further on.
            Item::Table(dotted) if dotted.is_dotted() && dotted.len() == 1 => {
                dotted.get("workspace")?.span()?.end
            }
            _ => return None,
        };
        Some(key.span()?.start..end)
    };
    place().ok_or_else(|| {
        format!(
            "it asks for `{name}` in a way that this command does not read, which knows \
             `{name}.workspace = true` and `{name} = {{ workspace = true, … }}`"
        )
    })
}

/// What stands for the dependency `name` of a package whose manifest says
/// `entry` of it, or `None` where that takes nothing from the workspace.
fn dependency(
    name: &str,
    entry: &Item,
    workspace: &Manifest,
    source: &Source,
) -> Result<Option<String>, String> {
    let Some(asked) = entry.as_table_like() else {
        return Ok(None);
    };
    if asked.contains_key("path") {
        return Err(format!(
            "it takes {name} from a folder beside it, which a project lacks"
        ));
    }
    if !inherits(entry) {
        return Ok(None);
    }
    let given = workspace.table("workspace.dependencies");
    let given = given
        .and_then(|given| given.get(name))
        .ok_or_else(|| format!("the workspace has no dependency called {name}"))?;
    let unread = |key: &str| format!("it says `{key}` of {name}, which this command does not read");

    // What the package says itself. Its features come on top of the
    // workspace's.
    let mut features = listed(given).ok_or_else(|| unread("features"))?;
    let mut every_default = false;
    let mut optional = false;
    for (key, value) in asked.iter() {
        match (key, value.as_bool()) {
            ("workspace", _) => {}
            ("default-features", Some(true)) => every_default = true,
            ("optional", Some(said)) => optional = said,
            ("features", _) => {
                let more = listed(entry).ok_or_else(|| unread(key))?;
                features.extend(more);
            }
            _ => return Err(unread(key)),
        }
    }
    let mut once: Vec<String> = Vec::new();
    for feature in features {
        if !once.contains(&feature) {
            once.push(feature);
        }
    }

    // What the workspace says, in its order, with both's features in place of
    // its own.
    let mut says: Vec<(&str, String)> = Vec::new();
    if let Some(version) = given.as_str() {
        says.push(("version", quoted(version)));
    }
    for (key, value) in given.as_table_like().into_iter().flat_map(TableLike::iter) {
        if key != "features" && !(key == "default-features" && every_default) {
            let value = value.as_value().and_then(on_one_line);
            says.push((key, value.ok_or_else(|| unread(key))?));
        }
    }
    if !once.is_empty() {
        says.push(("features", format!("[{}]", once.join(", "))));
    }
    if optional {
        says.push(("optional", "true".to_owned()));
    }

    let of_the_release = || {
        let given = given.as_table_like()?;
        Some((
            given.get("package")?.as_str()?,
            given.get("path")?.as_str()?,
        ))
    };
    if let Some((package, folder)) = of_the_release() {
        // Its place and its version are the release's.
        says.retain(|(key, _)| !["package", "path", "version"].contains(key));
        let place = source.dependency(package, folder.as_ref());
        let place = place.trim_end_matches(" }");
        let more = says.iter().map(|(key, value)| format!(", {key} = {value}"));
        return Ok(Some(format!("{place}{} }}", more.collect::<String>())));
    }
    if says.iter().any(|(key, _)| *key == "path") {
        return Err(format!("{name} is none of the packages that a project has"));
    }
    if let [("version", version)] = says.as_slice() {
        return Ok(Some(version.clone()));
    }
    let says: Vec<String> = says
        .iter()
        .map(|(key, value)| format!("{key} = {value}"))
        .collect();
    Ok(Some(format!("{{ {} }}", says.join(", "))))
}

/// The features that `entry` asks for, as they stand in a list. `None` if it
/// says something else there.
fn listed(entry: &Item) -> Option<Vec<String>> {
    match entry.as_table_like().and_then(|it| it.get("features")) {
        None => Some(Vec::new()),
        Some(features) => features.as_array()?.iter().map(on_one_line).collect(),
    }
}

/// A value on one line. `None` for one that no field of a package has, and no
/// dependency.
fn on_one_line(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(quoted(text.value())),
        Value::Boolean(said) => Some(said.value().to_string()),
        Value::Array(list) => {
            let each: Vec<String> = list.iter().map(on_one_line).collect::<Option<_>>()?;
            Some(format!("[{}]", each.join(", ")))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    const WORKSPACE: &str = r#"[workspace.package]
version = "1.2.3"
edition = "2024"
keywords = [
    "api",
    "web",
]
publish = true

[workspace.dependencies]
kernel = { package = "a-kernel", path = "shared/kernel", version = "=1.2.3" }
anyhow = "1.0.105"
# Why.
axum = { version = "0.8.9", default-features = false, features = [
    "macros", # one
    "json",
] }
bare = { version = "2.0.0", default-features = false }
mine = { path = "modules/mine" }
"#;

    fn tag() -> Source {
        Source::Tag("v1.2.3".to_owned())
    }

    fn written(text: &str, source: &Source) -> Result<String, String> {
        manifest(
            text,
            &Manifest::parse(WORKSPACE).expect("a manifest"),
            source,
        )
    }

    /// What stands for one line below `[dependencies]`.
    fn line(line: &str) -> Result<String, String> {
        let start = "[package]\nname = \"it\"\n\n[dependencies]\n";
        let written = written(&format!("{start}{line}\n"), &tag())?;
        let line = written.strip_prefix(start).expect("the rest as it was");
        Ok(line.trim_end().to_owned())
    }

    #[test]
    fn what_a_package_takes_from_its_workspace_is_written_out() {
        let text = r#"# A comment first.
[package]
name = "a-package"
description = "It says \"what\" it is."
version.workspace = true
edition = { workspace = true }
keywords.workspace = true
publish.workspace = true

# What code calls it.
[lib]
name = "package"

[dependencies]
kernel.workspace = true
# Why this one,
# in two lines.
axum = { workspace = true, features = ["json", "ws"] } # and beside it
own = "3.0.0"
bare = { workspace = true, default-features = true, optional = true }

[target.'cfg(unix)'.dependencies]
anyhow.workspace = true

[build-dependencies]
anyhow.workspace = true

[dev-dependencies]
kernel = { workspace = true, features = ["testing"] }

[features]
more = ["dep:bare"]

[lints]
workspace = true

# Last.
[package.metadata.verus]
verify = true
"#;
        let kernel = tag().dependency("a-kernel", "shared/kernel".as_ref());
        let kernel = kernel.trim_end_matches(" }");
        assert_eq!(
            written(text, &tag()).expect("a manifest"),
            format!(
                r#"# A comment first.
[package]
name = "a-package"
description = "It says \"what\" it is."
version = "1.2.3"
edition = "2024"
keywords = ["api", "web"]
publish = false

# What code calls it.
[lib]
name = "package"

[dependencies]
kernel = {kernel} }}
# Why this one,
# in two lines.
axum = {{ version = "0.8.9", default-features = false, features = ["macros", "json", "ws"] }} # and beside it
own = "3.0.0"
bare = {{ version = "2.0.0", optional = true }}

[target.'cfg(unix)'.dependencies]
anyhow = "1.0.105"

[build-dependencies]
anyhow = "1.0.105"

[dev-dependencies]
kernel = {kernel}, features = ["testing"] }}

[features]
more = ["dep:bare"]

[lints]
workspace = true

# Last.
[package.metadata.verus]
verify = true
"#
            )
        );
    }

    #[test]
    fn the_releases_own_packages_come_from_where_the_project_takes_them() {
        let text = "[package]\nname = \"it\"\n\n[dependencies]\nkernel.workspace = true\n";
        let registry = Source::CratesIo("1.2.3".to_owned());
        for source in [tag(), Source::Rev("0a1b2c3".to_owned()), registry] {
            let kernel = source.dependency("a-kernel", "shared/kernel".as_ref());
            assert_eq!(
                written(text, &source),
                Ok(text.replace("kernel.workspace = true", &format!("kernel = {kernel}")))
            );
        }
    }

    #[test]
    fn refuses_what_it_does_not_read() {
        for (said, why) in [
            (
                "gone.workspace = true",
                "the workspace has no dependency called gone",
            ),
            (
                "mine.workspace = true",
                "mine is none of the packages that a project has",
            ),
            (
                "beside = { path = \"../beside\" }",
                "it takes beside from a folder beside it, which a project lacks",
            ),
            (
                "axum = { workspace = true, public = true }",
                "it says `public` of axum, which this command does not read",
            ),
            (
                "axum = { workspace = true, features = \"ws\" }",
                "it says `features` of axum, which this command does not read",
            ),
            (
                "anyhow = { workspace = true, default-features = false }",
                "it says `default-features` of anyhow, which this command does not read",
            ),
            (
                "axum.workspace = true\naxum.optional = true",
                "it asks for `axum` in a way that this command does not read, which knows \
                 `axum.workspace = true` and `axum = { workspace = true, … }`",
            ),
        ] {
            assert_eq!(line(said), Err(why.to_owned()), "{said}");
        }
        for (text, why) in [
            ("[lib]\nname = \"it\"\n", "it has no [package]"),
            (
                "[package]\nlicense.workspace = true\n",
                "the workspace gives its packages no license",
            ),
            (
                "[package]\nreadme.workspace = true\n",
                "it takes its readme from the workspace, a path that leads nowhere from its folder",
            ),
        ] {
            assert_eq!(written(text, &tag()), Err(why.to_owned()), "{text}");
        }
    }

    /// Each of Bento's packages, as it is here: a manifest that says a thing
    /// in a way of its own shows before a release has it.
    #[test]
    fn each_package_here_stands_on_its_own() {
        let root = checks::workspace_root();
        let read = |path: &str| std::fs::read_to_string(root.join(path)).expect(path);
        let workspace = Manifest::parse(&read("Cargo.toml")).expect("a manifest");
        let packages = workspace.packages();
        assert!(packages.len() > 20, "{packages:?}");

        let names = |table: Option<&dyn TableLike>| {
            let table = table.into_iter().flat_map(TableLike::iter);
            table
                .map(|(name, _)| name.to_owned())
                .collect::<BTreeSet<_>>()
        };
        for (package, folder) in packages {
            let before = read(&format!("{}/Cargo.toml", folder.display()));
            let after = manifest(&before, &workspace, &tag()).expect(&package);
            let lints = "[lints]\nworkspace = true\n";
            assert!(after.contains(lints), "{package}: {after}");
            assert!(
                !after.replace(lints, "").contains("workspace"),
                "{package}: {after}"
            );

            let [before, after] =
                [before, after].map(|text| Document::parse(text).expect("a manifest"));
            assert_eq!(
                names(Some(before.as_table())),
                names(Some(after.as_table()))
            );
            for table in DEPENDENCIES.iter().chain(&["package"]) {
                assert_eq!(
                    names(at(before.as_table(), &[table])),
                    names(at(after.as_table(), &[table])),
                    "{package}: [{table}]"
                );
            }
        }
    }
}
