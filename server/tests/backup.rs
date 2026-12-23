#![allow(clippy::unwrap_used)]

mod common;

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicI64, Ordering::SeqCst},
        mpsc,
    },
    time::Duration,
};

use axum::{
    body::{Body, Bytes},
    http::{Method, Request, StatusCode},
};
use chapiton::{
    Error,
    accounts::{self, Role},
    backup::{self, DAILY},
    db::{self, Db},
    http,
    jobs::{self, Kind, Rules, Stop, Task},
    metadata::{self, Metadata, Volume},
};
use common::{Answer, LISTENER, NUMBERED, Server, one_of_each};
use futures_util::{FutureExt, StreamExt};
use rusqlite::{Connection, types::FromSql, types::Value as Cell};
use serde_json::{Value, json};
use tokio::sync::Notify;
use tower::ServiceExt;

/// A name that the server could give, for a file that comes from elsewhere.
const BROUGHT: &str = "chapiton-20260102-030405.db";

/// A library with three books, one of each thing that hangs on them.
async fn library() -> Server {
    let server = Server::start().await;
    let filled = server.app.db.write(|t| {
        t.execute_batch(
            "insert into library (id, name, created_at) values (1, 'Livres', 0);
             insert into library_folder (id, library_id, path) values (1, 1, '/books');",
        )?;
        for (id, title) in [(1, "Le Phare"), (2, "La Dune"), (3, "Le Givre")] {
            t.execute(
                "insert into item (id, library_id, folder_id, path, title, sort_title, added_at)
                 values (?1, 1, 1, 'Zoé Dupont/' || ?1, '', '', 0)",
                [id],
            )?;
            let book = Metadata {
                title: title.to_owned(),
                authors: vec!["Zoé Dupont".to_owned()],
                series: vec![Volume { name: "Saisons".to_owned(), number: id.to_string() }],
                ..Metadata::default()
            };
            metadata::write(t, id, &book)?;
        }
        t.execute_batch(
            "insert into file (item_id, position, path, size, modified_at, start_ms, duration_ms, mime)
                 select id, 0, path || '/1.mp3', 5, 0, 0, 1000, 'audio/mpeg' from item;
             insert into chapter select id, 0, 'Un' from item;
             insert into bookmark (user_id, item_id, position_ms, created_at) values (2, 1, 5, 0);
             insert into progress values (2, 1, 5, 1, 1, null, 0);",
        )?;
        Ok(())
    });
    filled.await.unwrap();
    server
}

async fn change(server: &Server, sql: &'static str) {
    server.app.db.write(move |t| Ok(t.execute_batch(sql)?)).await.unwrap();
}

async fn one<T: FromSql + Send + 'static>(server: &Server, sql: &'static str) -> T {
    server.app.db.read(move |c| Ok(c.query_row(sql, [], |row| row.get(0))?)).await.unwrap()
}

async fn until(server: &Server, sql: &'static str) {
    let wait = async {
        while !one::<bool>(server, sql).await {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(5), wait).await.expect(sql);
}

async fn admin(server: &Server, method: Method, uri: &str) -> (StatusCode, Value) {
    server.call(&server.admin, method, uri, None).await
}

async fn back_up(server: &Server) -> String {
    let (status, backup) = admin(server, Method::POST, "/api/v1/backups").await;
    assert_eq!(status, StatusCode::CREATED, "{backup}");
    backup["name"].as_str().unwrap().to_owned()
}

async fn restore(server: &Server, name: &str) -> (StatusCode, Value) {
    admin(server, Method::POST, &format!("/api/v1/backups/{name}/restore")).await
}

/// Sends a file, as the administrator.
async fn put(server: &Server, name: &str, body: impl Into<Body>) -> (StatusCode, Value) {
    let request = Request::put(format!("/api/v1/backups/{name}"))
        .header("authorization", format!("Bearer {}", server.admin))
        .body(body.into())
        .unwrap();
    let answer = send(server, request).await;
    (answer.status, answer.json())
}

async fn send(server: &Server, request: Request<Body>) -> Answer {
    let router = http::router(server.app.clone(), Vec::new());
    let (parts, body) = router.oneshot(request).await.unwrap().into_parts();
    let body = axum::body::to_bytes(body, usize::MAX).await.unwrap();
    Answer { status: parts.status, headers: parts.headers, body }
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

async fn daily(server: &Server) -> chapiton::Result<()> {
    let task = Task { id: 0, key: String::new(), payload: Value::Null, stop: Stop::default() };
    (DAILY.run)(server.app.clone(), task).await
}

fn folder(server: &Server) -> PathBuf {
    server.dir.path().join("backups")
}

/// The names of the files in the folder of the backups.
fn files(server: &Server) -> Vec<String> {
    let entries = fs::read_dir(folder(server)).unwrap();
    let mut names: Vec<_> =
        entries.map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
    names.sort();
    names
}

/// Every row, except what a backup leaves out.
fn content(database: &Connection) -> Vec<String> {
    let sql = "select name from pragma_table_list where schema = 'main'
                   and type in ('table', 'shadow') and name not glob 'sqlite_*'
                   and name not in ('session', 'job') order by name";
    let mut tables = database.prepare(sql).unwrap();
    let tables = tables.query_map([], |row| row.get::<_, String>(0)).unwrap();
    let mut content = Vec::new();
    for table in tables {
        let table = table.unwrap();
        let mut statement = database.prepare(&format!("select * from [{table}]")).unwrap();
        let count = statement.column_count();
        let rows = statement.query_map([], |row| {
            let cells = (0..count).map(|index| row.get::<_, Cell>(index));
            Ok(format!("{table} {:?}", cells.collect::<rusqlite::Result<Vec<_>>>()?))
        });
        content.extend(rows.unwrap().map(Result::unwrap));
    }
    content
}

async fn content_of(server: &Server) -> Vec<String> {
    server.app.db.read(|connection| Ok(content(connection))).await.unwrap()
}

/// Changes a copy of this backup, and returns its bytes.
fn forged(server: &Server, name: &str, sql: &str) -> Vec<u8> {
    let path = server.dir.path().join("forged.db");
    fs::copy(folder(server).join(name), &path).unwrap();
    let database = Connection::open(&path).unwrap();
    database.execute_batch(sql).unwrap();
    database.close().unwrap();
    fs::read(&path).unwrap()
}

fn open(path: &Path) -> Connection {
    Connection::open(path).unwrap()
}

/// A body that never ends, after it tells that somebody reads it.
fn endless(read: &'static Notify) -> Body {
    let start = futures_util::stream::once(async {
        read.notify_one();
        Ok::<_, std::io::Error>(Bytes::from_static(b"{"))
    });
    Body::from_stream(start.chain(futures_util::stream::pending()))
}

/// Anyone can send a sign-in, one byte at a time.
#[tokio::test]
async fn a_client_that_sends_slowly_does_not_hold_a_restore() {
    static SIGN_IN: Notify = Notify::const_new();
    static UPLOAD: Notify = Notify::const_new();
    let server = library().await;
    let name = back_up(&server).await;
    let sign_in = Request::post("/api/v1/session")
        .header("content-type", "application/json")
        .body(endless(&SIGN_IN))
        .unwrap();
    let upload = put(&server, BROUGHT, endless(&UPLOAD));
    let waiting = async {
        tokio::join!(SIGN_IN.notified(), UPLOAD.notified());
        let restored = tokio::time::timeout(Duration::from_secs(30), restore(&server, &name)).await;
        let (status, answer) = restored.expect("the restore waits for a client");
        assert_eq!(status, StatusCode::OK, "{answer}");
    };
    tokio::select! {
        (answer, ()) = async { tokio::join!(send(&server, sign_in), waiting) } => {
            assert_eq!(answer.status, StatusCode::CONFLICT);
        }
        _ = upload => panic!("the upload ended by itself"),
    }
}

/// A backup holds the hashes of the passwords, and one that comes back brings its accounts.
#[tokio::test]
async fn a_backup_only_moves_with_a_recent_proof() {
    static UPLOAD: Notify = Notify::const_new();
    let server = library().await;
    let name = back_up(&server).await;
    let uri = format!("/api/v1/backups/{name}");
    change(&server, "delete from item where id = 1; update session set proved_at = 0").await;
    let before = content_of(&server).await;
    let refused = json!({ "error": "prove first that it is you", "reason": "proof" });
    let expected = (StatusCode::FORBIDDEN, refused);

    assert_eq!(admin(&server, Method::GET, &uri).await, expected);
    assert_eq!(admin(&server, Method::HEAD, &uri).await.0, StatusCode::FORBIDDEN);
    assert_eq!(restore(&server, &name).await, expected);
    let upload = put(&server, BROUGHT, endless(&UPLOAD));
    let answer = tokio::time::timeout(Duration::from_secs(5), upload).await;
    assert_eq!(answer.expect("the file is received first"), expected);
    assert!(UPLOAD.notified().now_or_never().is_none());
    assert_eq!((files(&server), content_of(&server).await), (vec![name.clone()], before));
    assert_eq!(server.get("/api/v1/me").await.0, StatusCode::OK);

    // The rest shows and brings nothing.
    let (status, list) = admin(&server, Method::GET, "/api/v1/backups").await;
    assert_eq!((status, &list["backups"][0]["name"]), (StatusCode::OK, &json!(name)));
    let new = back_up(&server).await;
    let gone = admin(&server, Method::DELETE, &format!("/api/v1/backups/{new}")).await;
    assert_eq!(gone.0, StatusCode::NO_CONTENT);

    change(&server, "update session set proved_at = unixepoch() * 1000 where user_id = 1").await;
    let file = fs::read(folder(&server).join(&name)).unwrap();
    assert_eq!(put(&server, BROUGHT, file).await.0, StatusCode::CREATED);
    assert_eq!(admin(&server, Method::GET, &uri).await.0, StatusCode::OK);
    assert_eq!(restore(&server, BROUGHT).await.0, StatusCode::OK);
}

/// It is read for a long time, and before that it may wait for other copies.
#[tokio::test]
async fn a_backup_is_only_kept_for_an_administrator() {
    let server = library().await;
    let name = back_up(&server).await;
    let long = "with recursive n (i) as (select 1 union all select i + 1 from n where i < 200000)
                insert into setting select 'long ' || i, i from n";
    let file = forged(&server, &name, long);
    let lose = async {
        // The file that was sent, then the one that is made of it.
        while files(&server).iter().filter(|name| name.ends_with(".part")).count() < 2 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        // The proof only has to be recent when it starts.
        change(&server, "update session set proved_at = 0").await;
        change(&server, "update user set role = 'listener' where id = 1").await;
    };
    let (answer, ()) = tokio::join!(put(&server, BROUGHT, file.clone()), lose);
    assert_eq!(answer, (StatusCode::FORBIDDEN, json!({ "error": "not allowed" })));
    assert_eq!(files(&server), [name.as_str()]);
}

/// It may wait for a long time behind another one, which brought other accounts.
#[tokio::test]
async fn a_restore_that_waited_looks_again_at_who_asked() {
    static SIGNS: [Notify; 3] = [const { Notify::const_new() }; 3];
    static KIND: Kind = Kind {
        name: "slow",
        heavy: true,
        timeout: Duration::from_secs(60),
        attempts: 3,
        run: |_, task| {
            Box::pin(async move {
                let [runs, stops, goes_on] = &SIGNS;
                runs.notify_one();
                while task.stop.check().is_ok() {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
                stops.notify_one();
                goes_on.notified().await;
                task.stop.check()
            })
        },
    };
    let [runs, stops, goes_on] = &SIGNS;
    let server = library().await;
    let name = back_up(&server).await;
    jobs::start_with(&server.app, Rules { kinds: vec![&KIND].leak(), ..Rules::default() });
    jobs::add(&server.app, &KIND, String::new(), Value::Null).await.unwrap();
    runs.notified().await;
    let second = async {
        // The first one is alone now, until this job ends.
        stops.notified().await;
        let come_in = async {
            // The copy of the first one, then what the second one makes once it is let in.
            while files(&server).iter().filter(|name| name.ends_with(".part")).count() < 2 {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            goes_on.notify_one();
        };
        tokio::join!(restore(&server, &name), come_in).0
    };
    let (first, second) = tokio::join!(restore(&server, &name), second);
    assert_eq!(first.0, StatusCode::OK, "{}", first.1);
    assert_eq!(second, (StatusCode::FORBIDDEN, json!({ "error": "not allowed" })));
    assert_eq!(files(&server), [name.as_str(), first.1["saved_as"].as_str().unwrap()]);
}

/// SQLite runs the text of a row of its schema, whatever the row says it is.
#[tokio::test]
async fn nothing_that_runs_comes_in_with_a_backup() {
    const PROMOTE: &str = "create trigger extra after insert on session
                               begin update user set role = ''admin''; end";
    let row = |row: &str| {
        format!(
            "pragma writable_schema = on;
             insert into sqlite_schema (type, name, tbl_name, rootpage, sql) values ({row});"
        )
    };
    let extra = "select count(*) from sqlite_schema where name = 'extra'";
    for (sql, status) in [
        // Rows that lie.
        (row(&format!("'index', 'extra', 'item', 0, '{PROMOTE}'")), StatusCode::BAD_REQUEST),
        (
            row("'table', 'extra', 'extra', 0, 'create view extra as select 1'"),
            StatusCode::BAD_REQUEST,
        ),
        // A table of ours that is not one.
        (
            "alter table bookmark rename to hidden;
             create view bookmark as select * from hidden"
                .to_owned(),
            StatusCode::BAD_REQUEST,
        ),
        // Rows that say what they are, and are left behind.
        (row(&format!("'trigger', 'extra', 'session', 0, '{PROMOTE}'")), StatusCode::CREATED),
        ("create view extra as select * from user".to_owned(), StatusCode::CREATED),
    ] {
        let server = library().await;
        let name = back_up(&server).await;
        let (before, forged) = (content_of(&server).await, forged(&server, &name, &sql));
        let (found, answer) = put(&server, BROUGHT, forged.clone()).await;
        assert_eq!(found, status, "{sql}: {answer}");
        if status == StatusCode::CREATED {
            let stored = open(&folder(&server).join(BROUGHT));
            assert_eq!(stored.query_row(extra, [], |row| row.get::<_, i64>(0)).unwrap(), 0);
        }

        // The same file, put there by hand.
        fs::write(folder(&server).join(BROUGHT), forged).unwrap();
        let (found, answer) = restore(&server, BROUGHT).await;
        assert_eq!(found.is_success(), status.is_success(), "{sql}: {answer}");
        assert_eq!(one::<i64>(&server, extra).await, 0, "{sql}");
        change(&server, "insert into session values (9, x'00', 2, '', 0, 0, 0, 0)").await;
        assert_eq!(content_of(&server).await, before, "{sql}");
    }
}

#[tokio::test]
async fn a_backup_with_a_path_out_of_its_folder_is_refused() {
    let server = library().await;
    let name = back_up(&server).await;
    for table in ["item", "file"] {
        for path in ["/etc/passwd", "..", "../other", "a/../../b", "a/.."] {
            let sql = format!("update {table} set path = '{path}' where id = 2");
            let forged = forged(&server, &name, &sql);
            let (status, answer) = put(&server, BROUGHT, forged.clone()).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{table} {path}: {answer}");
            fs::write(folder(&server).join(BROUGHT), forged).unwrap();
            let (status, answer) = restore(&server, BROUGHT).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{table} {path}: {answer}");
            fs::remove_file(folder(&server).join(BROUGHT)).unwrap();
        }
    }
    // Dots are common in a name.
    let sql = "update file set path = 'a..b/..c/1...mp3' where id = 2";
    let (status, answer) = put(&server, BROUGHT, forged(&server, &name, sql)).await;
    assert_eq!(status, StatusCode::CREATED, "{answer}");
}

/// A restored database may name the whole disk as a library. Those who listen
/// still get only sound, and nothing that the server keeps for itself.
#[tokio::test]
async fn a_restored_database_does_not_open_the_disk() {
    let server = library().await;
    let name = back_up(&server).await;
    let own = server.dir.path();
    fs::write(own.join("own.mp3"), "private").unwrap();
    let elsewhere = tempfile::TempDir::new().unwrap();
    let elsewhere = elsewhere.path();
    fs::write(elsewhere.join("notes.txt"), "private").unwrap();
    std::os::unix::fs::symlink(elsewhere.join("notes.txt"), elsewhere.join("link.mp3")).unwrap();
    fs::write(elsewhere.join("song.mp3"), "sound").unwrap();
    let files = [
        (PathBuf::from("/etc/passwd"), StatusCode::NOT_FOUND),
        (own.join("test.db"), StatusCode::NOT_FOUND),
        (own.join("own.mp3"), StatusCode::NOT_FOUND),
        (elsewhere.join("link.mp3"), StatusCode::NOT_FOUND),
        (elsewhere.join("song.mp3"), StatusCode::OK),
    ];
    let mut sql = "update library_folder set path = '/'; delete from file;".to_owned();
    for (id, (path, _)) in files.iter().enumerate() {
        assert!(path.exists(), "{path:?}");
        let path = path.strip_prefix("/").unwrap().display();
        sql += &format!(
            "insert into file (id, item_id, position, path, size, modified_at, start_ms,
                 duration_ms, mime) values ({id}, 1, {id}, '{path}', 5, 0, 0, 1000, 'audio/mpeg');"
        );
    }
    let (status, answer) = put(&server, BROUGHT, forged(&server, &name, &sql)).await;
    assert_eq!(status, StatusCode::CREATED, "{answer}");
    assert_eq!(restore(&server, BROUGHT).await.0, StatusCode::OK);

    let token = server.app.db.write(|t| accounts::create_session(t, LISTENER, "")).await.unwrap();
    for (id, (path, status)) in files.iter().enumerate() {
        let uri = format!("/api/v1/files/{id}");
        let (found, _) = server.call(&token, Method::GET, &uri, None).await;
        assert_eq!(found, *status, "{path:?}");
    }
}

#[tokio::test]
async fn a_copy_is_whole_while_the_server_writes_and_has_no_device() {
    let server = library().await;
    change(
        &server,
        "insert into setting values ('written', '1');
         with recursive n (i) as (select 1 union all select i + 1 from n where i < 500)
         insert into session select 10 + i, randomblob(32), 2, 'tablette du salon ' || i, 0, 0, 9e15, 0
             from n;",
    )
    .await;
    let running = Arc::new(AtomicBool::new(true));
    let writer = tokio::spawn({
        let (db, running) = (server.app.db.clone(), Arc::clone(&running));
        async move {
            while running.load(SeqCst) {
                db.write(|t| {
                    t.execute("insert into library (name, created_at) values ('', 0)", [])?;
                    Ok(t.execute("update setting set value = value + 1 where key = 'written'", [])?)
                })
                .await
                .unwrap();
            }
        }
    });
    // Two at the same moment have two names.
    let names = tokio::join!(back_up(&server), back_up(&server), back_up(&server));
    running.store(false, SeqCst);
    writer.await.unwrap();

    let hashes: Vec<Vec<u8>> = server
        .app
        .db
        .read(|c| {
            let mut statement = c.prepare("select token_hash from session")?;
            let rows = statement.query_map([], |row| row.get(0))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
        .await
        .unwrap();
    let contains = |bytes: &[u8], text: &[u8]| bytes.windows(text.len()).any(|part| part == text);
    let mut live = fs::read(server.dir.path().join("test.db")).unwrap();
    live.extend(fs::read(server.dir.path().join("test.db-wal")).unwrap());
    assert!(contains(&live, b"tablette du salon") && contains(&live, &hashes[0]));

    assert_eq!(mode(&folder(&server)), 0o700);
    assert_eq!(files(&server).len(), 3);
    for name in [names.0, names.1, names.2] {
        let path = folder(&server).join(&name);
        assert_eq!(mode(&path), 0o600);
        let bytes = fs::read(&path).unwrap();
        assert!(!contains(&bytes, b"tablette du salon"), "{name}");
        // One of each page would be enough.
        assert!(hashes.iter().step_by(25).all(|hash| !contains(&bytes, hash)), "{name}");
        let same = "select count(*) = (select value from setting where key = 'written')
                    from library";
        let copy = open(&path);
        assert!(copy.query_row(same, [], |row| row.get::<_, bool>(0)).unwrap(), "{name}");
    }
}

#[tokio::test]
async fn only_the_last_daily_copies_stay() {
    let server = library().await;
    let manual = back_up(&server).await;
    let file = folder(&server).join(&manual);
    let old = ["20240229-235959", "20250101-000000", "20250102-000000"];
    for name in old {
        fs::copy(&file, folder(&server).join(format!("chapiton-{name}-daily.db"))).unwrap();
    }
    fs::copy(&file, folder(&server).join("chapiton-20200101-000000.db")).unwrap();
    fs::write(folder(&server).join("notes.txt"), "of a person").unwrap();
    daily(&server).await.unwrap();
    assert_eq!(files(&server).len(), 7, "seven daily ones are kept by default");

    let keep = |keep: Value| {
        let body = Some(json!({ "keep": keep }));
        let (server, admin) = (&server, &server.admin);
        async move { server.call(admin, Method::PATCH, "/api/v1/backups", body).await.0 }
    };
    for wrong in [json!(0), json!(101), json!(-1), json!("2")] {
        assert!(keep(wrong).await.is_client_error());
    }
    assert_eq!(keep(json!(2)).await, StatusCode::NO_CONTENT);
    daily(&server).await.unwrap();
    let left = files(&server);
    let left_daily = left.iter().filter(|name| name.ends_with("-daily.db"));
    assert!(left_daily.clone().count() == 2 && !left.iter().any(|name| name.contains("2025")));
    assert_eq!(left.len(), 5, "{left:?}");

    let (status, page) = admin(&server, Method::GET, "/api/v1/backups?limit=3").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!((&page["keep"], &page["schema"]), (&json!(2), &json!(db::VERSION)));
    let next = page["next"].as_str().unwrap();
    let (_, end) = admin(&server, Method::GET, &format!("/api/v1/backups?after={next}")).await;
    let size = fs::metadata(&file).unwrap().len();
    let oldest = json!({
        "name": "chapiton-20200101-000000.db", "size": size, "created_at": 1_577_836_800_000_i64,
        "schema": db::VERSION, "daily": false,
    });
    assert_eq!(end, json!({ "backups": [oldest], "next": null, "keep": 2, "schema": db::VERSION }));
    assert_eq!(page["backups"].as_array().unwrap().len(), 3);
    let (status, _) = admin(&server, Method::GET, "/api/v1/backups?after=x").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn the_copy_of_the_day_is_made_once_the_folder_is_clean() {
    let server = library().await;
    // What a crash left behind, and what no server can remove in this way.
    let odd = folder(&server).join("fedcba9876543210.part");
    fs::create_dir_all(odd.join("inside")).unwrap();
    let left = [
        folder(&server).join("0123456789abcdef.part-journal"),
        server.dir.path().join("0123456789abcdef.part"),
    ];
    left.iter().for_each(|left| fs::write(left, "x").unwrap());
    let of_a_person = folder(&server).join("old server.part1.rar");
    fs::write(&of_a_person, "x").unwrap();
    backup::clean(&server.app).await;
    fs::remove_dir_all(odd).unwrap();
    backup::clean(&server.app).await;
    assert!(!left.iter().any(|left| left.exists()) && of_a_person.exists());
    fs::remove_file(of_a_person).unwrap();

    let task = "insert into job (kind, run_at, created_at) values ('backup', 0, 0)";
    change(&server, task).await;
    jobs::start(&server.app);
    until(&server, "select count(*) = 1 from job where state = 'done'").await;
    assert!(matches!(files(&server).as_slice(), [name] if name.ends_with("-daily.db")));
}

/// A server that lost its database starts with an empty one.
#[tokio::test]
async fn an_empty_server_does_not_push_the_good_copies_out() {
    let server = library().await;
    let good = folder(&server).join(back_up(&server).await);
    let empty = Server::empty();
    fs::create_dir(folder(&empty)).unwrap();
    let kept: Vec<_> =
        (1..=7).map(|day| format!("chapiton-2025010{day}-000000-daily.db")).collect();
    for name in &kept {
        fs::copy(&good, folder(&empty).join(name)).unwrap();
    }
    daily(&empty).await.unwrap();
    assert_eq!(files(&empty), kept);
}

/// The page asks for a first administrator, and says nothing of the copies.
#[tokio::test]
async fn a_new_administrator_does_not_push_the_good_copies_out() {
    let server = library().await;
    let good = folder(&server).join(back_up(&server).await);
    let new = Server::empty();
    backup::clean(&new.app).await;
    assert!(!folder(&new).exists(), "the first start of all changes nothing");

    fs::create_dir(folder(&new)).unwrap();
    for day in 1..=7 {
        let name = format!("chapiton-2025010{day}-000000-daily.db");
        fs::copy(&good, folder(&new).join(name)).unwrap();
    }
    // Two names are taken, by a copy of a person and as after a crash.
    for name in ["chapiton-20250103-000000.db", "chapiton-20250103-000001.db"] {
        fs::write(folder(&new).join(name), "of a person").unwrap();
    }
    backup::clean(&new.app).await;
    let kept = files(&new);
    assert!(kept.len() == 9 && !kept.iter().any(|name| name.contains("daily")), "{kept:?}");
    let good = fs::read(good).unwrap();
    let same = |name: &&String| fs::read(folder(&new).join(name)).unwrap() == good;
    assert_eq!(kept.iter().filter(same).count(), 7);
    backup::clean(&new.app).await;
    assert_eq!(files(&new), kept);

    let sign_up = |t: &rusqlite::Transaction| accounts::create_user(t, "new", "", Role::Admin);
    new.app.db.write(sign_up).await.unwrap();
    for _ in 0..9 {
        daily(&new).await.unwrap();
    }
    // The next start finds an administrator: its own copies stay daily.
    backup::clean(&new.app).await;
    let left = files(&new);
    assert!(kept.iter().all(|name| left.contains(name)), "{left:?}");
    assert_eq!(left.iter().filter(|name| name.ends_with("-daily.db")).count(), 7);
}

#[tokio::test]
async fn a_clock_that_was_ahead_does_not_end_the_copies() {
    let server = library().await;
    let file = folder(&server).join(back_up(&server).await);
    for day in 1..=7 {
        let name = format!("chapiton-2099010{day}-000000-daily.db");
        fs::copy(&file, folder(&server).join(name)).unwrap();
    }
    fs::remove_file(file).unwrap();
    // It may come from a restored database, where nobody checked it.
    for (keep, count) in [("7", 7), ("0", 1), ("1000", 2)] {
        server
            .app
            .db
            .write(move |t| {
                let sql = "insert or replace into setting values ('backups_kept', ?1)";
                Ok(t.execute(sql, [keep])?)
            })
            .await
            .unwrap();
        daily(&server).await.unwrap();
        let left = files(&server);
        assert_eq!(left.len(), count, "{left:?}");
        assert!(!left[0].contains("2099"), "the new one is gone: {left:?}");
    }
}

/// They would otherwise be the seven that stay, for years.
#[tokio::test]
async fn the_copies_made_while_the_clock_was_ahead_go_first() {
    let server = library().await;
    let file = folder(&server).join(back_up(&server).await);
    let from = |year: i64| {
        let name = move |day| format!("chapiton-{year}010{day}-000000-daily.db");
        (1..=6).map(name).collect::<Vec<_>>()
    };
    for name in from(2099).iter().chain(&from(2025)[4..]) {
        fs::copy(&file, folder(&server).join(name)).unwrap();
    }
    fs::remove_file(file).unwrap();
    for (day, (old, ahead)) in [(2, 4), (2, 3), (2, 2), (2, 1), (2, 0), (1, 0)].iter().enumerate() {
        daily(&server).await.unwrap();
        let left = files(&server);
        let count = |year: &str| left.iter().filter(|name| name.contains(year)).count();
        assert_eq!((count("n-2025"), count("n-2099")), (*old, *ahead), "{day}: {left:?}");
        assert_eq!(left.len(), 7);
    }
}

/// The good copies are the only thing left when the database breaks.
#[tokio::test]
async fn a_damaged_database_never_replaces_a_good_copy() {
    let good = "chapiton-20240101-000000-daily.db";
    // The first two are read before the copy starts.
    for table in ["setting", "user", "bookmark"] {
        let server = library().await;
        let name = back_up(&server).await;
        fs::rename(folder(&server).join(name), folder(&server).join(good)).unwrap();
        change(&server, "insert into setting values ('backups_kept', '1')").await;
        damage(&server.dir.path().join("test.db"), table);
        let error = daily(&server).await.unwrap_err().to_string();
        assert!(
            error.contains("the database is damaged") && error.contains("chapiton restore"),
            "{table}: {error}"
        );
        if table != "user" {
            let (status, answer) = admin(&server, Method::POST, "/api/v1/backups").await;
            let answer = answer["error"].as_str();
            assert_eq!((status, answer), (StatusCode::CONFLICT, Some(error.as_str())));
        }
        assert_eq!(files(&server), [good]);
    }
}

/// Writes nonsense over the first page of a table. The rest can still be read.
fn damage(path: &Path, table: &str) {
    let database = open(path);
    database.query_row("pragma wal_checkpoint(truncate)", [], |_| Ok(())).unwrap();
    let page = "select rootpage from sqlite_schema where name = ?1";
    let page = database.query_row(page, [table], |row| row.get::<_, u32>(0)).unwrap() as usize;
    drop(database);
    let mut bytes = fs::read(path).unwrap();
    bytes[4096 * (page - 1)..4096 * page].fill(0xaa);
    fs::write(path, bytes).unwrap();
}

#[tokio::test]
async fn only_names_that_the_server_gives_are_accepted() {
    let server = library().await;
    back_up(&server).await;
    let database = server.dir.path().join("test.db");
    fs::write(folder(&server).join("other.db"), "x").unwrap();
    for name in [
        "..%2Ftest.db",
        "%2E%2E%2Ftest.db",
        "other.db",
        "chapiton-20260230-000000.db",
        "chapiton-20261301-000000.db",
        "chapiton-20260101-240000.db",
        "chapiton-20260101-006000.db",
        "chapiton-+0260101-000000.db",
        "chapiton-120260101-000000.db",
        "chapiton-20260101-0.db",
        "chapiton-20260101-000000.db%00",
        "chapiton-20260101-000000-daily-daily.db",
        "Chapiton-20260101-000000.db",
    ] {
        let uri = format!("/api/v1/backups/{name}");
        for method in [Method::GET, Method::DELETE] {
            let (status, _) = admin(&server, method.clone(), &uri).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{method} {name}");
        }
        assert_eq!(restore(&server, name).await.0, StatusCode::NOT_FOUND, "{name}");
        assert_eq!(put(&server, name, "x").await.0, StatusCode::BAD_REQUEST, "{name}");
    }
    assert!(database.exists() && files(&server).len() == 2);
}

#[tokio::test]
async fn a_backup_goes_to_another_server_and_comes_back() {
    let server = library().await;
    // Larger than the 2 MB that a request may have elsewhere.
    change(&server, "update item_detail set description = hex(randomblob(800000))").await;
    let name = back_up(&server).await;
    let uri = format!("/api/v1/backups/{name}");
    let bearer = format!("Bearer {}", server.admin);
    let answer = server.send(Method::GET, &uri, &[("authorization", &bearer)], None).await;
    assert_eq!(answer.status, StatusCode::OK);
    assert_eq!(answer.headers["cache-control"], "no-store");
    let file = format!("attachment; filename=\"{name}\"");
    assert_eq!(answer.headers["content-disposition"], file);
    assert_eq!(answer.body, fs::read(folder(&server).join(&name)).unwrap());

    let other = Server::start().await;
    // It is not one of the daily ones there, which are deleted after a while.
    let parts =
        answer.body.chunks(100_000).map(|part| Ok::<_, Error>(Bytes::copy_from_slice(part)));
    let body = Body::from_stream(futures_util::stream::iter(parts.collect::<Vec<_>>()));
    let (status, brought) = put(&other, "chapiton-20260102-030405-daily.db", body).await;
    assert_eq!(status, StatusCode::CREATED, "{brought}");
    assert_eq!((&brought["name"], &brought["daily"]), (&json!(BROUGHT), &json!(false)));
    assert_eq!(content(&open(&folder(&other).join(BROUGHT))), content_of(&server).await);
    assert_eq!(mode(&folder(&other).join(BROUGHT)), 0o600);

    // The same name is never written over, even by two at once.
    assert_eq!(put(&other, BROUGHT, answer.body.clone()).await.0, StatusCode::CONFLICT);
    let new = "chapiton-20260102-030406.db";
    let both = [put(&other, new, answer.body.clone()), put(&other, new, answer.body.clone())];
    let mut both = futures_util::future::join_all(both).await;
    both.sort_by_key(|(status, _)| *status);
    assert_eq!((both[0].0, both[1].0), (StatusCode::CREATED, StatusCode::CONFLICT));

    let (status, _) = admin(&other, Method::DELETE, &format!("/api/v1/backups/{new}")).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(files(&other), [BROUGHT]);
}

/// The last number that was given in each table.
fn counters(database: &Connection) -> Vec<(String, i64)> {
    let mut statement = database
        .prepare("select name, seq from sqlite_sequence where name <> '' order by name")
        .unwrap();
    let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?))).unwrap();
    rows.map(Result::unwrap).collect()
}

/// The rows do not tell it: the last one may have been removed.
#[tokio::test]
async fn a_backup_knows_which_numbers_were_given() {
    let server = library().await;
    change(&server, "delete from item where id > 1; delete from bookmark").await;
    let live = server.app.db.read(|c| Ok(counters(c))).await.unwrap();
    assert!(live.contains(&("item".to_owned(), 3)), "{live:?}");
    let file = folder(&server).join(back_up(&server).await);
    assert_eq!(counters(&open(&file)), live);
    assert_eq!(put(&server, BROUGHT, fs::read(file).unwrap()).await.0, StatusCode::CREATED);
    assert_eq!(counters(&open(&folder(&server).join(BROUGHT))), live);
}

/// The phone was offline during the restore. The backup does not know the book
/// that it played.
#[tokio::test]
async fn a_position_from_before_a_restore_never_goes_to_a_new_book() {
    let server = library().await;
    let name = back_up(&server).await;
    let add = |t: &rusqlite::Transaction| {
        let sql = "insert into item (library_id, title, sort_title, added_at)
                   values (1, 'Nouveau', 'nouveau', 0) returning id";
        Ok(t.query_row(sql, [], |row| row.get::<_, i64>(0))?)
    };
    let heard = json!({ "position_ms": 900, "listened_at": 1.7e12 as i64, "listened_ms": 900 });
    let played = server.app.db.write(add).await.unwrap();
    let uri = format!("/api/v1/me/progress/{played}");
    let (status, answer) =
        server.call(&server.listener, Method::PUT, &uri, Some(heard.clone())).await;
    assert_eq!((status, &answer["position_ms"]), (StatusCode::OK, &json!(900)));

    assert_eq!(restore(&server, &name).await.0, StatusCode::OK);
    let token = server.app.db.write(|t| accounts::create_session(t, LISTENER, "")).await.unwrap();
    let new = server.app.db.write(add).await.unwrap();
    let (status, answer) = server.call(&token, Method::PUT, &uri, Some(heard.clone())).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{played} is now {new}: {answer}");
    let mut report = heard;
    report["item_id"] = played.into();
    let queue = json!({ "reports": [report] });
    let queued = server.call(&token, Method::PUT, "/api/v1/me/progress", Some(queue)).await;
    assert_eq!(queued, (StatusCode::OK, json!([])));
    assert_eq!(one::<i64>(&server, "select count(*) from progress where item_id > 3").await, 0);

    // The new book is as good as the others.
    let book = Metadata { title: "Le Puits".to_owned(), ..Metadata::default() };
    server.app.db.write(move |t| metadata::write(t, new, &book)).await.unwrap();
    let search = async || {
        let (status, found) =
            server.call(&token, Method::GET, "/api/v1/search?q=puits", None).await;
        assert_eq!(status, StatusCode::OK, "{found}");
        found["books"].as_array().unwrap().iter().map(|book| book["id"].clone()).collect::<Vec<_>>()
    };
    assert_eq!(search().await, [json!(new)]);
    server
        .app
        .db
        .write(move |t| Ok(t.execute("delete from item where id = ?1", [new])?))
        .await
        .unwrap();
    assert!(search().await.is_empty());
}

/// Every number that is given, in all of the ways to restore the same backup.
/// Some tables had no row yet when it was made.
#[tokio::test]
async fn no_number_comes_back_after_a_restore() {
    let server = library().await;
    let name = back_up(&server).await;
    let good = folder(&server).join(&name);
    let mut last = vec![0; NUMBERED.len()];
    let mut check = |way: &str, given: Vec<i64>| {
        for (((table, _), last), new) in NUMBERED.iter().zip(&mut last).zip(given) {
            assert!(new > *last && new < 1 << 53, "{way}, {table}: {new} after {last}");
            *last = new;
        }
    };
    let live = async || server.app.db.write(|t| Ok(one_of_each(t)?)).await.unwrap();
    check("before", live().await);
    assert_eq!(restore(&server, &name).await.0, StatusCode::OK);
    check("the page", live().await);

    let data = server.dir.path().join("another place");
    let database = data.join("chapiton.db");
    let restored = || {
        let output = command(&data, &good);
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        one_of_each(&Db::connect(&database).unwrap()).unwrap()
    };
    check("a new machine", restored());
    check("a database that works", restored());
    damage(&database, "item");
    check("a damaged database", restored());
    fs::remove_file(&database).unwrap();
    check("a lost database", restored());
}

/// An earlier restore was made while the clock was ahead, or it is behind now.
#[tokio::test]
async fn numbers_above_the_date_do_not_come_back_either() {
    let server = library().await;
    let name = back_up(&server).await;
    let backup = server.dir.path().join("ahead.db");
    let ahead = forged(&server, &name, "update sqlite_sequence set seq = 1 << 50");
    fs::write(&backup, ahead).unwrap();
    let data = server.dir.path().join("another place");
    let mut given = vec![1 << 50];
    for _ in 0..3 {
        let output = command(&data, &backup);
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        let new = one_of_each(&Db::connect(&data.join("chapiton.db")).unwrap()).unwrap();
        for ((table, _), new) in NUMBERED.iter().zip(new) {
            let is_far = given.iter().all(|other: &i64| other.abs_diff(new) > 1000);
            assert!(is_far && new < 1 << 53, "{table}: {new} after {given:?}");
        }
        let (table, last) = counters(&open(&data.join("chapiton.db"))).swap_remove(0);
        assert!(last > 1 << 50, "{table}: {last} went back");
        given.push(last);
    }
}

/// As after thousands of restores with a wrong clock. A server whose own backups
/// are all refused has lost everything.
#[tokio::test]
async fn a_server_can_always_restore_its_own_backups() {
    let server = library().await;
    let name = back_up(&server).await;
    let backup = server.dir.path().join("far.db");
    let data = server.dir.path().join("another place");
    for start in ["(1 << 52) - (1 << 39)", "1 << 52", "(1 << 52) + 1000"] {
        let far = forged(&server, &name, &format!("update sqlite_sequence set seq = {start}"));
        fs::write(&backup, far).unwrap();
        let mut last = 0;
        for turn in 0..3 {
            let output = command(&data, &backup);
            let error = String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success(), "{start}, restore {turn}: {error}");
            let database = Db::connect(&data.join("chapiton.db")).unwrap();
            let sql = "insert into item (library_id, title, sort_title, added_at)
                       values (1, '', '', 0) returning id";
            let new: i64 = database.query_row(sql, [], |row| row.get(0)).unwrap();
            // A web page reads it exactly.
            assert!(new > last && new < 1 << 53, "{start}: {new} after {last}");
            last = new;
            fs::remove_file(&backup).unwrap();
            database.execute("vacuum into ?1", [backup.to_str().unwrap()]).unwrap();
        }
    }
}

/// Made before the numbers were counted, or changed by hand.
#[tokio::test]
async fn a_backup_that_does_not_know_which_numbers_were_given_is_restored() {
    let server = library().await;
    let name = back_up(&server).await;
    for sql in [
        "delete from sqlite_sequence",
        "insert into sqlite_sequence values (null, 1), ('nothing', 2), ('item', 1)",
        "pragma writable_schema = on;
         update sqlite_schema set sql = replace(sql, ' autoincrement', '');
         delete from sqlite_schema where name = 'sqlite_sequence';
         pragma writable_schema = reset;
         vacuum",
    ] {
        let other = Server::start().await;
        let (status, answer) = put(&other, BROUGHT, forged(&server, &name, sql)).await;
        assert_eq!(status, StatusCode::CREATED, "{sql}: {answer}");
        let brought = counters(&open(&folder(&other).join(BROUGHT)));
        assert!(brought.contains(&("item".to_owned(), 3)), "{sql}: {brought:?}");
        let (status, answer) = restore(&other, BROUGHT).await;
        assert_eq!(status, StatusCode::OK, "{sql}: {answer}");
        let numbers = other.app.db.write(|t| Ok(one_of_each(t)?)).await.unwrap();
        assert!(numbers.iter().all(|new| (1 << 40..1 << 53).contains(new)), "{sql}: {numbers:?}");
    }
}

/// Files that are not a backup, by what is wrong with them.
fn wrong_files(server: &Server, name: &str) -> Vec<(&'static str, Vec<u8>)> {
    let good = fs::read(folder(server).join(name)).unwrap();
    let mut damaged = good.clone();
    damaged[4096 * 8..].fill(0xaa);
    let other = server.dir.path().join("other.db");
    open(&other).execute_batch("create table note (text text); pragma user_version = 3;").unwrap();
    let changed = |sql| forged(server, name, sql);
    vec![
        ("empty", Vec::new()),
        ("a picture", vec![0xff; 10_000]),
        ("cut", good[..good.len() / 2].to_vec()),
        ("damaged", damaged),
        ("another program", fs::read(other).unwrap()),
        ("no version", changed("pragma user_version = 0")),
        ("newer", changed("pragma user_version = 99")),
        ("a table is missing", changed("drop table bookmark")),
        ("a column is missing", changed("alter table person drop column photo")),
        (
            "a role that does not exist",
            changed("pragma ignore_check_constraints = on; update user set role = 'king'"),
        ),
        // SQLite would give no number any more.
        ("the last number", changed("update sqlite_sequence set seq = 9223372036854775807")),
        (
            "the last book",
            changed(
                "insert into item (id, library_id, title, sort_title, added_at)
                     values (9223372036854775807, 1, '', '', 0)",
            ),
        ),
        ("more than a page can read", changed("update sqlite_sequence set seq = 1 << 53")),
        (
            "a number that is a word",
            changed("update sqlite_sequence set seq = 'x' where name = 'session'"),
        ),
    ]
}

#[tokio::test]
async fn a_file_that_is_not_a_backup_changes_nothing() {
    let server = library().await;
    let name = back_up(&server).await;
    let before = content_of(&server).await;
    for (what, file) in wrong_files(&server, &name) {
        let (status, answer) = put(&server, BROUGHT, file.clone()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{what}: {answer}");
        assert_eq!(files(&server), [name.as_str()], "{what}");
        // It may also have been damaged since it was made.
        fs::write(folder(&server).join(BROUGHT), file).unwrap();
        let (status, page) = admin(&server, Method::GET, "/api/v1/backups").await;
        assert_eq!((status, page["backups"].as_array().unwrap().len()), (StatusCode::OK, 2));
        let (status, answer) = restore(&server, BROUGHT).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{what}: {answer}");
        fs::remove_file(folder(&server).join(BROUGHT)).unwrap();
        assert_eq!(files(&server), [name.as_str()], "{what}");
    }
    // The connection broke.
    let broken = [Ok(Bytes::from_static(b"SQLite")), Err(std::io::Error::other("broken"))];
    let body = Body::from_stream(futures_util::stream::iter(broken));
    assert_eq!(put(&server, BROUGHT, body).await.0, StatusCode::BAD_REQUEST);
    // Nobody could sign in any more.
    let alone = forged(&server, &name, "update user set disabled = 1");
    assert_eq!(put(&server, BROUGHT, alone).await.0, StatusCode::CREATED);
    let (status, answer) = restore(&server, BROUGHT).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(answer["error"].as_str().unwrap().contains("no administrator"));

    // The administrator is still signed in.
    assert_eq!(files(&server).len(), 2);
    assert_eq!(content_of(&server).await, before);
}

#[tokio::test]
async fn a_restore_replaces_everything_and_can_be_undone() {
    let server = library().await;
    // Not the scan that follows a restore, which writes what it finds.
    let rules = Rules { kinds: vec![&DAILY].leak(), ..Rules::default() };
    jobs::start_with(&server.app, rules);
    let old = content_of(&server).await;
    let name = back_up(&server).await;
    change(
        &server,
        "delete from item where id = 1; update item set title = 'Autre';
         insert into item_search (rowid, title) values (50, 'nouveau');
         insert into setting values ('new', '1');",
    )
    .await;
    let new = content_of(&server).await;
    assert_ne!(old, new);

    let (status, answer) = restore(&server, &name).await;
    assert_eq!((status, &answer["signed_out"]), (StatusCode::OK, &json!(true)));
    let saved = answer["saved_as"].as_str().unwrap();
    assert_ne!(saved, name);
    assert_eq!(content_of(&server).await, old);
    assert_eq!(content(&open(&folder(&server).join(saved))), new);
    assert_eq!(files(&server).len(), 2);
    // Every device signs in again.
    assert_eq!(server.get("/api/v1/me").await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(restore(&server, saved).await.0, StatusCode::UNAUTHORIZED);
    // The next daily backup still comes, and only once.
    let planned = "select count(*) = 1 and min(state = 'queued' and run_at > created_at) from job
                   where kind = 'backup'";
    until(&server, planned).await;

    // The search, which keeps things in memory, reads and writes the new content.
    let found = "select group_concat(rowid) from item_search where item_search match ?1";
    let search = |word: &'static str| {
        let row = move |c: &Connection| Ok(c.query_row(found, [word], |row| row.get(0))?);
        server.app.db.read(row)
    };
    let phare: Option<String> = search("phare").await.unwrap();
    let nouveau: Option<String> = search("nouveau").await.unwrap();
    assert_eq!((phare.as_deref(), nouveau), (Some("1"), None));
    change(&server, "delete from item where id = 1").await;
    let phare: Option<String> = search("phare").await.unwrap();
    assert_eq!(phare, None);
    change(&server, "insert into item_search (item_search) values ('integrity-check')").await;

    let admin = server.app.db.write(|t| accounts::create_session(t, 1, ""));
    let admin = admin.await.unwrap();
    let uri = format!("/api/v1/backups/{saved}/restore");
    let (status, answer) = server.call(&admin, Method::POST, &uri, None).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(content_of(&server).await, new);
}

#[tokio::test]
async fn a_backup_of_an_older_version_is_brought_up_to_date() {
    let server = library().await;
    back_up(&server).await;
    for (version, status) in [(2, StatusCode::BAD_REQUEST), (3, StatusCode::OK)] {
        let path = folder(&server).join(BROUGHT);
        let mut old = open(&path);
        db::migrate(&mut old, version).unwrap();
        old.execute_batch(
            "insert into library values (7, 'Ancienne', 0);
             insert into item (id, library_id, title, sort_title, added_at)
                 values (70, 7, 'Vieux', 'vieux', 0);",
        )
        .unwrap();
        if version == 3 {
            let user = "insert into user values (1, 'admin', 'admin', '', 'admin', 0, 0)";
            old.execute(user, []).unwrap();
        }
        // Left in a second file, as by somebody who copied a database in use.
        old.pragma_update(None, "journal_mode", "wal").unwrap();
        old.execute("update item set author = 'Zoé'", []).unwrap();
        let wal = fs::read(folder(&server).join(format!("{BROUGHT}-wal"))).unwrap();
        assert!(!wal.is_empty());
        let (found, answer) = restore(&server, BROUGHT).await;
        assert_eq!(found, status, "{version}: {answer}");
        drop(old);
        fs::remove_file(path).unwrap();
    }
    let row =
        "select id || title || author || cover || (select user_version from pragma_user_version)
               from item";
    let expected = format!("70VieuxZoé0{}", db::VERSION);
    assert_eq!(one::<String>(&server, row).await, expected);
}

/// What a request or a job learnt before the restore is never written after it.
#[tokio::test]
async fn nothing_crosses_a_restore() {
    static OLD: AtomicBool = AtomicBool::new(false);
    static KIND: Kind = Kind {
        name: "count",
        heavy: true,
        timeout: Duration::from_secs(60),
        attempts: 3,
        run: |app, task| {
            Box::pin(async move {
                loop {
                    task.stop.check()?;
                    let content = "select value from setting where key = 'content'";
                    let seen: String =
                        app.db.read(move |c| Ok(c.query_row(content, [], |r| r.get(0))?)).await?;
                    tokio::task::yield_now().await;
                    let sql = "insert or replace into setting values ('job saw ' || ?1, '1')";
                    app.db.write(move |t| Ok(t.execute(sql, [seen])?)).await?;
                }
            })
        },
    };
    let server = Arc::new(library().await);
    change(&server, "insert into setting values ('content', 'old')").await;
    let old = content_of(&server).await;
    let name = back_up(&server).await;
    change(&server, "update setting set value = 'new'; delete from item where id = 3").await;
    let rules = Rules { kinds: vec![&KIND].leak(), ..Rules::default() };
    jobs::start_with(&server.app, rules);
    jobs::add(&server.app, &KIND, String::new(), Value::Null).await.unwrap();

    static POSITION: AtomicI64 = AtomicI64::new(100);
    static WRITTEN: AtomicI64 = AtomicI64::new(0);
    let writers = (0..8).map(|_| {
        let server = Arc::clone(&server);
        tokio::spawn(async move {
            loop {
                let position = POSITION.fetch_add(1, SeqCst);
                let body = Some(json!({ "position_ms": position }));
                let uri = "/api/v1/items/1/bookmarks";
                match server.call(&server.listener, Method::POST, uri, body).await.0 {
                    StatusCode::CREATED => _ = WRITTEN.fetch_add(1, SeqCst),
                    StatusCode::CONFLICT => {}
                    StatusCode::UNAUTHORIZED => return,
                    status => panic!("{status}"),
                }
            }
        })
    });
    let readers = (0..3).map(|_| {
        let db = server.app.db.clone();
        tokio::spawn(async move {
            while !OLD.load(SeqCst) {
                let sql = "select value || (select count(*) from item) from setting
                           where key = 'content'";
                let seen: String =
                    db.read(move |c| Ok(c.query_row(sql, [], |row| row.get(0))?)).await.unwrap();
                assert!(["old3", "new2"].contains(&seen.as_str()), "{seen}");
            }
        })
    });
    let traffic: Vec<_> = writers.chain(readers).collect();
    while POSITION.load(SeqCst) < 150 {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }

    // The second one comes too late, before or after it waited for the first: nobody is signed in.
    let (first, second) = tokio::join!(restore(&server, &name), restore(&server, &name));
    OLD.store(true, SeqCst);
    let mut statuses = [first.0, second.0];
    statuses.sort();
    let late = [StatusCode::UNAUTHORIZED, StatusCode::FORBIDDEN].contains(&statuses[1]);
    assert!(statuses[0] == StatusCode::OK && late, "{statuses:?}");
    for task in traffic {
        task.await.unwrap();
    }
    assert_eq!(content_of(&server).await, old);
    assert_eq!(one::<i64>(&server, "select count(*) from job where kind = 'count'").await, 0);
    // All that was answered as done is in the backup that the first of them made.
    let saved = [first.1, second.1].into_iter().filter_map(|answer| {
        let copy = open(&folder(&server).join(answer["saved_as"].as_str()?));
        let count = "select count(*) from bookmark";
        Some(copy.query_row(count, [], |row| row.get::<_, i64>(0)).unwrap())
    });
    let (saved, written) = (saved.max().unwrap(), WRITTEN.load(SeqCst));
    assert!(written > 40 && saved >= written, "{written} were written, {saved} saved");
}

#[tokio::test]
async fn a_job_that_ran_during_the_backup_starts_again_after_the_restore() {
    static RUNS: AtomicI64 = AtomicI64::new(0);
    static KIND: Kind = Kind {
        name: "merge",
        heavy: true,
        timeout: Duration::from_secs(60),
        attempts: 3,
        run: |_, _| {
            Box::pin(async {
                RUNS.fetch_add(1, SeqCst);
                Ok(())
            })
        },
    };
    let server = library().await;
    let rules = Rules { kinds: vec![&KIND].leak(), pause: Duration::ZERO, ..Rules::default() };
    jobs::start_with(&server.app, rules);
    let name = back_up(&server).await;
    let running = "insert into job (kind, state, attempts, run_at, created_at)
                       values ('merge', 'running', 1, 0, 0)";
    fs::write(folder(&server).join(BROUGHT), forged(&server, &name, running)).unwrap();
    assert_eq!(restore(&server, BROUGHT).await.0, StatusCode::OK);
    until(&server, "select count(*) = 1 from job where kind = 'merge' and state = 'done'").await;
    assert_eq!(RUNS.load(SeqCst), 1);
}

/// A thread that goes on could write in the new content.
#[tokio::test]
async fn a_job_that_does_not_stop_prevents_a_restore() {
    static THREADS: Mutex<Vec<mpsc::Sender<()>>> = Mutex::new(Vec::new());
    static KIND: Kind = Kind {
        name: "deaf",
        heavy: true,
        timeout: Duration::from_secs(60),
        attempts: 3,
        run: |_, task| {
            Box::pin(async move {
                let (release, released) = mpsc::channel();
                THREADS.lock().unwrap().push(release);
                let work = tokio::task::spawn_blocking(move || {
                    let _stop = task.stop;
                    let _ = released.recv_timeout(Duration::from_secs(10));
                });
                work.await.map_err(|_| Error::Interrupted)
            })
        },
    };
    let server = library().await;
    let name = back_up(&server).await;
    change(&server, "delete from item where id = 1").await;
    let before = content_of(&server).await;
    let rules =
        Rules { kinds: vec![&KIND].leak(), grace: Duration::from_millis(10), ..Rules::default() };
    jobs::start_with(&server.app, rules);
    jobs::add(&server.app, &KIND, String::new(), Value::Null).await.unwrap();
    while THREADS.lock().unwrap().is_empty() {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    let (status, answer) = restore(&server, &name).await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    // Nothing changed, not even who is signed in, and requests come in again.
    assert_eq!(content_of(&server).await, before);
    assert_eq!(server.get("/api/v1/me").await.0, StatusCode::OK);
    assert_eq!(files(&server), [name.as_str()]);
    change(&server, "delete from job").await;
    THREADS.lock().unwrap().clear();
    assert_eq!(restore(&server, &name).await.0, StatusCode::OK);
}

/// The disk may be full in the middle of it.
#[tokio::test]
async fn a_restore_that_breaks_half_way_changes_nothing() {
    let server = library().await;
    change(&server, "update item_detail set description = hex(randomblob(2000000))").await;
    let source = folder(&server).join(back_up(&server).await);
    let path = server.dir.path().join("live.db");
    let mut live = Db::connect(&path).unwrap();
    live.execute("insert into library (name, created_at) values ('Celle-ci', 0)", []).unwrap();
    let before = content(&live);
    let reader = open(&path);

    // Far more than what stays in memory. The one who reads keeps the log there.
    live.pragma_update(None, "max_page_count", 2000).unwrap();
    live.busy_timeout(Duration::ZERO).unwrap();
    reader.execute_batch("begin").unwrap();
    assert_eq!(content(&reader), before);
    let error = db::replace_content(&mut live, &source).unwrap_err();
    assert!(error.to_string().contains("full"), "{error}");
    assert!(fs::metadata(server.dir.path().join("live.db-wal")).unwrap().len() > 1_000_000);
    assert_eq!((content(&live), content(&reader)), (before.clone(), before.clone()));
    reader.execute_batch("commit").unwrap();
    live.execute("update library set name = 'Encore'", []).unwrap();
    drop((live, reader));
    let mut live = Db::connect(&path).unwrap();
    assert_eq!(content(&live)[0], before[0].replace("Celle-ci", "Encore"));

    // Somebody who is reading keeps the content that they began with.
    live.busy_timeout(Duration::ZERO).unwrap();
    let reader = open(&path);
    reader.execute_batch("begin").unwrap();
    let seen = content(&reader);
    db::replace_content(&mut live, &source).unwrap();
    assert_eq!(content(&reader), seen);
    reader.execute_batch("commit").unwrap();
    assert_eq!(content(&reader), content_of(&server).await);
}

#[tokio::test]
async fn a_full_disk_is_said_and_each_try_keeps_a_copy() {
    let server = library().await;
    let name = back_up(&server).await;
    let sql = "update item_detail set description = hex(randomblob(1000000))";
    fs::write(folder(&server).join(BROUGHT), forged(&server, &name, sql)).unwrap();
    let before = content_of(&server).await;
    // SQLite gives the same error as for a disk without any place left.
    change(&server, "pragma max_page_count = 300").await;
    for _ in 0..2 {
        let known = files(&server);
        let (status, answer) = restore(&server, BROUGHT).await;
        let copy = files(&server).into_iter().find(|name| !known.contains(name)).unwrap();
        let text = format!(
            "the disk is full. The database may hold the old content or the new one. \
             The old one is in the backup {copy}"
        );
        let expected = (StatusCode::INSUFFICIENT_STORAGE, json!({ "error": text }));
        assert_eq!((status, answer), expected);
        assert_eq!(content(&open(&folder(&server).join(copy))), before);
        // The log of what was tried gives its place back.
        let log = fs::metadata(server.dir.path().join("test.db-wal")).unwrap().len();
        assert_eq!(log, 0);
    }
    assert_eq!(content_of(&server).await, before);
    assert_eq!(server.get("/api/v1/me").await.0, StatusCode::OK);
    change(&server, "pragma max_page_count = 10000").await;
    assert_eq!(restore(&server, BROUGHT).await.0, StatusCode::OK);

    // What everything else than the database says.
    let error = Error::from(std::io::Error::from(std::io::ErrorKind::StorageFull));
    assert_eq!(error.to_string(), "the disk is full");
}

/// It holds the same password hashes as its backups.
#[tokio::test]
async fn only_its_owner_reads_the_database() {
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("chapiton.db");
    let files = ["", "-wal", "-shm"].map(|end| dir.path().join(format!("chapiton.db{end}")));
    let modes = || files.each_ref().map(|file| mode(file));
    let write = |t: &rusqlite::Transaction| Ok(t.execute("delete from session", [])?);
    let (db, _) = Db::open(&path).unwrap();
    db.write(write).await.unwrap();
    assert_eq!(modes(), [0o600; 3]);

    // One that an older version left open to everybody, with its two side files.
    for file in &files {
        fs::set_permissions(file, fs::Permissions::from_mode(0o644)).unwrap();
    }
    let (again, _) = Db::open(&path).unwrap();
    again.write(write).await.unwrap();
    assert_eq!(modes(), [0o600; 3]);
}

/// The real program, in this data folder.
fn command(data: &Path, file: &Path) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_chapiton"));
    command.arg("restore").arg(file).env("CHAPITON_DATA", data).output().unwrap()
}

#[tokio::test]
async fn the_command_line_restores_a_server_that_lost_its_database() {
    let server = library().await;
    let good = folder(&server).join(back_up(&server).await);
    let expected = content_of(&server).await;
    let data = server.dir.path().join("another place");
    let database = data.join("chapiton.db");
    let restored = |output: &Output| {
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{text}{}", String::from_utf8_lossy(&output.stderr));
        assert_eq!(mode(&database), 0o600);
        let live = Db::connect(&database).unwrap();
        assert_eq!(content(&live), expected);
        let sessions = "select count(*) from session";
        assert_eq!(live.query_row(sessions, [], |row| row.get::<_, i64>(0)).unwrap(), 0);
        let places = text.lines().skip(1).map(|line| line.rsplit(" is in ").next().unwrap());
        places.map(str::to_owned).collect::<Vec<_>>()
    };
    // A new machine, then one where only the log of the lost database remains.
    assert!(restored(&command(&data, &good)).is_empty());
    fs::remove_file(&database).unwrap();
    fs::copy(&good, data.join("chapiton.db-wal")).unwrap();
    assert!(restored(&command(&data, &good)).is_empty());

    // With a database that works, which is kept.
    let live = Db::connect(&database).unwrap();
    live.execute("delete from bookmark", []).unwrap();
    let before = content(&live);
    drop(live);
    let kept = restored(&command(&data, &good));
    assert_eq!(kept.len(), 1);
    assert_eq!(content(&open(Path::new(&kept[0]))), before);

    // With one that is damaged, in a table or in the first bytes. SQLite has a
    // different error for each, and reads the first one but never writes in it: a
    // copy of that one is kept too.
    let bad = server.dir.path().join("bad.db");
    for (place, count) in [(Some(18), 2), (Some(47), 1), (None, 1)] {
        match place {
            None => damage(&database, "bookmark"),
            Some(place) => {
                let mut bytes = fs::read(&database).unwrap();
                bytes[place] = 9;
                fs::write(&database, bytes).unwrap();
            }
        }
        let nonsense = fs::read(&database).unwrap();
        fs::write(&bad, &nonsense).unwrap();
        fs::set_permissions(&database, fs::Permissions::from_mode(0o644)).unwrap();
        let kept = restored(&command(&data, &good));
        assert_eq!(kept.len(), count, "{kept:?}");
        let damaged = kept.last().unwrap();
        assert!(damaged.contains("chapiton.db.damaged-"), "{damaged}");
        assert_eq!(fs::read(damaged).unwrap(), nonsense);
        assert_eq!(mode(Path::new(damaged)), 0o600);
    }

    // Refused, and nothing moves.
    let live = fs::read(&database).unwrap();
    let refused = |file: &Path, reason: &str| {
        let output = command(&data, file);
        let text = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(1), "{text}");
        assert!(text.contains(reason), "{text}");
        assert_eq!(fs::read(&database).unwrap(), live);
    };
    refused(&bad, "not a whole backup");
    refused(&server.dir.path().join("nowhere.db"), "No such file");
    let lock = fs::File::open(data.join("chapiton.lock")).unwrap();
    lock.lock().unwrap();
    refused(&good, "stop it first");
}

/// Which torrents are private is known for ever, unless nothing of it can be read.
#[tokio::test]
async fn a_damaged_database_still_tells_which_torrents_are_private() {
    let server = library().await;
    let good = folder(&server).join(back_up(&server).await);
    let data = server.dir.path().join("another place");
    let database = data.join("chapiton.db");
    for (place, expected) in [(Some(18), 1), (None, 1), (Some(47), 0)] {
        assert!(command(&data, &good).status.success());
        let live = Db::connect(&database).unwrap();
        live.execute("insert into torrent_site values ('0', 2, 'Quiet Pier', 1)", []).unwrap();
        drop(live);
        damage(&database, "bookmark");
        if let Some(place) = place {
            let mut bytes = fs::read(&database).unwrap();
            bytes[place] = 9;
            fs::write(&database, bytes).unwrap();
        }
        let output = command(&data, &good);
        let said = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{said}");
        let is_lost = said.contains("is only known as in the backup");
        let live = Db::connect(&database).unwrap();
        let count = "select count(*) from torrent_site";
        assert_eq!(live.query_row(count, [], |row| row.get::<_, i64>(0)).unwrap(), expected);
        assert_eq!(is_lost, expected == 0, "{said}");
        drop(live);
        fs::remove_file(&database).unwrap();
    }
}

#[tokio::test]
async fn a_restore_by_the_command_line_that_fails_keeps_a_copy() {
    let server = library().await;
    change(&server, "update item_detail set description = hex(randomblob(1000000))").await;
    let good = folder(&server).join(back_up(&server).await);
    let data = server.dir.path().join("another place");
    assert!(command(&data, &good).status.success());
    let database = data.join("chapiton.db");
    let live = Db::connect(&database).unwrap();
    live.execute("delete from bookmark", []).unwrap();
    let before = content(&live);
    drop(live);

    // A shell counts in blocks of 512 or of 1024 bytes.
    let limited = |blocks: u64, command: &str| {
        let mut shell = Command::new("sh");
        let script = format!("trap '' XFSZ; ulimit -f {blocks}; {command}");
        let shell = shell.args(["-c", &script, env!("CARGO_BIN_EXE_chapiton")]).arg(&good);
        shell.current_dir(server.dir.path()).env("CHAPITON_DATA", &data).output().unwrap()
    };
    limited(1, "head -c 4096 /dev/zero > block");
    let block = fs::metadata(server.dir.path().join("block")).unwrap().len();
    // No file can be larger than the backup: there is room for the copy of the
    // database, but not for the log of the change.
    let blocks = fs::metadata(&good).unwrap().len() / block + 8;
    for tries in 1..=2 {
        let output = limited(blocks, "exec \"$0\" restore \"$1\"");
        let text = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(1), "{text}");
        let copy = text.trim().rsplit(" is in the backup ").next().unwrap();
        assert_eq!(content(&open(Path::new(copy))), before);
        assert_eq!(content(&open(&database)), before);
        assert_eq!(fs::read_dir(data.join("backups")).unwrap().count(), tries);
        assert_eq!(fs::metadata(data.join("chapiton.db-wal")).map_or(0, |log| log.len()), 0);
    }
}
