//! The `.env` file, which holds settings while a program is developed. Each
//! command sets what it holds before it reads any.

use std::{
    fs,
    io::{self, Read as _, Write as _},
    path::Path,
    sync::mpsc::{self, RecvTimeoutError},
    thread,
    time::Duration,
};

use anyhow::{Context as _, ensure};
use platform::environment::{Environment, SettingError};

use crate::terminal::on_one_line;

/// Sets what a `.env` holds, but for what the environment sets already: the
/// one in `started_in`, or in the nearest directory above that has one.
/// Having none is fine: deployments set real environment variables.
///
/// One that cannot be read, or not to its end, stops every command. What is
/// not read counts as unset, and nothing would say so: without its line of
/// `APP_ALLOWED_HOSTS`, the server would answer for any host.
pub(crate) fn read_env_file(started_in: &Path) -> anyhow::Result<()> {
    for file in started_in.ancestors().map(|dir| dir.join(".env")) {
        match fs::symlink_metadata(&file).map_err(|err| err.kind()) {
            Err(io::ErrorKind::NotFound) => continue,
            // Nobody can tell whether there is one in a directory that is
            // closed to this user, as the one that the image starts in is to
            // every user but the image's own.
            Err(io::ErrorKind::PermissionDenied) => break,
            // Any other error comes again below.
            _ => {}
        }
        let reading = || format!("reading {}", file.display());
        let kind = fs::metadata(&file).with_context(reading)?.file_type();
        let text = if kind.is_file() {
            fs::read_to_string(&file)
        } else if is_named_pipe(kind) {
            read_once_written(&file)
        } else {
            // Something else of that name, such as a directory, or the
            // `/dev/null` that hides a `.env` from a container.
            continue;
        };
        return set_line_by_line(&text.with_context(reading)?, &file);
    }
    Ok(())
}

#[cfg(unix)]
fn is_named_pipe(kind: fs::FileType) -> bool {
    std::os::unix::fs::FileTypeExt::is_fifo(&kind)
}

/// Windows has none among its files.
#[cfg(not(unix))]
fn is_named_pipe(_: fs::FileType) -> bool {
    false
}

/// What the named pipe `file` gives. Some secret managers make one in place
/// of a `.env`, so that no secret is on the disk.
///
/// It gives nothing until something has written to it, which may take until
/// somebody unlocks the secret manager. So this waits, and after a second
/// says for what: there is no log yet that could.
fn read_once_written(file: &Path) -> io::Result<String> {
    let (reading, until_read) = mpsc::channel::<()>();
    let text = thread::scope(|scope| {
        scope.spawn(move || {
            let waited = until_read.recv_timeout(Duration::from_secs(1));
            if waited == Err(RecvTimeoutError::Timeout) {
                let _ = writeln!(
                    io::stderr(),
                    "waiting for {}, which is a named pipe: something has to write to it first, \
                     such as a secret manager, which may be locked",
                    on_one_line(&file.display().to_string())
                );
            }
        });
        let text = read_alone(file);
        drop(reading);
        text
    })?;
    if text.is_empty() {
        return Err(io::Error::other(
            "it is a named pipe, and gave nothing: another command may have read it at the same \
             moment, or nobody let the secret manager write to it. Start this one again",
        ));
    }
    Ok(text)
}

/// All that the pipe `file` gives, until what writes to it closes it. Of two
/// commands that read it at once, each could get a part, and not know.
fn read_alone(file: &Path) -> io::Result<String> {
    let mut pipe = fs::File::open(file)?;
    // So the second waits here until the first has it all, and finds nothing
    // then. macOS has no locks for pipes, and other programs take none. What
    // helps there is room for the text: std then reads 8 KiB at once, and not
    // 32 bytes first.
    let _ = pipe.lock();
    let mut text = String::with_capacity(64 * 1024);
    pipe.read_to_string(&mut text)?;
    Ok(text)
}

/// Sets what each line of `text`, which `file` holds, sets, but for what the
/// environment sets already.
///
/// dotenvy gets one line at a time. Given them all, it takes what follows a
/// quote that nothing closes, up to the next quote, for a part of the same
/// value, and says nothing of what those lines set. An apostrophe can be such
/// a quote, as in `APP_PORT=8080  # the server's port`.
fn set_line_by_line(text: &str, file: &Path) -> anyhow::Result<()> {
    for (number, line) in (1..).zip(text.lines()) {
        let cannot_be_read = || {
            format!(
                "line {number} of {} cannot be read: write NAME=value on one line, with quotes \
                 around a value that holds a space, a quote, a backslash or a dollar sign, as in \
                 NAME='a value', and a comment on a line of its own",
                file.display()
            )
        };
        // What some editors put in front of a text is no part of a name.
        let line = format!("{}\n", line.strip_prefix('\u{feff}').unwrap_or(line));
        // Without what dotenvy says of it: that repeats the value, which may
        // be a secret, as its panic at a NUL does.
        ensure!(!line.contains('\0'), cannot_be_read());
        let sets = dotenvy::from_read_iter(line.as_bytes()).next().transpose();
        let Some((name, _)) = sets.ok().with_context(cannot_be_read)? else {
            continue;
        };
        // Fails where the value there is not UTF-8. dotenvy would take that
        // for none, and replace it without a word.
        let is_set =
            Environment::process().read(|lookup| Ok::<_, SettingError>(lookup(&name).is_some()))?;
        if !is_set {
            let set = dotenvy::from_read(line.as_bytes());
            set.ok().with_context(cannot_be_read)?;
        }
    }
    Ok(())
}
