//! The keys that encrypt and sign the modules' rows (ADRs 0180 to 0182): what
//! the `keys` command does with them for an operator, and the record of each
//! new version in the admins' one list of changes.

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use async_trait::async_trait;
use kernel::{
    AppError, Change, ChangeFilter, ChangeRecords, ErrorKind, Page, PageRequest, SecondsFormat,
    Timestamp,
};
use platform::{
    config::EncryptionMode,
    crypto::{Checked, Encryption, KeysError, ModuleKeys, Renewed, RootKey, VersionStanding},
};

use crate::time_limit::within;

/// What to do with the modules' keys.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Keys {
    /// Each version of each module's key, and how many rows are on it.
    List,
    /// A new version of a module's key, and every row written anew with it.
    Rotate(Which),
    /// Every version locked with the current root key.
    Relock,
    /// Each row that does not count, by name. Nothing is changed.
    Check(Which),
}

/// Whose key to change, or whose rows to check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Which {
    All,
    Module(String),
}

impl Keys {
    /// How to call it, where the program was started as `program`.
    pub fn usage(program: &str) -> String {
        format!(
            "usage: {program} keys list, or {program} keys rotate <module>, or {program} keys \
             rotate --all, or {program} keys relock, or {program} keys check, or {program} keys \
             check <module>"
        )
    }

    /// Reads what follows `keys` on the command line. `None` for anything but
    /// one of [`usage`](Self::usage)'s calls, whole.
    pub fn from_args(args: impl IntoIterator<Item = String>) -> Option<Self> {
        let args: Vec<String> = args.into_iter().collect();
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        match args.as_slice() {
            ["list"] => Some(Self::List),
            ["relock"] => Some(Self::Relock),
            ["rotate", "--all"] => Some(Self::Rotate(Which::All)),
            ["rotate", module] if !module.starts_with('-') => {
                Some(Self::Rotate(Which::Module((*module).to_owned())))
            }
            ["check"] => Some(Self::Check(Which::All)),
            ["check", module] if !module.starts_with('-') => {
                Some(Self::Check(Which::Module((*module).to_owned())))
            }
            _ => None,
        }
    }

    /// Does it with `keys`, those of every module that has any, and gives
    /// what to print to `say`, a line at a time: a change of the keys of
    /// large tables takes a while, and what was done until it failed counts.
    /// It fails if something was left out, or does not count, once it has done
    /// the rest.
    ///
    /// Listing and locking take no longer than `limit`. Going over the rows
    /// takes as long as there are rows, and each transaction has limits of
    /// its own.
    pub async fn run(
        &self,
        keys: &[ModuleKeys],
        limit: Duration,
        say: &mut (dyn FnMut(String) + Send),
    ) -> Result<(), AppError> {
        match self {
            Self::List => within(limit, list(keys, say)).await,
            Self::Rotate(which) => rotate(&chosen(keys, which)?, say).await,
            Self::Relock => within(limit, relock(keys, say)).await,
            Self::Check(which) => check(&chosen(keys, which)?, say).await,
        }
    }
}

/// Those of `keys` that `which` names.
fn chosen<'k>(keys: &'k [ModuleKeys], which: &Which) -> Result<Vec<&'k ModuleKeys>, AppError> {
    let Which::Module(name) = which else {
        return Ok(keys.iter().collect());
    };
    match keys.iter().find(|keys| keys.module() == name) {
        Some(keys) => Ok(vec![keys]),
        None => {
            let modules: Vec<_> = keys.iter().map(ModuleKeys::module).collect();
            Err(AppError::new(
                ErrorKind::NotFound,
                "keys.no_such_module",
                format!(
                    "no module of that name encrypts or signs anything. These do: {}",
                    modules.join(", ")
                ),
            ))
        }
    }
}

/// `at`, as the other commands print a time.
fn spelled(at: Timestamp) -> String {
    at.to_rfc3339_opts(SecondsFormat::Secs, true)
}

/// A line for each version, the newest first, with a tab between the module,
/// the version, how it stands, how many rows are on it, when it was made and
/// the root key that locks it. Then one for the rows that hold something and
/// are on none.
async fn list(keys: &[ModuleKeys], say: &mut (dyn FnMut(String) + Send)) -> Result<(), AppError> {
    for keys in keys {
        let module = keys.module();
        let status = keys.status().await?;
        for version in status.versions {
            let standing = match version.standing {
                VersionStanding::Newest => "newest".to_owned(),
                VersionStanding::Older { unused_since: None } => "older".to_owned(),
                VersionStanding::Older {
                    unused_since: Some(since),
                } => format!("unused since {}", spelled(since)),
                VersionStanding::Retired { at: None } => "retired".to_owned(),
                VersionStanding::Retired { at: Some(at) } => format!("retired {}", spelled(at)),
                VersionStanding::Locked => "locked".to_owned(),
                VersionStanding::Renumbered { own } => format!("opens as {own}"),
                VersionStanding::Missing => "missing".to_owned(),
            };
            let made_at = version.made_at.map_or_else(|| "-".to_owned(), spelled);
            let root_key = match version.root_key {
                Some(RootKey::Current) => "current".to_owned(),
                Some(RootKey::Previous(number)) => format!("previous {number}"),
                None => "-".to_owned(),
            };
            say(format!(
                "{module}\t{}\t{standing}\t{}\t{made_at}\t{root_key}",
                version.version, version.rows
            ));
        }
        say(format!("{module}\tnone\t-\t{}\t-\t-", status.without));
    }
    Ok(())
}

/// Changes the key of each module in turn. One that fails holds up no other:
/// after a key was read by somebody, each that is changed counts.
async fn rotate(
    keys: &[&ModuleKeys],
    say: &mut (dyn FnMut(String) + Send),
) -> Result<(), AppError> {
    let mut left_out = 0;
    let mut failure: Option<AppError> = None;
    for keys in keys {
        let module = keys.module();
        let mut renewed = Renewed::default();
        let changed = rotate_one(keys, &mut renewed, say).await;
        let rows = renewed.rows;
        say(if keys.mode() == EncryptionMode::Off {
            format!("{module}: rows made readable, or without a signature now: {rows}")
        } else {
            format!("{module}: rows encrypted or signed anew: {rows}")
        });
        for left in &renewed.left {
            say(format!("{module}: left out: {left}"));
        }
        if renewed.more_left > 0 {
            say(format!("{module}: left out: {} more", renewed.more_left));
        }
        left_out += renewed.left_out();
        if let Err(error) = changed {
            tracing::error!(
                module,
                error = std::error::Error::source(&error).unwrap_or(&error),
                details = ?error,
                "changing the module's key failed"
            );
            failure.get_or_insert(error);
        }
    }
    if let Some(error) = failure {
        return Err(error);
    }
    if left_out > 0 {
        return Err(AppError::new(
            ErrorKind::Conflict,
            "keys.rows_left_out",
            format!(
                "rows left as they are, for the reasons above: {left_out}. {} says what to do \
                 about them",
                kernel::document!(
                    "docs/guides/encrypt-sensitive-data.md#5-find-what-does-not-count"
                )
            ),
        ));
    }
    Ok(())
}

async fn rotate_one(
    keys: &ModuleKeys,
    renewed: &mut Renewed,
    say: &mut (dyn FnMut(String) + Send),
) -> Result<(), AppError> {
    let module = keys.module();
    if let Some(version) = keys.new_version().await? {
        say(format!("{module}: version {version} of its key is in use"));
    }
    keys.renew(renewed).await
}

async fn relock(keys: &[ModuleKeys], say: &mut (dyn FnMut(String) + Send)) -> Result<(), AppError> {
    let mut unopened = 0;
    for keys in keys {
        let module = keys.module();
        let relocked = keys.relock().await?;
        say(format!(
            "{module}: versions of its key locked anew with APP_ENCRYPTION_KEY: {}, and locked \
             with it already: {}",
            relocked.anew.len(),
            relocked.already.len()
        ));
        for version in &relocked.unopened {
            say(format!(
                "{module}: version {version} does not open with any root key in the settings"
            ));
        }
        unopened += relocked.unopened.len();
    }
    if unopened > 0 {
        return Err(AppError::new(
            ErrorKind::Conflict,
            "keys.versions_unopened",
            format!(
                "versions that stay as they are: {unopened}. If the root key that locked them is \
                 missing in the settings, add it to APP_ENCRYPTION_PREVIOUS_KEYS, and run this \
                 again. If it is not, `keys list` says more, and {} what to do",
                kernel::document!("docs/product/runbook.md#cybersecurity-procedure-selection")
            ),
        ));
    }
    say("Nothing here needs APP_ENCRYPTION_PREVIOUS_KEYS any more.".to_owned());
    Ok(())
}

/// Looks at the rows of each module in turn. One that fails holds up no
/// other: what is wrong with the rest is worth as much.
async fn check(keys: &[&ModuleKeys], say: &mut (dyn FnMut(String) + Send)) -> Result<(), AppError> {
    // Every module has the same setting. What is said of several rows, and of
    // how many there are:
    let mode = keys.first().map_or(EncryptionMode::On, |keys| keys.mode());
    let (those, in_all) = match mode {
        EncryptionMode::On => ("do not count", "do not count"),
        EncryptionMode::Both | EncryptionMode::Off => (
            "do not count, or will not once APP_ENCRYPTION is `on`",
            "are not as they were encrypted or signed",
        ),
    };
    let mut do_not_count = 0;
    let mut failure: Option<AppError> = None;
    for keys in keys {
        let module = keys.module();
        let mut checked = Checked::default();
        let done = keys.check_rows(&mut checked).await;
        let broken = checked.do_not_count();
        for row in &checked.broken {
            let this_one = if row.counts_until_on {
                "counts now, and will not once APP_ENCRYPTION is `on`"
            } else {
                "does not count"
            };
            say(format!("{module}: {this_one}: {row}"));
        }
        if checked.more_broken > 0 {
            say(format!("{module}: {those}: {} more", checked.more_broken));
        }
        // Else none that does not count would read as if all were well.
        let looked_at = match done {
            Ok(()) => "rows looked at",
            Err(_) => "rows looked at before it failed",
        };
        say(format!(
            "{module}: {looked_at}: {}, and that {in_all}: {broken}",
            checked.rows
        ));
        if checked.unprotected > 0 {
            let rows = checked.unprotected;
            say(match mode {
                EncryptionMode::On => format!(
                    "{module}: rows with a readable copy of an encrypted value: {rows}. The \
                     workers take the copies away, as `keys rotate {module}` does"
                ),
                EncryptionMode::Both | EncryptionMode::Off => format!(
                    "{module}: rows that nothing has encrypted or signed, which count until \
                     APP_ENCRYPTION is `on`: {rows}"
                ),
            });
        }
        if let Some(first) = checked.broken.first() {
            tracing::error!(
                module,
                rows = broken,
                table = first.table,
                row = %first.row,
                error = %first,
                "rows {those}, each for a reason of its own: this is the first, and the command \
                 prints them all"
            );
        }
        do_not_count += broken;
        if let Err(error) = done {
            tracing::error!(
                module,
                error = std::error::Error::source(&error).unwrap_or(&error),
                details = ?error,
                "checking the module's rows failed"
            );
            failure.get_or_insert(error);
        }
    }
    if let Some(error) = failure {
        return Err(error);
    }
    if do_not_count > 0 {
        return Err(AppError::new(
            ErrorKind::Conflict,
            "keys.rows_do_not_count",
            format!(
                "rows that {those}, for the reasons above: {do_not_count}. {} says what to do \
                 about them",
                kernel::document!(
                    "docs/guides/encrypt-sensitive-data.md#5-find-what-does-not-count"
                )
            ),
        ));
    }
    Ok(())
}

/// Says, as a process starts, which of the root keys that
/// `APP_ENCRYPTION_PREVIOUS_KEYS` lists still lock something, by their number
/// in the list: an operator who has changed the root key waits for the answer
/// that none does.
pub(crate) async fn report_previous_root_keys(
    encryption: &Encryption,
    keys: impl IntoIterator<Item = &ModuleKeys>,
) -> Result<(), KeysError> {
    let listed = encryption.previous_keys();
    if listed == 0 {
        return Ok(());
    }
    let mut needed: BTreeMap<usize, Vec<&'static str>> = BTreeMap::new();
    for keys in keys {
        for number in keys.previous_root_keys().await? {
            needed.entry(number).or_default().push(keys.module());
        }
    }
    for number in 1..=listed {
        if let Some(modules) = needed.get(&number) {
            tracing::warn!(
                number,
                modules = modules.join(", "),
                "this root key of APP_ENCRYPTION_PREVIOUS_KEYS still locks these modules' keys: \
                 once every instance has the new APP_ENCRYPTION_KEY, run `keys relock`"
            );
        } else {
            tracing::info!(
                number,
                "this root key of APP_ENCRYPTION_PREVIOUS_KEYS locks nothing here. If \
                 APP_ENCRYPTION_KEY has replaced it, take it out, and keep a copy of it for as \
                 long as there are backups from before"
            );
        }
    }
    Ok(())
}

/// The records of a module that offers none itself: that of each version of
/// its key, and nothing else that its table of changes holds.
struct KeyRecords(ModuleKeys);

/// The records of the versions of `keys`, for the admins' one list (ADR
/// 0047).
pub(crate) fn records(keys: &ModuleKeys) -> Arc<dyn ChangeRecords> {
    Arc::new(KeyRecords(keys.clone()))
}

#[async_trait]
impl ChangeRecords for KeyRecords {
    async fn list_changes(
        &self,
        filter: &ChangeFilter,
        page: &PageRequest,
    ) -> Result<Page<Change>, AppError> {
        self.0.list_changes(filter, page).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(line: &str) -> Option<Keys> {
        Keys::from_args(line.split_whitespace().map(str::to_owned))
    }

    #[test]
    fn each_call_is_read() {
        let module = Which::Module("notifications".to_owned());

        assert_eq!(read("list"), Some(Keys::List));
        assert_eq!(read("relock"), Some(Keys::Relock));
        assert_eq!(read("rotate --all"), Some(Keys::Rotate(Which::All)));
        assert_eq!(
            read("rotate notifications"),
            Some(Keys::Rotate(module.clone()))
        );
        assert_eq!(read("check"), Some(Keys::Check(Which::All)));
        assert_eq!(read("check notifications"), Some(Keys::Check(module)));
    }

    #[test]
    fn a_call_that_is_not_whole_or_says_more_is_refused() {
        for line in [
            "",
            "rotate",
            "rotate --al",
            "rotate notifications identity",
            "rotate --all notifications",
            "rotate notifications --all",
            "list notifications",
            "relock --all",
            "check --all",
            "check notifications identity",
            "retire",
        ] {
            assert_eq!(read(line), None, "{line:?}");
        }
    }
}
