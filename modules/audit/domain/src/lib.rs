//! The audit module's domain: one list of every module's records of
//! changes, for admins (ADR 0047).
//!
//! The module holds no data. Each module that records changes keeps its
//! records in its own schema, in the transaction of each change
//! (ADR 0041), and offers them as `kernel::ChangeRecords`, which `framework`
//! hands to this module.

pub mod authorization;
