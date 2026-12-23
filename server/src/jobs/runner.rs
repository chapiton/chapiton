//! Runs the jobs that are due, the oldest first, and writes how each one ended.
//!
//! Only this module writes the state "running", and only for a job that is in
//! `active`. When it finds another one, the server stopped while it ran.

use std::{
    collections::HashMap,
    sync::{Arc, OnceLock, atomic::Ordering},
    time::Duration,
};

use rusqlite::{OptionalExtension, Transaction, params};
use tokio::{
    sync::{Mutex, Notify, OwnedMutexGuard, mpsc, oneshot, watch},
    task::JoinError,
    time::{sleep, timeout},
};

use super::{KINDS, Kind, Stop, Task, plan};
use crate::{
    Result,
    app::{App, now_ms},
};

/// Beside the heavy one.
const LIGHT: usize = 2;
const LONGEST_PAUSE: Duration = Duration::from_secs(6 * 60 * 60);
/// The clock of a small machine may be corrected after the start, and a job
/// that seemed far away is then already late.
const LONGEST_SLEEP: Duration = LONGEST_PAUSE;
const DAY_MS: i64 = 24 * 60 * 60 * 1000;
const KEEP_DONE_MS: i64 = 7 * DAY_MS;
const KEEP_FAILED_MS: i64 = 30 * DAY_MS;

/// The tests change them, because they cannot wait.
pub struct Rules {
    pub kinds: &'static [&'static Kind],
    /// Adds the next run of what happens again and again.
    pub plan: fn(&Transaction) -> Result<()>,
    /// Before the second attempt. It is four times longer before each next one.
    pub pause: Duration,
    /// What a job has to end by itself, once it was told to stop.
    pub grace: Duration,
}

impl Default for Rules {
    fn default() -> Self {
        Self { kinds: KINDS, plan, pause: Duration::from_secs(60), grace: Duration::from_secs(3) }
    }
}

/// Speaks to the runner. Cheap to clone.
#[derive(Clone, Default)]
pub struct Jobs(Arc<Shared>);

#[derive(Default)]
struct Shared {
    rules: OnceLock<Rules>,
    /// There may be something new to start.
    wake: Notify,
    active: watch::Sender<HashMap<i64, Active>>,
    /// Belongs to the runner, except while somebody needs it to stay still.
    turn: Arc<Mutex<()>>,
    /// Asks the runner for `turn`.
    give_way: Notify,
}

/// A job from its start until nothing of it is left, which may be long after
/// its end was written in the database.
struct Active {
    kind: &'static Kind,
    key: String,
    stop: Option<oneshot::Sender<()>>,
    /// It was told to stop, and a thread goes on.
    stuck: bool,
}

/// No job starts while this lives.
pub struct Halt {
    _turn: OwnedMutexGuard<()>,
    /// `false` if a job did not stop. It is back in the queue all the same.
    pub ended: bool,
}

impl Jobs {
    /// Wakes the runner up when there is something new to do.
    pub fn wake(&self) {
        self.0.wake.notify_one();
    }

    /// Stops every job. They go back to the queue without losing an attempt.
    pub async fn halt(&self) -> Halt {
        // Waits for its turn before it asks for it: the runner takes the next one
        // as soon as it gave this one back.
        let (turn, ()) = tokio::join!(
            biased;
            Arc::clone(&self.0.turn).lock_owned(),
            async { self.0.give_way.notify_one() },
        );
        self.0.active.send_modify(|active| active.values_mut().for_each(Active::stop));
        // The time to write in the database comes on top.
        let limit = self.rules().grace + Duration::from_secs(1);
        let mut active = self.0.active.subscribe();
        let ended = timeout(limit, active.wait_for(HashMap::is_empty)).await.is_ok();
        Halt { _turn: turn, ended }
    }

    /// Stops a job whose row, just removed, said that it runs.
    pub(super) async fn cancel(&self, id: i64) {
        // The runner writes "running" just before it fills `active`.
        let mut active = self.0.active.subscribe();
        let known = active.wait_for(|active| active.contains_key(&id));
        let _ = timeout(Duration::from_secs(1), known).await.map(drop);
        self.0.active.send_modify(|active| {
            if let Some(job) = active.get_mut(&id) {
                job.stop();
            }
        });
    }

    pub(super) fn kind(&self, name: &str) -> Option<&'static Kind> {
        self.rules().kinds.iter().find(|kind| kind.name == name).copied()
    }

    fn rules(&self) -> &Rules {
        self.0.rules.get_or_init(Rules::default)
    }

    /// The kinds that have a place now.
    ///
    /// A heavy job that never ends keeps the only heavy place: a second one
    /// beside it is what the limit forbids. A light one gives its place back,
    /// but blocks its own kind, or such jobs would take every thread in the end.
    fn free(&self) -> Vec<&'static Kind> {
        let active = self.0.active.borrow();
        let heavy = active.values().any(|job| job.kind.heavy);
        let light = active.values().filter(|job| !job.kind.heavy && !job.stuck).count();
        let free = |kind: &&'static Kind| {
            let stuck = active.values().any(|job| job.stuck && job.kind.name == kind.name);
            if kind.heavy { !heavy } else { light < LIGHT && !stuck }
        };
        self.rules().kinds.iter().copied().filter(free).collect()
    }

    fn busy(&self) -> Vec<(i64, &'static str, String)> {
        let active = self.0.active.borrow();
        active.iter().map(|(id, job)| (*id, job.kind.name, job.key.clone())).collect()
    }
}

impl Active {
    fn stop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
    }
}

/// Called once, when the server starts.
pub fn start(app: &App) {
    start_with(app, Rules::default());
}

pub fn start_with(app: &App, rules: Rules) {
    let _ = app.jobs.0.rules.set(rules);
    tokio::spawn(run(app.clone()));
}

async fn run(app: App) {
    let jobs = &app.jobs.0;
    loop {
        let turn = jobs.turn.lock().await;
        // A restore may have replaced the queue meanwhile.
        let mut recovered = false;
        loop {
            let delay = match start_one(&app, &mut recovered).await {
                Ok(delay) => delay,
                Err(error) => {
                    tracing::error!(%error, "cannot read the queue of jobs");
                    app.jobs.rules().pause
                }
            };
            tokio::select! {
                biased;
                () = jobs.give_way.notified() => break,
                () = jobs.wake.notified() => {}
                () = sleep(delay) => {}
            }
        }
        drop(turn);
    }
}

/// Starts one job if one may start now. Returns how long to wait for the next.
async fn start_one(app: &App, recovered: &mut bool) -> Result<Duration> {
    if !*recovered {
        recover(app).await?;
        *recovered = true;
    }
    match claim(app).await? {
        Next::Start { id, kind, key, payload } => {
            launch(app, id, kind, key, &payload);
            Ok(Duration::ZERO)
        }
        Next::Wait(delay) => Ok(delay.min(LONGEST_SLEEP)),
    }
}

/// Deals with what the last run of the server left behind.
async fn recover(app: &App) -> Result<()> {
    let jobs = app.jobs.clone();
    let names: Vec<_> = jobs.rules().kinds.iter().map(|kind| kind.name).collect();
    let names = serde_json::to_string(&names)?;
    app.db
        .write(move |t| {
            t.execute(
                "update job set state = 'failed', finished_at = ?1,
                     error = 'this version of the server does not know this work'
                 where state in ('queued', 'running')
                     and kind not in (select value from json_each(?2))",
                params![now_ms(), names],
            )?;
            let mut statement = t.prepare("select id, kind from job where state = 'running'")?;
            let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
            for (id, kind) in rows.collect::<rusqlite::Result<Vec<(i64, String)>>>()? {
                let active = jobs.0.active.borrow().contains_key(&id);
                if let Some(kind) = jobs.kind(&kind).filter(|_| !active) {
                    let outcome = Outcome::Failed("the server stopped while it ran".to_owned());
                    settle(t, id, kind, &outcome, jobs.rules().pause)?;
                }
            }
            forget(t)
        })
        .await
}

enum Next {
    Start { id: i64, kind: &'static Kind, key: String, payload: String },
    Wait(Duration),
}

/// Marks the oldest job that may start as running. The attempt is counted
/// before it starts: a job that crashes the server does not do it for ever.
async fn claim(app: &App) -> Result<Next> {
    // Only this task adds to them: what changes meanwhile makes more room, and
    // wakes the runner up.
    let (free, busy, plan) = (app.jobs.free(), app.jobs.busy(), app.jobs.rules().plan);
    app.db
        .write(move |t| {
            plan(t)?;
            let now = now_ms();
            if let Some((id, kind)) = oldest(t, now, free, &busy)? {
                let (key, payload) = t
                    .prepare_cached(
                        "update job set state = 'running', attempts = attempts + 1,
                             started_at = ?2, finished_at = null, progress = 0
                         where id = ?1 returning key, payload",
                    )?
                    .query_row([id, now], |row| Ok((row.get(0)?, row.get(1)?)))?;
                return Ok(Next::Start { id, kind, key, payload });
            }
            // A job that is due waits for the end of another one, not for a date.
            let next: Option<i64> = t
                .prepare_cached(
                    "select min(run_at) from job indexed by job_next
                     where state = 'queued' and run_at > ?1",
                )?
                .query_row([now], |row| row.get(0))?;
            let delay = next.map(|at| Duration::from_millis(at.abs_diff(now)));
            Ok(Next::Wait(delay.unwrap_or(LONGEST_SLEEP)))
        })
        .await
}

fn oldest(
    t: &Transaction,
    now: i64,
    mut free: Vec<&'static Kind>,
    busy: &[(i64, &str, String)],
) -> Result<Option<(i64, &'static Kind)>> {
    // Without this, looking for a light job would walk over all the heavy ones
    // that wait, each time.
    let mut waits = t.prepare_cached(
        "select 1 from job indexed by job_waiting
         where state = 'queued' and kind = ?1 and run_at <= ?2 limit 1",
    )?;
    let mut waiting = Vec::with_capacity(free.len());
    for kind in free.drain(..) {
        if waits.exists(params![kind.name, now])? {
            waiting.push(kind);
        }
    }
    if waiting.is_empty() {
        return Ok(None);
    }
    let mut statement = t.prepare_cached(
        "select id, kind, key from job indexed by job_next
         where state = 'queued' and run_at <= ?1 order by run_at, id",
    )?;
    let mut rows = statement.query([now])?;
    while let Some(row) = rows.next()? {
        let (id, name, key): (i64, String, String) = (row.get(0)?, row.get(1)?, row.get(2)?);
        // SQLite may give the number of a removed job to a new one.
        let taken = busy.iter().any(|busy| busy.0 == id || (busy.1 == name && busy.2 == key));
        if let Some(kind) = waiting.iter().find(|kind| kind.name == name && !taken) {
            return Ok(Some((id, kind)));
        }
    }
    Ok(None)
}

fn launch(app: &App, id: i64, kind: &'static Kind, key: String, payload: &str) {
    let (stop, told) = oneshot::channel();
    let (alive, threads) = mpsc::channel(1);
    let job = Active { kind, key: key.clone(), stop: Some(stop), stuck: false };
    app.jobs.0.active.send_modify(|active| {
        active.insert(id, job);
    });
    let payload = serde_json::from_str(payload).unwrap_or_default();
    let stop = Stop { told: Arc::default(), _alive: Some(alive) };
    tokio::spawn(follow(app.clone(), kind, Task { id, key, payload, stop }, told, threads));
}

enum Outcome {
    Done,
    /// It did not end, and it is not its fault.
    Again,
    Failed(String),
}

impl Outcome {
    fn of(ended: std::result::Result<Result<()>, JoinError>) -> Self {
        match ended {
            Ok(Ok(())) => Self::Done,
            Ok(Err(error)) => Self::Failed(error.to_string()),
            Err(error) => Self::Failed(panic_message(error)),
        }
    }
}

fn panic_message(error: JoinError) -> String {
    let Ok(panic) = error.try_into_panic() else {
        return "it was interrupted".to_owned();
    };
    let message = panic.downcast_ref::<&str>().copied();
    let message = message.or_else(|| panic.downcast_ref::<String>().map(String::as_str));
    format!("a bug in the server: {}", message.unwrap_or("no message"))
}

/// Watches one job from its start until nothing of it is left.
async fn follow(
    app: App,
    kind: &'static Kind,
    task: Task,
    told: oneshot::Receiver<()>,
    mut threads: mpsc::Receiver<()>,
) {
    let grace = app.jobs.rules().grace;
    let (id, key) = (task.id, task.key.clone());
    // Not a clone of `Stop`, which would count as a thread of the job.
    let stop = Arc::clone(&task.stop.told);
    tracing::debug!(id, kind = kind.name, key, "a job starts");

    let context = app.clone();
    let mut work = tokio::spawn(async move { (kind.run)(context, task).await });
    let ended = tokio::select! {
        ended = &mut work => Ok(ended),
        () = sleep(kind.timeout) => {
            Err(Outcome::Failed(format!("it took more than {}", in_words(kind.timeout))))
        }
        _ = told => Err(Outcome::Again),
    };
    let outcome = match ended {
        Ok(ended) => Outcome::of(ended),
        Err(reason) => {
            stop.store(true, Ordering::Relaxed);
            let ended = timeout(grace, &mut work).await;
            work.abort();
            // It may have done its work at the last moment.
            if matches!(ended, Ok(Ok(Ok(())))) { Outcome::Done } else { reason }
        }
    };
    if let Outcome::Failed(error) = &outcome {
        tracing::warn!(id, kind = kind.name, key, error, "a job failed");
    }
    write_end(&app, id, kind, outcome).await;

    if timeout(grace, threads.recv()).await.is_err() {
        tracing::error!(
            id,
            kind = kind.name,
            key,
            heavy = kind.heavy,
            "a job was stopped but a part of it does not end. Until then no other job like it can \
             start, and no heavy job at all if it is heavy. If it lasts, restart the server"
        );
        app.jobs.0.active.send_modify(|active| {
            if let Some(job) = active.get_mut(&id) {
                job.stuck = true;
            }
        });
        app.jobs.wake();
        threads.recv().await;
        tracing::info!(id, kind = kind.name, key, "the job that did not end has ended");
    }
    app.jobs.0.active.send_modify(|active| {
        active.remove(&id);
    });
    app.jobs.wake();
}

/// Tries until it is written: the disk may be full for a while.
async fn write_end(app: &App, id: i64, kind: &'static Kind, outcome: Outcome) {
    let pause = app.jobs.rules().pause;
    let outcome = Arc::new(outcome);
    loop {
        let outcome = Arc::clone(&outcome);
        let written = app.db.write(move |t| {
            settle(t, id, kind, &outcome, pause)?;
            forget(t)
        });
        match written.await {
            Ok(()) => return,
            Err(error) => tracing::error!(id, %error, "cannot write how a job ended"),
        }
        sleep(pause).await;
    }
}

/// Writes how an attempt ended. Nothing happens if the job was removed.
fn settle(t: &Transaction, id: i64, kind: &Kind, outcome: &Outcome, pause: Duration) -> Result<()> {
    let now = now_ms();
    let attempts = t
        .prepare_cached("select attempts from job where id = ?1 and state = 'running'")?
        .query_row([id], |row| row.get::<_, u32>(0))
        .optional()?;
    let Some(attempts) = attempts else { return Ok(()) };
    match outcome {
        Outcome::Done => {
            t.prepare_cached(
                "update job set state = 'done', finished_at = ?2, progress = 1000, error = ''
                 where id = ?1",
            )?
            .execute([id, now])?;
        }
        Outcome::Again => {
            t.execute("update job set attempts = attempts - 1 where id = ?1", [id])?;
            requeue(t, id, now)?;
        }
        Outcome::Failed(error) => {
            let error: String = error.chars().take(500).collect();
            t.execute("update job set error = ?2 where id = ?1", params![id, error])?;
            if attempts < kind.attempts {
                let longer = 4_u32.saturating_pow(attempts.saturating_sub(1));
                let pause = pause.saturating_mul(longer).min(LONGEST_PAUSE);
                requeue(t, id, now + pause.as_millis() as i64)?;
            } else {
                let sql = "update job set state = 'failed', finished_at = ?2 where id = ?1";
                t.execute(sql, [id, now])?;
            }
        }
    }
    Ok(())
}

/// Puts a job back in the queue.
///
/// The same one may have been asked for since it started: two cannot wait, so
/// they become one. It keeps the attempts already made, or work that crashes the
/// server and plans its next run would never be given up.
pub(super) fn requeue(t: &Transaction, id: i64, run_at: i64) -> Result<()> {
    let twin: Option<(i64, String)> = t
        .prepare_cached(
            "delete from job indexed by job_waiting where state = 'queued' and id <> ?1
                 and (kind, key) = (select kind, key from job where id = ?1)
             returning run_at, payload",
        )?
        .query_row([id], |row| Ok((row.get(0)?, row.get(1)?)))
        .optional()?;
    let (sooner, payload) = twin.unzip();
    t.prepare_cached(
        "update job set state = 'queued', run_at = ?2, payload = coalesce(?3, payload),
             finished_at = null, progress = 0
         where id = ?1",
    )?
    .execute(params![id, sooner.unwrap_or(run_at).min(run_at), payload])?;
    Ok(())
}

fn forget(t: &Transaction) -> Result<()> {
    let sql = "delete from job where state = ?1 and finished_at < ?2";
    for (state, kept) in [("done", KEEP_DONE_MS), ("failed", KEEP_FAILED_MS)] {
        t.prepare_cached(sql)?.execute(params![state, now_ms() - kept])?;
    }
    Ok(())
}

fn in_words(time: Duration) -> String {
    match time.as_secs() {
        0 => format!("{} ms", time.as_millis()),
        seconds @ 1..120 => format!("{seconds} s"),
        seconds @ 120..7200 => format!("{} min", seconds / 60),
        seconds => format!("{} h", seconds / 3600),
    }
}
