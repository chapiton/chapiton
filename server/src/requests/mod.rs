//! Books that people ask for: found, fetched and put in the library without
//! anybody touching anything.

pub mod choose;
pub mod shelve;

use crate::metadata::Metadata;

/// The book that somebody asked for, as the catalogue describes it.
#[derive(Debug, Clone, Default)]
pub struct Wanted {
    pub metadata: Metadata,
    /// 0 if the catalogue does not say it.
    pub duration_ms: i64,
}
