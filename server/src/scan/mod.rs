//! Finds the books in the folders of a library.

use std::path::Path;

use axum::Router;
use serde::{Deserialize, Serialize};

use crate::app::App;

pub mod audio;
pub mod book;
pub mod cover;
mod frames;
mod id3;
mod json;
mod names;
pub mod run;
mod tags;
pub mod walk;

/// Something that an administrator should look at.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Problem {
    pub path: String,
    pub reason: Reason,
}

/// The page chooses the words.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    BrokenLink,
    FileBroken,
    FileUnreadable,
    FolderEmpty,
    FolderUnreadable,
    FormatNotSupported,
    JsonBroken,
    /// Its target could be a folder of the library, too.
    LinkOutside,
    NameNotUtf8,
}

impl Reason {
    /// It stays true as long as the files of the book do not change.
    fn is_in_a_file(self) -> bool {
        matches!(self, Self::FileBroken | Self::JsonBroken)
    }
}

impl Problem {
    fn new(root: &Path, path: &str, reason: Reason) -> Self {
        let path = if path.is_empty() { root.to_owned() } else { root.join(path) };
        Self { path: path.to_string_lossy().into_owned(), reason }
    }
}

pub fn routes() -> Router<App> {
    Router::new()
}

pub fn admin_routes() -> Router<App> {
    Router::new()
}
