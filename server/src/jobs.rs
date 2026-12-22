//! Work that goes on without a client. The queue is in the database.
//!
//! A module declares a `Kind` and adds it to `KINDS`. It never starts a thread
//! or a loop of its own.

use std::{
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use axum::Router;
use rusqlite::{Transaction, params};
use serde_json::Value;
use tokio::sync::Notify;

use crate::{
    Error, Result,
    app::{App, now_ms},
    import, scan,
};

/// Every kind of work that the server knows.
pub const KINDS: &[&Kind] = &[&import::KIND, &scan::LIBRARY, &scan::BOOK];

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
#[derive(Clone, Default)]
pub struct Stop(Arc<AtomicBool>);

impl Stop {
    pub fn now(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    pub fn check(&self) -> Result<()> {
        if self.0.load(Ordering::Relaxed) { Err(Error::Interrupted) } else { Ok(()) }
    }
}

/// Wakes the runner up when there is something new to do.
#[derive(Clone, Default)]
pub struct Jobs {
    wake: Arc<Notify>,
}

impl Jobs {
    pub fn wake(&self) {
        self.wake.notify_one();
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
    let added = t
        .prepare_cached(
            "insert into job (kind, key, payload, run_at, created_at) values (?1, ?2, ?3, ?4, ?5)
             on conflict (kind, key) where state = 'queued'
             do update set run_at = min(run_at, excluded.run_at), payload = excluded.payload
             returning created_at = ?5 and attempts = 0",
        )?
        .query_row(
            params![kind.name, key, payload.to_string(), now + delay.as_millis() as i64, now],
            |row| row.get(0),
        )?;
    Ok(added)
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
    let sql = "update job set progress = ?2 where id = ?1";
    app.db.write(move |t| Ok(t.execute(sql, (id, progress))?)).await?;
    Ok(())
}

pub fn admin_routes() -> Router<App> {
    Router::new()
}
