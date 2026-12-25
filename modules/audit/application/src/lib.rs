//! The audit module's use cases.

mod list_changes;

use std::sync::Arc;

use kernel::Authorizer;

pub use list_changes::{ChangeSources, ListChanges};

/// Every audit use case, cloned into each transport (REST, GraphQL).
#[derive(Clone)]
pub struct AuditUseCases {
    pub list_changes: ListChanges,
}

impl AuditUseCases {
    /// `sources` are the records of every module that records changes,
    /// which `framework` collects (ADR 0047).
    pub fn new(authorizer: Arc<dyn Authorizer>, sources: ChangeSources) -> Self {
        Self {
            list_changes: ListChanges::new(authorizer, sources),
        }
    }
}
