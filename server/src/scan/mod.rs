//! Finds the books in the folders of a library.

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use axum::{
    Router,
    extract::DefaultBodyLimit,
    routing::{get, post, put},
};
use rusqlite::{Transaction, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    Error, Result,
    app::App,
    jobs::{self, Kind},
};

pub mod audio;
pub mod book;
mod chapters;
mod comments;
pub mod cover;
mod covers;
pub(crate) mod flac;
mod frames;
pub(crate) mod id3;
pub(crate) mod identity;
pub(crate) mod json;
mod libraries;
pub(crate) mod names;
pub mod run;
pub(crate) mod source;
pub mod store;
pub(crate) mod streamed;
mod tags;
pub mod walk;
pub mod watch;

/// A book that changed less than this ago is probably still being copied.
pub const QUIET: Duration = Duration::from_secs(60);
/// Network shares do not say what changes, so every library is scanned again
/// after this time.
const EVERY: Duration = Duration::from_secs(6 * 60 * 60);
/// Of the names and the paths that an administrator sends.
const MAX_BODY: usize = 64 * 1024;

/// Its key is the number of a library.
pub static LIBRARY: Kind = Kind {
    name: "scan",
    heavy: true,
    // The first time, every file is opened: thousands, on a slow network.
    timeout: Duration::from_secs(24 * 60 * 60),
    attempts: 3,
    run: |app, task| {
        Box::pin(async move {
            let library = task.key.parse().map_err(|_| Error::NotFound)?;
            if run::library(&app, &task, library).await.or_else(removed)? {
                app.db.write(move |t| queue(t, Some(library), QUIET)).await?;
                app.jobs.wake();
            }
            Ok(())
        })
    },
};

/// Its key is the number of a book.
pub static BOOK: Kind = Kind {
    name: "scan_book",
    heavy: true,
    timeout: Duration::from_secs(60 * 60),
    attempts: 3,
    run: |app, task| {
        Box::pin(async move {
            let item = task.key.parse().map_err(|_| Error::NotFound)?;
            if run::one_book(&app, &task, item).await.or_else(removed)? {
                app.db
                    .write(move |t| jobs::enqueue(t, &BOOK, &task.key, &Value::Null, QUIET))
                    .await?;
                app.jobs.wake();
            }
            Ok(())
        })
    },
};

/// Somebody removed the library, or its folder, during the scan.
fn removed(error: Error) -> Result<bool> {
    if matches!(error, Error::NotFound) { Ok(false) } else { Err(error) }
}

/// Queues the scan of a library, or of all of them. A scan that waits already
/// only comes sooner.
pub(crate) fn queue(t: &Transaction, library: Option<i64>, delay: Duration) -> Result<()> {
    let mut statement = t.prepare_cached("select id from library where ?1 is null or id = ?1")?;
    let libraries: Vec<i64> = statement
        .query_map(params![library], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for library in libraries {
        jobs::enqueue(t, &LIBRARY, &library.to_string(), &Value::Null, delay)?;
    }
    Ok(())
}

pub fn plan(t: &Transaction) -> Result<()> {
    queue(t, None, EVERY)
}

/// Called when the server starts, before its first job. `books` is the folder
/// of the first library, if there is none yet.
pub async fn start(app: &App, books: Option<PathBuf>) {
    app.watch.start(app);
    if let Some(books) = books
        && let Err(error) = libraries::create_first(app, &books).await
    {
        tracing::warn!(path = %books.display(), %error, "CHAPITON_BOOKS cannot be a library");
    }
    if let Err(error) = app.db.write(scan_what_changed).await {
        tracing::warn!(%error, "the libraries are not scanned now, but in a few hours");
    }
}

/// Things changed while the server was stopped. A scan that still runs in the
/// table was cut by a crash, and the runner tries it again or gives it up: one
/// more beside it would start afresh, and crash the server for ever.
fn scan_what_changed(t: &Transaction) -> Result<()> {
    let sql = "select id from library where not exists
         (select 1 from job where kind = ?1 and key = library.id and state = 'running')";
    let mut statement = t.prepare(sql)?;
    let libraries = statement.query_map([LIBRARY.name], |row| row.get(0))?;
    for library in libraries.collect::<rusqlite::Result<Vec<_>>>()? {
        queue(t, Some(library), Duration::ZERO)?;
    }
    Ok(())
}

/// Work on files stays off the threads that answer requests.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    tokio::task::spawn_blocking(work).await.map_err(|_| Error::Interrupted)?
}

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
    /// The picture is too large, or is not one. The book is there without it.
    CoverBroken,
    FileBroken,
    FileUnreadable,
    /// Its disk may be away. An administrator can accept the folder as it is.
    FolderEmpty,
    /// Another disk may be in the place of its own. The same is possible.
    FolderUnknown,
    FolderUnreadable,
    FormatNotSupported,
    JsonBroken,
    /// Its target could be a folder of the library, too.
    LinkOutside,
    NameNotUtf8,
    /// The system does not say what changes there: only the regular scan does.
    NotWatched,
}

impl Reason {
    /// It stays true as long as the files of the book do not change.
    fn is_in_a_file(self) -> bool {
        matches!(self, Self::CoverBroken | Self::FileBroken | Self::JsonBroken)
    }
}

impl Problem {
    fn new(root: &Path, path: &str, reason: Reason) -> Self {
        let path = if path.is_empty() { root.to_owned() } else { root.join(path) };
        Self { path: path.to_string_lossy().into_owned(), reason }
    }
}

pub fn routes() -> Router<App> {
    Router::new().route("/items/{id}/cover", get(covers::send))
}

pub fn admin_routes() -> Router<App> {
    Router::new()
        .route("/libraries", post(libraries::create))
        .route(
            "/libraries/{id}",
            get(libraries::show).patch(libraries::change).delete(libraries::remove),
        )
        .route("/libraries/{id}/scan", get(libraries::last_scan).post(libraries::scan))
        .route("/libraries/{id}/accept", post(libraries::accept))
        .route("/folders", get(libraries::folders))
        .route("/items/{id}/scan", post(libraries::scan_book))
        .layer(DefaultBodyLimit::max(MAX_BODY))
        .merge(
            Router::new()
                .route("/items/{id}/cover", put(covers::replace).delete(covers::give_back))
                // Counted while it is written on the disk.
                .layer(DefaultBodyLimit::disable()),
        )
}
