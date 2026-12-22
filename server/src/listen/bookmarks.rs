//! Places that a person wants to find again.

use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use rusqlite::{OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};

use super::{
    MAX_POSITION_MS, duration,
    lists::{Page, PageQuery},
    within,
};
use crate::{
    Error, Result,
    accounts::User,
    app::{App, now_ms},
};

const MAX_NOTE: usize = 2000;

#[derive(Serialize)]
pub struct Bookmark {
    id: i64,
    item_id: i64,
    position_ms: i64,
    note: String,
    created_at: i64,
}

impl Bookmark {
    fn read(row: &Row) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get(0)?,
            item_id: row.get(1)?,
            position_ms: row.get(2)?,
            note: row.get(3)?,
            created_at: row.get(4)?,
        })
    }
}

/// In the order of the book.
pub async fn list(
    State(app): State<App>,
    user: User,
    Path(item): Path<i64>,
    Query(query): Query<PageQuery>,
) -> Result<Json<Page<Bookmark>>> {
    app.db
        .read(move |connection| {
            let duration = duration(connection, item)?;
            let [position] = query.after([-1])?;
            let mut statement = connection.prepare_cached(
                "select id, item_id, position_ms, note, created_at from bookmark
                 where user_id = ?1 and item_id = ?2 and position_ms > ?3 order by position_ms",
            )?;
            query.page(statement.query([user.id, item, position])?, |row| {
                let mut bookmark = Bookmark::read(row)?;
                let key = [bookmark.position_ms];
                bookmark.position_ms = within(bookmark.position_ms, duration);
                Ok((bookmark, key))
            })
        })
        .await
        .map(Json)
}

#[derive(Deserialize)]
pub struct NewBookmark {
    position_ms: i64,
    /// Left as it is when a second tap comes without one.
    note: Option<String>,
}

pub async fn add(
    State(app): State<App>,
    user: User,
    Path(item): Path<i64>,
    Json(new): Json<NewBookmark>,
) -> Result<(StatusCode, Json<Bookmark>)> {
    let note = new.note.as_deref().map(check_note).transpose()?;
    let position = new.position_ms.clamp(0, MAX_POSITION_MS);
    app.db
        .write(move |t| {
            let duration = duration(t, item)?;
            let exists: bool = t.query_row(
                "select exists (select 1 from bookmark
                     where user_id = ?1 and item_id = ?2 and position_ms = ?3)",
                [user.id, item, position],
                |row| row.get(0),
            )?;
            let mut bookmark = t.query_row(
                "insert into bookmark (user_id, item_id, position_ms, note, created_at)
                 values (?1, ?2, ?3, coalesce(?4, ''), ?5)
                 on conflict (user_id, item_id, position_ms) do update set note = coalesce(?4, note)
                 returning id, item_id, position_ms, note, created_at",
                params![user.id, item, position, note, now_ms()],
                Bookmark::read,
            )?;
            bookmark.position_ms = within(bookmark.position_ms, duration);
            let status = if exists { StatusCode::OK } else { StatusCode::CREATED };
            Ok((status, Json(bookmark)))
        })
        .await
}

#[derive(Deserialize)]
pub struct Change {
    note: String,
}

pub async fn change(
    State(app): State<App>,
    user: User,
    Path(id): Path<i64>,
    Json(change): Json<Change>,
) -> Result<Json<Bookmark>> {
    let note = check_note(&change.note)?;
    app.db
        .write(move |t| {
            let mut bookmark = t
                .query_row(
                    "update bookmark set note = ?3 where id = ?1 and user_id = ?2
                     returning id, item_id, position_ms, note, created_at",
                    params![id, user.id, note],
                    Bookmark::read,
                )
                .optional()?
                .ok_or(Error::NotFound)?;
            bookmark.position_ms = within(bookmark.position_ms, duration(t, bookmark.item_id)?);
            Ok(Json(bookmark))
        })
        .await
}

pub async fn remove(State(app): State<App>, user: User, Path(id): Path<i64>) -> Result<StatusCode> {
    let sql = "delete from bookmark where id = ?1 and user_id = ?2";
    let removed = app.db.write(move |t| Ok(t.execute(sql, [id, user.id])?)).await?;
    if removed == 0 { Err(Error::NotFound) } else { Ok(StatusCode::NO_CONTENT) }
}

fn check_note(note: &str) -> Result<String> {
    let note = note.trim();
    if note.chars().count() > MAX_NOTE {
        return Err(Error::BadRequest("a note has 2000 characters at most"));
    }
    Ok(note.to_owned())
}
