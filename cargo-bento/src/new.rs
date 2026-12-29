//! `cargo bento new <name>`: a project's folder, from the release that it
//! takes Bento from.

use std::{env, fs, io, path::Path};

use checks::rename;

use crate::{
    lock,
    project::{self, Answers},
    release::Release,
    source::Source,
};

/// What `new` is asked for.
#[derive(Debug, PartialEq, Eq)]
pub struct Order {
    pub answers: Answers,
    pub source: Source,
}

/// Why the words after `new` say nothing.
const ONE_NAME: &str = "give the project one name, such as `cargo bento new my-api`";

impl Order {
    /// Reads the words after `new`.
    pub fn parse(words: &[&str]) -> Result<Self, String> {
        let mut name = None;
        let mut example = true;
        let mut source = None;
        let mut words = words.iter();
        while let Some(&word) = words.next() {
            let mut value = || {
                let value = words.next().filter(|value| !value.starts_with('-'));
                value.map_or(Err(format!("{word} takes a value")), |value| {
                    Ok((*value).to_owned())
                })
            };
            let from = match word {
                "--no-example" => {
                    example = false;
                    continue;
                }
                "--tag" => Source::Tag(value()?),
                "--rev" => Source::Rev(value()?),
                "--path" => Source::Path(value()?.into()),
                // Left out of the help: nothing of Bento's is there yet.
                "--crates-io" => Source::CratesIo(value()?),
                option if option.starts_with('-') => {
                    return Err(format!("there is no option {option}"));
                }
                word if name.is_none() => {
                    name = Some(word.to_owned());
                    continue;
                }
                _ => return Err(ONE_NAME.to_owned()),
            };
            if source.replace(from).is_some() {
                return Err("say where Bento comes from once: --tag, --rev or --path".to_owned());
            }
        }
        let name = name.ok_or(ONE_NAME)?;
        rename::check_name(&name)?;
        Ok(Self {
            answers: Answers { name, example },
            source: source.unwrap_or_else(Source::of_this_command),
        })
    }
}

/// Makes the project that `order` asks for, in a new folder of `here`, and
/// says what to do next.
pub fn run(order: Order, here: &Path) -> Result<String, String> {
    let Order { answers, source } = order;
    let folder = here.join(&answers.name);
    if in_use(&folder)? {
        return Err(format!(
            "{} is there already, and is not an empty folder: give the project another name, or \
             move it away",
            folder.display()
        ));
    }
    let source = match source {
        Source::Path(root) => Source::Path(checkout(&here.join(root))?),
        other => other,
    };
    let release = Release::find(source, here)?;

    // Made beside its place, and moved there once it is whole, so that what
    // fails on the way leaves nothing behind.
    let failed = |err: io::Error| format!("could not write {}: {err}", folder.display());
    let beside = tempfile::Builder::new()
        .prefix(&format!(".{}-", answers.name))
        .tempdir_in(here)
        .map_err(failed)?;
    let made = beside.path().join(&answers.name);
    fs::create_dir(&made).map_err(failed)?;
    project::write(&release, &answers, &made)?;
    lock::write(&release, &made)?;
    if folder.exists() {
        fs::remove_dir(&folder).map_err(failed)?;
    }
    fs::rename(&made, &folder).map_err(failed)?;

    let mut said = next(&answers, &release);
    if let Err(why) = repository(here, &folder) {
        said.push_str(&format!("\n\nIt is in no git repository: {why}"));
    }
    Ok(said)
}

/// Whether `folder` is anything but a folder with nothing in it, which a
/// project may take the place of.
fn in_use(folder: &Path) -> Result<bool, String> {
    match fs::read_dir(folder) {
        Ok(mut entries) => Ok(entries.next().is_some()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) if err.kind() == io::ErrorKind::NotADirectory => Ok(true),
        Err(err) => Err(format!("could not read {}: {err}", folder.display())),
    }
}

/// The folder of the checkout at `path`, by the address that it keeps from
/// wherever a manifest names it.
fn checkout(path: &Path) -> Result<std::path::PathBuf, String> {
    path.canonicalize()
        .map_err(|err| format!("could not read {}: {err}", path.display()))
}

/// Puts the project in `folder` in a git repository of its own, unless `here`
/// is in one, which then holds it.
fn repository(here: &Path, folder: &Path) -> Result<(), String> {
    let git = |folder: &Path, words: &[&str]| {
        checks::git_command(folder)
            .args(words)
            .output()
            .map_err(|err| format!("could not run git: {err}"))
    };
    if git(here, &["rev-parse", "--is-inside-work-tree"])?
        .status
        .success()
    {
        return Ok(());
    }
    let made = git(folder, &["init", "--quiet", "--initial-branch=main"])?;
    if made.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&made.stderr).trim().to_owned())
    }
}

/// What to do with a project that is made.
fn next(answers: &Answers, release: &Release) -> String {
    let Answers { name, example } = answers;
    let module = if *example {
        "Then read README.md, look at the example, modules/orders, and write a module of your \
         own: `cargo xtask new-module <module>`."
    } else {
        "Then read README.md, and write your first module: `cargo xtask new-module <module>`.\n\n\
         Before the first commit, run `cargo test --workspace`. It writes the three files that \
         describe the API, and CI fails while one is missing."
    };
    format!(
        "{name} is made, on {source}. To run it:\n\n  \
         cd {name}\n  \
         cp .env.example .env\n  \
         echo \"AUTH_JWT_SECRET=$(openssl rand -base64 48)\" >> .env\n  \
         echo \"APP_ENCRYPTION_KEY=$(openssl rand -base64 48)\" >> .env\n  \
         docker compose up --detach\n  \
         cargo run --package server\n\n\
         {module}",
        source = release.source.describe(),
    )
}

/// The folder that the command is run in.
pub fn here() -> Result<std::path::PathBuf, String> {
    env::current_dir().map_err(|err| format!("could not find the folder that this is in: {err}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(words: &str) -> Result<Order, String> {
        Order::parse(&words.split_whitespace().collect::<Vec<_>>())
    }

    #[test]
    fn a_name_is_enough() {
        assert_eq!(
            parse("shop"),
            Ok(Order {
                answers: Answers {
                    name: "shop".to_owned(),
                    example: true,
                },
                source: Source::Tag(format!("v{}", env!("CARGO_PKG_VERSION"))),
            })
        );
    }

    #[test]
    fn the_options_come_in_any_order() {
        let of = |words: &str| {
            let order = parse(words).expect("an order");
            assert_eq!(order.answers.name, "shop");
            (order.answers.example, order.source)
        };
        assert_eq!(
            of("--no-example shop --tag v0.6.0"),
            (false, Source::Tag("v0.6.0".to_owned()))
        );
        assert_eq!(
            of("--rev 0a1b2c3 shop"),
            (true, Source::Rev("0a1b2c3".to_owned()))
        );
        assert_eq!(
            of("shop --path ../bento-rs --no-example"),
            (false, Source::Path("../bento-rs".into()))
        );
        assert_eq!(
            of("shop --crates-io 1.2.3"),
            (true, Source::CratesIo("1.2.3".to_owned()))
        );
    }

    #[test]
    fn says_what_is_wrong_with_the_words() {
        for (words, why) in [
            ("", ONE_NAME),
            ("--no-example", ONE_NAME),
            ("shop two", ONE_NAME),
            ("shop --name two", "there is no option --name"),
            ("shop --tag", "--tag takes a value"),
            ("shop --tag --no-example", "--tag takes a value"),
            (
                "shop --tag v1 --rev 0a1b2c3",
                "say where Bento comes from once: --tag, --rev or --path",
            ),
        ] {
            assert_eq!(parse(words), Err(why.to_owned()), "{words:?}");
        }
        for name in ["My-Shop", "shop_1", "../shop", "server"] {
            assert!(parse(name).is_err(), "{name}");
        }
    }

    #[test]
    fn a_folder_is_free_while_it_holds_nothing() {
        let here = tempfile::tempdir().expect("a temporary folder");
        let folder = here.path().join("shop");
        assert_eq!(in_use(&folder), Ok(false));
        fs::create_dir(&folder).expect("a new folder");
        assert_eq!(in_use(&folder), Ok(false));
        fs::write(folder.join("notes.txt"), "").expect("write a file");
        assert_eq!(in_use(&folder), Ok(true));
        assert_eq!(in_use(&folder.join("notes.txt")), Ok(true));
    }

    #[test]
    fn refuses_a_folder_that_is_in_use_and_leaves_nothing_behind() {
        let here = tempfile::tempdir().expect("a temporary folder");
        let entries = || fs::read_dir(here.path()).expect("the folder").count();
        fs::create_dir_all(here.path().join("shop/src")).expect("new folders");

        // Before it looks for Bento, which is not where this says.
        let refused = run(parse("shop --path gone").expect("an order"), here.path());
        assert!(
            refused
                .as_ref()
                .is_err_and(|why| why.contains("is not an empty folder")),
            "{refused:?}"
        );
        let refused = run(parse("other --path gone").expect("an order"), here.path());
        assert!(refused.is_err(), "{refused:?}");
        assert_eq!(entries(), 1);
    }
}
