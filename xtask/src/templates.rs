//! The files of `xtask/templates/`, which `cargo xtask new-module` and
//! `cargo xtask new-use-case` write code from. They are compiled in: a
//! project that takes the checks as a package has no such folder
//! ([ADR 0200](../../docs/adr/0200-give-a-project-the-checks-as-a-package.md)).

macro_rules! templates {
    ($($path:literal),* $(,)?) => {
        &[$(($path, include_str!(concat!("../templates/", $path, ".tmpl")))),*]
    };
}

/// Each file's path from there, without its `.tmpl`, and its text.
const TEMPLATES: &[(&str, &str)] = templates![
    "module/modules/warehouse/api/Cargo.toml",
    "module/modules/warehouse/api/src/dto.rs",
    "module/modules/warehouse/api/src/graphql.rs",
    "module/modules/warehouse/api/src/lib.rs",
    "module/modules/warehouse/api/src/rest.rs",
    "module/modules/warehouse/application/Cargo.toml",
    "module/modules/warehouse/application/src/create_tiny_widget.rs",
    "module/modules/warehouse/application/src/erase_owner.rs",
    "module/modules/warehouse/application/src/lib.rs",
    "module/modules/warehouse/application/src/list_tiny_widgets.rs",
    "module/modules/warehouse/application/src/view.rs",
    "module/modules/warehouse/domain/Cargo.toml",
    "module/modules/warehouse/domain/policies/WarehouseSelfService.json",
    "module/modules/warehouse/domain/src/authorization.rs",
    "module/modules/warehouse/domain/src/error.rs",
    "module/modules/warehouse/domain/src/lib.rs",
    "module/modules/warehouse/domain/src/ports.rs",
    "module/modules/warehouse/domain/src/tiny_widget.rs",
    "module/modules/warehouse/infrastructure/Cargo.toml",
    "module/modules/warehouse/infrastructure/build.rs",
    "module/modules/warehouse/infrastructure/migrations/00000000000000_create_tiny_widgets.sql",
    "module/modules/warehouse/infrastructure/sqlx.toml",
    "module/modules/warehouse/infrastructure/src/lib.rs",
    "module/modules/warehouse/infrastructure/src/memory.rs",
    "module/modules/warehouse/infrastructure/src/postgres.rs",
    "module/modules/warehouse/infrastructure/tests/contract.rs",
    "module/modules/warehouse/infrastructure/tests/postgres.rs",
    "module/server/src/warehouse.rs",
    "module/server/tests/api/warehouse.rs",
    "use-case/change/graphql.rs",
    "use-case/change/rest.rs",
    "use-case/change/use_case.rs",
    "use-case/delete/graphql.rs",
    "use-case/delete/rest.rs",
    "use-case/delete/use_case.rs",
    "use-case/get/graphql.rs",
    "use-case/get/rest.rs",
    "use-case/get/use_case.rs",
];

/// Every template under `folder`, by its path from there, with its text.
pub(crate) fn under(folder: &str) -> Vec<(&'static str, &'static str)> {
    TEMPLATES
        .iter()
        .filter_map(|(path, text)| {
            let path = path.strip_prefix(folder)?.strip_prefix('/')?;
            Some((path, *text))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    /// One that the list lacks would be left out of what the generators
    /// write, without a word.
    #[test]
    fn the_list_holds_each_file_of_the_folder() {
        let folder = "xtask/templates/";
        let files = crate::links::files(&crate::workspace_root(), &mut Vec::new());
        let files: BTreeSet<&str> = files
            .iter()
            .filter_map(|file| file.strip_prefix(folder))
            .map(|file| {
                file.strip_suffix(".tmpl")
                    .unwrap_or_else(|| panic!("{folder}{file} does not end in `.tmpl`"))
            })
            .collect();
        let listed: BTreeSet<&str> = TEMPLATES.iter().map(|(path, _)| *path).collect();

        assert_eq!(
            listed, files,
            "list each file of {folder} in TEMPLATES, in xtask/src/templates.rs"
        );
        assert_eq!(listed.len(), TEMPLATES.len(), "a file is listed twice");
    }

    #[test]
    fn a_folders_templates_are_those_below_it() {
        let get: Vec<&str> = under("use-case/get")
            .into_iter()
            .map(|(path, _)| path)
            .collect();
        assert_eq!(get, ["graphql.rs", "rest.rs", "use_case.rs"]);
        assert!(
            under("use-case/get")
                .iter()
                .all(|(_, text)| !text.is_empty())
        );
        assert!(under("use").is_empty(), "a folder's whole name");
    }
}
