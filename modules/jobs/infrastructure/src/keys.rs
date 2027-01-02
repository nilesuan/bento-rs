//! What the module's own key encrypts (ADR 0184): what a job carries, and why
//! it failed, in the tables as in a broker's messages; and what a job is
//! unique by, as a code of it.

use std::{error::Error as _, fmt::Display};

use jobs_domain::UniqueKey;
use kernel::{AppError, TimeDelta};
use platform::{
    config::EncryptionMode,
    crypto::{EncryptedColumn, ModuleKeys, Tie, Unopened},
};
use uuid::Uuid;

/// What a job needs to know. It counts for the job's kind alone, so that no
/// job becomes one that deletes a person's data, and for its tenant, so that
/// none works for another.
pub(crate) const PAYLOAD: EncryptedColumn = EncryptedColumn::new("jobs.jobs", "encrypted_payload")
    .in_place_of_nullable("payload")
    .tied_to(&["kind", "tenant_id"]);

/// Why a job's last try failed, which may quote what it carries.
pub(crate) const LAST_ERROR: EncryptedColumn =
    EncryptedColumn::new("jobs.jobs", "encrypted_last_error")
        .in_place_of_nullable("last_error")
        .tied_to(&["kind", "tenant_id"]);

pub(crate) const DEAD_PAYLOAD: EncryptedColumn =
    EncryptedColumn::new("jobs.dead_jobs", "encrypted_payload")
        .in_place_of_nullable("payload")
        .tied_to(&["kind", "tenant_id"]);

pub(crate) const DEAD_ERROR: EncryptedColumn =
    EncryptedColumn::new("jobs.dead_jobs", "encrypted_error")
        .in_place_of_nullable("error")
        .tied_to(&["kind", "tenant_id"]);

/// What the module encrypts (ADR 0184). A broker's message holds what the row
/// of its job in `jobs.jobs` would, encrypted as there.
pub const ENCRYPTED: &[EncryptedColumn] = &[PAYLOAD, LAST_ERROR, DEAD_PAYLOAD, DEAD_ERROR];

/// What the values of a job of `kind` are tied to, which works for `tenant`,
/// if for one.
pub(crate) fn ties<'j>(kind: &'j str, tenant: Option<&'j Uuid>) -> [Tie<'j>; 2] {
    let tenant = tenant.map(|tenant| tenant.as_bytes().as_slice());
    [("kind", Some(kind.as_bytes())), ("tenant_id", tenant)]
}

/// `key` of `kind` with its code as well, which is found where only that was
/// kept. The same `key` where it has one already, or while encryption is off.
pub(crate) async fn with_code(
    keys: &ModuleKeys,
    kind: &str,
    key: UniqueKey,
) -> Result<UniqueKey, AppError> {
    let (None, Some(hash)) = (key.code(), key.hash()) else {
        return Ok(key);
    };
    let parts: [&[u8]; 3] = [b"jobs.unique_keys", kind.as_bytes(), hash];
    let code = keys.lasting_code(&parts).await?;
    Ok(code.map_or(key, |code| key.with_code(code)))
}

/// `key` of `kind` in the forms that this instance keeps it in: its hash, its
/// code, or both, as `APP_ENCRYPTION` says.
pub(crate) async fn as_kept(
    keys: &ModuleKeys,
    kind: &str,
    key: Option<UniqueKey>,
) -> Result<Option<UniqueKey>, AppError> {
    let Some(key) = key else {
        return Ok(None);
    };
    let key = with_code(keys, kind, key).await?;
    Ok(Some(match keys.mode() {
        EncryptionMode::On => key.by_its_code(),
        EncryptionMode::Both | EncryptionMode::Off => key,
    }))
}

/// The longest that a job waits in a broker for the next look at it whose key
/// may still come: a quarter of an hour, which is the most that SQS takes.
const LONGEST_FOR_NOW: TimeDelta = TimeDelta::minutes(15);

/// Why a job cannot be run as it is kept: somebody has changed it, or the key
/// for it is missing. Its queue sets it aside, so that it holds up no other
/// job, and logs it each time.
#[derive(Debug)]
pub(crate) struct Closed {
    error: AppError,
    /// For how long the job is set aside.
    pub(crate) aside_for: TimeDelta,
    /// Whether that is so on this instance alone, as far as it can tell: the
    /// others may run the job. So a claim takes no other in its place, and it
    /// waits no longer each time: an instance that lacks a root key would
    /// take every job from those that have it.
    pub(crate) only_here: bool,
}

impl Closed {
    /// It will not open later either, unless somebody puts it right.
    pub(crate) fn for_good(error: AppError) -> Self {
        Self {
            error,
            aside_for: TimeDelta::hours(1),
            only_here: false,
        }
    }

    /// No instance opens it as things are, but its key may come back, or a
    /// setting that lets it count.
    pub(crate) fn for_now(error: AppError) -> Self {
        Self {
            error,
            aside_for: TimeDelta::minutes(1),
            only_here: false,
        }
    }

    /// This instance does not open it, and others may: it lacks a root key,
    /// or its database did not say which versions of the key there are.
    pub(crate) fn here(error: AppError) -> Self {
        Self {
            only_here: true,
            ..Self::for_now(error)
        }
    }

    /// The same for a job that a broker holds, and that no instance opened
    /// the last `times` that one looked: it waits for twice as long each time,
    /// up to [`LONGEST_FOR_NOW`]. A broker hands out what is due again before
    /// what has not been out yet, so however many do not open, they leave the
    /// others most of the time.
    pub(crate) fn after(self, times: u32) -> Self {
        if self.only_here {
            return self;
        }
        // Sixteen minutes and more are over it.
        let longer = self.aside_for.num_minutes() << times.min(4);
        let longer = TimeDelta::minutes(longer).min(LONGEST_FOR_NOW);
        Self {
            aside_for: self.aside_for.max(longer),
            ..self
        }
    }

    pub(crate) fn log(&self, id: impl Display, kind: &str) {
        tracing::error!(
            error = self.error.source(),
            job.id = %id,
            job.kind = kind,
            "a job does not open, and was set aside: nothing shows that Bento wrote what it holds, \
             or this server lacks the key for it. It is looked at again, and logged, until it \
             opens or somebody deletes it"
        );
    }
}

impl From<Unopened> for Closed {
    fn from(unopened: Unopened) -> Self {
        if unopened.is_for_good() {
            Self::for_good(unopened.into())
        } else if unopened.lacks_a_root_key() {
            Self::here(unopened.into())
        } else {
            Self::for_now(unopened.into())
        }
    }
}
