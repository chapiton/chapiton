//! What anybody may do: ask for a book, see what became of it, and take the
//! request back.

use axum::{
    Json,
    extract::{Path, Query, State as AppState},
    http::StatusCode,
};
use rusqlite::{Connection, OptionalExtension, Row, Transaction, params};
use serde::{Deserialize, Serialize};

use super::{State, Wanted, editions, flow, settings};
use crate::{
    Error, Result,
    accounts::{Role, User},
    app::{App, now_ms},
    catalog::{BAD_CURSOR, Page, page_size, split_cursor},
    scan::names::writers,
    services::{Problem, Service, audible, is_set},
    text::key,
};

/// Of a page of the catalogue.
const MAX_ASINS: usize = 50;

/// What `Shown::read` expects at the start of a row, with what stands for the
/// word of a refusal.
macro_rules! request_columns {
    ($word:literal) => {
        concat!(
            "request.id, asin, request.title, author, request.duration_ms, cover_url,
             request.state, reason, ",
            $word,
            ", next_at, item_id, request.created_at, request.updated_at,
             coalesce(
                 (select progress from download where request_id = request.id
                      and state in ('starting', 'active')),
                 (select progress from job where state = 'running' and kind = 'request.shelve'
                      and key = cast(request.id as text)))"
        )
    };
}
pub(super) use request_columns;

/// Those of one person, from `request_person`. Only those who had asked read what
/// the administrator wrote to them.
macro_rules! my_columns {
    () => {
        request_columns!("iif(reads_word, word, '')")
    };
}

/// The last one that this person asked for comes first.
pub const MINE: &str = concat!(
    "select ",
    my_columns!(),
    ", asked_at from request_person cross join request on request.id = request_id
     where user_id = ?1 and (asked_at, request_id) < (?2, ?3)
     order by asked_at desc, request_id desc limit ?4"
);

/// A request as the people who asked see it: nobody else is named.
#[derive(Serialize)]
pub struct Shown {
    id: i64,
    asin: String,
    title: String,
    author: String,
    duration_ms: i64,
    cover_url: String,
    state: State,
    /// Why it is there, in one word, or empty.
    reason: String,
    /// What the administrator who refused it wrote.
    word: String,
    /// When it goes on, if it waits for a date.
    next_at: Option<i64>,
    /// The book, once it is in the library.
    item: Option<i64>,
    created_at: i64,
    updated_at: i64,
    /// Of the download, then of its way to the library: from 0 to 1000.
    progress: Option<i64>,
}

impl Shown {
    pub const COLUMNS: usize = 14;

    pub fn read(row: &Row) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get(0)?,
            asin: row.get(1)?,
            title: row.get(2)?,
            author: row.get(3)?,
            duration_ms: row.get(4)?,
            cover_url: row.get(5)?,
            state: row.get(6)?,
            reason: row.get(7)?,
            word: row.get(8)?,
            next_at: row.get(9)?,
            item: row.get(10)?,
            created_at: row.get(11)?,
            updated_at: row.get(12)?,
            progress: row.get(13)?,
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct New {
    asin: String,
}

/// One of the two.
#[derive(Serialize)]
pub struct Answer {
    /// The library has this book already.
    item: Option<i64>,
    request: Option<Shown>,
}

pub async fn ask(
    AppState(app): AppState<App>,
    user: User,
    Json(new): Json<New>,
) -> Result<(StatusCode, Json<Answer>)> {
    let asin = new.asin.trim().to_ascii_uppercase();
    let (id, is_admin) = (user.id, user.role == Role::Admin);
    // Nothing has to be read again about a book that somebody asked for.
    let known = app.db.write(move |t| join_known(t, id, &asin).map(|known| (known, asin))).await?;
    let asin = match known {
        (Some(answer), _) => {
            // It may be one that nobody wanted a moment ago.
            app.jobs.wake();
            return Ok((StatusCode::OK, Json(answer)));
        }
        (None, asin) => asin,
    };
    check_services(&app).await?;
    let book = audible::book(&app, &asin).await?;
    let answer = app.db.write(move |t| add(t, id, is_admin, book)).await?;
    app.jobs.wake();
    Ok(answer)
}

/// Without them the request would wait for ever, and the person would not know
/// why.
async fn check_services(app: &App) -> Result<()> {
    if !is_set(app, Service::Prowlarr).await? {
        return Err(Error::Outside(Service::Prowlarr, Problem::NotSet));
    }
    if !is_set(app, Service::Torbox).await? && !is_set(app, Service::Qbittorrent).await? {
        return Err(Error::Outside(Service::Qbittorrent, Problem::NotSet));
    }
    Ok(())
}

fn join_known(t: &Transaction, user: i64, asin: &str) -> Result<Option<Answer>> {
    flow::end_the_hour(t)?;
    if let Some(item) = audible::in_library(t, &[asin])?.get(asin) {
        return Ok(Some(Answer { item: Some(*item), request: None }));
    }
    // One that is done has lost its book since: it starts again.
    let known = t
        .prepare_cached("select id from request where asin = ?1 and state <> 'done'")?
        .query_row([asin], |row| row.get(0))
        .optional()?;
    known.map(|id| join(t, user, id)).transpose()
}

fn join(t: &Transaction, user: i64, request: i64) -> Result<Answer> {
    let is_new = t
        .prepare_cached(
            "insert into request_person (user_id, request_id, asked_at) values (?1, ?2, ?3)
             on conflict do nothing",
        )?
        .execute([user, request, now_ms()])?
        == 1;
    if is_new {
        t.prepare_cached(
            "insert into recent_ask select ?1, asin, ?3 from request where id = ?2
             on conflict do update set asked_at = excluded.asked_at",
        )?
        .execute([user, request, now_ms()])?;
        check_limit(t, user)?;
        flow::come_back(t, request)?;
    }
    let sql = concat!(
        "select ",
        my_columns!(),
        " from request_person cross join request on request.id = request_id
         where user_id = ?1 and request_id = ?2"
    );
    let shown = t.prepare_cached(sql)?.query_row([user, request], Shown::read)?;
    Ok(Answer { item: None, request: Some(shown) })
}

/// With the new one, which goes away with the error. An ask counts for an hour,
/// even if it is taken back: each one may be a search on the trackers.
fn check_limit(t: &Transaction, user: i64) -> Result<()> {
    let limit = settings::read(t)?.max_waiting;
    let waiting: i64 = t
        .prepare_cached(
            "select count(*) from request_person cross join request on request.id = request_id
             where user_id = ?1 and state not in ('done', 'refused')",
        )?
        .query_row([user], |row| row.get(0))?;
    if waiting > limit {
        let text = "too many of your requests wait already";
        return Err(Error::Blocked { reason: "too_many", text });
    }
    let books: i64 = t
        .prepare_cached(
            "select count(*) from (
                 select asin from request_person cross join request on request.id = request_id
                     where user_id = ?1 and state not in ('done', 'refused')
                 union select asin from recent_ask where user_id = ?1)",
        )?
        .query_row([user], |row| row.get(0))?;
    if books > limit {
        let text = "you asked for too many books in an hour";
        return Err(Error::Blocked { reason: "too_often", text });
    }
    Ok(())
}

fn add(
    t: &Transaction,
    user: i64,
    is_admin: bool,
    book: audible::Book,
) -> Result<(StatusCode, Json<Answer>)> {
    let cover = book.cover_url.unwrap_or_default();
    let book = Wanted { metadata: book.metadata, duration_ms: book.duration_ms };
    if let Some(item) = editions::in_library(t, &book)? {
        return Ok((StatusCode::OK, Json(Answer { item: Some(item), request: None })));
    }
    // It may be there since a moment ago, or for another edition.
    if let Some(known) = editions::in_requests(t, &book)? {
        return Ok((StatusCode::OK, Json(join(t, user, known)?)));
    }
    let (metadata, now) = (&book.metadata, now_ms());
    let state = settings::read(t)?.first_state(is_admin);
    let id: i64 = t
        .prepare_cached(
            "insert into request (asin, title, author, match_key, duration_ms, metadata, cover_url,
                 state, created_at, updated_at, moved_at)
             values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9, ?9)
             on conflict (asin) do update set title = excluded.title, author = excluded.author,
                 match_key = excluded.match_key, duration_ms = excluded.duration_ms,
                 metadata = excluded.metadata, cover_url = excluded.cover_url,
                 state = excluded.state, reason = '', detail = 'null', word = '', searches = 0,
                 looked_at = 0, failures = 0, next_at = null, item_id = null,
                 updated_at = excluded.updated_at, moved_at = excluded.moved_at
             returning id",
        )?
        .query_row(
            params![
                metadata.asin,
                metadata.title,
                writers(&metadata.authors).join(", "),
                key(&metadata.title),
                book.duration_ms,
                serde_json::to_string(metadata)?,
                cover,
                state,
                now
            ],
            |row| row.get(0),
        )?;
    // Whoever had the book before did not ask again, and it would count for them.
    t.prepare_cached("delete from request_person where request_id = ?1")?.execute([id])?;
    flow::let_go(t, id, false)?;
    if state == State::Searching {
        flow::go(t, id, state)?;
    }
    Ok((StatusCode::CREATED, Json(join(t, user, id)?)))
}

#[derive(Deserialize)]
pub struct Part {
    after: Option<String>,
    limit: Option<u32>,
}

impl Part {
    /// The date and the number of the last row that was seen.
    pub fn start(&self) -> Result<(i64, i64)> {
        let Some(after) = &self.after else { return Ok((i64::MAX, i64::MAX)) };
        let (id, date) = split_cursor(after)?;
        Ok((date.parse().map_err(|_| BAD_CURSOR)?, id))
    }

    pub fn size(&self) -> usize {
        page_size(self.limit)
    }
}

pub async fn mine(
    AppState(app): AppState<App>,
    user: User,
    Query(part): Query<Part>,
) -> Result<Json<Page<Shown>>> {
    app.db
        .read(move |connection| {
            let ((date, id), limit) = (part.start()?, part.size());
            let mut statement = connection.prepare_cached(MINE)?;
            let rows = statement.query(params![user.id, date, id, limit as i64 + 1])?;
            Page::read(rows, limit, Shown::read, |row| {
                Ok(format!("{}:{}", row.get::<_, i64>(0)?, row.get::<_, i64>(Shown::COLUMNS)?))
            })
        })
        .await
        .map(Json)
}

#[derive(Deserialize)]
pub struct Books {
    /// The numbers of a page of the catalogue, with commas.
    asins: String,
}

#[derive(Serialize)]
pub struct Asked {
    asin: String,
    state: State,
    /// Whether the person who looks asked for it. If not, somebody else did.
    mine: bool,
}

/// Which books of the catalogue are asked for already. The catalogue itself says
/// which ones are there.
pub async fn asked(
    AppState(app): AppState<App>,
    user: User,
    Query(books): Query<Books>,
) -> Result<Json<Vec<Asked>>> {
    let asins: Vec<_> = books.asins.split(',').map(str::to_owned).collect();
    if asins.len() > MAX_ASINS {
        return Err(Error::BadRequest("ask for 50 books at most"));
    }
    app.db.read(move |connection| find_asked(connection, user.id, &asins)).await.map(Json)
}

fn find_asked(connection: &Connection, user: i64, asins: &[String]) -> Result<Vec<Asked>> {
    let mut statement = connection.prepare_cached(
        "select asin, state,
             exists (select 1 from request_person where user_id = ?2 and request_id = request.id)
         from request where asin in (select value from json_each(?1)) and state <> 'done'
             and left_at is null",
    )?;
    let rows = statement.query_map(params![serde_json::to_string(asins)?, user], |row| {
        Ok(Asked { asin: row.get(0)?, state: row.get(1)?, mine: row.get(2)? })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The request itself ends when nobody asks any more, an hour later. Not once a
/// download has begun: it fills the disk, so it counts for this person until its
/// end. Otherwise someone could ask for one book after the other.
pub async fn take_back(
    AppState(app): AppState<App>,
    user: User,
    Path(id): Path<i64>,
) -> Result<StatusCode> {
    app.db
        .write(move |t| {
            let sql = "delete from request_person where user_id = ?1 and request_id = ?2";
            if t.execute(sql, [user.id, id])? == 0 {
                return Err(Error::NotFound);
            }
            let (state, is_on_its_way) = t.query_row(
                "select state, exists (select 1 from download
                     where request_id = ?1 and state in ('active', 'done'))
                 from request where id = ?1",
                [id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            match (state, is_on_its_way) {
                (State::Done | State::Refused, _) => Ok(()),
                (_, true) => {
                    let text = "this book is already on its way";
                    Err(Error::Blocked { reason: "on_its_way", text })
                }
                _ if flow::has_people(t, id)? => Ok(()),
                // Nobody looked for it yet.
                (State::Asked, _) => flow::remove(t, id),
                _ => flow::leave_for_an_hour(t, id),
            }
        })
        .await?;
    app.jobs.wake();
    Ok(StatusCode::NO_CONTENT)
}
