//! What this program is called on the command line.

use std::{
    env,
    ffi::OsString,
    path::{Path, PathBuf},
};

/// The name that this program was started by, for the messages that say what
/// to run: what a person can type, whatever the project calls its binary.
pub fn invoked_as() -> String {
    name(env::args_os().next(), env::current_exe().ok())
}

/// The last part of `started_as`, or of the program's `file` where that says
/// nothing, without what the platform ends a program's name with.
fn name(started_as: Option<OsString>, file: Option<PathBuf>) -> String {
    let last_part = |path: &Path| Some(path.file_name()?.to_string_lossy().into_owned());
    let name = started_as
        .and_then(|path| last_part(Path::new(&path)))
        .or_else(|| last_part(&file?))
        .unwrap_or_else(|| "<program>".to_owned());
    match name.strip_suffix(env::consts::EXE_SUFFIX) {
        Some(name) => name.to_owned(),
        None => name,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_is_called_what_it_was_started_by() {
        let file = || Some(PathBuf::from("/usr/local/bin/my-api"));
        let suffix = env::consts::EXE_SUFFIX;
        for (started_as, name_of_it) in [
            ("my-api".to_owned(), "my-api"),
            ("/usr/local/bin/my-api".to_owned(), "my-api"),
            ("./target/debug/shop".to_owned(), "shop"),
            // What follows a dot is part of the name.
            ("shop-1.2".to_owned(), "shop-1.2"),
            (format!("shop{suffix}"), "shop"),
            // As `execve` may be told to.
            (String::new(), "my-api"),
        ] {
            let found = name(Some(started_as.clone().into()), file());
            assert_eq!(found, name_of_it, "{started_as:?}");
        }
        assert_eq!(name(None, file()), "my-api");
        assert_eq!(name(None, None), "<program>");
    }
}
