//! Files domain: files that users upload, download and delete.
//!
//! A file is two things, kept by two ports: its record (who owns it, its
//! name, type and size), in a [`FileRepository`], and its content, in a
//! [`BlobStore`]. Content can live in a directory or in S3 without the rest
//! of the module knowing which: `server` picks the adapter.

pub mod authorization;
mod error;
mod file;
mod ports;

pub use error::{FileError, FileInsertNotSaved};
pub use file::{BlobKey, ContentType, File, FileId, FileName, OwnerId};
pub use ports::{BlobStore, FileRepository};
