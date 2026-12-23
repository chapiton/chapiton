//! What happens to a request without anybody: a search until there is a good
//! release, a look at all the downloads, then a place in the library.
//!
//! A state changes in one transaction with the job that goes on from there. A
//! step that is cut runs again: it asks for the same release first, and the
//! programs give back the same download.

use std::{
    collections::{HashMap, HashSet},
    fs, io,
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

use rusqlite::{Connection, OptionalExtension, Row, Transaction, params};
use serde_json::{Value, json};

use super::{
    State, Wanted,
    choose::Verdict,
    editions, folders,
    settings::{self, Rule},
    shelve::{Shelved, Trust},
    sites::{self, Site},
    torrents,
};
use crate::{
    Error, Result,
    app::{App, now_ms},
    jobs::{self, Kind, Task},
    metadata::Metadata,
    scan::names::writers,
    services::{
        Download, Link, Pause, Place, PrivateToTorbox, Problem, Program, Removed, Service,
        State as Progress, Torrent, is_known, is_set,
        prowlarr::{self, Indexer, Release},
        torbox,
    },
    text::key,
};

/// Its key is the number of the request, as for the next one.
pub const SEARCH: Kind = Kind {
    name: "request.search",
    heavy: false,
    timeout: Duration::from_secs(30 * 60),
    attempts: 3,
    run: |app, task| Box::pin(async move { search(&app, &task).await }),
};

/// Brings the files of TorBox, checks what came, and puts it in the library.
pub const SHELVE: Kind = Kind {
    name: "request.shelve",
    heavy: true,
    timeout: Duration::from_secs(12 * 60 * 60),
    attempts: 3,
    run: |app, task| Box::pin(async move { shelve(&app, &task).await }),
};

/// Looks at all the downloads at once. It is there only while there are some.
pub const WATCH: Kind = Kind {
    name: "request.downloads",
    heavy: false,
    timeout: Duration::from_secs(10 * 60),
    attempts: 3,
    run: |app, task| Box::pin(async move { watch(&app, &task).await }),
};

const MINUTE: i64 = 60 * 1000;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;

/// Releases that are kept for the administrator, the best first.
const MAX_FOUND: usize = 100;
/// A list of releases is good for this long. Then who shares them has changed.
const FRESH_MS: i64 = 6 * HOUR;
/// An empty answer may be a failure of every indexer: these come sooner.
const SOON: (i64, i64) = (2, 10 * MINUTE);
const LONGEST_SEARCH_PAUSE: i64 = 30 * DAY;
/// Between two tries of a program that does not answer.
const FIRST_PAUSE: i64 = 5 * MINUTE;
const LONGEST_PAUSE: i64 = HOUR;
/// How many times a program that works may fail on one release. Some dead ones
/// look like a program that fails.
const MAX_FAILURES: i64 = 5;
/// A release that only seemed dead may be tried again after this.
pub const FAILED_FOR_MS: i64 = 7 * DAY;
/// Minutes.
const MAX_LATER: i64 = 10;
/// How many times to ask a program that may have the torrent in spite of its
/// answer, before the next program gets it too.
const SAME_PROGRAM: i64 = 3;
/// About a day, with the pauses above.
const MAX_DISK_FAILURES: i64 = 28;
/// How long a program must say that a download failed, or is gone.
const DOUBT_MS: i64 = 10 * MINUTE;
const GONE_MS: i64 = HOUR;
/// How long a program may fail to remove what nobody wants.
const STUCK_MS: i64 = DAY;
/// Why it is in the list of the administrator after that.
const NOT_REMOVED: &str = "not_removed";
/// How many times slower the looks are when nothing moves.
const SLOWER: u32 = 10;
/// A person reads that a download is slow after this.
const SLOW_MS: i64 = HOUR;
/// Longer than this without an answer is not a download that stands still:
/// nobody looked.
const BLIND_MS: i64 = 15 * MINUTE;

/// Makes sure that nothing is forgotten: every state that goes on by itself has
/// its job. That is so already, unless somebody removed the job or it was given
/// up, for example because it crashed the server three times. Or the clock was
/// ahead when its date was written: none is further away than the longest pause.
pub fn plan(t: &Transaction) -> Result<()> {
    end_the_hour(t)?;
    let is_followed: bool = t
        .prepare_cached(
            "select not exists
                 (select 1 from download where state in ('active', 'leaving'))
             or exists (select 1 from job where state = 'queued' and kind = ?1 and run_at <= ?2)
             or exists (select 1 from job where state = 'running' and kind = ?1)",
        )?
        .query_row(params![WATCH.name, now_ms() + HOUR], |row| row.get(0))?;
    if !is_followed {
        // One that failed again and again may take the server down each time.
        let has_failed = t
            .prepare_cached(
                "select 1 from job where state = 'failed' and finished_at > ?2 and kind = ?1",
            )?
            .exists(params![WATCH.name, now_ms() - HOUR])?;
        let delay = Duration::from_secs(if has_failed { 60 * 60 } else { 0 });
        jobs::enqueue(t, &WATCH, "", &Value::Null, delay)?;
    }
    for (state, kind, longest) in [
        (State::Searching, &SEARCH, LONGEST_SEARCH_PAUSE),
        (State::Shelving, &SHELVE, LONGEST_PAUSE),
    ] {
        let mut statement = t.prepare_cached(
            "select id, updated_at from request where state = ?1 and left_at is null
                 and not exists (select 1 from job
                     where state = 'queued' and kind = ?2 and key = cast(request.id as text)
                         and run_at <= ?3)
                 and not exists (select 1 from job
                     where state = 'running' and kind = ?2 and key = cast(request.id as text))",
        )?;
        let rows = statement.query_map(params![state, kind.name, now_ms() + longest], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?;
        for (id, since) in rows.collect::<rusqlite::Result<Vec<(i64, i64)>>>()? {
            let given_up: Option<String> = t
                .prepare_cached(
                    "select error from job where state = 'failed' and finished_at >= ?3
                         and kind = ?1 and key = ?2 order by finished_at desc limit 1",
                )?
                .query_row(params![kind.name, id.to_string(), since], |row| row.get(0))
                .optional()?;
            match given_up {
                Some(error) => stop(t, id, "failed", &json!({ "error": error }))?,
                None => {
                    jobs::enqueue(t, kind, &id.to_string(), &Value::Null, Duration::ZERO)?;
                }
            }
        }
    }
    Ok(())
}

// --------------------------------------------------------------- States

/// Goes on from a state that has work of its own, now.
pub fn go(t: &Transaction, id: i64, state: State) -> Result<()> {
    // Only one book comes into the library at a time: it waits for its turn.
    let reason = if state == State::Shelving { "queued" } else { "" };
    t.prepare_cached(
        "update request set state = ?2, reason = ?4, detail = 'null', word = '', failures = 0,
             next_at = null, updated_at = ?3, moved_at = ?3
         where id = ?1",
    )?
    .execute(params![id, state, now_ms(), reason])?;
    let (kind, key) = match state {
        State::Searching => (&SEARCH, id.to_string()),
        State::Shelving => (&SHELVE, id.to_string()),
        _ => (&WATCH, String::new()),
    };
    jobs::enqueue(t, kind, &key, &Value::Null, Duration::ZERO)?;
    Ok(())
}

/// Goes on with the same step later. `reason` tells the person why.
fn wait(
    t: &Transaction,
    id: i64,
    kind: &Kind,
    reason: &str,
    detail: &Value,
    pause: i64,
) -> Result<()> {
    let now = now_ms();
    t.prepare_cached(
        "update request set reason = ?2, detail = ?3, next_at = ?4, updated_at = ?5 where id = ?1",
    )?
    .execute(params![id, reason, detail.to_string(), now + pause, now])?;
    let delay = Duration::from_millis(pause.unsigned_abs());
    jobs::enqueue(t, kind, &id.to_string(), &Value::Null, delay)?;
    Ok(())
}

/// Only a person can go on from here.
fn stop(t: &Transaction, id: i64, reason: &str, detail: &Value) -> Result<()> {
    let state = State::Stopped;
    t.prepare_cached(
        "update request set state = ?2, reason = ?3, detail = ?4, next_at = null, updated_at = ?5
         where id = ?1 and (state <> ?2 or reason <> ?3)",
    )?
    .execute(params![id, state, reason, detail.to_string(), now_ms()])?;
    Ok(())
}

/// The book is in the library. What was found for it is of no use any more.
fn done(t: &Transaction, id: i64, item: i64) -> Result<()> {
    t.prepare_cached("delete from found_release where request_id = ?1")?.execute([id])?;
    t.prepare_cached(
        "update request set state = ?2, reason = '', detail = 'null', failures = 0, next_at = null,
             item_id = ?3, updated_at = ?4
         where id = ?1",
    )?
    .execute(params![id, State::Done, item, now_ms()])?;
    Ok(())
}

/// A program, or the disk, did not do its part. The request waits, a little
/// longer each time.
fn trouble(
    t: &Transaction,
    request: &Request,
    kind: &Kind,
    reason: &str,
    detail: &Value,
) -> Result<()> {
    let sql = "update request set failures = failures + 1 where id = ?1";
    t.prepare_cached(sql)?.execute([request.id])?;
    let longer = 1_i64 << request.failures.clamp(0, 10);
    wait(t, request.id, kind, reason, detail, (FIRST_PAUSE * longer).min(LONGEST_PAUSE))
}

fn service_trouble(
    t: &Transaction,
    request: &Request,
    kind: &Kind,
    service: Service,
    problem: Problem,
) -> Result<()> {
    let detail = json!({ "service": service, "problem": problem });
    trouble(t, request, kind, "service", &detail)
}

/// Never fetched again for this book.
pub fn refuse_release(t: &Transaction, asin: &str, release: &str, reason: &str) -> Result<()> {
    t.prepare_cached(
        "insert into refused_release values (?1, ?2, ?3, ?4)
         on conflict do update set reason = excluded.reason, created_at = excluded.created_at",
    )?
    .execute(params![asin, release, reason, now_ms()])?;
    Ok(())
}

/// The request does not want what was fetched for it. What qBittorrent has whole
/// goes on serving others, unless an administrator says otherwise.
pub fn let_go(t: &Transaction, request: i64, remove_files: bool) -> Result<()> {
    // The torrent of one of these may be on the disk.
    let sql = "select 1 from found_release where request_id = ?1";
    let mut leaves = t.prepare_cached(sql)?.exists([request])?;
    let mut statement = t.prepare_cached(
        "select id, program, state, title, folder from download
         where request_id = ?1 and state <> 'leaving'",
    )?;
    let mut rows = statement.query([request])?;
    while let Some(row) = rows.next()? {
        let id: i64 = row.get(0)?;
        let (program, state) = (program(row, 1)?, row.get::<_, String>(2)?);
        let stays = state == "done" && program == Program::Qbittorrent && !remove_files;
        if stays {
            keep_files(t, &row.get::<_, String>(3)?, &row.get::<_, String>(4)?, "unused")?;
            t.prepare_cached("delete from download where id = ?1")?.execute([id])?;
            continue;
        }
        // The program may be asked for it at this very moment: `started` finds
        // this row then, and gives it the number that is missing.
        t.prepare_cached(
            "update download set state = 'leaving', remove_files = ?2, doubt_at = null
             where id = ?1",
        )?
        .execute(params![id, remove_files])?;
        leaves = true;
    }
    if leaves {
        jobs::enqueue(t, &WATCH, "", &Value::Null, Duration::ZERO)?;
    }
    Ok(())
}

/// The same, because an administrator says so. If the server died while the book
/// was put in the library, something hidden is still there, and no other run of
/// this request may come. The job gets the book: the request may be gone first.
pub fn abandon(t: &Transaction, request: i64, remove_files: bool) -> Result<()> {
    let sql = "select metadata from request where id = ?1
         and exists (select 1 from download where request_id = ?1 and state = 'done')";
    let book: Option<String> =
        t.prepare_cached(sql)?.query_row([request], |row| row.get(0)).optional()?;
    if let Some(book) = book {
        let book = serde_json::from_str(&book)?;
        jobs::enqueue(t, &SHELVE, &request.to_string(), &book, Duration::ZERO)?;
    }
    let_go(t, request, remove_files)
}

pub const OTHER_RELEASE: Error = Error::Conflict("another release was fetched meanwhile");

/// A person looked at this download, and says that it is the book.
pub fn trust(t: &Transaction, request: i64, release: &str) -> Result<()> {
    let is_doubtful = "select 1 from request where id = ?1 and reason = 'to_check'";
    if !t.prepare_cached(is_doubtful)?.exists([request])? {
        return Err(Error::Conflict("nobody has to look at this request"));
    }
    let sql = "update download set trusted = 1
         where request_id = ?1 and release_key = ?2 and state = 'done'";
    match t.prepare_cached(sql)?.execute(params![request, release])? {
        0 => Err(OTHER_RELEASE),
        _ => go(t, request, State::Shelving),
    }
}

/// For the administrator: nothing here will ever look at these files again.
fn keep_files(t: &Transaction, title: &str, folder: &str, reason: &str) -> Result<()> {
    t.prepare_cached(
        "insert into kept_files (title, folder, reason, created_at) values (?1, ?2, ?3, ?4)",
    )?
    .execute(params![title, folder, reason, now_ms()])?;
    Ok(())
}

/// The next release, if this one is of no use.
fn next_release(t: &Transaction, request: &Request, release: &str, reason: &str) -> Result<()> {
    refuse_release(t, &request.asin, release, reason)?;
    let_go(t, request.id, false)?;
    go(t, request.id, State::Searching)
}

/// Goes on from what the request has, because a person says so.
pub fn resume(t: &Transaction, id: i64) -> Result<()> {
    // It is not in qBittorrent any more, and somebody knows.
    t.execute(
        "delete from download where request_id = ?1 and state in ('active', 'done')
             and exists (select 1 from request where id = ?1 and state = 'stopped' and reason = 'gone')",
        [id],
    )?;
    t.execute(
        "update download set doubt_at = null, moved_at = ?2 where request_id = ?1 and state = 'active'",
        [id, now_ms()],
    )?;
    let mut statement = t.prepare_cached(
        "select state = 'done', program from download
         where request_id = ?1 and state in ('active', 'done') order by id desc limit 1",
    )?;
    let mut rows = statement.query([id])?;
    let next = match rows.next()? {
        None => State::Searching,
        // An administrator took this program away. Another one may take it.
        Some(row) if !is_known(t, program(row, 1)?.service())? => {
            abandon(t, id, false)?;
            State::Searching
        }
        Some(row) if row.get(0)? => State::Shelving,
        Some(_) => State::Downloading,
    };
    t.execute("update found_release set failures = 0 where request_id = ?1", [id])?;
    t.execute("update request set searches = 0, looked_at = 0 where id = ?1", [id])?;
    go(t, id, next)
}

/// For a backup that takes the place of the database. Only the content that is
/// lost knew whether somebody asked again for what was leaving, so all of it
/// stays, and an administrator reads where. What the other requests let go later
/// is decided then, not by the backup: what a program said before does not count.
pub fn keep_what_was_leaving(t: &Transaction) -> Result<()> {
    t.execute("update download set stays = state = 'leaving', doubt_at = null", [])?;
    // The torrents that were kept for the content that is lost.
    jobs::enqueue(t, &WATCH, "", &Value::Null, Duration::ZERO)?;
    Ok(())
}

fn program(row: &Row, column: usize) -> Result<Program> {
    let name = row.get_ref(column)?.as_str().map_err(rusqlite::Error::from)?;
    Ok(serde_json::from_value(json!(name))?)
}

fn number(task: &Task) -> i64 {
    task.key.parse().unwrap_or_default()
}

// --------------------------------------------------------------- Search

#[derive(Clone)]
struct Request {
    id: i64,
    asin: String,
    book: Wanted,
    searches: i64,
    failures: i64,
    looked_at: i64,
}

/// `None` if the request is somewhere else by now, or if nobody wants it.
fn open(connection: &Connection, id: i64, state: State) -> Result<Option<Request>> {
    let row = connection
        .prepare_cached(
            "select asin, metadata, duration_ms, searches, failures, looked_at from request
             where id = ?1 and state = ?2 and left_at is null",
        )?
        .query_row(params![id, state], |row| {
            let request = Request {
                id,
                asin: row.get(0)?,
                book: Wanted { metadata: Metadata::default(), duration_ms: row.get(2)? },
                searches: row.get(3)?,
                failures: row.get(4)?,
                looked_at: row.get(5)?,
            };
            Ok((request, row.get::<_, String>(1)?))
        })
        .optional()?;
    let Some((mut request, metadata)) = row else { return Ok(None) };
    request.book.metadata = serde_json::from_str(&metadata)?;
    Ok(Some(request))
}

/// A release of the last search.
#[derive(Clone)]
struct Found {
    key: String,
    title: String,
    size: i64,
    /// The one that gives it now.
    site: Site,
    link: Link,
    info_hash: Option<String>,
    /// How many times its site was limited when it was asked for this one.
    limits: i64,
    /// The program that was asked for it, before the server stopped or while
    /// that program did not answer.
    asked: Option<Program>,
}

impl Found {
    /// The same torrent of another site is another one, and a new name is another site.
    fn number(&self) -> String {
        format!("{} {} {}", self.key, self.site.id, self.site.name)
    }

    /// What only the file tells counts for its site.
    fn site_with(&self, torrent: &Torrent) -> Site {
        Site { private: torrent.is_private() || self.site.private, ..self.site.clone() }
    }

    /// Those that are known without its torrent.
    fn hashes(&self) -> Vec<String> {
        [Some(&self.key), self.info_hash.as_ref()].into_iter().flatten().cloned().collect()
    }
}

/// Why a program takes nothing.
type Unusable = (Service, Problem);

/// A site that nobody asks for anything now. The release is as good as before.
struct Limited {
    tracker: String,
    problem: String,
    until: i64,
}

impl Limited {
    /// The one whose pause ends first.
    fn first(one: Option<Self>, other: Self) -> Option<Self> {
        Some(one.filter(|one| one.until <= other.until).unwrap_or(other))
    }

    fn detail(&self) -> Value {
        json!({ "tracker": self.tracker, "problem": self.problem })
    }

    /// The request goes on after this time, or when the site may be asked again.
    fn shorten(&self, pause: i64) -> i64 {
        pause.min(self.until - now_ms()).max(0)
    }
}

enum Step {
    /// The request has another state, or another date.
    Ended,
    Refused,
    /// No program may have it. This tells an administrator why.
    Unusable(Value),
    Limited(Limited),
    /// Prowlarr does not have its site any more, with this number and this name.
    Gone,
}

/// What a search says beside the releases.
struct Looked {
    /// Whether an empty answer can be believed.
    is_sure: bool,
    limited: Option<Limited>,
}

async fn search(app: &App, task: &Task) -> Result<()> {
    let id = number(task);
    let Some(request) = app.db.write(move |t| open_search(t, id)).await? else {
        app.jobs.wake();
        return Ok(());
    };
    let (mut passed, mut unusable, mut limited) = (Vec::new(), None, None);
    let (mut looked, mut listed, mut was_gone) = (None::<Looked>, None, false);
    loop {
        task.stop.check()?;
        let is_fresh = looked.is_some() || now_ms() - request.looked_at < FRESH_MS;
        let (this, not_these) = (request.clone(), passed.clone());
        let next = app.db.read(move |c| next(c, &this, &not_these, is_fresh)).await?;
        if let Some(found) = next {
            if listed.is_none() {
                // Without an answer this is known later.
                listed = prowlarr::indexers(app).await.ok();
            }
            let this = found.number();
            match start(app, &request, found, listed.as_deref()).await? {
                Step::Ended => break,
                Step::Refused => {}
                Step::Unusable(why) => {
                    passed.push(this);
                    unusable = unusable.or(Some(why));
                }
                Step::Limited(site) => {
                    passed.push(this);
                    limited = Limited::first(limited, site);
                }
                Step::Gone => {
                    passed.push(this);
                    was_gone = true;
                }
            }
            continue;
        }
        if let Some(looked) = looked {
            let this = request.clone();
            app.db.write(move |t| nothing_good(t, &this, looked, unusable, limited)).await?;
            break;
        }
        // The search has a date of its own: this run came for the end of a pause.
        let date = request.looked_at + search_pause(request.searches);
        if let Some(site) = limited.take_if(|_| !was_gone && now_ms() < date) {
            let id = request.id;
            app.db
                .write(move |t| {
                    if is_searching(t, id)? {
                        let pause = site.shorten(date - now_ms());
                        wait(t, id, &SEARCH, "tracker", &site.detail(), pause)?;
                    }
                    Ok(())
                })
                .await?;
            break;
        }
        match look(app, &request).await {
            Ok((this, all)) => (looked, listed) = (Some(this), Some(all)),
            Err(Error::Outside(service, problem)) => {
                not_now(app, &request, service, problem).await?;
                break;
            }
            Err(error) => return Err(error),
        }
    }
    app.jobs.wake();
    Ok(())
}

/// The search goes on later, when this program works again.
async fn not_now(app: &App, request: &Request, service: Service, problem: Problem) -> Result<()> {
    let detail = json!({ "service": service, "problem": problem });
    try_later(app, request, "service", detail).await
}

async fn try_later(
    app: &App,
    request: &Request,
    reason: &'static str,
    detail: Value,
) -> Result<()> {
    let request = request.clone();
    app.db
        .write(move |t| {
            // An administrator may have refused it meanwhile.
            if is_searching(t, request.id)? {
                trouble(t, &request, &SEARCH, reason, &detail)?;
            }
            Ok(())
        })
        .await
}

/// What may have changed since the last search is checked here, before each one.
fn open_search(t: &Transaction, id: i64) -> Result<Option<Request>> {
    let Some(request) = open(t, id, State::Searching)? else { return Ok(None) };
    if !has_people(t, id)? {
        // Their accounts are gone, or they left while it was downloaded.
        remove(t, id)?;
        return Ok(None);
    }
    if let Some(item) = editions::in_library(t, &request.book)? {
        let_go(t, id, false)?;
        done(t, id, item)?;
        return Ok(None);
    }
    if settings::folder(t)?.is_none() {
        stop(t, id, "no_folder", &Value::Null)?;
        return Ok(None);
    }
    Ok(Some(request))
}

pub fn has_people(connection: &Connection, id: i64) -> Result<bool> {
    let sql = "select 1 from request_person where request_id = ?1";
    Ok(connection.prepare_cached(sql)?.exists([id])?)
}

pub fn remove(t: &Transaction, id: i64) -> Result<()> {
    let_go(t, id, false)?;
    t.prepare_cached("delete from request where id = ?1")?.execute([id])?;
    Ok(())
}

/// Nobody wants it any more, but somebody may want it again in a moment.
pub fn leave_for_an_hour(t: &Transaction, id: i64) -> Result<()> {
    let_go(t, id, false)?;
    t.prepare_cached("update request set left_at = ?2 where id = ?1")?.execute([id, now_ms()])?;
    Ok(())
}

/// Somebody wants it. If nobody did, it goes on where it was.
pub fn come_back(t: &Transaction, id: i64) -> Result<()> {
    let date: Option<Option<i64>> = t
        .prepare_cached(
            "update request set left_at = null where id = ?1 and left_at is not null
             returning iif(state = ?2, next_at, null)",
        )?
        .query_row(params![id, State::Searching], |row| row.get(0))
        .optional()?;
    // Its job may have come to that date for nothing. Without a date `plan` adds
    // the job, unless the search still runs.
    if let Some(pause) = date.flatten().map(|date| date - now_ms()).filter(|pause| *pause > 0) {
        let delay = Duration::from_millis(pause.unsigned_abs());
        jobs::enqueue(t, &SEARCH, &id.to_string(), &Value::Null, delay)?;
    }
    Ok(())
}

/// Forgets what only counts for an hour: what each person asked for, and the
/// requests that nobody wants. The clock may have been ahead.
pub fn end_the_hour(t: &Transaction) -> Result<()> {
    let now = now_ms();
    t.prepare_cached("delete from recent_ask where asked_at not between ?1 and ?2")?
        .execute([now - HOUR, now])?;
    let mut statement = t.prepare_cached(
        "select id from request where left_at is not null and left_at not between ?1 and ?2",
    )?;
    let left = statement.query_map([now - HOUR, now], |row| row.get(0))?;
    left.collect::<rusqlite::Result<Vec<i64>>>()?.into_iter().try_for_each(|id| remove(t, id))
}

/// Also one that nobody wants at this moment: what its search says still counts
/// if somebody wants it again.
fn is_searching(t: &Transaction, id: i64) -> Result<bool> {
    let sql = "select 1 from request where id = ?1 and state = ?2";
    Ok(t.prepare_cached(sql)?.exists(params![id, State::Searching])?)
}

/// The release to try now. One that a program was asked for comes first: it may
/// be there already. Then the one that an administrator took.
fn next(
    connection: &Connection,
    request: &Request,
    passed: &[String],
    is_fresh: bool,
) -> Result<Option<Found>> {
    let sql = "select found.release_key, found.title, found.size, indexer, indexer_id, private,
             link, info_hash, limits,
             (select program from download where request_id = found.request_id
                  and state = 'starting' and release_key = found.release_key) as asked
         from found_release as found
         where found.request_id = ?1
             and concat_ws(' ', found.release_key, indexer_id, indexer)
                 not in (select value from json_each(?2))
             and (asked is not null or
                 (chosen or (verdict = 'good' and ?3))
                 and not exists (select 1 from refused_release as refused
                     where refused.asin = ?4 and refused.release_key = found.release_key
                         and (refused.reason <> 'failed' or refused.created_at > ?5)))
         order by asked is null, chosen desc, rank limit 1";
    let values = params![
        request.id,
        serde_json::to_string(passed)?,
        is_fresh,
        request.asin,
        now_ms() - FAILED_FOR_MS
    ];
    let mut statement = connection.prepare_cached(sql)?;
    let mut rows = statement.query(values)?;
    let Some(row) = rows.next()? else { return Ok(None) };
    let asked = match row.get_ref(9)? {
        rusqlite::types::ValueRef::Null => None,
        _ => Some(program(row, 9)?),
    };
    Ok(Some(Found {
        key: row.get(0)?,
        title: row.get(1)?,
        size: row.get(2)?,
        site: Site { name: row.get(3)?, id: row.get(4)?, private: row.get(5)? },
        link: serde_json::from_str(row.get_ref(6)?.as_str().map_err(rusqlite::Error::from)?)?,
        info_hash: row.get(7)?,
        limits: row.get(8)?,
        asked,
    }))
}

/// Asks every indexer, and keeps what they found. Gives all those of Prowlarr too.
async fn look(app: &App, request: &Request) -> Result<(Looked, Vec<Indexer>)> {
    let queries = queries(&request.book.metadata);
    let asin = request.asin.clone();
    let refused = Arc::new(app.db.read(move |c| refused(c, &asin)).await?);
    let (mut all, mut looked) = (Vec::new(), Looked { is_sure: true, limited: None });
    let (mut unasked, mut sites, mut listed) = (Vec::new(), Vec::new(), Vec::new());
    for query in &queries {
        let found = prowlarr::search(app, query, prowlarr::PATIENCE).await?;
        // Any other key has the number of its site in it, and no other site has it.
        let hashes = found.releases.iter();
        sites.extend(hashes.filter_map(|one| Some((one.info_hash.clone()?, Site::of(one)))));
        looked.is_sure &= found.silent.is_empty();
        listed = found.listed;
        for (indexer, pause) in found.limited {
            unasked.push(indexer.id);
            let Pause { problem, until, .. } = pause;
            let site = Limited { tracker: indexer.name, problem, until };
            looked.limited = Limited::first(looked.limited, site);
        }
        all.extend(found.releases);
        let (rank, book, releases) = (app.requests.rules().rank, request.book.clone(), all.clone());
        let (refused, failing) = (Arc::clone(&refused), found.failing);
        let work = move || {
            // What is refused is not there: it must not hide the next choice.
            // An administrator still reads it, after the others.
            let is_refused = |one: &Release| refused.contains(&one.key);
            let (old, new) = one_of_each(releases, &failing).into_iter().partition(is_refused);
            let mut ranked = rank(&book, new);
            let is_good = ranked.iter().any(|ranked| ranked.verdict == Verdict::Good);
            ranked.extend(rank(&book, old));
            Ok((ranked, is_good))
        };
        let (mut ranked, is_good) = blocking(work).await?;
        if is_good || query == &queries[queries.len() - 1] {
            ranked.truncate(MAX_FOUND);
            looked.is_sure &= !ranked.is_empty();
            let (id, all) = (request.id, listed.clone());
            app.db
                .write(move |t| {
                    store(t, id, &ranked, &unasked)?;
                    settings::follow(t, &all)?;
                    sites::learn(t, &sites, &all)
                })
                .await?;
            break;
        }
    }
    Ok((looked, listed))
}

/// The releases that are not tried now for this book.
fn refused(connection: &Connection, asin: &str) -> Result<HashSet<String>> {
    let mut statement = connection.prepare_cached(
        "select release_key from refused_release
         where asin = ?1 and (reason <> 'failed' or created_at > ?2)",
    )?;
    let keys = statement.query_map(params![asin, now_ms() - FAILED_FOR_MS], |row| row.get(0))?;
    Ok(keys.collect::<rusqlite::Result<_>>()?)
}

/// What to look for, the most precise first. Sites want the words that are in a
/// name: without signs, and without what a title only has in a catalogue.
fn queries(book: &Metadata) -> Vec<String> {
    let words = |text: &str| {
        let key = key(text);
        let is_useful = |word: &&str| word.chars().count() > 1 || word.parse::<u8>().is_ok();
        let useful = key.split(' ').filter(is_useful).collect::<Vec<_>>().join(" ");
        if useful.is_empty() { key } else { useful }
    };
    let short = book.title.split([':', '(', '[']).next().unwrap_or_default();
    let title = words(if short.trim().is_empty() { &book.title } else { short });
    let authors = writers(book.authors.clone());
    let author = authors.first().map(|name| words(name)).unwrap_or_default();
    if author.is_empty() { vec![title] } else { vec![format!("{title} {author}"), title] }
}

/// The same torrent may be on several sites. If one of them is private, it is a
/// private one, whatever the others say: `sites` knows all of them. But one that only
/// says "too many" must not hide one that gives it.
fn one_of_each(releases: Vec<Release>, failing: &[i64]) -> Vec<Release> {
    let place = |one: &Release| (!failing.contains(&one.indexer_id), one.private, one.seeders);
    let mut places = HashMap::<String, usize>::new();
    let mut all = Vec::<Release>::with_capacity(releases.len());
    for release in releases {
        match places.get(&release.key) {
            None => {
                places.insert(release.key.clone(), all.len());
                all.push(release);
            }
            Some(at) => {
                let known = &mut all[*at];
                if place(&release) > place(known) {
                    *known = release;
                }
            }
        }
    }
    all
}

/// In place of what the search before found, except what a program has now, and
/// what is on a site that was not asked.
fn store(
    t: &Transaction,
    id: i64,
    ranked: &[super::choose::Ranked],
    unasked: &[i64],
) -> Result<()> {
    let before = torrents::of(t, id)?;
    t.execute(
        "delete from found_release where request_id = ?1
             and release_key not in (select release_key from download
                 where request_id = ?1 and state = 'starting')
             and release_key not in (select value from json_each(?2))
             and indexer_id not in (select value from json_each(?3))",
        params![
            id,
            json!(ranked.iter().map(|one| &one.release.key).collect::<Vec<_>>()).to_string(),
            json!(unasked).to_string()
        ],
    )?;
    // What is written of a site is all of the same one. If another one had this torrent
    // before, only `sites` still knows it.
    let mut insert = t.prepare_cached(
        "insert into found_release (request_id, release_key, rank, title, size, indexer, indexer_id,
             private, seeders, link, verdict, reasons, info_hash)
         values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
         on conflict do update set rank = excluded.rank, title = excluded.title,
             size = excluded.size, indexer = excluded.indexer, indexer_id = excluded.indexer_id,
             private = excluded.private, seeders = excluded.seeders, link = excluded.link,
             limits = iif(indexer_id = excluded.indexer_id, limits, 0),
             verdict = excluded.verdict, reasons = excluded.reasons,
             info_hash = coalesce(info_hash, excluded.info_hash)",
    )?;
    for (rank, one) in ranked.iter().enumerate() {
        let (release, site) = (&one.release, Site::of(&one.release));
        let verdict = match one.verdict {
            Verdict::Good => "good",
            Verdict::Doubtful => "doubtful",
            Verdict::Wrong => "wrong",
        };
        insert.execute(params![
            id,
            release.key,
            rank as i64,
            release.title,
            release.size,
            site.name,
            site.id,
            site.private,
            release.seeders,
            serde_json::to_string(&release.link)?,
            verdict,
            serde_json::to_string(&one.reasons)?,
            release.info_hash
        ])?;
    }
    if !before.is_subset(&torrents::of(t, id)?) {
        // The torrent of one of these may be on the disk. It has another name if
        // its site is another one, or private now.
        jobs::enqueue(t, &WATCH, "", &Value::Null, Duration::ZERO)?;
    }
    t.execute("update request set looked_at = ?2, failures = 0 where id = ?1", [id, now_ms()])?;
    Ok(())
}

/// The rule of the tracker of a release, and those of its programs that are set.
async fn programs_of(app: &App, site: &Site) -> Result<(Rule, Vec<Program>)> {
    let rule = settings::rule(app, &site.name, site.private).await?;
    let mut programs = Vec::new();
    for program in rule.programs.iter().copied() {
        if is_set(app, program.service()).await? {
            programs.push(program);
        }
    }
    Ok((rule, programs))
}

/// Those that may have this release now, in their order.
fn allowed(found: &Found, mut programs: Vec<Program>, is_torbox_allowed: bool) -> Vec<Program> {
    if !is_torbox_allowed {
        programs.retain(|program| *program != Program::Torbox);
    }
    // Those before the one that was asked said no. If TorBox was asked and may
    // not have it any more, all the others are asked again.
    if let Some(at) = programs.iter().position(|program| Some(*program) == found.asked) {
        programs.drain(..at);
    }
    programs
}

/// Gives a release to the first program that takes it. `listed` are the sites of
/// Prowlarr, if it said them.
async fn start(
    app: &App,
    request: &Request,
    found: Found,
    listed: Option<&[Indexer]>,
) -> Result<Step> {
    let not_set = |rule: &Rule| {
        let service = rule.programs.last().map_or(Service::Qbittorrent, |one| one.service());
        Ok(Step::Unusable(json!({ "service": service, "problem": Problem::NotSet })))
    };
    // An administrator reads which trackers do not let TorBox have it.
    let no_program = |is_gone, trackers: &[String]| {
        let problem = Problem::PrivateTorrent;
        let why = json!({ "service": Service::Torbox, "problem": problem, "trackers": trackers });
        Ok(if is_gone { Step::Gone } else { Step::Unusable(why) })
    };
    // With another name it may be another site. The search finds what it has.
    let site = &found.site;
    let is_listed =
        |listed: &[Indexer]| listed.iter().any(|one| one.id == site.id && one.name == site.name);
    let mut is_gone = listed.is_some_and(|listed| !is_listed(listed));
    let (rule, set) = programs_of(app, site).await?;
    if set.is_empty() && !is_gone {
        return not_set(&rule);
    }
    // A tracker counts each fetch: what is known now is not learned with one.
    let mut trackers = Vec::new();
    if let Some(listed) = listed.map(<[_]>::to_vec) {
        let (here, hashes) = (site.clone(), found.hashes());
        let answer = app.db.read(move |c| sites::torbox(c, &here, &hashes, &listed));
        trackers = answer.await?.err().unwrap_or_default();
    }
    let is_torbox_allowed = !is_gone && trackers.is_empty();
    let programs = allowed(&found, set, is_torbox_allowed);
    if programs.is_empty() {
        return no_program(is_gone, &trackers);
    }
    let torrent = match fetch(app, request, &found, &programs, is_gone).await? {
        Ok(torrent) => torrent,
        Err(step) => return Ok(step),
    };
    // Whatever the key of the release: another site may have the same torrent, and only a
    // magnet of it, and its request may have its turn first.
    let (id, key, hash) = (request.id, found.key.clone(), torrent.hash().to_owned());
    let (hashes, here) = (torrent.hashes().to_vec(), found.site_with(&torrent));
    let learn = move |t: &Transaction| {
        let sql = "update found_release set info_hash = ?3
             where request_id = ?1 and release_key = ?2";
        t.execute(sql, params![id, key, hash])?;
        hashes.iter().try_for_each(|hash| sites::add(t, hash, &here))
    };
    app.db.write(learn).await?;
    // Prowlarr may take a minute, and so may the turn of this release: only what an
    // administrator says now counts.
    let turn = app.requests.0.programs.lock().await;
    let (rule, set) = programs_of(app, site).await?;
    if set.is_empty() {
        return not_set(&rule);
    }
    let programs = allowed(&found, set, is_torbox_allowed);
    let Some(last) = programs.last().copied() else { return no_program(is_gone, &trackers) };
    let mut refusal = None;
    for program in programs {
        // A public site may have become private since the search, and nothing in a
        // magnet tells it. The program before may have taken a minute to say no.
        let mut listed = Vec::new();
        if program == Program::Torbox {
            listed = match prowlarr::indexers(app).await {
                Ok(listed) => listed,
                Err(Error::Outside(service, problem)) => {
                    not_now(app, request, service, problem).await?;
                    return Ok(Step::Ended);
                }
                Err(error) => return Err(error),
            };
            is_gone = !is_listed(&listed);
            if is_gone {
                continue;
            }
        }
        match add(app, request, &found, program, &torrent, listed).await? {
            Added::Ended => return Ok(Step::Ended),
            Added::Private(names) => trackers = names,
            Added::No { service, problem, tries } => {
                refusal = Some((service, problem));
                // It may have the torrent. The next one would fetch it twice.
                let may_have_it = matches!(problem, Problem::NoAnswer | Problem::Failed);
                if program != last && may_have_it && tries < SAME_PROGRAM {
                    break;
                }
            }
        }
    }
    drop(turn);
    match refusal {
        Some((service, problem)) => blame(app, request, &found, service, problem).await,
        None => no_program(is_gone, &trackers),
    }
}

/// The torrent of a release, or why this is over for now. A file is fetched once,
/// when a program works that may have it.
async fn fetch(
    app: &App,
    request: &Request,
    found: &Found,
    programs: &[Program],
    is_gone: bool,
) -> Result<std::result::Result<Torrent, Step>> {
    let is_file = matches!(found.link.place, Place::Prowlarr { .. });
    let name = torrents::name(&found.key, &found.site.name, found.site.id, found.site.private)?;
    if is_file {
        let hash = found.info_hash.as_deref();
        if let Some(torrent) = torrents::read(app, &name, found.link.private, hash).await? {
            return Ok(Ok(torrent));
        }
        if is_gone {
            return Ok(Err(Step::Gone));
        }
        if let Some((service, problem)) = trouble_of_all(app, programs).await? {
            if found.asked.is_none() {
                // This release is the next one again, without another search.
                let (id, release, program) = (request.id, found.clone(), programs[0]);
                app.db.write(move |t| begin(t, id, &release, program, "")).await?;
            }
            not_now(app, request, service, problem).await?;
            return Ok(Err(Step::Ended));
        }
    }
    match prowlarr::torrent(app, &found.link, later(found.limits)).await {
        Ok(Err(pause)) => {
            limited(app, request, found, pause).await.map(|site| Err(Step::Limited(site)))
        }
        Ok(Ok(torrent)) => {
            if is_file {
                torrents::keep(app, &name, &torrent).await?;
            }
            Ok(Ok(torrent))
        }
        Err(Error::Outside(service, problem)) => {
            blame(app, request, found, service, problem).await.map(Err)
        }
        Err(error) => Err(error),
    }
}

/// How long after the end of a pause a release asks, if its site was limited so many
/// times because of it. The site may always refuse this very one: then no other book
/// would ever have its turn if it asked first.
fn later(limits: i64) -> i64 {
    limits.min(MAX_LATER) * MINUTE
}

async fn limited(app: &App, request: &Request, found: &Found, pause: Pause) -> Result<Limited> {
    let Pause { problem, mut until, is_new } = pause;
    if is_new {
        let (id, key, limits) = (request.id, found.key.clone(), found.limits + 1);
        let sql = "update found_release set limits = ?3 where request_id = ?1 and release_key = ?2";
        app.db.write(move |t| Ok(t.execute(sql, params![id, key, limits])?)).await?;
        until += later(limits);
    }
    Ok(Limited { tracker: found.site.name.clone(), problem, until })
}

/// That of the first one, if none of them works.
async fn trouble_of_all(app: &App, programs: &[Program]) -> Result<Option<Unusable>> {
    let mut first = None;
    for program in programs {
        match program.answers(app).await {
            Err(Error::Outside(service, problem)) => first = first.or(Some((service, problem))),
            answer => return answer.map(|()| None),
        }
    }
    Ok(first)
}

/// Either the release is bad, or the program does not work now.
async fn blame(
    app: &App,
    request: &Request,
    found: &Found,
    service: Service,
    problem: Problem,
) -> Result<Step> {
    let (request, key) = (request.clone(), found.key.clone());
    let is_strange = is_strange(app, service, problem).await;
    app.db
        .write(move |t| {
            if !is_searching(t, request.id)? {
                return Ok(Step::Ended);
            }
            let reason = if problem.is_of_the_release() {
                word(problem)?
            } else if is_strange && count_failure(t, request.id, &key)? >= MAX_FAILURES {
                "failed".to_owned()
            } else {
                service_trouble(t, &request, &SEARCH, service, problem)?;
                return Ok(Step::Ended);
            };
            refuse_release(t, &request.asin, &key, &reason)?;
            let_go(t, request.id, false)?;
            Ok(Step::Refused)
        })
        .await
}

/// Whether a program fails on one release and does everything else. If it does
/// nothing at all, that is not the fault of the release.
async fn is_strange(app: &App, service: Service, problem: Problem) -> bool {
    if !matches!(problem, Problem::Failed | Problem::NoAnswer) {
        return false;
    }
    match service {
        Service::Torbox => Program::Torbox.answers(app).await.is_ok(),
        Service::Qbittorrent => Program::Qbittorrent.answers(app).await.is_ok(),
        _ => prowlarr::indexers(app).await.is_ok(),
    }
}

/// Gives how many there were for this release.
fn count_failure(t: &Transaction, request: i64, release: &str) -> Result<i64> {
    let failures = t
        .prepare_cached(
            "update found_release set failures = failures + 1
             where request_id = ?1 and release_key = ?2 returning failures",
        )?
        .query_row(params![request, release], |row| row.get(0))
        .optional()?;
    Ok(failures.unwrap_or_default())
}

fn word(problem: Problem) -> Result<String> {
    Ok(serde_json::from_value(serde_json::to_value(problem)?)?)
}

enum Added {
    /// It has it, or nobody wants it any more.
    Ended,
    /// TorBox may not have it, because of these trackers.
    Private(Vec<String>),
    No {
        service: Service,
        problem: Problem,
        tries: i64,
    },
}

/// The row is there before the program is asked, so that a crash in between
/// never makes two downloads. The caller has the turn of the programs. `listed` are
/// the sites of Prowlarr now, for TorBox.
async fn add(
    app: &App,
    request: &Request,
    found: &Found,
    program: Program,
    torrent: &Torrent,
    listed: Vec<Indexer>,
) -> Result<Added> {
    let (id, release) = (request.id, found.clone());
    let remote = program.known_id(torrent).unwrap_or_default();
    let (hashes, here) = (torrent.hashes().to_vec(), found.site_with(torrent));
    let work = move |t: &Transaction| {
        // Another search may have found it on a private site a moment ago.
        let private = match program {
            Program::Torbox => sites::torbox(t, &here, &hashes, &listed)?,
            Program::Qbittorrent => Ok(PrivateToTorbox::Refused),
        };
        Ok(match private {
            Ok(private) => Ok((begin(t, id, &release, program, &remote)?, private)),
            Err(trackers) => Err(trackers),
        })
    };
    let (begun, private) = match app.db.write(work).await? {
        Ok(begun) => begun,
        Err(trackers) => return Ok(Added::Private(trackers)),
    };
    let Some((download, tries)) = begun else { return Ok(Added::Ended) };
    match program.add(app, torrent, private).await {
        Ok(remote) => {
            app.db.write(move |t| started(t, download, &remote)).await?;
            Ok(Added::Ended)
        }
        Err(Error::Outside(service, problem)) => Ok(Added::No { service, problem, tries }),
        Err(error) => Err(error),
    }
}

/// Gives the number of the download, and how many times the program was asked
/// for it with this one.
fn begin(
    t: &Transaction,
    request: i64,
    release: &Found,
    program: Program,
    remote: &str,
) -> Result<Option<(i64, i64)>> {
    if open(t, request, State::Searching)?.is_none() {
        return Ok(None);
    }
    let name = name(program);
    let again = t
        .prepare_cached(
            "update download set tries = tries + 1, remote_id = ?4
             where request_id = ?1 and state = 'starting' and release_key = ?2 and program = ?3
             returning id, tries",
        )?
        .query_row(params![request, release.key, name, remote], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .optional()?;
    if again.is_some() {
        return Ok(again);
    }
    // Another release, or the next program. TorBox did not even say how it names
    // the one before, so there is nothing to remove.
    let sql =
        "delete from download where request_id = ?1 and state = 'starting' and remote_id = ''";
    t.prepare_cached(sql)?.execute([request])?;
    let_go(t, request, false)?;
    let now = now_ms();
    let id = t
        .prepare_cached(
            "insert into download (request_id, program, remote_id, release_key, title, indexer,
                 private, size, state, tries, seen_at, moved_at, created_at)
             values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'starting', 1, ?9, ?9, ?9) returning id",
        )?
        .query_row(
            params![
                request,
                name,
                remote,
                release.key,
                release.title,
                release.site.name,
                release.site.private,
                release.size,
                now
            ],
            |row| row.get(0),
        )?;
    Ok(Some((id, 1)))
}

/// The program has it. The request may have let it go meanwhile.
fn started(t: &Transaction, download: i64, remote: &str) -> Result<()> {
    let row: Option<(Option<i64>, String, String)> = t
        .prepare_cached(
            "update download set remote_id = ?2, seen_at = ?3, moved_at = ?3,
                 state = case state when 'starting' then 'active' else state end
             where id = ?1 returning request_id, state, release_key",
        )?
        .query_row(params![download, remote, now_ms()], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })
        .optional()?;
    match row {
        Some((Some(request), state, release)) if state == "active" => {
            t.execute(
                "update request set release_key = ?2 where id = ?1",
                params![request, release],
            )?;
            go(t, request, State::Downloading)
        }
        _ => jobs::enqueue(t, &WATCH, "", &Value::Null, Duration::ZERO).map(drop),
    }
}

/// As the database has it.
const fn name(program: Program) -> &'static str {
    match program {
        Program::Qbittorrent => "qbittorrent",
        Program::Torbox => "torbox",
    }
}

/// After so many that found nothing good.
fn search_pause(searches: i64) -> i64 {
    (HOUR << (searches - 1).clamp(0, 12)).min(LONGEST_SEARCH_PAUSE)
}

/// Every release was tried, or none is good. The next search comes later, and
/// each one later than the one before. `limited` is the site of a good one.
fn nothing_good(
    t: &Transaction,
    request: &Request,
    looked: Looked,
    unusable: Option<Value>,
    limited: Option<Limited>,
) -> Result<()> {
    if !is_searching(t, request.id)? {
        return Ok(());
    }
    let searches = request.searches + 1;
    t.execute("update request set searches = ?2 where id = ?1", [request.id, searches])?;
    let has_doubtful = t
        .prepare_cached(
            "select 1 from found_release as found where request_id = ?1 and verdict = 'doubtful'
                 and not exists (select 1 from refused_release as refused
                     where asin = ?2 and refused.release_key = found.release_key)",
        )?
        .exists(params![request.id, request.asin])?;
    let is_soon = !looked.is_sure && searches <= SOON.0;
    let mut pause = if is_soon { SOON.1 } else { search_pause(searches) };
    for site in limited.iter().chain(&looked.limited) {
        pause = site.shorten(pause);
    }
    let (reason, detail) = match (limited, unusable, looked.limited) {
        (Some(site), ..) => ("tracker", site.detail()),
        (_, Some(why), _) => ("service", why),
        _ if has_doubtful => ("doubtful", Value::Null),
        (.., Some(site)) => ("tracker", site.detail()),
        _ => ("nothing", Value::Null),
    };
    wait(t, request.id, &SEARCH, reason, &detail, pause)
}

// ------------------------------------------------------------ Downloads

/// A download that a program is asked about.
struct Followed {
    id: i64,
    request: Option<i64>,
    program: Program,
    remote: String,
    release: String,
    title: String,
    is_leaving: bool,
    remove_files: bool,
    /// Whatever the rest says.
    stays: bool,
    progress: i64,
    folder: String,
    seen_at: i64,
    moved_at: i64,
    doubt_at: Option<i64>,
    stuck_at: Option<i64>,
}

fn followed(connection: &Connection) -> Result<Vec<Followed>> {
    let mut statement = connection.prepare_cached(
        "select id, program, request_id, remote_id, release_key, title, state, remove_files,
             progress, folder, seen_at, moved_at, doubt_at, stays, stuck_at
         from download where state in ('active', 'leaving') order by id",
    )?;
    let (mut rows, mut all) = (statement.query([])?, Vec::new());
    while let Some(row) = rows.next()? {
        all.push(Followed {
            id: row.get(0)?,
            program: program(row, 1)?,
            request: row.get(2)?,
            remote: row.get(3)?,
            release: row.get(4)?,
            title: row.get(5)?,
            is_leaving: row.get_ref(6)?.as_str().map_err(rusqlite::Error::from)? == "leaving",
            remove_files: row.get(7)?,
            progress: row.get(8)?,
            folder: row.get(9)?,
            seen_at: row.get(10)?,
            moved_at: row.get(11)?,
            doubt_at: row.get(12)?,
            stays: row.get(13)?,
            stuck_at: row.get(14)?,
        });
    }
    Ok(all)
}

async fn watch(app: &App, task: &Task) -> Result<()> {
    let all = app.db.read(followed).await?;
    let (leaving, active): (Vec<_>, Vec<_>) = all.into_iter().partition(|one| one.is_leaving);
    let (mut qbittorrent, mut torbox) = (Vec::new(), Vec::new());
    for one in active {
        if one.program == Program::Qbittorrent { &mut qbittorrent } else { &mut torbox }.push(one);
    }
    let mut moves = false;
    for (program, some) in [(Program::Qbittorrent, qbittorrent), (Program::Torbox, torbox)] {
        task.stop.check()?;
        let ids: Vec<_> = some.iter().map(|one| one.remote.clone()).collect();
        moves |= match program.states(app, &ids).await {
            Ok(answers) => {
                app.db
                    .write(move |t| {
                        let stalled = settings::read(t)?.stalled_hours * HOUR;
                        // Somebody may have let one go, or tried it again, while
                        // the program answered.
                        let now: HashMap<_, _> =
                            followed(t)?.into_iter().map(|one| (one.id, one)).collect();
                        let mut moves = false;
                        for (one, answer) in some.iter().zip(&answers) {
                            let one = now.get(&one.id).filter(|one| !one.is_leaving);
                            let Some(one) = one else { continue };
                            match answer {
                                Ok(answer) => moves |= settle(t, one, answer, stalled)?,
                                Err(problem) => no_answer(t, one, program.service(), *problem)?,
                            }
                        }
                        Ok(moves)
                    })
                    .await?
            }
            Err(Error::Outside(service, problem)) => {
                app.db
                    .write(move |t| {
                        some.iter().try_for_each(|one| no_answer(t, one, service, problem))
                    })
                    .await?;
                false
            }
            Err(error) => return Err(error),
        };
        app.jobs.wake();
    }
    // One at a time: each removal looks first whether the files serve others.
    for one in leaving {
        task.stop.check()?;
        let download = one.id;
        if let Err(error) = leave(app, one).await {
            // The others do not wait for a folder that cannot be removed.
            task.stop.check()?;
            tracing::warn!(%error, download, "a download that nobody wants stays for now");
        }
    }
    if let Err(error) = torrents::clean(app).await {
        tracing::warn!(%error, "nobody can see which torrents the disk has");
    }
    let look = app.requests.rules().look * if moves { 1 } else { SLOWER };
    app.db
        .write(move |t| {
            // They end every few seconds, and nobody wants to read all of them.
            let sql = "delete from job where state = 'done' and kind = ?1";
            t.prepare_cached(sql)?.execute([WATCH.name])?;
            let sql = "select 1 from download where state in ('active', 'leaving')";
            if t.prepare_cached(sql)?.exists([])? {
                jobs::enqueue(t, &WATCH, "", &Value::Null, look)?;
            }
            Ok(())
        })
        .await?;
    app.jobs.wake();
    Ok(())
}

/// Nothing is lost, and nobody has to do anything if it comes back.
fn no_answer(t: &Transaction, one: &Followed, service: Service, problem: Problem) -> Result<()> {
    let detail = json!({ "service": service, "problem": problem }).to_string();
    t.prepare_cached(
        "update request set reason = 'service', detail = ?2, updated_at = ?3
         where id = ?1 and state = 'downloading' and (reason <> 'service' or detail <> ?2)",
    )?
    .execute(params![one.request, detail, now_ms()])?;
    Ok(())
}

/// Follows one download. Gives whether it moved a short while ago.
fn settle(t: &Transaction, one: &Followed, answer: &Download, stalled: i64) -> Result<bool> {
    let Some(request) = one.request else { return Ok(false) };
    let now = now_ms();
    // The time when nobody looked does not count: neither the program nor the
    // server was there.
    let unseen = Some(now - one.seen_at).filter(|time| *time > BLIND_MS).unwrap_or(0);
    // A download that waits for its turn has no reason to move.
    let has_moved = answer.progress > one.progress || answer.state == Progress::Waiting;
    let moved_at = if has_moved { now } else { (one.moved_at + unseen).min(now) };
    let doubt_at = match answer.state {
        // The clock may have been ahead.
        Progress::Gone | Progress::Failed => Some(one.doubt_at.unwrap_or(now).min(now)),
        _ => None,
    };
    let is_there = answer.state != Progress::Gone;
    let state = if answer.state == Progress::Done { "done" } else { "active" };
    // For the request only more of the download counts: one that never has its
    // turn, or whose program is never there, needs an administrator.
    let has_more = answer.progress > one.progress;
    t.prepare_cached("update request set moved_at = ?2 where id = ?1 and (?3 or moved_at > ?2)")?
        .execute(params![request, now, has_more])?;
    t.prepare_cached(
        "update download set state = ?2, seen_at = ?3, moved_at = ?4, doubt_at = ?5,
             progress = case when ?6 then ?7 else progress end,
             size = case when ?8 > 0 then ?8 else size end,
             folder = case when ?6 then ?9 else folder end
         where id = ?1",
    )?
    .execute(params![
        one.id,
        state,
        now,
        moved_at,
        doubt_at,
        is_there,
        answer.progress,
        answer.size,
        answer.folder
    ])?;
    if answer.state == Progress::Done {
        // It is of use again, if the same torrent was left there before.
        // TorBox names no folder.
        t.prepare_cached(
            "delete from kept_files where folder = ?1 and folder <> ''
                 and reason in ('unused', 'not_removed')",
        )?
        .execute([&answer.folder])?;
        go(t, request, State::Shelving)?;
        return Ok(false);
    }
    if let Some(since) = doubt_at {
        doubt(t, request, one, answer.state, now - since)?;
        return Ok(false);
    }
    if now - moved_at >= stalled {
        give_up(t, request, one, "stalled")?;
        return Ok(false);
    }
    let reason = match answer.state {
        Progress::Waiting => "queued",
        Progress::Stuck => "slow",
        _ if now - moved_at >= SLOW_MS => "slow",
        _ => "",
    };
    // One that was stopped goes on.
    t.prepare_cached(
        "update request set state = ?2, reason = ?3, detail = 'null', updated_at = ?4,
             moved_at = iif(state = ?2, moved_at, ?4)
         where id = ?1 and (state <> ?2 or reason <> ?3)",
    )?
    .execute(params![request, State::Downloading, reason, now])?;
    Ok(now - moved_at < DOUBT_MS)
}

/// The program said more than once that it does not have it, or cannot go on.
/// Nothing is removed because of that.
fn doubt(t: &Transaction, request: i64, one: &Followed, state: Progress, since: i64) -> Result<()> {
    let is_gone = state == Progress::Gone;
    if since < if is_gone { GONE_MS } else { DOUBT_MS } {
        return Ok(());
    }
    if one.program == Program::Torbox {
        if is_gone {
            t.prepare_cached("delete from download where id = ?1")?.execute([one.id])?;
        }
        return give_up(t, request, one, if is_gone { "gone" } else { "failed" });
    }
    // Somebody removed it from qBittorrent or moved it to another category, or
    // its disk has a problem. The next release would be the same book twice, or
    // meet the same problem. It is still looked at, and goes on if it comes back.
    let detail = json!({ "service": Service::Qbittorrent, "path": one.folder });
    stop(t, request, if is_gone { "gone" } else { "download_failed" }, &detail)
}

fn give_up(t: &Transaction, request: i64, one: &Followed, reason: &str) -> Result<()> {
    let sql = "select asin from request where id = ?1";
    let asin: String = t.prepare_cached(sql)?.query_row([request], |row| row.get(0))?;
    refuse_release(t, &asin, &one.release, reason)?;
    let_go(t, request, false)?;
    go(t, request, State::Searching)
}

/// Takes out of its program what nobody wants any more. What cannot be done now
/// is done at the next look.
async fn leave(app: &App, one: Followed) -> Result<()> {
    let _turn = app.requests.0.programs.lock().await;
    let (id, program, remote) = (one.id, one.program, one.remote.clone());
    if !app.db.write(move |t| is_free(t, id, program, &remote)).await? {
        return Ok(());
    }
    let fetched = if one.stays { fetched_folder(app, &one).await? } else { None };
    let fetched = fetched.map(|folder| (folder, "shared"));
    let there = (one.folder.clone(), NOT_REMOVED);
    let ids = [one.remote.clone()];
    let answer = match program.states(app, &ids).await {
        Ok(mut answers) => match answers.pop() {
            Some(Ok(answer)) => answer,
            // It says nothing about this one.
            _ => return stays_there(app, one, fetched.unwrap_or(there)).await,
        },
        // An administrator took the program away: nobody can ask it any more.
        Err(Error::Outside(_, Problem::NotSet)) => {
            return forget(app, one, fetched.or(Some(there))).await;
        }
        Err(Error::Outside(..)) => return Ok(()),
        Err(error) => return Err(error),
    };
    if answer.state == Progress::Gone {
        let now = now_ms();
        if one.doubt_at.is_some_and(|since| now - since >= DOUBT_MS) {
            return forget(app, one, fetched).await;
        }
        // The clock may have been ahead.
        let sql = "update download set doubt_at = min(coalesce(doubt_at, ?2), ?2) where id = ?1";
        app.db.write(move |t| Ok(t.execute(sql, [id, now]).map(drop)?)).await?;
        return Ok(());
    }
    if one.stays {
        return forget(app, one, fetched.or(Some((answer.folder, "shared")))).await;
    }
    // It may have come to its end since it was given up. Then it serves others.
    let is_whole = answer.state == Progress::Done || answer.progress >= 1000;
    if program == Program::Qbittorrent && is_whole && !one.remove_files {
        return forget(app, one, Some((answer.folder, "unused"))).await;
    }
    match program.remove(app, &one.remote, true).await {
        Ok(Removed::Done) => forget(app, one, None).await,
        // TorBox gave us a torrent that the person had already: it stays theirs.
        Ok(Removed::Nothing) if program == Program::Torbox => forget(app, one, None).await,
        Ok(Removed::FilesKept(folder)) => forget(app, one, Some((folder, "shared"))).await,
        Ok(Removed::Nothing) | Err(Error::Outside(..)) => {
            stays_there(app, one, (answer.folder, NOT_REMOVED)).await
        }
        Err(error) => Err(error),
    }
}

/// The program answers, and does not remove this one. Somebody has to know it
/// after a day, or it would be asked for ever.
async fn stays_there(app: &App, one: Followed, kept: (String, &'static str)) -> Result<()> {
    let (id, now) = (one.id, now_ms());
    if one.stuck_at.is_some_and(|since| now - since >= STUCK_MS) {
        return forget(app, one, Some(kept)).await;
    }
    // The clock may have been ahead.
    let sql = "update download set stuck_at = min(coalesce(stuck_at, ?2), ?2) where id = ?1";
    app.db.write(move |t| Ok(t.execute(sql, [id, now]).map(drop)?)).await
}

/// Whether nothing else here uses the same torrent. If something does, this row
/// has nothing more to say.
fn is_free(t: &Transaction, id: i64, program: Program, remote: &str) -> Result<bool> {
    let sql = "select 1 from download where id = ?1 and state = 'leaving'";
    if !t.prepare_cached(sql)?.exists([id])? {
        return Ok(false);
    }
    // A torrent may have two numbers in qBittorrent, "a-b", and a magnet may only
    // tell one of them.
    let is_used = t
        .prepare_cached(
            "select 1 from download where program = ?2 and state <> 'leaving' and (remote_id = ?1
                 or exists (select 1 from json_each(?3) where value <> ''
                     and instr('-' || remote_id || '-', '-' || value || '-') > 0))",
        )?
        .exists(params![
            remote,
            name(program),
            serde_json::to_string(&remote.split('-').collect::<Vec<_>>())?
        ])?;
    if is_used || remote.is_empty() {
        // The number may have come since this one was read.
        let sql = "delete from download where id = ?1 and remote_id = ?2";
        t.prepare_cached(sql)?.execute(params![id, remote])?;
        return Ok(false);
    }
    Ok(true)
}

async fn forget(app: &App, one: Followed, kept: Option<(String, &'static str)>) -> Result<()> {
    if one.program == Program::Torbox && !one.stays {
        let place = torbox_folder(app, &one.remote)?;
        blocking(move || match fs::remove_dir_all(place) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        })
        .await?;
    }
    app.db
        .write(move |t| {
            if let Some((folder, reason)) = kept {
                keep_files(t, &one.title, &folder, reason)?;
            }
            t.prepare_cached("delete from download where id = ?1")?.execute([one.id])?;
            Ok(())
        })
        .await
}

/// The folder of the server where TorBox brought the files, if it is there.
async fn fetched_folder(app: &App, one: &Followed) -> Result<Option<String>> {
    if one.program != Program::Torbox {
        return Ok(None);
    }
    let place = torbox_folder(app, &one.remote)?;
    Ok(tokio::fs::try_exists(&place).await?.then(|| place.to_string_lossy().into_owned()))
}

/// Where the files of TorBox come first. Its name is the number of the torrent,
/// so that it never holds the files of another one.
fn torbox_folder(app: &App, remote: &str) -> Result<PathBuf> {
    let number: u64 = remote.parse().map_err(|_| Error::NotFound)?;
    Ok(app.data_dir.join("downloads").join(number.to_string()))
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    tokio::task::spawn_blocking(work).await.map_err(|_| Error::Interrupted)?
}

// ------------------------------------------------------------- Shelving

/// A whole download, and the folder of the library where its book goes.
#[derive(Clone)]
struct Fetched {
    id: i64,
    program: Program,
    remote: String,
    release: String,
    folder: String,
    library_folder: i64,
    trust: Trust,
}

enum Put {
    Shelved(Shelved),
    /// Chapiton does not see the folder of qBittorrent.
    Nowhere,
    /// The request does not want these files any more.
    Over,
}

async fn shelve(app: &App, task: &Task) -> Result<()> {
    let id = number(task);
    let opened = app.db.write(move |t| open_shelving(t, id)).await?;
    app.jobs.wake();
    let Some((request, fetched)) = opened else { return clean(app, task).await };
    let put = put_away(app, task, &request, &fetched).await;
    if put.is_err() {
        // An error that comes from being stopped says nothing.
        task.stop.check()?;
    }
    let is_strange = match &put {
        Err(Error::Outside(service, problem)) => is_strange(app, *service, *problem).await,
        _ => false,
    };
    app.db.write(move |t| settle_shelving(t, &request, &fetched, put, is_strange)).await?;
    app.jobs.wake();
    clean(app, task).await
}

/// Takes away what a run left in a library when the server died, once no other
/// run of the request does it. The administrator may have changed the folder
/// since, so it looks in each one.
async fn clean(app: &App, task: &Task) -> Result<()> {
    let (id, payload) = (number(task), task.payload.clone());
    let Some((book, folders)) = app.db.read(move |c| left_over(c, id, payload)).await? else {
        return Ok(());
    };
    let mut result = Ok(());
    for folder in folders {
        // The disk of one library may be away.
        result = result.and((app.requests.rules().clean)(app, &book, folder).await);
    }
    result
}

/// The book, and the folders where a run may have left something of it.
fn left_over(
    connection: &Connection,
    id: i64,
    payload: Value,
) -> Result<Option<(Wanted, Vec<i64>)>> {
    let metadata: Option<Metadata> = if payload.is_null() {
        let sql = "select metadata from request where id = ?1 and state <> 'shelving'";
        let book: Option<String> =
            connection.prepare_cached(sql)?.query_row([id], |row| row.get(0)).optional()?;
        book.map(|book| serde_json::from_str(&book)).transpose()?
    } else {
        Some(serde_json::from_value(payload)?)
    };
    let Some(metadata) = metadata else { return Ok(None) };
    let mut statement = connection.prepare_cached("select id from library_folder order by id")?;
    let folders = statement.query_map([], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?;
    Ok(Some((Wanted { metadata, duration_ms: 0 }, folders)))
}

fn open_shelving(t: &Transaction, id: i64) -> Result<Option<(Request, Fetched)>> {
    let Some(request) = open(t, id, State::Shelving)? else { return Ok(None) };
    let mut statement = t.prepare_cached(
        "select id, program, remote_id, release_key, folder, trusted from download
         where request_id = ?1 and state = 'done' order by id desc limit 1",
    )?;
    let mut rows = statement.query([id])?;
    let Some(row) = rows.next()? else {
        go(t, id, State::Searching)?;
        return Ok(None);
    };
    let fetched = Fetched {
        id: row.get(0)?,
        program: program(row, 1)?,
        remote: row.get(2)?,
        release: row.get(3)?,
        folder: row.get(4)?,
        library_folder: 0,
        trust: if row.get(5)? { Trust::Person } else { Trust::Nobody },
    };
    // Somebody added it by hand, or the server stopped just after it was there.
    if let Some(item) = editions::in_library(t, &request.book)? {
        shelved(t, id, fetched.program, item)?;
        return Ok(None);
    }
    let Some(library_folder) = settings::folder(t)? else {
        stop(t, id, "no_folder", &Value::Null)?;
        return Ok(None);
    };
    // It works on it now, for hours maybe: why it had to wait is over.
    let sql = "update request set reason = '', detail = 'null', next_at = null where id = ?1";
    t.prepare_cached(sql)?.execute([id])?;
    Ok(Some((request, Fetched { library_folder, ..fetched })))
}

/// qBittorrent goes on serving the files. TorBox has done its part.
fn shelved(t: &Transaction, id: i64, program: Program, item: i64) -> Result<()> {
    if program == Program::Torbox {
        let_go(t, id, false)?;
    }
    done(t, id, item)
}

async fn put_away(app: &App, task: &Task, request: &Request, fetched: &Fetched) -> Result<Put> {
    let files = fetched.program.files(app, &fetched.remote).await?;
    let source = match fetched.program {
        Program::Qbittorrent => {
            let known = app.db.read(library_folders).await?;
            let (folder, remote) = (fetched.folder.clone(), fetched.remote.clone());
            match blocking(move || Ok(folders::find(&folder, &remote, &files, &known))).await? {
                Some(source) => source,
                None => return Ok(Put::Nowhere),
            }
        }
        Program::Torbox => {
            let place = torbox_folder(app, &fetched.remote)?;
            tokio::fs::create_dir_all(&place).await?;
            let place = tokio::fs::canonicalize(place).await?;
            torbox::fetch(app, &fetched.remote, &files, &place, task).await?;
            place
        }
    };
    // TorBox may have needed hours: only what an administrator says now counts, and
    // the book may be in the library since.
    let id = request.id;
    let now = app.db.write(move |t| open_shelving(t, id)).await?;
    let Some((_, now)) = now.filter(|(_, now)| now.id == fetched.id) else {
        return Ok(Put::Over);
    };
    let shelve = app.requests.rules().shelve;
    let (book, folder) = (&request.book, now.library_folder);
    Ok(Put::Shelved(shelve(app, task, &source, book, folder, now.trust).await?))
}

fn library_folders(connection: &Connection) -> Result<Vec<PathBuf>> {
    let mut statement = connection.prepare_cached("select path from library_folder order by id")?;
    let rows = statement.query_map([], |row| Ok(PathBuf::from(row.get::<_, String>(0)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn settle_shelving(
    t: &Transaction,
    request: &Request,
    fetched: &Fetched,
    put: Result<Put>,
    is_strange: bool,
) -> Result<()> {
    // An administrator may have said something else meanwhile.
    let sql = "select 1 from download where id = ?1 and request_id = ?2 and state = 'done'";
    let is_wanted = t.prepare_cached(sql)?.exists([fetched.id, request.id])?;
    if !is_wanted || open(t, request.id, State::Shelving)?.is_none() {
        return Ok(());
    }
    let (service, problem) = match put {
        Ok(Put::Shelved(Shelved::Done(item))) => {
            return shelved(t, request.id, fetched.program, item);
        }
        Ok(Put::Shelved(Shelved::Refused(reason))) => {
            return next_release(t, request, &fetched.release, reason);
        }
        // It stays where it is. The person who asked does not read the reason.
        Ok(Put::Shelved(Shelved::Doubtful(reason))) => {
            return stop(t, request.id, "to_check", &json!({ "reason": reason }));
        }
        Ok(Put::Over) => return Ok(()),
        // A share that is not mounted yet looks the same as a wrong setup.
        Ok(Put::Nowhere) => {
            let detail = json!({ "path": fetched.folder });
            return disk_trouble(t, request, "folder_not_found", &detail);
        }
        Err(Error::Outside(service, problem)) => (service, problem),
        Err(error) => {
            let is_full = matches!(error, Error::DiskFull);
            let reason = if is_full { "disk_full" } else { "disk_failed" };
            return disk_trouble(t, request, reason, &json!({ "error": error.to_string() }));
        }
    };
    // It is not there any more only if it says so more than once.
    let is_gone = problem == Problem::Gone;
    if problem.is_of_the_release() && !is_gone {
        return next_release(t, request, &fetched.release, &word(problem)?);
    }
    let is_strange = is_gone || is_strange;
    if !is_strange || count_failure(t, request.id, &fetched.release)? < MAX_FAILURES {
        return service_trouble(t, request, &SHELVE, service, problem);
    }
    if fetched.program == Program::Torbox {
        let reason = if is_gone { "gone" } else { "failed" };
        return next_release(t, request, &fetched.release, reason);
    }
    let detail = json!({ "service": service, "path": fetched.folder });
    stop(t, request.id, if is_gone { "gone" } else { "download_failed" }, &detail)
}

/// It is not the fault of the release: it stays, and is tried again for a day.
fn disk_trouble(t: &Transaction, request: &Request, reason: &str, detail: &Value) -> Result<()> {
    if request.failures >= MAX_DISK_FAILURES {
        return stop(t, request.id, reason, detail);
    }
    trouble(t, request, &SHELVE, reason, detail)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_torrent_that_a_private_site_has_is_private() {
        let release = |private, seeders| Release {
            key: "a".to_owned(),
            title: "The Salt Road".to_owned(),
            size: 5000,
            indexer: String::new(),
            indexer_id: 1,
            site_language: String::new(),
            private,
            freeleech: false,
            seeders: Some(seeders),
            age_days: 12,
            info_hash: None,
            link: Link { private, place: Place::Magnet(String::new()) },
        };
        for releases in [
            vec![release(false, 90), release(true, 1), release(false, 100)],
            vec![release(true, 1), release(false, 90)],
        ] {
            let all = one_of_each(releases, &[]);
            assert_eq!((all.len(), all[0].private), (1, true));
        }
        let all = one_of_each(vec![release(false, 1), release(false, 9)], &[]);
        assert_eq!(all[0].seeders, Some(9));
    }

    #[test]
    fn a_search_has_the_words_of_a_name() {
        let queries = |title: &str, author: &str| {
            let authors = vec![author.to_owned()];
            queries(&Metadata { title: title.to_owned(), authors, ..Metadata::default() })
        };
        let expected = [
            ("L'Écume (1/2) : roman", "É. Zola-Petit", vec!["ecume zola petit", "ecume"]),
            ("Tides 2: The Return", "Ada Fields", vec!["tides 2 ada fields", "tides 2"]),
            ("(Un)seen", "", vec!["un seen"]),
            ("K", "O", vec!["k o", "k"]),
        ];
        for (title, author, expected) in expected {
            assert_eq!(queries(title, author), expected, "{title}");
        }
        // A catalogue may name the translator first.
        let authors = ["Zoé Petit - traductrice", "Ada Fields"].map(str::to_owned).into();
        let book = Metadata { title: "Tides".to_owned(), authors, ..Metadata::default() };
        assert_eq!(super::queries(&book), ["tides ada fields", "tides"]);
    }
}
