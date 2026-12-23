//! What an administrator does with the requests of everybody.

use axum::{
    Json,
    extract::{Path, Query, State as AppState},
    http::StatusCode,
};
use rusqlite::{Connection, OptionalExtension, Row, Transaction, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    State, flow,
    people::{Shown, request_columns},
    settings,
};
use crate::{
    Error, Result,
    app::{App, now_ms},
    catalog::{BAD_CURSOR, Page, page_size, split_cursor},
};

/// Of what the administrator says to the people who asked.
const MAX_WORD: usize = 500;
const HOUR: i64 = 60 * 60 * 1000;
/// How long a site may limit the account of the owner before somebody hears of it.
const LIMITED_MS: i64 = 3 * 24 * HOUR;

macro_rules! list_sql {
    ($rest:literal) => {
        concat!(
            "select ",
            request_columns!("word"),
            ", detail, searches, release_key, moved_at from request ",
            $rest
        )
    };
}

/// Without those that nobody wants any more, as for the next ones.
pub const ALL: &str = list_sql!(
    "where left_at is null and (created_at, id) < (?1, ?2)
     order by created_at desc, id desc limit ?3"
);

/// The last one that changed comes first.
pub const BY_STATE: &str = list_sql!(
    "where state = ?4 and left_at is null and (updated_at, id) < (?1, ?2)
     order by updated_at desc, id desc limit ?3"
);

/// Those that wait for an administrator. A doubt is looked for again by itself.
/// What stood still for too long is there whatever the reason: since before ?4, or
/// after ?5 if the clock was ahead. One that a job works on may need hours: only
/// what has a date, or a job that waits for its turn, counts. If a site does not
/// give anything, since before ?6 is enough.
pub const TO_DO: &str = list_sql!(
    "where state not in ('done', 'refused') and left_at is null
         and (state in ('asked', 'stopped') or reason = 'doubtful'
             or (state = 'downloading' or next_at is not null
                     or state = 'shelving' and exists (select 1 from job where state = 'queued'
                         and kind = 'request.shelve' and key = cast(request.id as text)))
                 and moved_at not between ?4 and ?5
             or reason = 'tracker' and moved_at < ?6)
         and (updated_at, id) < (?1, ?2) order by updated_at desc, id desc limit ?3"
);

pub const KEPT: &str = "select id, title, folder, reason, created_at from kept_files
     where id < ?1 order by id desc limit ?2";

#[derive(Serialize)]
pub struct Full {
    #[serde(flatten)]
    request: Shown,
    /// What the reason is about: a path, a program, an error. Or null.
    detail: Value,
    /// How many found nothing good.
    searches: i64,
    /// The one that was fetched last, or empty. Names it to say what it is.
    release_key: String,
    /// When it last went on: to another step, or with more of its download.
    moved_at: i64,
    people: Vec<Person>,
    download: Option<Fetched>,
}

#[derive(Serialize)]
struct Person {
    id: i64,
    name: String,
    asked_at: i64,
}

#[derive(Serialize)]
struct Fetched {
    program: String,
    title: String,
    indexer: String,
    private: bool,
    size: i64,
    /// As the program names it, or empty.
    folder: String,
    moved_at: i64,
}

fn read_full(connection: &Connection, row: &Row) -> rusqlite::Result<Full> {
    let id: i64 = row.get(0)?;
    let mut people = connection.prepare_cached(
        "select id, name, asked_at from request_person join user on user.id = user_id
         where request_id = ?1 order by asked_at, id",
    )?;
    let people = people.query_map([id], |row| {
        Ok(Person { id: row.get(0)?, name: row.get(1)?, asked_at: row.get(2)? })
    })?;
    let mut download = connection.prepare_cached(
        "select program, title, indexer, private, size, folder, moved_at from download
         where request_id = ?1 and state <> 'leaving' order by id desc limit 1",
    )?;
    let download = download
        .query_row([id], |row| {
            Ok(Fetched {
                program: row.get(0)?,
                title: row.get(1)?,
                indexer: row.get(2)?,
                private: row.get(3)?,
                size: row.get(4)?,
                folder: row.get(5)?,
                moved_at: row.get(6)?,
            })
        })
        .optional()?;
    let detail = row.get_ref(Shown::COLUMNS)?.as_str()?;
    Ok(Full {
        request: Shown::read(row)?,
        detail: serde_json::from_str(detail).unwrap_or_default(),
        searches: row.get(Shown::COLUMNS + 1)?,
        release_key: row.get(Shown::COLUMNS + 2)?,
        moved_at: row.get(Shown::COLUMNS + 3)?,
        people: people.collect::<rusqlite::Result<_>>()?,
        download,
    })
}

#[derive(Deserialize)]
pub struct Wish {
    state: Option<State>,
    /// Those that wait for an administrator, whatever their state.
    #[serde(default)]
    to_do: bool,
    after: Option<String>,
    limit: Option<u32>,
}

pub async fn all(
    AppState(app): AppState<App>,
    Query(wish): Query<Wish>,
) -> Result<Json<Page<Full>>> {
    app.db.read(move |connection| page(connection, &wish)).await.map(Json)
}

fn page(connection: &Connection, wish: &Wish) -> Result<Page<Full>> {
    let (id, date) = match &wish.after {
        Some(after) => {
            let (id, date) = split_cursor(after)?;
            (id, date.parse().map_err(|_| BAD_CURSOR)?)
        }
        None => (i64::MAX, i64::MAX),
    };
    let limit = page_size(wish.limit);
    let count = limit as i64 + 1;
    // With the column of the date that each list follows.
    let (sql, column) = match (wish.to_do, wish.state) {
        (true, _) => (TO_DO, 12),
        (false, Some(_)) => (BY_STATE, 12),
        (false, None) => (ALL, 11),
    };
    let mut statement = connection.prepare_cached(sql)?;
    let rows = match (wish.to_do, wish.state) {
        (true, _) => {
            let (now, stalled) = (now_ms(), settings::read(connection)?.stalled_hours);
            let limited = now - LIMITED_MS;
            statement.query([date, id, count, now - stalled * HOUR, now + HOUR, limited])?
        }
        (false, Some(state)) => statement.query(params![date, id, count, state])?,
        (false, None) => statement.query([date, id, count])?,
    };
    let cursor =
        |row: &Row| Ok(format!("{}:{}", row.get::<_, i64>(0)?, row.get::<_, i64>(column)?));
    Page::read(rows, limit, |row| read_full(connection, row), cursor)
}

fn state(t: &Transaction, id: i64) -> Result<State> {
    let sql = "select state from request where id = ?1 and left_at is null";
    let state = t.prepare_cached(sql)?.query_row([id], |row| row.get(0)).optional()?;
    state.ok_or(Error::NotFound)
}

/// Changes a request that is in one of these states.
async fn change(
    app: &App,
    id: i64,
    states: &'static [State],
    refusal: &'static str,
    work: impl FnOnce(&Transaction) -> Result<()> + Send + 'static,
) -> Result<StatusCode> {
    app.db
        .write(move |t| {
            if !states.contains(&state(t, id)?) {
                return Err(Error::Conflict(refusal));
            }
            work(t)
        })
        .await?;
    app.jobs.wake();
    Ok(StatusCode::NO_CONTENT)
}

pub async fn accept(AppState(app): AppState<App>, Path(id): Path<i64>) -> Result<StatusCode> {
    let states = &[State::Asked, State::Refused];
    let work = move |t: &Transaction| flow::resume(t, id);
    change(&app, id, states, "this request is accepted already", work).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Refusal {
    #[serde(default)]
    word: String,
}

pub async fn refuse(
    AppState(app): AppState<App>,
    Path(id): Path<i64>,
    Json(refusal): Json<Refusal>,
) -> Result<StatusCode> {
    let word = refusal.word.trim().to_owned();
    if word.chars().count() > MAX_WORD {
        return Err(Error::BadRequest("say why in 500 letters at most"));
    }
    let states = &[
        State::Asked,
        State::Searching,
        State::Downloading,
        State::Shelving,
        State::Stopped,
        State::Refused,
    ];
    let work = move |t: &Transaction| {
        flow::abandon(t, id, false)?;
        t.execute("delete from found_release where request_id = ?1", [id])?;
        t.execute(
            "update request set state = 'refused', reason = '', detail = 'null', word = ?2,
                 next_at = null, updated_at = ?3
             where id = ?1",
            params![id, word, now_ms()],
        )?;
        t.execute("update request_person set reads_word = 1 where request_id = ?1", [id])?;
        Ok(())
    };
    change(&app, id, states, "this book is in the library", work).await
}

/// Without waiting for the date, or after a person changed what was wrong.
pub async fn retry(AppState(app): AppState<App>, Path(id): Path<i64>) -> Result<StatusCode> {
    let states = &[State::Searching, State::Downloading, State::Shelving, State::Stopped];
    let work = move |t: &Transaction| flow::resume(t, id);
    change(&app, id, states, "nothing has to be tried again", work).await
}

#[derive(Serialize)]
pub struct Releases {
    /// When they were found, or 0.
    looked_at: i64,
    /// The best first.
    releases: Vec<Found>,
}

#[derive(Serialize)]
pub struct Found {
    /// Names it to take it.
    key: String,
    title: String,
    size: i64,
    indexer: String,
    private: bool,
    seeders: Option<i64>,
    verdict: String,
    reasons: Value,
    /// Why it is not taken any more, in one word.
    refused: Option<String>,
    /// It is being downloaded.
    current: bool,
}

pub async fn releases(AppState(app): AppState<App>, Path(id): Path<i64>) -> Result<Json<Releases>> {
    app.db.read(move |connection| found(connection, id)).await.map(Json)
}

/// `MAX_FOUND` of the last search, with what a site had that was not asked then. The
/// link stays here: it may open an account.
fn found(connection: &Connection, id: i64) -> Result<Releases> {
    let (asin, looked_at): (String, i64) = connection
        .prepare_cached("select asin, looked_at from request where id = ?1")?
        .query_row([id], |row| Ok((row.get(0)?, row.get(1)?)))
        .optional()?
        .ok_or(Error::NotFound)?;
    let mut statement = connection.prepare_cached(
        "select release_key, title, size, indexer,
             private or exists (select 1 from torrent_site as site
                 where site.info_hash in (found.release_key, found.info_hash) and site.private),
             seeders, verdict, reasons,
             (select reason from refused_release as refused
                 where asin = ?2 and refused.release_key = found.release_key),
             exists (select 1 from download where request_id = ?1
                 and download.release_key = found.release_key and state <> 'leaving')
         from found_release as found where request_id = ?1 order by rank",
    )?;
    let releases = statement.query_map(params![id, asin], |row| {
        Ok(Found {
            key: row.get(0)?,
            title: row.get(1)?,
            size: row.get(2)?,
            indexer: row.get(3)?,
            private: row.get(4)?,
            seeders: row.get(5)?,
            verdict: row.get(6)?,
            reasons: serde_json::from_str(row.get_ref(7)?.as_str()?).unwrap_or_default(),
            refused: row.get(8)?,
            current: row.get(9)?,
        })
    })?;
    Ok(Releases { looked_at, releases: releases.collect::<rusqlite::Result<_>>()? })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Choice {
    key: String,
}

/// Takes a release whatever its verdict. What was fetched instead is let go.
pub async fn take(
    AppState(app): AppState<App>,
    Path(id): Path<i64>,
    Json(Choice { key }): Json<Choice>,
) -> Result<StatusCode> {
    let states = &[State::Searching, State::Downloading, State::Stopped, State::Shelving];
    let work = move |t: &Transaction| {
        let sql = "select 1 from found_release where request_id = ?1 and release_key = ?2";
        if !t.prepare(sql)?.exists(params![id, key])? {
            return Err(Error::NotFound);
        }
        let is_current = "select 1 from download
             where request_id = ?1 and release_key = ?2 and state in ('active', 'done')";
        if t.prepare(is_current)?.exists(params![id, key])? {
            return Err(Error::Conflict("this release is the one that was fetched"));
        }
        flow::abandon(t, id, false)?;
        t.execute(
            "update found_release set chosen = release_key = ?2, failures = 0 where request_id = ?1",
            params![id, key],
        )?;
        t.execute(
            "delete from refused_release where release_key = ?2
                 and asin = (select asin from request where id = ?1)",
            params![id, key],
        )?;
        flow::go(t, id, State::Searching)
    };
    change(&app, id, states, "this request does not look for a release", work).await
}

/// It is the right book, whatever its tags say. For one that waits for this.
pub async fn confirm(
    AppState(app): AppState<App>,
    Path(id): Path<i64>,
    Json(Choice { key }): Json<Choice>,
) -> Result<StatusCode> {
    let work = move |t: &Transaction| flow::trust(t, id, &key);
    change(&app, id, &[State::Stopped], "nobody has to look at this request", work).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Wrong {
    /// The one that the administrator saw. Another one may have come since.
    key: String,
    /// Also those that qBittorrent has whole, and gives to others.
    #[serde(default)]
    remove_files: bool,
}

/// This release is not the right one: never again for this book.
pub async fn next(
    AppState(app): AppState<App>,
    Path(id): Path<i64>,
    Json(wrong): Json<Wrong>,
) -> Result<StatusCode> {
    let states = &[State::Downloading, State::Shelving, State::Stopped, State::Done];
    let work = move |t: &Transaction| {
        let (asin, release, is_there): (String, String, bool) = t.query_row(
            "select asin, release_key, exists (select 1 from item
                 where item.id = item_id and missing_at is null)
             from request where id = ?1",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        if release.is_empty() {
            return Err(Error::Conflict("nothing was downloaded for this request"));
        }
        if release != wrong.key {
            return Err(flow::OTHER_RELEASE);
        }
        if is_there {
            return Err(Error::Conflict("remove the book from the library first"));
        }
        flow::refuse_release(t, &asin, &release, "administrator")?;
        flow::abandon(t, id, wrong.remove_files)?;
        t.execute("update request set release_key = '', item_id = null where id = ?1", [id])?;
        flow::go(t, id, State::Searching)
    };
    change(&app, id, states, "nothing is being downloaded for this request", work).await
}

#[derive(Serialize)]
pub struct Kept {
    id: i64,
    title: String,
    /// As qBittorrent names it. For TorBox, a folder of the server, or empty.
    folder: String,
    reason: String,
    created_at: i64,
}

#[derive(Deserialize)]
pub struct Part {
    after: Option<i64>,
    limit: Option<u32>,
}

/// Files that nothing here will ever look at again.
pub async fn kept(
    AppState(app): AppState<App>,
    Query(part): Query<Part>,
) -> Result<Json<Page<Kept>>> {
    app.db
        .read(move |connection| {
            let limit = page_size(part.limit);
            let mut statement = connection.prepare_cached(KEPT)?;
            let rows = statement.query([part.after.unwrap_or(i64::MAX), limit as i64 + 1])?;
            let read = |row: &Row| {
                Ok(Kept {
                    id: row.get(0)?,
                    title: row.get(1)?,
                    folder: row.get(2)?,
                    reason: row.get(3)?,
                    created_at: row.get(4)?,
                })
            };
            Page::read(rows, limit, read, |row| Ok(row.get::<_, i64>(0)?.to_string()))
        })
        .await
        .map(Json)
}

/// Only the line: the files stay.
pub async fn forget_kept(AppState(app): AppState<App>, Path(id): Path<i64>) -> Result<StatusCode> {
    let sql = "delete from kept_files where id = ?1";
    match app.db.write(move |t| Ok(t.execute(sql, [id])?)).await? {
        0 => Err(Error::NotFound),
        _ => Ok(StatusCode::NO_CONTENT),
    }
}
