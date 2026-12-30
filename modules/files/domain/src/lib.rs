//! Files domain: files that users upload, download and delete.
//!
//! A file is two things, kept by two ports: its record (who owns it, its
//! name, type and size), in a [`FileRepository`], and its content, in a
//! [`BlobStore`]. Content can live in a directory or in S3 without the rest
//! of the module knowing which: `framework` picks the adapter. It is handed
//! on in pieces, as a [`Content`], so that a file never has to fit in memory
//! (ADR 0148).
//!
//! Deleting a file removes its record at once and queues the removal of
//! its content as a job ([`jobs::DELETE_CONTENT`]), which is tried again
//! while the store does not answer. A deletion of someone else's file is
//! recorded with it, and the records are read through a [`ChangeLog`]
//! (ADR 0054).
//!
//! A content that no record names, which a failure can leave in the store,
//! is removed by a daily sweep a day after it was stored, once an admin
//! turns [`features::SWEEP_UNUSED_CONTENT`] on, where the records name at
//! least as many of the store's contents as they do not (ADR 0164,
//! ADR 0190).

pub mod authorization;
mod content;
mod error;
pub mod features;
mod file;
pub mod jobs;
mod ports;
mod signature;

pub use content::{Content, Pieces, buffer};
pub use error::{FileError, FileInsertNotSaved};
pub use file::{BlobKey, ContentType, File, FileId, FileName, FileToErase, OwnerId};
pub use ports::{BlobStore, ChangeLog, FileRepository, StoredBlob};
pub use signature::{LONGEST_SIGNATURE, Signatures};
