//! From a folder of downloaded files to a book in the library.

use std::path::Path;

use super::Wanted;
use crate::{Result, app::App, jobs::Task};

#[derive(Debug, PartialEq, Eq)]
pub enum Shelved {
    /// The number of the book in the library.
    Done(i64),
    /// The fault of the release, in a word that the page turns into a sentence.
    /// Everything else is an error, and is tried again.
    Refused(&'static str),
}

/// `source` is a file or a folder that Chapiton can read, and `folder` a row of
/// `library_folder`.
pub async fn shelve(
    _app: &App,
    _task: &Task,
    _source: &Path,
    _book: &Wanted,
    _folder: i64,
) -> Result<Shelved> {
    todo!("agent/shelve")
}
