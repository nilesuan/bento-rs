//! The `.env` file, which holds settings while a program is developed. Each
//! command sets what it holds before it reads any.

use std::{
    collections::BTreeMap,
    fs::{self, TryLockError},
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
            "it is a named pipe, and gave nothing: nobody may have let the secret manager write \
             to it, or another program read it at the same moment. Start this one again",
        ));
    }
    Ok(once(&text).to_owned())
}

/// All that the pipe `file` gives, until what writes to it closes it. Of two
/// commands that read it at once, each could get a part, and not know.
fn read_alone(file: &Path) -> io::Result<String> {
    loop {
        // Before this opens the pipe: a secret manager may write as soon as
        // one of the commands has.
        let written = fs::metadata(file)?.modified()?;
        let mut pipe = fs::File::open(file)?;
        // So the second waits here until the first has it all. macOS has no
        // locks for pipes, and other programs take none. What helps there is
        // room for the text: std then reads 8 KiB at once, and not 32 bytes
        // first.
        let waited = matches!(pipe.try_lock(), Err(TryLockError::WouldBlock));
        if waited {
            let _ = pipe.lock();
        }
        let mut text = String::with_capacity(64 * 1024);
        pipe.read_to_string(&mut text)?;
        // The second finds nothing then, and opens it anew: a secret manager
        // writes again for each that does. It may also come here too late to
        // wait, but something was written. Where neither is so, somebody may
        // have said no to the secret manager, and would be asked again.
        let taken = waited || pipe.metadata()?.modified()? != written;
        if !(text.is_empty() && taken) {
            return Ok(text);
        }
    }
}

/// `text`, or the part that it repeats, where it is nothing but that. What
/// writes to a pipe may open it again before this has seen the end, and the
/// text then comes twice or more. Without a newline at its end, its last line
/// and its first would be one.
fn once(text: &str) -> &str {
    let parts = (1..=text.len() / 2).filter_map(|length| text.get(..length));
    let mut repeated = parts.filter(|part| {
        text.len().is_multiple_of(part.len()) && part.repeat(text.len() / part.len()) == text
    });
    repeated.next().unwrap_or(text)
}

/// Sets what each line of `text`, which `file` holds, sets, but for what the
/// environment sets already. Fails at the first line that cannot be read, or
/// of which something would get lost.
///
/// dotenvy gets one line at a time. Given them all, it takes what follows a
/// quote that nothing closes, up to the next quote, for a part of the same
/// value, and says nothing of what those lines set. An apostrophe can be such
/// a quote, as in `APP_PORT=8080  # the server's port`.
fn set_line_by_line(text: &str, file: &Path) -> anyhow::Result<()> {
    // What the lines so far have set, each with the number of its line.
    let mut set_here = BTreeMap::new();
    for (number, line) in (1..).zip(text.lines()) {
        let of_file = || format!("line {number} of {}", file.display());
        let reading = || format!("reading {}", of_file());
        let cannot_be_read = || {
            format!(
                "{} cannot be read: write NAME=value on one line, and a comment on a line of its \
                 own. A value with a space, a quote, a backslash, a # or a dollar sign in it goes \
                 in single quotes, as in NAME='a value'. In double quotes, \\\", \\\\ and \\$ \
                 stand for \", \\ and $, \\n for a line break, and ${{OTHER}} for the value of OTHER",
                of_file()
            )
        };
        // What some editors put in front of a text is no part of a name.
        let line = format!("{}\n", line.strip_prefix('\u{feff}').unwrap_or(line));
        // Without what dotenvy says of it: that repeats the value, which may
        // be a secret, as its panic at a NUL does.
        ensure!(!line.contains('\0'), cannot_be_read());
        let sets = dotenvy::from_read_iter(line.as_bytes()).next().transpose();
        let Some((name, value)) = sets.ok().with_context(cannot_be_read)? else {
            continue;
        };
        let above = set_here.get(&name);
        if above.is_none() && is_set(&name).with_context(reading)? {
            continue;
        }
        ensure!(!is_cut(&value, &line), cannot_be_read());
        // Nor does this repeat what the sign stands for: that may be a part
        // of a password.
        ensure!(
            refers_to_what_is_set(&line).with_context(reading)?,
            "{}: a dollar sign in the value of {name} stands for a variable that is not set. If \
             it should stand for itself, write the value in single quotes, as in NAME='a$b'. If \
             not, set that variable first, and write its name in braces, as in ${{NAME}}",
            of_file()
        );
        if let Some((above, first)) = above {
            ensure!(
                value == *first,
                "{} gives {name} another value than line {above}, which has counted so far: take \
                 one of the two out",
                of_file()
            );
            continue;
        }
        let read = dotenvy::from_read(line.as_bytes());
        read.ok().with_context(cannot_be_read)?;
        set_here.insert(name, (number, value));
    }
    Ok(())
}

/// Whether the environment sets `name`, if to nothing. Fails where the value
/// there is not UTF-8: dotenvy would take that for none, and replace it
/// without a word.
fn is_set(name: &str) -> Result<bool, SettingError> {
    Environment::process().read(|lookup| Ok(lookup(name).is_some()))
}

/// Whether `value`, which dotenvy reads in `line`, lacks a part of it. dotenvy
/// takes a `#` right behind the `=` for the start of a comment. And it leaves
/// out a backslash that nothing follows, but for spaces or a comment: with an
/// `n` in their place, `value` would be a line break longer.
fn is_cut(value: &str, line: &str) -> bool {
    let begins_as_a_comment = line
        .split_once('=')
        .is_some_and(|(_, rest)| rest.starts_with('#'));
    let lacks_a_backslash = line.match_indices('\\').any(|(at, _)| {
        let (until, _) = line.split_at(at + 1);
        let longer = dotenvy::from_read_iter(format!("{until}n").as_bytes()).next();
        matches!(longer, Some(Ok((_, longer))) if longer.strip_suffix('\n') == Some(value))
    });
    begins_as_a_comment || lacks_a_backslash
}

/// Whether each variable that `line` refers to is set. In the place of one
/// that is not, dotenvy puts nothing, and says nothing. Nor does it of a
/// dollar sign that no name follows.
fn refers_to_what_is_set(line: &str) -> Result<bool, SettingError> {
    for (at, _) in line.match_indices('$') {
        let (before, after) = line.split_at(at + 1);
        if stands_for_itself(before, after) {
            continue;
        }
        let name = match after.strip_prefix('{') {
            Some(braced) => braced.split('}').next(),
            None => after.split(|next: char| !next.is_alphanumeric()).next(),
        };
        if !is_set(name.unwrap_or_default())? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Whether the dollar sign at the end of `before` stands for itself in the
/// line that goes on with `after`: in single quotes, behind a backslash or in
/// a comment. dotenvy is asked, with a variable put behind the sign that holds
/// a NUL, as no line here does. Where the sign stands for it, the value has
/// the NUL, unless what then follows cannot be read.
fn stands_for_itself(before: &str, after: &str) -> bool {
    let asked = format!("a.nul=\0\n{before}{{a.nul}}{after}");
    let value = dotenvy::from_read_iter(asked.as_bytes()).nth(1);
    matches!(value, Some(Ok((_, value))) if !value.contains('\0'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn a_pipe_is_opened_again_only_where_another_command_took_what_it_gave() {
        for (locked, written) in [(true, false), (false, true)] {
            let read = read_beside_another(locked, written);
            assert_eq!(read.expect("the next text"), "A=1", "{locked}, {written}");
        }
        let alone = read_beside_another(false, false).expect_err("nothing");
        assert!(alone.to_string().contains("gave nothing"), "{alone}");
    }

    /// What a command reads from a named pipe that another has open when it
    /// comes, `locked` or not, and `written` to or not. Once the command has
    /// found nothing there, whoever opens it next gets "A=1", if the command
    /// has a reason to.
    #[cfg(target_os = "linux")]
    fn read_beside_another(locked: bool, written: bool) -> io::Result<String> {
        let dir = tempfile::tempdir().expect("a new directory");
        let pipe = dir.path().join(".env");
        let made = std::process::Command::new("mkfifo").arg(&pipe).status();
        assert!(made.expect("mkfifo runs").success());
        // For reading too, or this would wait for the command.
        let open = fs::OpenOptions::new().read(true).write(true).open(&pipe);
        let another = open.expect("the pipe");
        if locked {
            another.lock().expect("a lock");
        }
        let file = pipe.clone();
        let command = thread::spawn(move || read_once_written(&file));
        // Until it waits for the other.
        thread::sleep(Duration::from_millis(200));
        if written {
            let now = std::time::SystemTime::now();
            another.set_modified(now).expect("its time");
        }
        drop(another);
        // Until it has found nothing.
        thread::sleep(Duration::from_millis(200));
        if locked || written {
            // Nobody waits for this thread, which waits for the command: one
            // that gives up too early never comes.
            thread::spawn(move || {
                let pipe = fs::OpenOptions::new().write(true).open(pipe);
                pipe.and_then(|mut pipe| pipe.write_all(b"A=1"))
            });
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while !command.is_finished() {
            assert!(std::time::Instant::now() < deadline, "it still waits");
            thread::sleep(Duration::from_millis(10));
        }
        command.join().expect("no panic")
    }

    #[test]
    fn a_text_that_comes_more_than_once_counts_once() {
        for text in ["A=1\nB=ü", "A=1\nB=2\n", "A=1", "A=1\n\n"] {
            for times in 1..5 {
                assert_eq!(once(&text.repeat(times)), text, "{times} times");
            }
        }
        // What only begins anew is no second time.
        assert_eq!(once("A=1\nB=2A=1\nB="), "A=1\nB=2A=1\nB=");
        assert_eq!(once(""), "");
    }

    #[test]
    fn a_value_is_cut_that_begins_as_a_comment_or_ends_in_a_backslash() {
        let is_cut = |line: &str| {
            let line = format!("{line}\n");
            let sets = dotenvy::from_read_iter(line.as_bytes()).next();
            let (_, value) = sets.expect("a line").expect("one that can be read");
            is_cut(&value, &line)
        };

        for line in [
            "A=#b",
            "export A =#",
            r"A=b\",
            r"A=\ ",
            r"A='b'\\\",
            r"A=b\  # c",
            r"A=b\  # c\",
        ] {
            assert!(is_cut(line), "{line}");
        }
        for line in [
            "A=",
            "A= #b",
            "A=b#",
            "A='#b'",
            r"A='\b'",
            r"A=b\\",
            r"A=b\n",
            r"A=b\n\n",
            r"A=b # c\",
            r"A= # c\",
        ] {
            assert!(!is_cut(line), "{line}");
        }
    }

    #[test]
    fn a_dollar_sign_stands_for_what_is_set_or_for_itself_or_for_nothing() {
        // Cargo needs PATH to run these.
        for line in [
            "A=$PATH",
            "A=a${PATH}$PATH-b",
            // Without braces, the name ends before the underscore.
            "A=$PATH_b",
            "A='a$b'",
            r#"A=a\$b"c\$d""#,
            "A=a # $b",
            "A= # $b",
        ] {
            assert_eq!(refers_to_what_is_set(line), Ok(true), "{line}");
        }
        for line in [
            "A=$b",
            "A=${PATH}a$b",
            "A='$b'$b",
            // What is behind it can be read only where a name ends there.
            "A=$b c",
            r"A=\\$b",
            "A=a#$b",
            // No name at all.
            "A=a$",
            "A=a$$PATH",
            "A=$-PATH",
            "A=${}",
        ] {
            assert_eq!(refers_to_what_is_set(line), Ok(false), "{line}");
        }
    }
}
