//! Work that goes on without a client. The queue is in the database.
//!
//! A module declares a `Kind` and adds it to `KINDS`. It never starts a thread
//! or a loop of its own. Work that must happen again and again also has its line
//! in `plan`.
//!
//! The same job may run twice, for example if the power went off just before its
//! end was written: it must be able to start again on what it left behind.

use std::{
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::StatusCode,
    routing::{delete, get, post},
};
use rusqlite::{Connection, OptionalExtension, Row, Transaction, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::mpsc;

use crate::{
    Error, Result,
    app::{App, now_ms},
    backup,
    catalog::MAX_PAGE,
    import, requests, scan,
};

mod runner;

pub use runner::{Jobs, Rules, start, start_with};

/// Every kind of work that the server knows.
pub const KINDS: &[&Kind] = &[
    &backup::DAILY,
    &import::KIND,
    &requests::SEARCH,
    &requests::WATCH,
    &requests::SHELVE,
    &scan::LIBRARY,
    &scan::BOOK,
];

/// Makes sure that the next run of all that happens again and again waits in the
/// queue. Each line is one `enqueue`, with the time between two runs.
///
/// The runner calls it each time that it looks at the queue: after a start, a
/// restore, a cancel, when such a job starts, and at least every few hours. So a
/// date that was written while the clock was ahead is corrected too.
pub fn plan(t: &Transaction) -> Result<()> {
    backup::plan(t)?;
    requests::plan(t)?;
    scan::plan(t)
}

pub type Running = Pin<Box<dyn Future<Output = Result<()>> + Send>>;

pub struct Kind {
    /// Written in the database: never change it.
    pub name: &'static str,
    /// Reads or writes a lot. One heavy job at a time for the whole server.
    pub heavy: bool,
    /// Beyond it the job is stopped, and counts as a failed attempt.
    pub timeout: Duration,
    pub attempts: u32,
    pub run: fn(App, Task) -> Running,
}

/// One job that runs.
#[derive(Clone)]
pub struct Task {
    pub id: i64,
    pub key: String,
    pub payload: Value,
    pub stop: Stop,
}

/// Tells work that blocks a thread to give up: its time is over, somebody
/// cancelled it, or the server stops. Ask it between two files.
///
/// Give a clone to every thread that a job starts, and to nothing else: the job
/// has really ended when the last clone is gone.
#[derive(Clone, Default)]
pub struct Stop {
    told: Arc<AtomicBool>,
    /// Nothing is ever sent. The runner sees when the last one is dropped.
    _alive: Option<mpsc::Sender<()>>,
}

impl Stop {
    pub fn now(&self) {
        self.told.store(true, Ordering::Relaxed);
    }

    pub fn check(&self) -> Result<()> {
        if self.told.load(Ordering::Relaxed) { Err(Error::Interrupted) } else { Ok(()) }
    }
}

/// Adds a job in the same transaction as the change that needs it. Call
/// `app.jobs.wake()` after the commit. `false` if the same one waits already.
pub fn enqueue(
    t: &Transaction,
    kind: &Kind,
    key: &str,
    payload: &Value,
    delay: Duration,
) -> Result<bool> {
    let now = now_ms();
    let (run_at, payload) = (now + delay.as_millis() as i64, payload.to_string());
    let waits = t
        .prepare_cached("select 1 from job where kind = ?1 and key = ?2 and state = 'queued'")?
        .exists([kind.name, key])?;
    if waits {
        // Not an insert with "on conflict": it would take a number, and write,
        // each time that the runner looks at the queue.
        t.prepare_cached(
            "update job set run_at = min(run_at, ?3), payload = ?4
             where kind = ?1 and key = ?2 and state = 'queued' and (?3 < run_at or ?4 <> payload)",
        )?
        .execute(params![kind.name, key, run_at, payload])?;
    } else {
        t.prepare_cached(
            "insert into job (kind, key, payload, run_at, created_at) values (?1, ?2, ?3, ?4, ?5)",
        )?
        .execute(params![kind.name, key, payload, run_at, now])?;
    }
    Ok(!waits)
}

/// Adds a job that runs as soon as possible.
pub async fn add(app: &App, kind: &'static Kind, key: String, payload: Value) -> Result<bool> {
    let added = app.db.write(move |t| enqueue(t, kind, &key, &payload, Duration::ZERO)).await?;
    app.jobs.wake();
    Ok(added)
}

/// Says how far a job is, from 0 to 1000. Not for each file: a few times per
/// second at most.
pub async fn report(app: &App, task: &Task, progress: u16) -> Result<()> {
    let (id, progress) = (task.id, progress.min(1000));
    let sql = "update job set progress = ?2 where id = ?1 and state = 'running'";
    app.db.write(move |t| Ok(t.execute(sql, (id, progress))?)).await?;
    Ok(())
}

pub fn admin_routes() -> Router<App> {
    Router::new()
        .route("/jobs", get(list))
        .route("/jobs/{id}", delete(remove))
        .route("/jobs/{id}/retry", post(retry))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Filter {
    Queued,
    Running,
    Done,
    Failed,
}

macro_rules! list_sql {
    ($rest:literal) => {
        concat!(
            "select id, kind, key, state, attempts, run_at, created_at, started_at, finished_at,
                 progress, error from job ",
            $rest,
            " limit ?3"
        )
    };
}

impl Filter {
    /// Continues after the job `?2`, whose date is `?1`. Each one walks an index.
    pub const fn sql(filter: Option<Self>) -> &'static str {
        match filter {
            None => list_sql!("where id < ?2 order by id desc"),
            // The next one to run first.
            Some(Self::Queued) => {
                list_sql!(
                    "indexed by job_next where state = 'queued' and (run_at, id) > (?1, ?2) order by run_at, id"
                )
            }
            Some(Self::Running) => {
                list_sql!("where state = 'running' and finished_at is null and id > ?2 order by id")
            }
            Some(Self::Done) => list_sql!(
                "where state = 'done' and (finished_at, id) < (?1, ?2) order by finished_at desc, id desc"
            ),
            Some(Self::Failed) => list_sql!(
                "where state = 'failed' and (finished_at, id) < (?1, ?2)
                 order by finished_at desc, id desc"
            ),
        }
    }

    const fn start(filter: Option<Self>) -> (i64, i64) {
        match filter {
            Some(Self::Queued | Self::Running) => (i64::MIN, i64::MIN),
            _ => (i64::MAX, i64::MAX),
        }
    }
}

/// The payload is left out: it may hold a private address.
#[derive(Debug, Serialize)]
struct Job {
    id: i64,
    kind: String,
    key: String,
    state: String,
    attempts: u32,
    run_at: i64,
    created_at: i64,
    started_at: Option<i64>,
    finished_at: Option<i64>,
    progress: u16,
    error: String,
}

impl Job {
    fn read(row: &Row) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get(0)?,
            kind: row.get(1)?,
            key: row.get(2)?,
            state: row.get(3)?,
            attempts: row.get(4)?,
            run_at: row.get(5)?,
            created_at: row.get(6)?,
            started_at: row.get(7)?,
            finished_at: row.get(8)?,
            progress: row.get(9)?,
            error: row.get(10)?,
        })
    }
}

#[derive(Debug, Serialize)]
struct Page {
    jobs: Vec<Job>,
    next: Option<String>,
}

#[derive(Deserialize)]
struct PageQuery {
    state: Option<Filter>,
    after: Option<String>,
    limit: Option<u32>,
}

async fn list(State(app): State<App>, Query(query): Query<PageQuery>) -> Result<Json<Page>> {
    app.db.read(move |connection| page(connection, &query)).await.map(Json)
}

fn page(connection: &Connection, query: &PageQuery) -> Result<Page> {
    let (date, id) = match &query.after {
        Some(cursor) => cursor
            .split_once(':')
            .and_then(|(id, date)| Some((date.parse().ok()?, id.parse().ok()?)))
            .ok_or(Error::BadRequest("invalid cursor"))?,
        None => Filter::start(query.state),
    };
    let limit = query.limit.unwrap_or(50).clamp(1, MAX_PAGE) as usize;
    let mut statement = connection.prepare_cached(Filter::sql(query.state))?;
    // One more row than asked for tells whether there is a next page.
    let rows = statement.query_map(params![date, id, limit as i64 + 1], Job::read)?;
    let mut jobs = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    let more = jobs.len() > limit;
    jobs.truncate(limit);
    let next = jobs.last().filter(|_| more).map(|job| {
        let date =
            if query.state == Some(Filter::Queued) { Some(job.run_at) } else { job.finished_at };
        format!("{}:{}", job.id, date.unwrap_or_default())
    });
    Ok(Page { jobs, next })
}

/// Runs a failed job again, or one that waits, without more delay.
async fn retry(State(app): State<App>, Path(id): Path<i64>) -> Result<StatusCode> {
    let jobs = app.jobs.clone();
    app.db
        .write(move |t| {
            let (kind, state): (String, String) = t
                .query_row("select kind, state from job where id = ?1", [id], |row| {
                    Ok((row.get(0)?, row.get(1)?))
                })
                .optional()?
                .ok_or(Error::NotFound)?;
            if !matches!(state.as_str(), "failed" | "queued") {
                return Err(Error::Conflict("this job did not fail"));
            }
            if jobs.kind(&kind).is_none() {
                return Err(Error::Conflict("this version of the server does not know this work"));
            }
            t.execute("update job set attempts = 0 where id = ?1", [id])?;
            runner::requeue(t, id, now_ms())
        })
        .await?;
    app.jobs.wake();
    Ok(StatusCode::NO_CONTENT)
}

/// Takes a job off the list, and stops it if it runs.
async fn remove(State(app): State<App>, Path(id): Path<i64>) -> Result<StatusCode> {
    let running = app
        .db
        .write(move |t| {
            let sql = "delete from job where id = ?1 returning state = 'running'";
            t.query_row(sql, [id], |row| row.get(0)).optional()?.ok_or(Error::NotFound)
        })
        .await?;
    app.jobs.wake();
    if running {
        app.jobs.cancel(id).await;
    }
    Ok(StatusCode::NO_CONTENT)
}
