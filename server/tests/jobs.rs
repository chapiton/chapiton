#![allow(clippy::unwrap_used)]

mod common;

use std::{
    io::{Read, Write},
    net::TcpStream,
    process::{Command, Stdio},
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
        mpsc,
    },
    time::{Duration, Instant},
};

use axum::http::{Method, StatusCode};
use chapiton::{
    Error,
    app::{App, now_ms},
    db::Db,
    jobs::{self, Filter, Kind, Rules, Running, Task},
};
use common::Server;
use rusqlite::{Connection, params, types::FromSql};
use serde_json::{Value, json};
use tokio::sync::Notify;

const HOUR: Duration = Duration::from_secs(3600);
const HOUR_MS: i64 = 3_600_000;

const fn kind(name: &'static str, heavy: bool, run: fn(App, Task) -> Running) -> Kind {
    Kind { name, heavy, timeout: HOUR, attempts: 3, run }
}

/// Attempts follow each other at once, and a job has little time to stop.
fn start(server: &Server, kinds: &[&'static Kind]) {
    start_with_pause(server, kinds, Duration::ZERO);
}

fn start_with_pause(server: &Server, kinds: &[&'static Kind], pause: Duration) {
    let (kinds, grace) = (kinds.to_vec().leak(), Duration::from_millis(30));
    jobs::start_with(&server.app, Rules { kinds, plan: |_| Ok(()), pause, grace });
}

async fn add(server: &Server, kind: &'static Kind, key: &str) -> bool {
    jobs::add(&server.app, kind, key.to_owned(), Value::Null).await.unwrap()
}

async fn one<T: FromSql + Send + 'static>(server: &Server, sql: &'static str) -> T {
    server.app.db.read(move |c| Ok(c.query_row(sql, [], |row| row.get(0))?)).await.unwrap()
}

async fn change(server: &Server, sql: &'static str) {
    server.app.db.write(move |t| Ok(t.execute_batch(sql)?)).await.unwrap();
    server.app.jobs.wake();
}

/// Waits until a condition on the queue is true.
async fn until(server: &Server, sql: &'static str) {
    let start = Instant::now();
    while !one::<bool>(server, sql).await {
        if start.elapsed() > Duration::from_secs(5) {
            let rows =
                "select group_concat(kind || ' ' || key || ' ' || state || ' ' || error) from job";
            panic!("never: {sql}\n{}", one::<String>(server, rows).await);
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}

/// How many run at once, and the most there ever were.
struct Count(AtomicUsize, AtomicUsize);

impl Count {
    const fn new() -> Self {
        Self(AtomicUsize::new(0), AtomicUsize::new(0))
    }

    async fn work(&self) {
        self.1.fetch_max(self.0.fetch_add(1, SeqCst) + 1, SeqCst);
        tokio::time::sleep(Duration::from_millis(1)).await;
        self.0.fetch_sub(1, SeqCst);
    }

    fn most(&self) -> usize {
        self.1.load(SeqCst)
    }
}

#[tokio::test]
async fn one_heavy_job_and_two_light_ones_at_once() {
    static HEAVY: Count = Count::new();
    static LIGHT: Count = Count::new();
    async fn heavy() -> chapiton::Result<()> {
        HEAVY.work().await;
        Ok(())
    }
    async fn light() -> chapiton::Result<()> {
        LIGHT.work().await;
        Ok(())
    }
    // The limit is for the server, not for each kind.
    static KINDS: [Kind; 4] = [
        kind("merge", true, |_, _| Box::pin(heavy())),
        kind("scan", true, |_, _| Box::pin(heavy())),
        kind("photo", false, |_, _| Box::pin(light())),
        kind("details", false, |_, _| Box::pin(light())),
    ];
    let server = Server::start().await;
    start(&server, &[&KINDS[0], &KINDS[1], &KINDS[2], &KINDS[3]]);
    for number in 0..22 {
        for kind in &KINDS {
            assert!(add(&server, kind, &number.to_string()).await);
        }
    }
    until(&server, "select count(*) = 88 from job where state = 'done'").await;
    assert_eq!((HEAVY.most(), LIGHT.most()), (1, 2));
}

#[tokio::test]
async fn the_oldest_that_is_due_comes_first() {
    static SEEN: Mutex<Vec<String>> = Mutex::new(Vec::new());
    static KIND: Kind = kind("one", true, |_, task| {
        Box::pin(async move {
            SEEN.lock().unwrap().push(task.key);
            Ok(())
        })
    });
    let server = Server::start().await;
    let (app, now) = (&server.app, now_ms());
    app.db
        .write(move |t| {
            for (key, run_at) in [("b", 2), ("soon", now + 40), ("later", now + HOUR_MS), ("a", 1)]
            {
                t.execute(
                    "insert into job (kind, key, run_at, created_at) values ('one', ?1, ?2, 0)",
                    params![key, run_at],
                )?;
            }
            Ok(())
        })
        .await
        .unwrap();
    // "soon" starts by itself: nothing wakes the runner up.
    start(&server, &[&KIND]);
    until(&server, "select count(*) = 3 from job where state = 'done'").await;
    assert!(now_ms() >= now + 40);
    assert_eq!(*SEEN.lock().unwrap(), ["a", "b", "soon"]);
}

#[tokio::test]
async fn the_same_job_never_runs_beside_itself() {
    static GO: Notify = Notify::const_new();
    static COUNT: Count = Count::new();
    static KIND: Kind = kind("refresh", false, |_, _| {
        Box::pin(async {
            GO.notified().await;
            COUNT.work().await;
            Ok(())
        })
    });
    let server = Server::start().await;
    start(&server, &[&KIND]);
    assert!(add(&server, &KIND, "1").await);
    until(&server, "select state = 'running' from job").await;
    // Asked again while it runs: once more is needed, but not twice.
    assert!(add(&server, &KIND, "1").await);
    assert!(!add(&server, &KIND, "1").await);
    // Another key takes the second place, so the runner did look at the queue.
    assert!(add(&server, &KIND, "2").await);
    until(&server, "select state = 'running' from job where key = '2'").await;
    let waiting = "select state = 'queued' from job where key = '1' order by id desc limit 1";
    assert!(one::<bool>(&server, waiting).await);
    for done in [
        "select count(*) = 1 from job where state = 'done'",
        "select count(*) = 2 from job where state = 'done'",
        "select count(*) = 3 from job where state = 'done'",
    ] {
        GO.notify_one();
        until(&server, done).await;
    }
}

#[tokio::test]
async fn a_failed_job_is_tried_again_later_and_later_then_given_up() {
    static KIND: Kind = kind("fail", true, |_, task| {
        Box::pin(async move {
            match task.key.as_str() {
                "panic" => panic!("expected by this test"),
                _ => Err(Error::Conflict("the disk is full")),
            }
        })
    });
    let server = Server::start().await;
    start_with_pause(&server, &[&KIND], HOUR);
    add(&server, &KIND, "error").await;
    for (attempt, hours) in [(1, 1), (2, 4)] {
        until(&server, "select state = 'queued' and run_at > created_at from job").await;
        assert_eq!(one::<i64>(&server, "select attempts from job").await, attempt);
        assert_eq!(one::<String>(&server, "select error from job").await, "the disk is full");
        let delay = one::<i64>(&server, "select run_at from job").await - now_ms();
        assert!((hours * HOUR_MS - 5000..=hours * HOUR_MS).contains(&delay), "{delay}");
        change(&server, "update job set run_at = 0, created_at = 0").await;
    }
    until(&server, "select state = 'failed' and attempts = 3 from job").await;

    add(&server, &KIND, "panic").await;
    until(&server, "select error <> '' from job where key = 'panic'").await;
    let error = one::<String>(&server, "select error from job where key = 'panic'").await;
    assert_eq!(error, "a bug in the server: expected by this test");
}

/// A stuck download must not block the queue for ever.
#[tokio::test]
async fn a_job_beyond_its_time_makes_room_for_the_next() {
    static STUCK: Kind = Kind {
        timeout: Duration::from_millis(5),
        ..kind("stuck", true, |_, _| Box::pin(std::future::pending()))
    };
    static NEXT: Kind = kind("next", true, |_, _| Box::pin(async { Ok(()) }));
    // Out of time, but it ended well while it was asked to stop.
    static LATE: Kind = Kind {
        timeout: Duration::from_millis(5),
        ..kind("late", true, |_, task| {
            Box::pin(async move {
                while task.stop.check().is_ok() {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
                Ok(())
            })
        })
    };
    let server = Server::start().await;
    add(&server, &STUCK, "").await;
    add(&server, &NEXT, "").await;
    add(&server, &LATE, "").await;
    start(&server, &[&STUCK, &NEXT, &LATE]);
    until(&server, "select state = 'done' from job where kind = 'next'").await;
    until(&server, "select state = 'done' from job where kind = 'late'").await;
    until(&server, "select state = 'failed' from job where kind = 'stuck'").await;
    let (attempts, error): (i64, String) = server
        .app
        .db
        .read(|c| {
            let sql = "select attempts, error from job where kind = 'stuck'";
            Ok(c.query_row(sql, [], |row| Ok((row.get(0)?, row.get(1)?)))?)
        })
        .await
        .unwrap();
    assert_eq!((attempts, error.as_str()), (3, "it took more than 5 ms"));
}

/// A thread cannot be killed. A disk that no longer answers holds it for ever.
#[tokio::test]
async fn a_thread_that_does_not_end_only_blocks_the_jobs_like_it() {
    static THREADS: Mutex<Vec<mpsc::Sender<()>>> = Mutex::new(Vec::new());
    fn deaf(_: App, task: Task) -> Running {
        Box::pin(async move {
            let (release, released) = mpsc::channel();
            THREADS.lock().unwrap().push(release);
            let work = tokio::task::spawn_blocking(move || {
                let _stop = task.stop;
                let _ = released.recv_timeout(Duration::from_secs(10));
            });
            work.await.map_err(|_| Error::Interrupted)
        })
    }
    const fn stuck(name: &'static str, heavy: bool) -> Kind {
        Kind { timeout: Duration::from_millis(5), attempts: 1, ..kind(name, heavy, deaf) }
    }
    static MERGE: Kind = stuck("merge", true);
    static COVER: Kind = stuck("cover", false);
    static SCAN: Kind = kind("scan", true, |_, _| Box::pin(async { Ok(()) }));
    static PHOTO: Kind = kind("photo", false, |_, _| Box::pin(async { Ok(()) }));
    let server = Server::start().await;
    start(&server, &[&MERGE, &COVER, &SCAN, &PHOTO]);
    add(&server, &MERGE, "").await;
    // They take both light places.
    add(&server, &COVER, "1").await;
    add(&server, &COVER, "2").await;
    until(&server, "select count(*) = 3 from job where state = 'failed'").await;
    for (kind, key) in [(&SCAN, ""), (&COVER, "3"), (&PHOTO, "")] {
        add(&server, kind, key).await;
    }
    until(&server, "select state = 'done' from job where kind = 'photo'").await;
    assert_eq!(one::<i64>(&server, "select count(*) from job where state = 'queued'").await, 2);

    THREADS.lock().unwrap().clear();
    until(&server, "select state = 'done' from job where kind = 'scan'").await;
    until(&server, "select state = 'failed' from job where key = '3'").await;
    THREADS.lock().unwrap().clear();
}

#[tokio::test]
async fn a_stop_gives_the_attempt_back() {
    static OPEN: AtomicBool = AtomicBool::new(false);
    static KIND: Kind = kind("daily", true, |app, task| {
        Box::pin(async move {
            // The next run, as every recurring job does.
            let next = json!("next");
            app.db.write(move |t| jobs::enqueue(t, &KIND, "", &next, 24 * HOUR)).await?;
            tokio::task::spawn_blocking(move || {
                while !OPEN.load(SeqCst) {
                    task.stop.check()?;
                    std::thread::sleep(Duration::from_millis(1));
                }
                Ok(())
            })
            .await
            .map_err(|_| Error::Interrupted)?
        })
    });
    let server = Server::start().await;
    start(&server, &[&KIND]);
    add(&server, &KIND, "").await;
    until(&server, "select count(*) = 2 from job").await;

    let halt = server.app.jobs.halt().await;
    assert!(halt.ended);
    // The two became one, which is due now.
    let row =
        "select count(*) || state || attempts || error || payload || (run_at <= started_at + 5000)
               from job";
    assert_eq!(one::<String>(&server, row).await, "1queued0\"next\"1");
    // Nothing starts before the guard is dropped.
    OPEN.store(true, SeqCst);
    server.app.jobs.wake();
    tokio::time::sleep(Duration::from_millis(5)).await;
    assert_eq!(one::<String>(&server, "select state from job").await, "queued");
    drop(halt);
    until(&server, "select count(*) = 1 from job where state = 'done'").await;
    assert_eq!(one::<i64>(&server, "select count(*) from job where state = 'queued'").await, 1);
}

/// The server stops, or a backup is restored, whatever the runner is doing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_runner_always_gives_way() {
    static KIND: Kind = kind("quick", false, |_, _| Box::pin(async { Ok(()) }));
    let server = Server::start().await;
    change(
        &server,
        "with recursive n (i) as (select 1 union all select i + 1 from n where i < 5000)
         insert into job (kind, key, run_at, created_at) select 'quick', i, 0, 0 from n",
    )
    .await;
    start(&server, &[&KIND]);
    for turn in 0..200 {
        let halt = tokio::time::timeout(Duration::from_secs(2), server.app.jobs.halt()).await;
        let halt = halt.unwrap_or_else(|_| panic!("the runner did not stop, turn {turn}"));
        assert!(halt.ended);
        assert_eq!(
            one::<i64>(&server, "select count(*) from job where state = 'running'").await,
            0
        );
    }
    assert!(one::<bool>(&server, "select count(*) > 0 from job where state = 'done'").await);
}

#[tokio::test]
async fn after_a_crash_nothing_is_lost_and_nothing_loops() {
    static KIND: Kind = kind("work", true, |_, _| Box::pin(async { Ok(()) }));
    let server = Server::start().await;
    change(
        &server,
        "insert into job (id, kind, key, state, attempts, run_at, created_at, payload) values
             (1, 'work', 'first', 'running', 1, 0, 0, '1'),
             (2, 'work', 'last', 'running', 3, 0, 0, '1'),
             (3, 'work', 'twice', 'running', 2, 0, 0, '1'),
             (4, 'work', 'twice', 'queued', 0, 9e15, 0, '2'),
             (5, 'work', 'given up', 'running', 3, 0, 0, '1'),
             (6, 'work', 'given up', 'queued', 0, 9e15, 0, '2'),
             (7, 'from a newer version', '', 'queued', 0, 0, 0, '1'),
             (8, 'from a newer version', '', 'running', 1, 0, 0, '1')",
    )
    .await;
    start_with_pause(&server, &[&KIND], HOUR);
    until(&server, "select count(*) = 0 from job where state = 'running'").await;
    let rows: Vec<String> = server
        .app
        .db
        .read(|c| {
            let sql = "select id || ' ' || state || ' ' || attempts || ' ' || payload || ' '
                           || (run_at > 1e15) from job order by id";
            let mut statement = c.prepare(sql)?;
            let rows = statement.query_map([], |row| row.get(0))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
        .await
        .unwrap();
    // The third one took the place of the fourth with the attempts it had made:
    // a job that crashes the server and plans its next run ends too.
    let expected = [
        "1 queued 1 1 0",
        "2 failed 3 1 0",
        "3 queued 2 2 0",
        "5 failed 3 1 0",
        "6 queued 0 2 1",
        "7 failed 0 1 0",
        "8 failed 1 1 0",
    ];
    assert_eq!(rows, expected);
    let error = one::<String>(&server, "select error from job where id = 2").await;
    assert_eq!(error, "the server stopped while it ran");
    let error = one::<String>(&server, "select error from job where id = 7").await;
    assert_eq!(error, "this version of the server does not know this work");
}

#[tokio::test]
async fn old_jobs_are_forgotten() {
    static KIND: Kind = kind("work", true, |_, _| Box::pin(async { Ok(()) }));
    let server = Server::start().await;
    let insert = |days: i64, state: &'static str| {
        server.app.db.write(move |t| {
            let sql = "insert into job (kind, key, state, run_at, created_at, finished_at)
                       values ('work', ?1, ?2, 0, 0, ?3)";
            Ok(t.execute(sql, params![days.to_string(), state, now_ms() - days * 24 * HOUR_MS])?)
        })
    };
    let kept = "select group_concat(state || key, ' ' order by state, id) from job";
    start(&server, &[&KIND]);
    // At the start, then each time that a job ends.
    for key in ["a", "b"] {
        for (days, state) in [(6, "done"), (8, "done"), (29, "failed"), (31, "failed")] {
            insert(days, state).await.unwrap();
        }
        add(&server, &KIND, key).await;
        until(
            &server,
            "select count(*) = 3 and max(key) >= 'a' from job where state in ('done', 'failed')",
        )
        .await;
        assert_eq!(one::<String>(&server, kept).await, format!("done6 done{key} failed29"));
        change(&server, "delete from job").await;
    }
}

#[tokio::test]
async fn an_administrator_sees_retries_and_cancels_jobs() {
    static KIND: Kind = kind("wait", true, |app, task| {
        Box::pin(async move {
            jobs::report(&app, &task, 250).await?;
            while task.stop.check().is_ok() {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            Err(Error::Interrupted)
        })
    });
    let server = Server::start().await;
    let server = &server;
    let call =
        |method, uri: String| async move { server.call(&server.admin, method, &uri, None).await };
    change(
        server,
        "insert into job (id, kind, key, state, attempts, run_at, created_at, finished_at, payload)
         values (1, 'wait', '1', 'failed', 3, 0, 0, 9e15, '\"private\"'), (2, 'gone', '', 'failed', 3, 0, 0, 9e15, ''),
             (3, 'wait', '3', 'done', 1, 0, 0, 9e15, ''), (4, 'wait', '4', 'queued', 2, 9e15, 0, null, '');",
    )
    .await;
    start(server, &[&KIND]);
    let retry = |id: i64| call(Method::POST, format!("/api/v1/jobs/{id}/retry"));
    assert_eq!(retry(1).await.0, StatusCode::NO_CONTENT);
    until(server, "select progress = 250 from job where id = 1").await;
    // Running, unknown, done, never existed.
    for (id, status) in [(1, 409), (2, 409), (3, 409), (9, 404)] {
        assert_eq!(retry(id).await.0, status, "{id}");
    }
    // It waited for a later attempt.
    assert_eq!(retry(4).await.0, StatusCode::NO_CONTENT);
    let (status, page) = call(Method::GET, "/api/v1/jobs?state=running".to_owned()).await;
    assert_eq!(status, StatusCode::OK);
    let job = &page["jobs"][0];
    assert_eq!(
        (&job["key"], &job["attempts"], &job["progress"]),
        (&json!("1"), &json!(1), &json!(250))
    );
    assert!(page["next"].is_null() && !page.to_string().contains("private"), "{page}");

    let remove = |id: i64| call(Method::DELETE, format!("/api/v1/jobs/{id}"));
    assert_eq!(remove(1).await.0, StatusCode::NO_CONTENT);
    assert_eq!(remove(1).await.0, StatusCode::NOT_FOUND);
    // The place is free again, and the one that waited takes it.
    until(server, "select state = 'running' from job where id = 4").await;
    assert_eq!(remove(4).await.0, StatusCode::NO_CONTENT);
    assert_eq!(remove(3).await.0, StatusCode::NO_CONTENT);
    assert_eq!(one::<i64>(server, "select count(*) from job").await, 1);
}

#[tokio::test]
async fn the_next_backup_is_always_planned() {
    let server = Server::start().await;
    jobs::start(&server.app);
    let planned = "select count(*) = 1 and min(run_at) between unixepoch() * 1000 + 86000000
                       and unixepoch() * 1000 + 86401000
                   from job where kind = 'backup' and state = 'queued'";
    until(&server, planned).await;
    // The clock was ahead when it was written.
    change(&server, "update job set run_at = 4e12").await;
    until(&server, planned).await;
    // Cancelling the one of today keeps the one of tomorrow.
    let set = |t: &rusqlite::Transaction| Ok(t.execute("update job set run_at = 5e12", [])?);
    server.app.db.write(set).await.unwrap();
    let id: i64 = one(&server, "select id from job").await;
    let uri = format!("/api/v1/jobs/{id}");
    let status = server.call(&server.admin, Method::DELETE, &uri, None).await.0;
    assert_eq!(status, StatusCode::NO_CONTENT);
    until(&server, planned).await;
    // One that runs plans the next.
    change(&server, "update job set run_at = 0").await;
    until(&server, "select count(*) = 1 from job where state = 'done'").await;
    until(&server, planned).await;
}

#[tokio::test]
async fn work_that_waits_keeps_the_first_date_and_the_last_words() {
    static WORK: Kind = kind("work", false, |_, _| Box::pin(async { Ok(()) }));
    let server = Server::start().await;
    for (delay, words) in [(HOUR, "one"), (Duration::ZERO, "two"), (HOUR, "three")] {
        let write = |words, delay| {
            server.app.db.write(move |t| jobs::enqueue(t, &WORK, "", &json!(words), delay))
        };
        assert_eq!(write(words, delay).await.unwrap(), words == "one");
    }
    let waits = "select payload || (run_at <= created_at + 60000) || count(*) from job";
    assert_eq!(one::<String>(&server, waits).await, r#""three"11"#);
}

/// The runner looks at the queue each time that something ends or is asked.
#[tokio::test]
async fn a_plan_that_is_there_already_writes_nothing() {
    let server = Server::start().await;
    change(&server, "insert into library (name, created_at) values ('Livres', 0)").await;
    let other = Connection::open(server.dir.path().join("test.db")).unwrap();
    let version =
        || -> i64 { other.pragma_query_value(None, "data_version", |row| row.get(0)).unwrap() };
    let empty = version();
    server.app.db.write(jobs::plan).await.unwrap();
    let planned = version();
    assert_ne!(planned, empty);
    server.app.db.write(jobs::plan).await.unwrap();
    assert_eq!(version(), planned);
}

#[tokio::test]
async fn lists_of_jobs_have_pages_and_walk_an_index() {
    let server = Server::start().await;
    change(
        &server,
        "with recursive n (i) as (select 1 union all select i + 1 from n where i < 120)
         insert into job (kind, key, state, run_at, created_at, finished_at)
         select 'work', i, case i % 4 when 0 then 'queued' when 1 then 'running' when 2 then 'done'
             else 'failed' end, i % 7, i, iif(i % 4 < 2, null, i % 5) from n",
    )
    .await;
    for (state, count) in [("", 120), ("queued", 30), ("running", 30), ("done", 30), ("failed", 30)]
    {
        let base = match state {
            "" => "/api/v1/jobs?limit=7".to_owned(),
            state => format!("/api/v1/jobs?limit=7&state={state}"),
        };
        let (mut seen, mut uri) = (Vec::new(), base.clone());
        loop {
            let (status, page) = server.call(&server.admin, Method::GET, &uri, None).await;
            assert_eq!(status, StatusCode::OK, "{uri}");
            seen.extend(
                page["jobs"].as_array().unwrap().iter().map(|job| job["id"].as_i64().unwrap()),
            );
            let Some(next) = page["next"].as_str() else { break };
            uri = format!("{base}&after={next}");
        }
        assert_eq!(seen.len(), count, "{state}");
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(seen.len(), count, "{state}: a job came twice");
    }
    for uri in ["/api/v1/jobs?state=other", "/api/v1/jobs?after=x"] {
        let status = server.call(&server.admin, Method::GET, uri, None).await.0;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}");
    }

    let filters = [
        (None, "SEARCH job USING INTEGER PRIMARY KEY "),
        (Some(Filter::Queued), "SEARCH job USING INDEX job_next "),
        (Some(Filter::Running), "SEARCH job USING INDEX job_by_state "),
        (Some(Filter::Done), "SEARCH job USING INDEX job_by_state "),
        (Some(Filter::Failed), "SEARCH job USING INDEX job_by_state "),
    ];
    for (filter, expected) in filters {
        let plan: Vec<String> = server
            .app
            .db
            .read(move |c| {
                let mut statement =
                    c.prepare(&format!("explain query plan {}", Filter::sql(filter)))?;
                let rows = statement.query_map(params![0, 0, 50], |row| row.get(3))?;
                Ok(rows.collect::<rusqlite::Result<_>>()?)
            })
            .await
            .unwrap();
        assert!(plan.len() == 1 && plan[0].starts_with(expected), "{filter:?}: {plan:?}");
    }
}

/// `reset-password` writes while the server runs.
#[tokio::test]
async fn a_write_that_reads_first_does_not_fail_because_of_another_program() {
    let server = Server::start().await;
    let path = server.dir.path().join("test.db");
    let insert = "insert into library (name, created_at) values ('', 0)";
    let written = server.app.db.write(move |t| {
        let _: i64 = t.query_row("select count(*) from library", [], |row| row.get(0))?;
        let other = Connection::open(&path)?;
        other.busy_timeout(Duration::ZERO)?;
        let refused = other.execute(insert, []).is_err();
        t.execute(insert, [])?;
        Ok(refused)
    });
    assert!(written.await.unwrap());
}

/// Work on a blocking thread may hold the database for ever.
#[tokio::test]
async fn the_database_closes_whatever_still_holds_it() {
    let server = Server::start().await;
    let db = server.app.db.clone();
    let writes: Vec<_> = (0..50)
        .map(|id| {
            let sql = "insert into library (id, name, created_at) values (?1, '', 0)";
            tokio::spawn({
                let db = db.clone();
                async move { db.write(move |t| Ok(t.execute(sql, [id])?)).await }
            })
        })
        .collect();
    for write in writes {
        write.await.unwrap().unwrap();
    }
    tokio::time::timeout(Duration::from_secs(5), db.close()).await.unwrap();
    db.close().await;
    let refused = db.write(|t| Ok(t.execute("delete from library", [])?)).await;
    assert!(matches!(refused, Err(Error::Interrupted)));
    // The file is complete without its log, even though readers are still open.
    let path = server.dir.path().join("test.db");
    std::fs::copy(&path, server.dir.path().join("copy.db")).unwrap();
    let copy = Connection::open(server.dir.path().join("copy.db")).unwrap();
    let count: i64 = copy.query_row("select count(*) from library", [], |r| r.get(0)).unwrap();
    assert_eq!(count, 50);
}

#[test]
fn the_real_server_stops_at_once_and_cleanly() {
    let dir = tempfile::TempDir::new().unwrap();
    let mut server = Command::new(env!("CARGO_BIN_EXE_chapiton"))
        .env("CHAPITON_DATA", dir.path())
        .env("CHAPITON_LISTEN", "127.0.0.1:0")
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut output = server.stdout.take().unwrap();
    let mut text = String::new();
    while !text.contains("enter this code") {
        let mut part = [0; 1024];
        let size = output.read(&mut part).unwrap();
        assert_ne!(size, 0, "{text}");
        text.push_str(&String::from_utf8_lossy(&part[..size]));
    }
    let address = text.split("address=").nth(1).unwrap().split_whitespace().next().unwrap();
    // A browser keeps its connection open after an answer.
    let mut client = TcpStream::connect(address).unwrap();
    client.write_all(b"GET /healthcheck HTTP/1.1\r\nHost: localhost\r\n\r\n").unwrap();
    assert_ne!(client.read(&mut [0; 1024]).unwrap(), 0);
    let path = dir.path().join("chapiton.db");
    let planned = "select count(*) from job where kind = 'backup' and state = 'queued'";
    let database = Connection::open(&path).unwrap();
    let start = Instant::now();
    while database.query_row(planned, [], |row| row.get::<_, i64>(0)).unwrap() == 0 {
        assert!(start.elapsed() < Duration::from_secs(5), "no backup is planned");
        std::thread::sleep(Duration::from_millis(1));
    }
    drop(database);

    let start = Instant::now();
    let pid = server.id().to_string();
    assert!(Command::new("kill").args(["-TERM", &pid]).status().unwrap().success());
    assert_eq!(server.wait().unwrap().code(), Some(0));
    assert!(start.elapsed() < Duration::from_secs(3), "{:?}", start.elapsed());
    output.read_to_string(&mut text).unwrap();
    assert!(!text.contains("WARN") && !text.contains("ERROR"), "{text}");
    let log = std::fs::metadata(dir.path().join("chapiton.db-wal"));
    assert_eq!(log.map_or(0, |log| log.len()), 0);
    let database = Db::connect(&path).unwrap();
    assert_eq!(database.query_row(planned, [], |row| row.get::<_, i64>(0)).unwrap(), 1);
}
