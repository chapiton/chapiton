//! Sends an audio file, from any place in it.

use std::{
    io,
    path::{Path as FilePath, PathBuf},
    sync::Arc,
    time::Instant,
};

use axum::{
    body::{Body, BodyDataStream},
    extract::{Path, Request, State},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use futures_util::{TryStreamExt, stream};
use rusqlite::OptionalExtension;
use tower_http::services::ServeFile;

use crate::{
    Error, Result,
    accounts::{self, User},
    app::App,
    catalog,
};

/// hyper keeps up to 16 of them for a client that reads slowly, and a player
/// always does once it is a few minutes ahead. That is 190 KiB for each
/// listener, and 540 with the 64 KiB that `ServeFile` reads by default.
const CHUNK: usize = 8 * 1024;

pub async fn send(
    State(app): State<App>,
    user: User,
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
    let own = Arc::clone(&app.data_dir);
    let path = tokio::task::spawn_blocking(move || real_path(folder.into(), path, &own))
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
    if !response.status().is_success() {
        // There is no file in it.
        return Ok(response.into_response());
    }
    Ok(response.map(|file| while_signed_in(app, user.session, Body::new(file).into_data_stream())))
}

/// A player takes a file as it plays it, which may last for hours. The account may
/// be closed since, or the device signed out.
fn while_signed_in(app: App, session: i64, file: BodyDataStream) -> Body {
    let start = (app, file, Instant::now());
    Body::from_stream(stream::try_unfold(start, move |(app, mut file, mut looked)| async move {
        if looked.elapsed() >= app.patience.look {
            let role = app.db.read(move |c| accounts::role_of(c, session)).await;
            // Any other trouble stops nobody who listens.
            if let Err(Error::Unauthorized) = role {
                return Err(axum::Error::new(Error::Unauthorized));
            }
            looked = Instant::now();
        }
        Ok(file.try_next().await?.map(|piece| (piece, (app, file, looked))))
    }))
}

/// Follows the links. The database may come from another machine, and name any
/// folder and any file: only sound is sent, and nothing that the server keeps
/// for itself in `own`.
fn real_path(folder: PathBuf, path: String, own: &FilePath) -> io::Result<PathBuf> {
    let folder = folder.canonicalize()?;
    let path = folder.join(path).canonicalize()?;
    if path.starts_with(&folder)
        && !path.starts_with(own.canonicalize()?)
        && catalog::mime(&path.to_string_lossy()).is_some()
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
