//! Plays the files, and remembers where each person is.

pub mod bookmarks;
mod files;
pub mod history;
pub mod lists;
pub(crate) mod progress;

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, State},
    routing::{get, patch, put},
};
use rusqlite::{Connection, OptionalExtension};
use serde::Serialize;

use crate::{Error, Result, accounts::User, app::App};
use progress::Progress;

const MINUTE_MS: i64 = 60 * 1000;
const DAY_MS: i64 = 24 * 60 * MINUTE_MS;
/// Enough for 200 reports, or for the longest note.
const MAX_BODY: usize = 64 * 1024;
/// 10,000 hours, for a position that a client sends.
pub(crate) const MAX_POSITION_MS: i64 = 10_000 * 60 * MINUTE_MS;

pub fn routes() -> Router<App> {
    Router::new()
        .route("/files/{id}", get(files::stream))
        .route("/items/{id}/play", get(play))
        .route("/items/{id}/bookmarks", get(bookmarks::list).post(bookmarks::add))
        .route("/bookmarks/{id}", patch(bookmarks::change).delete(bookmarks::remove))
        .route("/me/progress", get(progress::of_items).put(progress::save_queue))
        .route("/me/progress/{item}", put(progress::save).delete(progress::hide))
        .route("/me/listening", get(lists::listening))
        .route("/me/finished", get(lists::finished))
        .route("/me/next", get(lists::next))
        .route("/me/history", get(history::sittings))
        .route("/me/stats", get(history::stats))
        .layer(DefaultBodyLimit::max(MAX_BODY))
}

/// 0 when it is not known.
fn duration(connection: &Connection, item: i64) -> Result<i64> {
    connection
        .prepare_cached("select duration_ms from item where id = ?1")?
        .query_row([item], |row| row.get(0))
        .optional()?
        .ok_or(Error::NotFound)
}

/// Positions are stored as they came and limited when they are read: a scan
/// that finds a book too short for a day does not move anyone.
fn within(position: i64, duration: i64) -> i64 {
    if duration > 0 { position.min(duration) } else { position }
}

/// Everything that a player needs.
#[derive(Serialize)]
struct Play {
    duration_ms: i64,
    files: Vec<File>,
    /// Each one ends where the next one starts.
    chapters: Vec<Chapter>,
    progress: Option<Progress>,
}

#[derive(Serialize)]
struct File {
    id: i64,
    /// Where it starts in the book.
    start_ms: i64,
    duration_ms: i64,
    mime: String,
    size: i64,
}

#[derive(Serialize)]
struct Chapter {
    start_ms: i64,
    title: String,
}

async fn play(State(app): State<App>, user: User, Path(item): Path<i64>) -> Result<Json<Play>> {
    app.db
        .read(move |connection| {
            let files = connection
                .prepare_cached(
                    "select id, start_ms, duration_ms, mime, size from file
                     where item_id = ?1 order by position",
                )?
                .query_map([item], |row| {
                    Ok(File {
                        id: row.get(0)?,
                        start_ms: row.get(1)?,
                        duration_ms: row.get(2)?,
                        mime: row.get(3)?,
                        size: row.get(4)?,
                    })
                })?
                .collect::<rusqlite::Result<_>>()?;
            let chapters = connection
                .prepare_cached(
                    "select start_ms, title from chapter where item_id = ?1 order by start_ms",
                )?
                .query_map([item], |row| Ok(Chapter { start_ms: row.get(0)?, title: row.get(1)? }))?
                .collect::<rusqlite::Result<_>>()?;
            Ok(Play {
                duration_ms: duration(connection, item)?,
                files,
                chapters,
                progress: progress::find(connection, user.id, item)?,
            })
        })
        .await
        .map(Json)
}
