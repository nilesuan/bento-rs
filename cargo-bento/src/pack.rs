//! A folder that stands in for crates.io, where nothing of Bento's is yet:
//!
//! ```text
//! cargo run --locked -p cargo-bento --example pack -- <folder>
//! ```
//!
//! A project that is made in there takes Bento as it would from crates.io, so
//! CI makes one, which shows that the packages hold all that they need. The
//! folder has, as one of Cargo's directory sources
//! (<https://doc.rust-lang.org/cargo/reference/source-replacement.html#directory-sources>):
//!
//! - `crates/<name>-<version>/`, for each of Bento's packages, as
//!   `cargo package` makes it of this repository, and for each outside crate
//!   that the lockfile names;
//! - `.cargo/config.toml`, with which Cargo takes those for what crates.io
//!   has, wherever below the folder it runs.
//!
//! Packed from a repository of another version, the folder has both, as
//! crates.io would. The same version again takes the place of the first.
//!
//! Nothing is published: `publish = false` stays, and Cargo only writes files.

use std::{
    env, fs,
    path::Path,
    process::{Command, ExitCode, Stdio},
};

use serde_json::json;

use crate::{
    new,
    release::{COMMAND, PACKED, Release, packed_path},
    source::{Source, quoted},
};

/// The settings that have Cargo take the folder for crates.io. The path is
/// from the folder that `.cargo` is in.
const SETTINGS: &str = "\
# Written by cargo-bento/src/pack.rs, of Bento's repository: what is made below
# this folder takes its crates from `crates`, as if crates.io had them alone.
[source.crates-io]
replace-with = \"packed\"

[source.packed]
directory = \"crates\"
";

/// The program, which `examples/pack.rs` starts.
pub fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let [folder] = args.as_slice() else {
        eprintln!("usage: cargo run --locked -p {COMMAND} --example pack -- <folder>");
        return ExitCode::FAILURE;
    };
    let packed = new::here().and_then(|here| pack(&checks::workspace_root(), &here.join(folder)));
    match packed {
        Ok(said) => {
            println!("{said}");
            ExitCode::SUCCESS
        }
        Err(why) => {
            eprintln!("error: {why}");
            ExitCode::FAILURE
        }
    }
}

/// Packs the repository in `root` into `folder`, and says how to use it.
fn pack(root: &Path, folder: &Path) -> Result<String, String> {
    let release = Release::at(root.to_path_buf(), Source::Path(root.to_path_buf()))?;
    let version = &release.version;
    let settings = folder.join(".cargo/config.toml");
    if fs::read_to_string(&settings).is_ok_and(|text| !text.contains("[source.packed]")) {
        return Err(format!(
            "{} is there already, with other settings: name a new folder",
            settings.display()
        ));
    }

    // Cargo packs what git tracks. Without a repository, it would leave out
    // each file whose name starts with a dot.
    let scratch =
        tempfile::tempdir().map_err(|err| format!("could not make a temporary folder: {err}"))?;
    let copy = scratch.path().join("repository");
    lay_out(&release, root, &copy)?;
    run(checks::git_command(&copy).args(["init", "--quiet"]))?;
    run(checks::git_command(&copy).args(["add", "--all", "--force"]))?;

    // A package needs no lockfile. To make one, Cargo would look for Bento's
    // packages on crates.io; and some name each other, for their tests, so no
    // order has each of them there before those that ask for it.
    let mut packages: Vec<String> = release.manifest.packages().into_keys().collect();
    packages.push(COMMAND.to_owned());
    let built = scratch.path().join("target");
    run(checks::cargo(&copy)
        .args(["package", "--quiet", "--no-verify", "--allow-dirty"])
        .args(["--exclude-lockfile", "--target-dir"])
        .arg(&built)
        .args(packages.iter().flat_map(|package| ["--package", package])))?;
    let crates = folder.join("crates");
    fs::create_dir_all(&crates).map_err(|err| could_not_write(&crates, &err))?;
    for package in &packages {
        unpack(
            &built.join("package"),
            &format!("{package}-{version}"),
            &crates,
        )?;
    }

    // The crates of others, but those that are there.
    run(checks::cargo(root)
        .args(["vendor", "--quiet", "--locked", "--versioned-dirs"])
        .arg("--no-delete")
        .arg(&crates))?;
    write(&settings, SETTINGS)?;

    Ok(format!(
        "{folder} stands in for crates.io, with Bento {version}. To make a project of it:\n\n  \
         cd {folder}\n  \
         cargo install {COMMAND} --version ={version} --debug --root . --config \
         .cargo/config.toml\n  \
         bin/{COMMAND} bento new my-api --crates-io {version}\n\n\
         Cargo takes the crates of one version for the same for ever: if {version} was packed \
         here before, and was different, run `cargo clean` in what is built with it.",
        folder = folder.display(),
    ))
}

/// Writes the repository in `root` into `copy` as Bento's packages are made
/// of it: with the version of each beside its folder, and with what the
/// command reads of a release in the command's own folder.
fn lay_out(release: &Release, root: &Path, copy: &Path) -> Result<(), String> {
    for path in &release.files {
        copy_file(&root.join(path), &copy.join(path))?;
    }
    let manifest = with_versions(&release.read("Cargo.toml")?, release)?;
    write(&copy.join("Cargo.toml"), &manifest)?;

    let packed = copy.join(COMMAND).join(PACKED);
    for path in release.inputs() {
        copy_file(&root.join(path), &packed.join(packed_path(path)))?;
    }
    let files: String = release
        .files
        .iter()
        .map(|path| format!("{path}\n"))
        .collect();
    write(&packed.with_extension("txt"), &files)
}

/// `manifest`, the repository's, with a version for each of Bento's packages,
/// which Cargo asks for in what goes to crates.io: this release's alone, since
/// they are made to work together.
fn with_versions(manifest: &str, release: &Release) -> Result<String, String> {
    let version = quoted(&format!("={}", release.version));
    let mut manifest = manifest.to_owned();
    for package in release
        .manifest
        .packages()
        .into_keys()
        .map(|it| quoted(&it))
    {
        let entry = format!("package = {package}, path = ");
        if manifest.matches(&entry).count() != 1 {
            return Err(format!("Cargo.toml does not hold `{entry}` once"));
        }
        let versioned = format!("package = {package}, version = {version}, path = ");
        manifest = manifest.replace(&entry, &versioned);
    }
    Ok(manifest)
}

/// Unpacks `<name>.crate`, which is in `made`, into a folder of its name in
/// `crates`, with the checksum that Cargo writes to a lockfile.
fn unpack(made: &Path, name: &str, crates: &Path) -> Result<(), String> {
    let package = made.join(format!("{name}.crate"));
    let folder = crates.join(name);
    if folder.exists() {
        fs::remove_dir_all(&folder).map_err(|err| could_not_write(&folder, &err))?;
    }
    run(Command::new("tar")
        .arg("-xzf")
        .arg(&package)
        .arg("-C")
        .arg(crates))?;
    let sum = run(Command::new("sha256sum").arg(&package))?;
    let sum = sum.split_whitespace().next().unwrap_or_default();
    // No sums of the files, so Cargo compares none.
    let checksum = json!({ "files": {}, "package": sum }).to_string();
    write(&folder.join(".cargo-checksum.json"), &checksum)
}

fn copy_file(from: &Path, to: &Path) -> Result<(), String> {
    to.parent()
        .map_or(Ok(()), fs::create_dir_all)
        .and_then(|()| fs::copy(from, to))
        .map(|_| ())
        .map_err(|err| could_not_write(to, &err))
}

fn write(path: &Path, text: &str) -> Result<(), String> {
    path.parent()
        .map_or(Ok(()), fs::create_dir_all)
        .and_then(|()| fs::write(path, text))
        .map_err(|err| could_not_write(path, &err))
}

fn could_not_write(path: &Path, err: &std::io::Error) -> String {
    format!("could not write {}: {err}", path.display())
}

/// Runs `command`, which says itself what goes wrong, and gives what it
/// prints.
fn run(command: &mut Command) -> Result<String, String> {
    let words = [command.get_program()]
        .into_iter()
        .chain(command.get_args());
    let start: Vec<_> = words.take(2).map(|word| word.to_string_lossy()).collect();
    let start = start.join(" ");
    let output = command
        .stderr(Stdio::inherit())
        .output()
        .map_err(|err| format!("could not run `{start}`: {err}"))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        Err(format!("`{start}` failed, and says why above"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        project::{self, Answers},
        sample::Sample,
    };

    /// The package of the command holds all that it reads of a release, and
    /// makes the same project of it as the release's tag does.
    #[test]
    fn a_project_can_be_made_of_the_package_alone() {
        let root = checks::workspace_root();
        let version = env!("CARGO_PKG_VERSION");
        let tag = Source::Tag(format!("v{version}"));
        let here = Release::at(root.clone(), tag).expect("this checkout");
        let copy = tempfile::tempdir().expect("a temporary folder");
        lay_out(&here, &root, copy.path()).expect("a copy of it");
        // Nothing but what the package has.
        let package = tempfile::tempdir().expect("a temporary folder");
        for entry in [PACKED, "repository.txt"] {
            fs::rename(
                copy.path().join(COMMAND).join(entry),
                package.path().join(entry),
            )
            .expect("move it");
        }
        let source = Source::CratesIo(version.to_owned());
        let packed = Release::at(package.path().join(PACKED), source).expect("the package");
        assert_eq!(packed.files, here.files);

        for example in [true, false] {
            let answers = Answers {
                name: "shop".to_owned(),
                example,
            };
            let of = |release| project::files(release, &answers).expect("a project");
            let (ours, theirs) = (of(&here), of(&packed));
            assert!(ours.keys().eq(theirs.keys()));
            // One that is taken; one that is written by hand, with what the
            // workflows pin; and one whose name is another in the package.
            for path in ["Dockerfile", ".github/workflows/ci.yml", "xtask/Cargo.toml"] {
                assert_eq!(ours[path], theirs[path], "{path}");
            }
        }
    }

    #[test]
    fn each_package_of_the_release_gets_a_version_beside_its_folder() {
        let versioned = |sample: Sample| {
            let release = sample.release().expect("a release");
            with_versions(&release.read("Cargo.toml")?, &release)
        };
        let manifest = versioned(Sample::new()).expect("a manifest");
        let entry =
            r#"kernel = { package = "sample-kernel", version = "=1.2.3", path = "shared/kernel" }"#;
        assert!(manifest.contains(entry), "{manifest}");

        // Written in another order, which Cargo reads as well.
        let other = "[workspace.package]\nversion = \"1.2.3\"\n[workspace.dependencies]\n\
                     kernel = { path = \"shared/kernel\", package = \"sample-kernel\" }\n";
        assert_eq!(
            versioned(Sample::new().with("Cargo.toml", other)),
            Err("Cargo.toml does not hold `package = \"sample-kernel\", path = ` once".to_owned())
        );
    }

    #[test]
    fn a_folder_with_settings_of_its_own_is_left_as_it_is() {
        let folder = tempfile::tempdir().expect("a temporary folder");
        let settings = folder.path().join(".cargo/config.toml");
        write(&settings, "[net]\noffline = true\n").expect("write them");
        let refused = pack(&checks::workspace_root(), folder.path());
        assert!(
            refused
                .as_ref()
                .is_err_and(|why| why.contains("with other settings")),
            "{refused:?}"
        );
        assert!(!folder.path().join("crates").exists());
    }
}
