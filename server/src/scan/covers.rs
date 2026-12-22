//! Sends the covers, and takes those that a person chose.

use std::{path::PathBuf, sync::Arc};

use axum::{
    Json,
    body::Body,
    extract::{Path, Query, Request, State},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use futures_util::StreamExt;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt;
use tower_http::services::ServeFile;

use super::{blocking, cover, libraries::read_again};
use crate::{
    Error, Result,
    app::{App, now_ms},
    metadata,
};

/// `ServeFile` reads 64 KiB at a time, and hyper keeps several of them for each
/// picture of a page.
const CHUNK: usize = 8 * 1024;

#[derive(Deserialize)]
pub struct Wanted {
    #[serde(default)]
    size: Size,
    /// The number of the cover, as the book gives it.
    v: Option<i64>,
}

#[derive(Deserialize, Default, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Size {
    /// At most 400 pixels on its longest side.
    Small,
    #[default]
    Original,
}

pub async fn send(
    State(app): State<App>,
    Path(item): Path<i64>,
    Query(wanted): Query<Wanted>,
    request: Request,
) -> Result<Response> {
    let sql = "select cover from item where id = ?1 and cover <> 0";
    let number: Option<i64> = app
        .db
        .read(move |c| Ok(c.prepare_cached(sql)?.query_row([item], |row| row.get(0)).optional()?))
        .await?;
    let number = number.ok_or(Error::NotFound)?;
    let data_dir = Arc::clone(&app.data_dir);
    let (path, kind) = blocking(move || {
        // A picture that is too large to be reduced only has its original.
        let small = (wanted.size == Size::Small).then(|| cover::small(&data_dir, number));
        let original = cover::original(&data_dir, number);
        let found = small.and_then(with_kind).or_else(|| with_kind(original));
        // The backup that came back is older than the pictures. The next scan
        // makes this one again.
        found.ok_or(Error::NotFound)
    })
    .await?;

    let mime = kind.parse().map_err(|_| Error::NotFound)?;
    let mut file = ServeFile::new_with_mime(path, &mime).with_buf_chunk_size(CHUNK);
    let mut response = file.try_call(request).await?;
    // Another picture has another number, so an address with the right one shows
    // the same thing for ever.
    let cache = if wanted.v == Some(number) {
        "private, max-age=31536000, immutable"
    } else {
        "private, no-cache"
    };
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    Ok(response.into_response())
}

fn with_kind(path: PathBuf) -> Option<(PathBuf, &'static str)> {
    let kind = cover::kind_of(&path).ok()??;
    Some((path, kind))
}

#[derive(Serialize)]
pub struct Replaced {
    cover: i64,
    color: String,
}

/// The body is the picture itself.
pub async fn replace(
    State(app): State<App>,
    Path(item): Path<i64>,
    body: Body,
) -> Result<Json<Replaced>> {
    let sql = "select exists (select 1 from item where id = ?1)";
    if !app.db.read(move |c| Ok(c.query_row(sql, [item], |row| row.get(0))?)).await? {
        return Err(Error::NotFound);
    }
    let data_dir = Arc::clone(&app.data_dir);
    let temporary = blocking(move || cover::Temporary::new(&data_dir)).await?;
    let mut file = tokio::fs::File::create_new(temporary.path()).await?;
    let (mut body, mut size) = (body.into_data_stream(), 0);
    while let Some(chunk) = body.next().await {
        let chunk = chunk.map_err(|_| Error::BadRequest("the picture did not arrive whole"))?;
        size += chunk.len() as u64;
        if size > cover::MAX_SIZE {
            return Err(cover::TOO_LARGE);
        }
        file.write_all(&chunk).await?;
    }
    file.flush().await?;
    drop(file);

    let data_dir = Arc::clone(&app.data_dir);
    let cover = blocking(move || cover::keep(&data_dir, &temporary)).await?;
    app.db
        .write(move |t| {
            let sql = "update item set cover = ?2, color = ?3, updated_at = ?4 where id = ?1";
            if t.execute(sql, params![item, cover.number, cover.color, now_ms()])? == 0 {
                return Err(Error::NotFound);
            }
            let mut edited = metadata::edited(t, item)?;
            edited.insert("cover".to_owned());
            metadata::set_edited(t, item, &edited)?;
            Ok(Json(Replaced { cover: cover.number, color: cover.color }))
        })
        .await
}

/// Gives the cover back to the scan. The one of now stays until it has read the
/// files again.
pub async fn give_back(State(app): State<App>, Path(item): Path<i64>) -> Result<StatusCode> {
    app.db
        .write(move |t| {
            read_again(t, item)?;
            let mut edited = metadata::edited(t, item)?;
            edited.remove("cover");
            metadata::set_edited(t, item, &edited)
        })
        .await?;
    app.jobs.wake();
    Ok(StatusCode::NO_CONTENT)
}
