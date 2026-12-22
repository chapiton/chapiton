//! Sends an audio file, from any place in it.

use std::{
    ffi::OsStr,
    io,
    path::{Path as FilePath, PathBuf},
};

use axum::{
    body::Body,
    extract::{Path, Request, State},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use rusqlite::OptionalExtension;
use tower_http::services::ServeFile;

use crate::{Error, Result, app::App, catalog::AUDIO};

/// hyper keeps up to 16 of them for a client that reads slowly, and a player
/// always does once it is a few minutes ahead. That is 190 KiB for each
/// listener, and 540 with the 64 KiB that `ServeFile` reads by default.
const CHUNK: usize = 8 * 1024;

pub async fn stream(
    State(app): State<App>,
    Path(id): Path<i64>,
    mut request: Request,
) -> Result<Response> {
    let (folder, path, mime) = app
        .db
        .read(move |connection| {
            connection
                .prepare_cached(
                    "select library_folder.path, file.path, mime from file
                     join item on item.id = item_id
                     join library_folder on library_folder.id = folder_id
                     where file.id = ?1",
                )?
                .query_row([id], |row| {
                    Ok((row.get::<_, String>(0)?, row.get(1)?, row.get::<_, String>(2)?))
                })
                .optional()?
                .ok_or(Error::NotFound)
        })
        .await?;
    let path = tokio::task::spawn_blocking(move || real_path(folder.into(), path, &app.data_dir))
        .await
        .map_err(|_| Error::Interrupted)?
        .map_err(missing)?;

    // Anything else could be a page that runs with the rights of the person.
    let file = match mime.parse() {
        Ok(known) if mime.starts_with("audio/") => ServeFile::new_with_mime(path, &known),
        _ => ServeFile::new(path),
    };
    let mut file = file.with_buf_chunk_size(CHUNK);
    let mut whole = Request::new(Body::empty());
    *whole.method_mut() = request.method().clone();
    let known = request.headers_mut().remove(header::IF_RANGE);
    let mut response = file.try_call(request).await.map_err(missing)?;
    // `ServeFile` does not read If-Range. An app that goes on with a download
    // must not add the end of a new file to the start of the old one.
    if response.status() == StatusCode::PARTIAL_CONTENT
        && let Some(known) = known
        && ![header::ETAG, header::LAST_MODIFIED]
            .iter()
            .any(|name| response.headers().get(name) == Some(&known))
    {
        response = file.try_call(whole).await.map_err(missing)?;
    }
    // Between the server and the browser, nobody keeps a copy. The browser asks
    // each time whether the file is still the same.
    let cache = HeaderValue::from_static("private, no-cache");
    response.headers_mut().insert(header::CACHE_CONTROL, cache);
    Ok(response.into_response())
}

/// Follows the links. The database may come from another machine, and name any
/// folder and any file: only sound is sent, and nothing that the server keeps
/// for itself in `own`.
fn real_path(folder: PathBuf, path: String, own: &FilePath) -> io::Result<PathBuf> {
    let folder = folder.canonicalize()?;
    let path = folder.join(path).canonicalize()?;
    let extension = path.extension().and_then(OsStr::to_str).unwrap_or_default();
    if path.starts_with(&folder)
        && !path.starts_with(own.canonicalize()?)
        && AUDIO.iter().any(|known| extension.eq_ignore_ascii_case(known))
        && path.is_file()
    {
        Ok(path)
    } else {
        Err(io::ErrorKind::NotFound.into())
    }
}

fn missing(error: io::Error) -> Error {
    match error.kind() {
        io::ErrorKind::NotFound
        | io::ErrorKind::NotADirectory
        | io::ErrorKind::PermissionDenied => Error::NotFound,
        _ => error.into(),
    }
}
