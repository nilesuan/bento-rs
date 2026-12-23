//! `cargo xtask rename <name>`: turns the template into your project.
//!
//! The current name is the binary's name in `server/Cargo.toml`. Every
//! occurrence of `<current>-rs` and `<current>` in files tracked by git
//! becomes `<name>`. If the `origin` remote points somewhere new, the
//! repository URL is rewritten to it too.
//!
//! Files in [`KEEP`] describe the template itself and stay true in a project
//! made from it, so they keep the template's name.

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

/// What [`run`] changed.
#[derive(Debug)]
pub struct Renamed {
    pub from: String,
    pub files: Vec<PathBuf>,
}

/// Files that are left as they are.
const KEEP: &[&str] = &["docs/guides/new-project.md"];

/// Names a workspace package already uses; the binary must not take one.
const RESERVED: &[&str] = &["kernel", "platform", "server", "web", "xtask"];

/// Names that Cargo refuses for a binary, since its build directory has
/// folders called that. It would then run no command in the project, not
/// even this one, to pick another.
const FORBIDDEN: &[&str] = &["build", "deps", "examples", "incremental"];

pub fn run(root: &Path, new_name: &str) -> Result<Renamed, String> {
    validate(new_name)?;
    let manifest = read(&root.join("server/Cargo.toml"))?;
    let current =
        binary_name(&manifest).ok_or("could not find the [[bin]] name in server/Cargo.toml")?;
    if current == new_name {
        return Ok(Renamed {
            from: current,
            files: Vec::new(),
        });
    }

    let old_url = repository_url(&read(&root.join("Cargo.toml"))?);
    let new_url = origin_url(root);
    let urls = match (old_url.as_deref(), new_url.as_deref()) {
        (Some(old), Some(new)) if old != new => Some((old, new)),
        _ => None,
    };

    let mut files = Vec::new();
    for relative in tracked_files(root)? {
        if is_kept(&relative) {
            continue;
        }
        let path = root.join(&relative);
        // Skips binary files, and files deleted but not yet committed.
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        let renamed = rename_text(&text, &current, new_name, urls);
        if renamed != text {
            fs::write(&path, renamed)
                .map_err(|err| format!("could not write {}: {err}", relative.display()))?;
            files.push(relative);
        }
    }
    Ok(Renamed {
        from: current,
        files,
    })
}

fn is_kept(relative: &Path) -> bool {
    KEEP.iter().any(|kept| relative == Path::new(kept))
}

fn validate(name: &str) -> Result<(), String> {
    let well_formed = name.len() <= 64
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && name.split('-').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        });
    if !well_formed {
        return Err(format!(
            "{name:?} is not a valid name: use lowercase letters, digits and single dashes, starting with a letter (for example `acme-api`)"
        ));
    }
    if RESERVED.contains(&name) {
        return Err(format!(
            "{name:?} is already the name of a workspace crate; pick another"
        ));
    }
    if FORBIDDEN.contains(&name) {
        return Err(format!(
            "{name:?} is a folder of Cargo's build directory, so Cargo refuses a binary called that; pick another"
        ));
    }
    Ok(())
}

/// Rewrites `urls.0` to `urls.1`, then every `<current>-rs` and `<current>`
/// to `new`, in a single pass so a new name containing the old one is safe.
fn rename_text(text: &str, current: &str, new: &str, urls: Option<(&str, &str)>) -> String {
    // A placeholder that cannot occur in a text file, so the new URL is
    // never itself renamed.
    const URL: &str = "\u{0}repository-url\u{0}";
    let text = match urls {
        Some((old, _)) => text.replace(old, URL),
        None => text.to_owned(),
    };

    let mut out = String::with_capacity(text.len());
    let mut rest = text.as_str();
    while let Some(index) = rest.find(current) {
        out.push_str(&rest[..index]);
        out.push_str(new);
        let after = &rest[index + current.len()..];
        rest = after.strip_prefix("-rs").unwrap_or(after);
    }
    out.push_str(rest);

    match urls {
        Some((_, new_url)) => out.replace(URL, new_url),
        None => out,
    }
}

/// The `name` of the `[[bin]]` target in a Cargo manifest.
fn binary_name(manifest: &str) -> Option<String> {
    let mut in_bin = false;
    for line in manifest.lines().map(str::trim) {
        if line.starts_with('[') {
            in_bin = line == "[[bin]]";
        } else if in_bin && let Some(value) = toml_value(line, "name") {
            return Some(value);
        }
    }
    None
}

/// The workspace `repository` URL in the root manifest.
fn repository_url(manifest: &str) -> Option<String> {
    manifest
        .lines()
        .find_map(|line| toml_value(line.trim(), "repository"))
}

/// The string value of `key = "value"`, if `line` is that.
fn toml_value(line: &str, key: &str) -> Option<String> {
    let value = line
        .strip_prefix(key)?
        .trim_start()
        .strip_prefix('=')?
        .trim();
    Some(value.strip_prefix('"')?.strip_suffix('"')?.to_owned())
}

/// The `origin` remote as an `https://` URL without credentials or `.git`.
fn origin_url(root: &Path) -> Option<String> {
    let output = Command::new("git")
        .args(["remote", "get-url", "origin"])
        .current_dir(root)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    normalize_remote(String::from_utf8(output.stdout).ok()?.trim())
}

fn normalize_remote(url: &str) -> Option<String> {
    let https = if let Some(rest) = url.strip_prefix("git@") {
        let (host, path) = rest.split_once(':')?;
        format!("https://{host}/{path}")
    } else {
        let rest = url.strip_prefix("https://")?;
        let (authority, path) = rest.split_once('/')?;
        // Drop credentials: https://user:token@host/path.
        let host = authority.rsplit('@').next().unwrap_or(authority);
        format!("https://{host}/{path}")
    };
    let https = https.trim_end_matches('/');
    Some(https.strip_suffix(".git").unwrap_or(https).to_owned())
}

fn tracked_files(root: &Path) -> Result<Vec<PathBuf>, String> {
    let output = Command::new("git")
        .args(["ls-files", "-z"])
        .current_dir(root)
        .output()
        .map_err(|err| format!("could not run git: {err}"))?;
    if !output.status.success() {
        return Err("`git ls-files` failed; run this inside the project's git checkout".to_owned());
    }
    Ok(output
        .stdout
        .split(|&byte| byte == 0)
        .filter(|path| !path.is_empty())
        .map(|path| PathBuf::from(String::from_utf8_lossy(path).into_owned()))
        .collect())
}

fn read(path: &Path) -> Result<String, String> {
    fs::read_to_string(path).map_err(|err| format!("could not read {}: {err}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renames_both_forms_in_one_pass() {
        assert_eq!(
            rename_text("alpha-rs uses alpha; ALPHA stays", "alpha", "beta", None),
            "beta uses beta; ALPHA stays"
        );
        // A new name that contains the old one is not renamed twice.
        assert_eq!(
            rename_text("alpha alpha-rs", "alpha", "alpha-two", None),
            "alpha-two alpha-two"
        );
    }

    #[test]
    fn rewrites_the_repository_url_first() {
        let urls = Some((
            "https://github.com/someone/alpha-rs",
            "https://github.com/me/shop",
        ));
        assert_eq!(
            rename_text(
                "see https://github.com/someone/alpha-rs/issues, alpha",
                "alpha",
                "shop",
                urls
            ),
            "see https://github.com/me/shop/issues, shop"
        );
    }

    #[test]
    fn reads_names_from_manifests() {
        let manifest =
            "[package]\nname = \"server\"\n\n[[bin]]\nname = \"alpha\"\npath = \"src/main.rs\"\n";
        assert_eq!(binary_name(manifest).as_deref(), Some("alpha"));
        assert_eq!(
            repository_url(
                "[workspace.package]\nrepository = \"https://github.com/someone/alpha-rs\"\n"
            )
            .as_deref(),
            Some("https://github.com/someone/alpha-rs")
        );
    }

    #[test]
    fn normalizes_remotes() {
        for (remote, expected) in [
            ("git@github.com:me/shop.git", "https://github.com/me/shop"),
            (
                "https://github.com/me/shop.git",
                "https://github.com/me/shop",
            ),
            (
                "https://x-access-token:secret@github.com/me/shop",
                "https://github.com/me/shop",
            ),
        ] {
            assert_eq!(
                normalize_remote(remote).as_deref(),
                Some(expected),
                "{remote}"
            );
        }
        assert_eq!(normalize_remote("/local/path"), None);
    }

    #[test]
    fn keeps_the_guide_that_describes_the_template() {
        assert!(is_kept(Path::new("docs/guides/new-project.md")));
        assert!(!is_kept(Path::new("README.md")));
    }

    #[test]
    fn validates_names() {
        for good in ["shop", "acme-api", "app2"] {
            assert!(validate(good).is_ok(), "{good}");
        }
        for bad in [
            "",
            "Shop",
            "2shop",
            "shop-",
            "shop--api",
            "shop_api",
            "server",
        ] {
            assert!(validate(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn refuses_what_cargo_forbids_a_binary_to_be_called() {
        for name in ["build", "deps", "examples", "incremental"] {
            let refusal = validate(name).unwrap_err();
            assert!(refusal.contains("Cargo refuses"), "{name}: {refusal}");
        }
        // Only the whole name is a folder's.
        assert!(validate("build-api").is_ok());
    }
}
