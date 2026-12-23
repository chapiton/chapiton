//! Copies of the database, and the way back.
//!
//! They are in the folder `backups` beside the database. One is made every day,
//! and the oldest of these daily ones are deleted. The others were made or
//! brought by a person, or made just before a restore: they stay.

use std::{
    fmt, fs, io,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use axum::{
    Json, Router,
    body::Body,
    extract::{Path as Address, Query, Request, State},
    http::{HeaderValue, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use futures_util::StreamExt;
use rusqlite::{Connection, Transaction};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::{
    io::AsyncWriteExt,
    sync::{Mutex, Notify, RwLock},
};
use tower_http::services::ServeFile;

use crate::{
    Error, Result,
    accounts::{self, Proven},
    app::{App, now_ms},
    catalog::MAX_PAGE,
    db,
    jobs::{self, Kind, Stop, Task},
    settings,
};

mod copy;

pub use copy::restore_file;

/// Light: copying 100 MB takes less than a second and very little memory, and a
/// scan of several hours must not hold the backup back.
pub const DAILY: Kind = Kind {
    name: "backup",
    heavy: false,
    timeout: Duration::from_secs(60 * 60),
    attempts: 3,
    run: |app, task| Box::pin(daily(app, task)),
};
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

const KEEP: &str = "backups_kept";
const KEEP_DEFAULT: usize = 7;
const KEEP_MAX: usize = 100;
/// Far above any library. What a client sends has to end somewhere.
const MAX_SIZE: u64 = 4 * 1024 * 1024 * 1024;

const TAKEN: Error = Error::Conflict("this backup is already here");
const DAMAGED: Error = Error::Conflict(
    "the database is damaged and cannot be copied: stop the server, then give its last good backup \
     to the command \"chapiton restore\"",
);

#[derive(Default)]
pub(crate) struct Turns {
    /// One copy at a time.
    copy: Arc<Mutex<()>>,
    /// Every request holds it to read, and a restore to write: what a request
    /// learnt from the old content is never written in the new one.
    requests: RwLock<()>,
    /// Tells the requests to give up. A client may send its request as slowly as
    /// it wants, so a restore never waits for one.
    leave: Notify,
}

/// Lets a request in, once no restore is running, and stops it when one starts.
/// It then ends as if its client had left.
pub(crate) async fn enter(State(app): State<App>, request: Request, next: Next) -> Response {
    // From now on: a restore may start just after the next line.
    let leave = app.backups.leave.notified();
    let _inside = app.backups.requests.read().await;
    tokio::select! {
        response = next.run(request) => response,
        () = leave => Error::Conflict("a backup is being restored: try again").into_response(),
    }
}

pub fn admin_routes() -> Router<App> {
    Router::new()
        .route("/backups", get(list).post(create).patch(change))
        .route("/backups/{name}", get(download).put(bring).delete(remove))
        .route("/backups/{name}/restore", post(restore))
}

/// Called when the server starts, before its first job.
pub async fn clean(app: &App) {
    let data_dir = Arc::clone(&app.data_dir);
    if let Err(error) = blocking(move || copy::clean(&data_dir)).await {
        tracing::warn!(%error, "cannot clean the folder of the backups");
    }
    if let Err(error) = keep_the_earlier(app).await {
        tracing::warn!(%error, "cannot look for the backups of an earlier server");
    }
}

/// Without an administrator the database is new, and the backups are those of a
/// server that lost its own. The next person may sign up without knowing of them,
/// so they are no longer daily ones, which the new ones would push out.
async fn keep_the_earlier(app: &App) -> Result<()> {
    if app.db.read(accounts::has_admin).await? {
        return Ok(());
    }
    let folder = folder(&app.data_dir);
    blocking(move || {
        let names = names(&folder)?;
        for name in names.iter().filter(|name| name.daily) {
            let kept = Name { daily: false, ..*name }.free(&folder);
            if let Err(error) =
                fs::rename(folder.join(name.to_string()), folder.join(kept.to_string()))
            {
                tracing::warn!(%error, %name, "this backup is still a daily one");
            }
        }
        if !names.is_empty() {
            tracing::warn!(
                "this server is new, but {} has backups of an earlier one. To go back to one of \
                 them, stop the server and give the file to the command \"chapiton restore\"",
                folder.display()
            );
        }
        Ok(())
    })
    .await
}

pub fn plan(t: &Transaction) -> Result<()> {
    jobs::enqueue(t, &DAILY, "", &Value::Null, DAY)?;
    Ok(())
}

async fn daily(app: App, task: Task) -> Result<()> {
    let read = app.db.read(|c| Ok((keep(c)?, accounts::has_admin(c)?)));
    let (keep, in_use) = read.await.map_err(explain)?;
    // A server that lost its database starts with an empty one. Copies of it
    // could not be restored, and would push the good ones out.
    if in_use {
        save(&app, Some(keep), task.stop).await?;
    }
    Ok(())
}

/// Never zero, whatever a restored database says.
fn keep(connection: &Connection) -> Result<usize> {
    Ok(settings::get(connection, KEEP)?.unwrap_or(KEEP_DEFAULT).clamp(1, KEEP_MAX))
}

fn folder(data_dir: &Path) -> PathBuf {
    data_dir.join("backups")
}

/// Tells an administrator what to do with a damaged database.
fn explain(error: Error) -> Error {
    if !copy::is_broken(&error) {
        return error;
    }
    tracing::error!(%error, "cannot copy the database");
    DAMAGED
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    tokio::task::spawn_blocking(work).await.map_err(|_| Error::Interrupted)?
}

/// Copies the database as it is now. With `keep` it is the daily copy, and only
/// this number of them remain.
async fn save(app: &App, keep: Option<usize>, stop: Stop) -> Result<Backup> {
    let turn = Arc::clone(&app.backups.copy).lock_owned().await;
    let (app, folder) = (app.clone(), folder(&app.data_dir));
    blocking(move || {
        // They go with the work, and end when it really ends.
        let (_turn, stop) = (turn, stop);
        let name = copy::save(app.db.path(), &folder, keep.is_some(), &stop).map_err(explain)?;
        if let Some(keep) = keep {
            let mut old = names(&folder)?;
            old.retain(|old| old.daily && *old != name);
            // One with a later date was made while the clock was ahead. It is the
            // first to go, or it would stay for years in the place of a newer one.
            old.sort_by_key(|old| old.at > name.at);
            for old in old.iter().skip(keep - 1) {
                fs::remove_file(folder.join(old.to_string()))?;
            }
        }
        Backup::read(&folder, name)
    })
    .await
}

/// The name of a backup, which says when it was made. A client can only use a
/// name that the server could have given.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Name {
    /// In seconds since 1970, UTC.
    at: i64,
    daily: bool,
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let (days, seconds) = (self.at.div_euclid(86_400), self.at.rem_euclid(86_400));
        let (year, month, day) = date(days);
        let (hour, minute, second) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
        let daily = if self.daily { "-daily" } else { "" };
        write!(f, "chapiton-{year:04}{month:02}{day:02}-{hour:02}{minute:02}{second:02}{daily}.db")
    }
}

impl Name {
    fn parse(text: &str) -> Option<Self> {
        let rest = text.strip_prefix("chapiton-")?.strip_suffix(".db")?;
        let (rest, daily) = rest.strip_suffix("-daily").map_or((rest, false), |rest| (rest, true));
        let (day, time) = rest.split_once('-').filter(|(day, _)| day.len() == 8)?;
        let (day, time) = (day.parse::<u32>().ok()?, time.parse::<u32>().ok()?);
        let (day, time) = (i64::from(day), i64::from(time));
        let days = days(day / 10_000, day / 100 % 100, day % 100);
        let at = days * 86_400 + time / 10_000 * 3600 + time / 100 % 100 * 60 + time % 100;
        let name = Self { at, daily };
        // Refuses the 40th of May, "+2026" and all that the server never writes.
        (name.to_string() == text).then_some(name)
    }

    fn new(folder: &Path, daily: bool) -> Self {
        Self { at: now_ms() / 1000, daily }.free(folder)
    }

    /// This one, or the next that no other backup has.
    fn free(mut self, folder: &Path) -> Self {
        while folder.join(self.to_string()).exists() {
            self.at += 1;
        }
        self
    }
}

/// The year, the month and the day, from the number of days since 1970. Years
/// are counted from March, so that the 29th of February comes last.
fn date(days: i64) -> (i64, i64, i64) {
    let days = days + 719_468;
    let (era, of_era) = (days.div_euclid(146_097), days.rem_euclid(146_097));
    let year = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year + year / 4 - year / 100);
    let from_march = (5 * of_year + 2) / 153;
    let day = of_year - (153 * from_march + 2) / 5 + 1;
    let month = if from_march < 10 { from_march + 3 } else { from_march - 9 };
    (year + era * 400 + i64::from(month <= 2), month, day)
}

fn days(year: i64, month: i64, day: i64) -> i64 {
    let year = year - i64::from(month <= 2);
    let (era, of_era) = (year.div_euclid(400), year.rem_euclid(400));
    let from_march = (month + 9) % 12;
    let of_year = (153 * from_march + 2) / 5 + day - 1;
    era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468
}

/// The last one first.
fn names(folder: &Path) -> Result<Vec<Name>> {
    let entries = match fs::read_dir(folder) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries?,
    };
    let mut names = Vec::new();
    for entry in entries {
        names.extend(entry?.file_name().to_str().and_then(Name::parse));
    }
    names.sort_unstable_by(|a, b| b.cmp(a));
    Ok(names)
}

#[derive(Debug, Serialize)]
struct Backup {
    name: String,
    size: u64,
    created_at: i64,
    /// The version of its tables. Nothing if the file is damaged.
    schema: Option<u32>,
    /// Deleted when there are enough newer ones.
    daily: bool,
}

impl Backup {
    fn read(folder: &Path, name: Name) -> Result<Self> {
        let path = folder.join(name.to_string());
        Ok(Self {
            name: name.to_string(),
            size: fs::metadata(&path)?.len(),
            created_at: name.at * 1000,
            schema: copy::schema(&path)?,
            daily: name.daily,
        })
    }
}

#[derive(Serialize)]
struct Page {
    backups: Vec<Backup>,
    next: Option<String>,
    /// How many daily ones are kept.
    keep: usize,
    /// What this server writes. It restores this version and the older ones.
    schema: u32,
}

#[derive(Deserialize)]
struct PageQuery {
    after: Option<String>,
    limit: Option<u32>,
}

async fn list(State(app): State<App>, Query(query): Query<PageQuery>) -> Result<Json<Page>> {
    let after = match query.after.as_deref().map(Name::parse) {
        Some(None) => return Err(Error::BadRequest("invalid cursor")),
        after => after.flatten(),
    };
    let limit = query.limit.unwrap_or(50).clamp(1, MAX_PAGE) as usize;
    let keep = app.db.read(keep).await?;
    let folder = folder(&app.data_dir);
    blocking(move || {
        let mut names = names(&folder)?;
        names.retain(|name| after.is_none_or(|after| *name < after));
        let more = names.len() > limit;
        names.truncate(limit);
        let next = names.last().filter(|_| more).map(Name::to_string);
        // One that was deleted a moment ago is left out.
        let backups = names.into_iter().filter_map(|name| Backup::read(&folder, name).ok());
        Ok(Json(Page { backups: backups.collect(), next, keep, schema: db::VERSION }))
    })
    .await
}

async fn create(State(app): State<App>) -> Result<Response> {
    let backup = save(&app, None, Stop::default()).await?;
    Ok((StatusCode::CREATED, Json(backup)).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    keep: usize,
}

async fn change(State(app): State<App>, Json(change): Json<Change>) -> Result<StatusCode> {
    if !(1..=KEEP_MAX).contains(&change.keep) {
        return Err(Error::BadRequest("between 1 and 100 daily backups can be kept"));
    }
    app.db.write(move |t| settings::set(t, KEEP, &change.keep)).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn find(app: &App, name: &str) -> Result<PathBuf> {
    let name = Name::parse(name).ok_or(Error::NotFound)?;
    let path = folder(&app.data_dir).join(name.to_string());
    if tokio::fs::try_exists(&path).await? { Ok(path) } else { Err(Error::NotFound) }
}

/// It holds the hashes of the passwords and the keys of the services.
async fn download(
    State(app): State<App>,
    _: Proven,
    Address(name): Address<String>,
    request: Request,
) -> Result<Response> {
    let path = find(&app, &name).await?;
    let mut response = ServeFile::new(path).try_call(request).await?.map(Body::new);
    let file = HeaderValue::from_str(&format!("attachment; filename=\"{name}\""));
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_DISPOSITION, file.map_err(|_| Error::NotFound)?);
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/vnd.sqlite3"));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

async fn remove(State(app): State<App>, Address(name): Address<String>) -> Result<StatusCode> {
    tokio::fs::remove_file(find(&app, &name).await?).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Receives a backup that comes from another server. It never counts as a daily
/// one here, or the next cleaning could delete what a person has just brought.
async fn bring(
    State(app): State<App>,
    Proven(admin): Proven,
    Address(name): Address<String>,
    request: Request,
) -> Result<Response> {
    let name = Name::parse(&name).ok_or(Error::BadRequest("this is not the name of a backup"))?;
    let name = Name { daily: false, ..name };
    let folder = folder(&app.data_dir);
    let target = folder.join(name.to_string());
    if tokio::fs::try_exists(&target).await? {
        return Err(TAKEN);
    }
    let place = folder.clone();
    let part = blocking(move || copy::Part::new(&place)).await?;
    receive(request.into_body(), part.path()).await?;
    let turn = Arc::clone(&app.backups.copy).lock_owned().await;
    let place = folder.clone();
    let (turn, whole) = blocking(move || Ok((turn, copy::rebuild(part.path(), &place)?))).await?;
    // It took its time, and may have waited for other copies.
    app.db.read(move |connection| accounts::still_admin(connection, admin.session)).await?;
    let backup = blocking(move || {
        let _turn = turn;
        // Another request may have brought the same one meanwhile.
        if target.exists() {
            return Err(TAKEN);
        }
        whole.keep(&target)?;
        Backup::read(&folder, name)
    })
    .await?;
    Ok((StatusCode::CREATED, Json(backup)).into_response())
}

async fn receive(body: Body, path: &Path) -> Result<()> {
    let mut file = tokio::fs::File::options().write(true).open(path).await?;
    let (mut chunks, mut size) = (body.into_data_stream(), 0);
    while let Some(chunk) = chunks.next().await {
        let chunk = chunk.map_err(|_| Error::BadRequest("the file did not arrive whole"))?;
        size += chunk.len() as u64;
        if size > MAX_SIZE {
            return Err(Error::BadRequest("this file is too large"));
        }
        file.write_all(&chunk).await?;
    }
    file.flush().await?;
    Ok(())
}

#[derive(Serialize)]
struct Restored {
    /// The backup of what was there before.
    saved_as: String,
    /// Always true. Every device, this one too, has to sign in again, with the
    /// names and the passwords of the backup.
    signed_out: bool,
}

async fn restore(
    State(app): State<App>,
    Proven(admin): Proven,
    Address(name): Address<String>,
) -> Result<Json<Restored>> {
    let path = find(&app, &name).await?;
    // Apart from the request: a client that leaves does not stop it half-way.
    let work = tokio::spawn(async move { put_back(&app, admin.session, path).await });
    work.await.map_err(|_| Error::Interrupted)?.map(Json)
}

/// All that may fail is done on a copy first. Then the database changes in one
/// transaction, while no request and no job runs.
async fn put_back(app: &App, session: i64, path: PathBuf) -> Result<Restored> {
    let folder = folder(&app.data_dir);
    let place = folder.clone();
    let ready = blocking(move || copy::prepare(&path, &place)).await?;
    // In this order: no request comes in after those that were told to leave.
    let (_requests, ()) = tokio::join!(
        biased;
        app.backups.requests.write(),
        async { app.backups.leave.notify_waiters() },
    );
    // From here on nobody changes an account. They may have lost their rights since
    // they asked, or another restore was before this one.
    app.db.read(move |connection| accounts::still_admin(connection, session)).await?;
    // The jobs go back to the queue, and are saved there with the rest.
    let jobs = app.jobs.halt().await;
    if !jobs.ended {
        return Err(Error::Conflict("a job does not stop: try again, or restart the server"));
    }
    let saved = save(app, None, Stop::default()).await?;
    let place = ready.path().to_owned();
    app.db.read(move |before| copy::carry_over(before, &place)).await?;
    app.db.replace(ready.path().to_owned()).await.map_err(|cause| {
        let error = copy::half_done(cause, &saved.name);
        // Whoever asked for it may have left.
        tracing::error!(%error, "the restore failed");
        error
    })?;
    tracing::info!(saved_as = saved.name, "the database was restored: everybody signs in again");
    Ok(Restored { saved_as: saved.name, signed_out: true })
}
