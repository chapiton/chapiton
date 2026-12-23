//! The libraries and their folders, as an administrator sets them up.

use std::{
    collections::{BTreeSet, HashSet},
    fs, io,
    path::{Component, Path as FilePath, PathBuf},
    sync::Arc,
    time::Duration,
};

use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    BOOK, blocking, identity, queue,
    run::{self, Outcome},
    walk,
};
use crate::{
    Error, Result,
    app::{App, now_ms},
    catalog::Removal,
    db::Db,
    jobs, metadata, settings, text,
};

const MAX_NAME: usize = 100;
const MAX_FOLDERS: usize = 20;
const MAX_PATH: usize = 4096;
/// Folders shown at once, to pick one.
const MAX_LISTED: usize = 500;
/// Problems of a scan that are shown. It is time to repair the first ones.
const MAX_PROBLEMS: usize = 100;
/// Books removed in one transaction: nobody waits long to save a position.
const STEP: i64 = 200;

const NO_FOLDER: Error = Error::BadRequest("this folder does not exist, or cannot be read");

#[derive(Serialize)]
pub struct Library {
    id: i64,
    name: String,
    folders: Vec<String>,
    scanned_at: Option<i64>,
}

impl Library {
    fn read(connection: &Connection, id: i64) -> Result<Self> {
        let library = connection
            .query_row("select name, scanned_at from library where id = ?1", [id], |row| {
                let (name, scanned_at) = (row.get(0)?, row.get(1)?);
                Ok(Self { id, name, folders: Vec::new(), scanned_at })
            })
            .optional()?
            .ok_or(Error::NotFound)?;
        let folders = all_folders(connection)?.into_iter().filter(|(library, _)| *library == id);
        Ok(Self { folders: folders.map(|(_, path)| path).collect(), ..library })
    }
}

/// Of every library: a folder must not be in two of them.
fn all_folders(connection: &Connection) -> Result<Vec<(i64, String)>> {
    let mut statement =
        connection.prepare_cached("select library_id, path from library_folder order by path")?;
    let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub async fn show(State(db): State<Db>, Path(id): Path<i64>) -> Result<Json<Library>> {
    db.read(move |c| Library::read(c, id)).await.map(Json)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct New {
    name: String,
    folders: Vec<String>,
}

pub async fn create(
    State(app): State<App>,
    Json(new): Json<New>,
) -> Result<(StatusCode, Json<Library>)> {
    let library = add(&app, new, true).await?;
    app.jobs.wake();
    Ok((StatusCode::CREATED, Json(library)))
}

async fn add(app: &App, new: New, must_exist: bool) -> Result<Library> {
    let name = checked_name(&new.name)?;
    let folders = Folders::check(app, None, new.folders, must_exist).await?;
    app.db
        .write(move |t| {
            let sql = "insert into library (name, created_at) values (?1, ?2) returning id";
            let id = t.query_row(sql, params![name, now_ms()], |row| row.get(0))?;
            folders.write(t, id)?;
            Library::read(t, id)
        })
        .await
}

/// The first library, if there is none yet. Its folder may be missing, as when a container starts
/// without the volume of the books: the page then shows what each scan says of it, and the books
/// come once it is there.
pub async fn create_first(app: &App, books: &FilePath) -> Result<()> {
    let sql = "select exists (select 1 from library)";
    if app.db.read(move |c| Ok(c.query_row(sql, [], |row| row.get(0))?)).await? {
        return Ok(());
    }
    let path = std::path::absolute(books)?;
    let path = path.to_str().ok_or(NO_FOLDER)?.to_owned();
    let name = path.rsplit('/').find(|name| !name.is_empty()).unwrap_or(&path).to_owned();
    let name = name.chars().take(MAX_NAME).collect();
    add(app, New { name, folders: vec![path] }, false).await?;
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    name: Option<String>,
    folders: Option<Vec<String>>,
}

pub async fn change(
    State(app): State<App>,
    Path(id): Path<i64>,
    Json(change): Json<Change>,
) -> Result<Json<Library>> {
    let name = change.name.as_deref().map(checked_name).transpose()?;
    let folders = match change.folders {
        Some(folders) => Some(Folders::check(&app, Some(id), folders, true).await?),
        None => None,
    };
    let library = app
        .db
        .write(move |t| {
            // First, so that an unknown library is a 404 whatever is asked.
            Library::read(t, id)?;
            if let Some(name) = name {
                t.execute("update library set name = ?2 where id = ?1", params![id, name])?;
            }
            if let Some(folders) = folders {
                folders.write(t, id)?;
            }
            Library::read(t, id)
        })
        .await?;
    app.jobs.wake();
    Ok(Json(library))
}

fn checked_name(name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > MAX_NAME {
        return Err(Error::BadRequest("a library has a name of 1 to 100 characters"));
    }
    Ok(name.to_owned())
}

/// Folders that a library may have, as long as no library changes.
struct Folders {
    paths: Vec<String>,
    known: Vec<(i64, String)>,
}

impl Folders {
    async fn check(
        app: &App,
        library: Option<i64>,
        paths: Vec<String>,
        must_exist: bool,
    ) -> Result<Self> {
        if !(1..=MAX_FOLDERS).contains(&paths.len()) {
            return Err(Error::BadRequest("a library has 1 to 20 folders"));
        }
        let known = app.db.read(all_folders).await?;
        let data_dir = Arc::clone(&app.data_dir);
        blocking(move || Self::check_now(library, &paths, known, &data_dir, must_exist)).await
    }

    fn check_now(
        library: Option<i64>,
        paths: &[String],
        known: Vec<(i64, String)>,
        data_dir: &FilePath,
        must_exist: bool,
    ) -> Result<Self> {
        let real = |path: &str| fs::canonicalize(path).unwrap_or_else(|_| path.into());
        let others = known.iter().filter(|(id, _)| Some(*id) != library);
        let mut taken: Vec<PathBuf> = others.map(|(_, path)| real(path)).collect();
        let data_dir = fs::canonicalize(data_dir)?;
        let mut clean = Vec::new();
        for path in paths {
            let path = clean_path(path)?;
            // A folder that the library has already may be on a disk that is
            // not there today.
            let is_known = known.iter().any(|(id, known)| Some(*id) == library && *known == path);
            if must_exist && !is_known && fs::read_dir(&path).is_err() {
                return Err(NO_FOLDER);
            }
            let real = real(&path);
            if real.starts_with(&data_dir) {
                return Err(Error::BadRequest("this folder is where the server keeps its data"));
            }
            if taken.iter().any(|other| other.starts_with(&real) || real.starts_with(other)) {
                return Err(Error::Conflict("this folder shares books with another one"));
            }
            taken.push(real);
            clean.push(path);
        }
        Ok(Self { paths: clean, known })
    }

    fn write(&self, t: &Transaction, library: i64) -> Result<()> {
        if all_folders(t)? != self.known {
            return Err(Error::Conflict("the folders just changed: try again"));
        }
        let before = self.known.iter().filter(|(id, _)| *id == library).map(|(_, path)| path);
        for path in before.filter(|path| !self.paths.contains(path)) {
            // Its books stay, with the positions of people.
            t.execute(
                "update item set missing_at = ?2 where missing_at is null
                     and folder_id = (select id from library_folder where path = ?1)",
                params![path, now_ms()],
            )?;
            let id = "delete from library_folder where path = ?1 returning id";
            let id = t.query_row(id, [path], |row| row.get(0))?;
            identity::remember(t, id, None)?;
        }
        for path in &self.paths {
            let sql = "insert into library_folder (library_id, path) values (?1, ?2)
                 on conflict do nothing";
            t.execute(sql, params![library, path])?;
        }
        queue(t, Some(library), Duration::ZERO)
    }
}

/// Without a `/` at the end, and without a way up to another folder.
fn clean_path(path: &str) -> Result<String> {
    let parts = FilePath::new(path).components();
    let is_plain =
        parts.clone().all(|part| matches!(part, Component::RootDir | Component::Normal(_)));
    if !path.starts_with('/') || !is_plain || path.len() > MAX_PATH || path.contains('\0') {
        return Err(Error::BadRequest("a folder is a whole path, such as /srv/books"));
    }
    Ok(parts.as_path().to_string_lossy().into_owned())
}

pub async fn remove(
    State(app): State<App>,
    Path(id): Path<i64>,
    Query(removal): Query<Removal>,
) -> Result<StatusCode> {
    // In steps. If it stops in the middle, the same request ends the work.
    app.db
        .write(move |t| {
            Library::read(t, id)?;
            removal.check(t, "library_id", id)?;
            // A scan that is running can add nothing any more.
            let folders = "delete from library_folder where library_id = ?1 returning id";
            let mut folders = t.prepare(folders)?;
            let folders = folders.query_map([id], |row| row.get(0))?;
            for folder in folders.collect::<rusqlite::Result<Vec<_>>>()? {
                identity::remember(t, folder, None)?;
            }
            t.execute("delete from setting where key = ?1", [run::setting(id)])?;
            Ok(())
        })
        .await?;
    let sql = "delete from item where id in
         (select id from item where library_id = ?1 limit ?2)";
    while app.db.write(move |t| Ok(t.execute(sql, [id, STEP])?)).await? > 0 {}
    app.db
        .write(move |t| {
            metadata::clean(t)?;
            Ok(t.execute("delete from library where id = ?1", [id])?)
        })
        .await?;
    let watch = Arc::clone(&app.watch);
    blocking(move || Ok(watch.follow(id, HashSet::new()))).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// What the last scan of a library found.
pub async fn last_scan(State(db): State<Db>, Path(id): Path<i64>) -> Result<Json<Outcome>> {
    let mut outcome = db
        .read(move |c| {
            Library::read(c, id)?;
            Ok(settings::get::<Outcome>(c, &run::setting(id))?.unwrap_or_default())
        })
        .await?;
    outcome.problems.truncate(MAX_PROBLEMS);
    Ok(Json(outcome))
}

pub async fn scan(State(app): State<App>, Path(id): Path<i64>) -> Result<StatusCode> {
    app.db
        .write(move |t| {
            Library::read(t, id)?;
            queue(t, Some(id), Duration::ZERO)
        })
        .await?;
    app.jobs.wake();
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Accepted {
    folder: String,
}

/// The books that are not in this folder of the library are missing from now on, and new ones may
/// be written in it.
pub async fn accept(
    State(app): State<App>,
    Path(id): Path<i64>,
    Json(Accepted { folder: path }): Json<Accepted>,
) -> Result<StatusCode> {
    let root = PathBuf::from(&path);
    let find = move |c: &Connection| {
        let sql = "select id from library_folder where library_id = ?1 and path = ?2";
        let folder = c.query_row(sql, params![id, path], |row| row.get(0)).optional()?;
        folder.ok_or(Error::NotFound)
    };
    app.db.read(find.clone()).await?;
    let accept = blocking(move || identity::accept(&root)).await;
    let number = accept.map_err(|error| match error {
        Error::Io(error) if error.kind() == io::ErrorKind::NotFound => NO_FOLDER,
        error => error,
    })?;
    app.db
        .write(move |t| {
            identity::remember(t, find(t)?, number)?;
            queue(t, Some(id), Duration::ZERO)
        })
        .await?;
    app.jobs.wake();
    Ok(StatusCode::NO_CONTENT)
}

/// Reads the files of a book again, even if they did not change.
pub async fn scan_book(State(app): State<App>, Path(id): Path<i64>) -> Result<StatusCode> {
    app.db.write(move |t| read_again(t, id)).await?;
    app.jobs.wake();
    Ok(StatusCode::NO_CONTENT)
}

pub fn read_again(t: &Transaction, item: i64) -> Result<()> {
    if t.execute("update item set fingerprint = null where id = ?1", [item])? == 0 {
        return Err(Error::NotFound);
    }
    jobs::enqueue(t, &BOOK, &item.to_string(), &Value::Null, Duration::ZERO)?;
    Ok(())
}

#[derive(Deserialize)]
pub struct Place {
    #[serde(default)]
    path: String,
}

/// A folder of the server, and those that it holds.
#[derive(Serialize)]
pub struct Listing {
    path: String,
    /// Absent at the top.
    parent: Option<String>,
    /// Their names only.
    folders: Vec<String>,
    /// There are others, after these ones.
    more: bool,
}

pub async fn folders(State(app): State<App>, Query(place): Query<Place>) -> Result<Json<Listing>> {
    let path = clean_path(if place.path.is_empty() { "/" } else { &place.path })?;
    blocking(move || {
        list(path, &app.data_dir).map_err(|error| match error.kind() {
            io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => Error::NotFound,
            _ => NO_FOLDER,
        })
    })
    .await
    .map(Json)
}

fn list(path: String, data_dir: &FilePath) -> io::Result<Listing> {
    let data_dir = fs::canonicalize(data_dir)?;
    if fs::canonicalize(&path)?.starts_with(&data_dir) {
        return Err(io::ErrorKind::NotFound.into());
    }
    let mut names = BTreeSet::new();
    let mut more = false;
    for entry in fs::read_dir(&path)? {
        let entry = entry?;
        let Ok(name) = entry.file_name().into_string() else { continue };
        // Links are followed: a disk is often behind one.
        let is_folder = || fs::metadata(entry.path()).is_ok_and(|metadata| metadata.is_dir());
        let is_ours = || fs::canonicalize(entry.path()).is_ok_and(|real| real == data_dir);
        if walk::is_ignored(&name) || !is_folder() || is_ours() {
            continue;
        }
        names.insert((text::natural(&name), name));
        if names.len() > MAX_LISTED {
            names.pop_last();
            more = true;
        }
    }
    let parent = FilePath::new(&path).parent().map(|path| path.to_string_lossy().into_owned());
    Ok(Listing { path, parent, folders: names.into_iter().map(|(_, name)| name).collect(), more })
}
