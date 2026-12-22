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
pub mod cover;
mod covers;
mod frames;
mod id3;
mod json;
mod libraries;
mod names;
pub mod run;
mod source;
pub mod store;
mod tags;
pub mod walk;
pub mod watch;

/// A book that changed less than this ago is probably still being copied.
pub const QUIET: Duration = Duration::from_secs(60);
/// Network shares do not say what changes, so every library is scanned again
/// after this time.
pub const EVERY: Duration = Duration::from_secs(6 * 60 * 60);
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
            // The next one first: nothing that goes wrong here stops them.
            app.db.write(move |t| queue(t, Some(library), EVERY)).await?;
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
fn queue(t: &Transaction, library: Option<i64>, delay: Duration) -> Result<()> {
    let mut statement = t.prepare_cached("select id from library where ?1 is null or id = ?1")?;
    let libraries: Vec<i64> = statement
        .query_map(params![library], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for library in libraries {
        jobs::enqueue(t, &LIBRARY, &library.to_string(), &Value::Null, delay)?;
    }
    Ok(())
}

/// Makes sure that each library is scanned after this delay at the latest. Each
/// scan queues the next one, and this mends the chain wherever it was cut: at
/// once when the server starts or when a backup came back, and with `EVERY`
/// after somebody cancelled a scan. It may be called at any time.
pub async fn schedule(app: &App, delay: Duration) -> Result<()> {
    app.db.write(move |t| queue(t, None, delay)).await?;
    app.jobs.wake();
    Ok(())
}

/// Called once, when the server starts. `books` is the folder of the first
/// library, if there is none yet.
pub async fn start(app: &App, books: Option<PathBuf>) -> Result<()> {
    app.watch.start(app);
    if let Some(books) = books
        && let Err(error) = libraries::create_first(app, &books).await
    {
        tracing::warn!(path = %books.display(), %error, "CHAPITON_BOOKS cannot be a library");
    }
    // Things changed while the server was stopped.
    schedule(app, Duration::ZERO).await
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
    FolderEmpty,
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
