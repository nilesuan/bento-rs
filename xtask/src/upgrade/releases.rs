//! The guide in Bento's own repository, `framework/UPGRADE.md`: what each
//! project reads of a release has to be there when the release is made, and
//! `cargo bento update` has to be able to read it.

use std::{fs, path::Path};

use super::{Guide, HERE, UNRELEASED, Version};

/// The folder that has one for the codemods of each release that needs any:
/// by its number, or `unreleased`.
const CODEMODS: &str = "cargo-bento/codemods";

/// The first release that a project can take as packages.
const FIRST: Version = Version {
    major: 0,
    minor: 5,
    patch: 0,
};

/// What is wrong with the guide of the repository at `root`, whose packages
/// are of `version`.
pub(super) fn check(root: &Path, version: &str) -> Vec<String> {
    let guide = fs::read_to_string(root.join(HERE)).map_err(|err| err.to_string());
    let mut codemods = Vec::new();
    for folder in fs::read_dir(root.join(CODEMODS)).into_iter().flatten() {
        match folder {
            Ok(folder) if folder.path().is_dir() => {
                codemods.push(folder.file_name().to_string_lossy().into_owned());
            }
            Ok(_) => {}
            Err(err) => return vec![format!("{CODEMODS}: {err}")],
        }
    }
    codemods.sort();
    problems(guide, version, &codemods)
}

fn problems(guide: Result<String, String>, version: &str, codemods: &[String]) -> Vec<String> {
    let guide = match guide.and_then(|text| Guide::parse(&text)) {
        Ok(guide) => guide,
        Err(why) => {
            return vec![format!(
                "framework/UPGRADE.md cannot be read: {why}. `cargo bento update` shows a project \
                 the sections of the releases that it passes, and the project's checks read them \
                 too. framework/AGENTS.md says what a section holds."
            )];
        }
    };
    let mut problems = Vec::new();
    let newest = guide.releases().next().map(|(release, _)| release);
    if let Some(version) = Version::parse(version)
        && version >= FIRST
        && newest != Some(version)
    {
        let newest = newest.map_or("it has none".to_owned(), |newest| {
            format!("its newest is `## {newest}`")
        });
        problems.push(format!(
            "framework/UPGRADE.md has to have `## {version}` as the section of its newest \
             release, since Cargo.toml has that version, and {newest}. The pull request of a \
             release renames `## {UNRELEASED}` to that, or adds the section if there is none: \
             docs/product/build-and-deployment.md says how, under \"Make a release\"."
        ));
    }
    for folder in codemods {
        let has_a_section = guide.sections.iter().any(|section| match section.version {
            Some(release) => release.to_string() == *folder,
            None => *folder == UNRELEASED.to_lowercase(),
        });
        if !has_a_section {
            problems.push(format!(
                "{CODEMODS}/{folder} is for no section of framework/UPGRADE.md, so no project \
                 would be told of its codemods. The folder has the number of the release, such \
                 as `0.6.0`, or is `unreleased`, for `## {UNRELEASED}`. The pull request of a \
                 release renames it with the section."
            ));
        }
    }
    problems
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Fixture;

    const FROM: &str = "One deploy takes a project here from 0.4.0 or later.\n\nNothing to do.\n";

    fn found(guide: &str, version: &str, codemods: &[&str]) -> Vec<String> {
        let codemods: Vec<String> = codemods.iter().map(|it| (*it).to_owned()).collect();
        problems(Ok(guide.to_owned()), version, &codemods)
    }

    #[test]
    fn a_release_has_its_section_as_the_newest() {
        let unreleased = format!("# Upgrade\n\n## Unreleased\n\n{FROM}");
        assert_eq!(found(&unreleased, "0.4.0", &[]), [""; 0], "no package yet");
        let missing = found(&unreleased, "0.5.0", &[]);
        assert_eq!(missing.len(), 1, "{missing:#?}");
        assert!(
            missing[0].contains("has to have `## 0.5.0`") && missing[0].contains("it has none"),
            "{missing:#?}"
        );

        let released = format!("# Upgrade\n\n## 0.5.0\n\n{FROM}");
        assert_eq!(found(&released, "0.5.0", &[]), [""; 0]);
        let since = format!("{}\n{}", unreleased, released.replace("# Upgrade\n\n", ""));
        assert_eq!(found(&since, "0.5.0", &[]), [""; 0], "main, after it");
        let forgotten = found(&since, "0.6.0", &[]);
        assert!(
            forgotten[0].contains("its newest is `## 0.5.0`"),
            "{forgotten:#?}"
        );
    }

    #[test]
    fn a_folder_of_codemods_is_for_a_section() {
        let released = format!("## 0.5.0\n\n{FROM}");
        let both = format!("## Unreleased\n\n{FROM}\n{released}");
        assert_eq!(found(&both, "0.5.0", &["0.5.0", "unreleased"]), [""; 0]);
        for (folder, guide) in [
            ("unreleased", &released),
            ("0.6.0", &both),
            ("Unreleased", &both),
            ("v0.5.0", &both),
        ] {
            let found = found(guide, "0.5.0", &[folder]);
            assert_eq!(found.len(), 1, "{folder}: {found:#?}");
            assert!(
                found[0].contains(&format!("{folder} is for no section")),
                "{found:#?}"
            );
        }

        // Of the repository, only the folders are for one.
        let repository = Fixture::new();
        repository.write(HERE, &both);
        repository.write(&format!("{CODEMODS}/README.md"), "");
        assert_eq!(check(&repository.0, "0.5.0"), [""; 0]);
        repository.write(&format!("{CODEMODS}/0.6.0/greet.yml"), "");
        let found = check(&repository.0, "0.5.0");
        assert_eq!(found.len(), 1, "{found:#?}");
        assert!(found[0].contains("0.6.0 is for no section"), "{found:#?}");
    }

    #[test]
    fn a_guide_that_no_program_can_read_is_refused() {
        let found = found("# Upgrade\n", "0.4.0", &[]);
        assert_eq!(found.len(), 1, "{found:#?}");
        assert!(found[0].contains("cannot be read: it has no section"));

        let missing = problems(Err("no such file".to_owned()), "0.4.0", &[]);
        assert!(missing[0].contains("cannot be read: no such file"));
    }
}
